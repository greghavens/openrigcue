//! Direct browser access to the same rig UI, with TLS and a password-authenticated session.

use std::collections::VecDeque;
use std::fs::OpenOptions;
use std::io::{self, Read};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::{header, uri::Authority, HeaderMap, HeaderValue, Method, StatusCode, Uri};
use axum::middleware::Next;
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::{routing::post, Form, Router};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use ring::{
    digest, hmac,
    rand::{SecureRandom, SystemRandom},
};
use serde::Deserialize;
use subtle::ConstantTimeEq;
use tokio_rustls::rustls::{
    self,
    pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer},
    ServerConfig,
};

pub(super) const FILE: &str = "remote-control.toml";
const LOGIN: &str = "/__openrigcue/login";
const COOKIE: &str = "__Host-openrigcue";
const SESSION_SECONDS: u64 = 8 * 60 * 60;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    listen: SocketAddr,
    hostname: String,
    certificate: PathBuf,
    private_key: PathBuf,
    username: String,
    password: String,
}

pub(super) struct Setup {
    pub(super) listen: SocketAddr,
    pub(super) url: String,
    pub(super) tls: Arc<ServerConfig>,
    auth: Arc<Auth>,
}

struct Auth {
    authority: Authority,
    username: digest::Digest,
    password: digest::Digest,
    signing: hmac::Key,
    failures: Mutex<VecDeque<Instant>>,
}

fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

impl Setup {
    pub(super) fn load(directory: &Path) -> io::Result<Option<Self>> {
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options
                .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32 | rustix::fs::OFlags::NONBLOCK.bits() as i32);
        }
        let file = match options.open(directory.join(FILE)) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.len() > 16_384 {
            return Err(invalid("remote-control.toml must be a regular file no larger than 16 KiB"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if metadata.uid() != rustix::process::geteuid().as_raw() || metadata.mode() & 0o077 != 0 {
                return Err(invalid("remote-control.toml must belong to the service user and be private (chmod 600)"));
            }
        }
        let mut contents = String::new();
        file.take(16_385).read_to_string(&mut contents)?;
        if contents.len() > 16_384 {
            return Err(invalid("remote-control.toml is larger than 16 KiB"));
        }
        // Do not include parser source lines: this file contains a password.
        let config: File = toml::from_str(&contents)
            .map_err(|_| invalid("invalid remote-control.toml; see the README for required fields"))?;
        Self::from_file(directory, config).map(Some)
    }

    fn from_file(directory: &Path, file: File) -> io::Result<Self> {
        if file.listen.port() == 0
            || file.username.trim().is_empty()
            || file.username.len() > 128
            || file.password.len() < 12
            || file.password.len() > 256
        {
            return Err(invalid("remote control needs a fixed port, username, and password of 12–256 bytes"));
        }
        let hostname: Authority = file.hostname.parse().map_err(|_| invalid("invalid remote-control hostname"))?;
        if hostname.as_str() != hostname.host() || hostname.as_str().contains('@') {
            return Err(invalid("remote-control hostname must not contain a scheme, user info, or port"));
        }
        let authority: Authority = format!("{}:{}", hostname, file.listen.port())
            .parse()
            .map_err(|_| invalid("invalid remote-control address"))?;
        let cert = CertificateDer::pem_file_iter(directory.join(file.certificate))
            .and_then(Iterator::collect::<Result<Vec<_>, _>>)
            .map_err(|_| invalid("could not read the remote-control PEM certificate chain"))?;
        let key = PrivateKeyDer::from_pem_file(directory.join(file.private_key))
            .map_err(|_| invalid("could not read the remote-control PEM private key"))?;
        let tls = ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .map_err(io::Error::other)?
            .with_no_client_auth()
            .with_single_cert(cert, key)
            .map_err(|_| invalid("remote-control TLS certificate and key are invalid or do not match"))?;
        let signing = hmac::Key::generate(hmac::HMAC_SHA256, &SystemRandom::new())
            .map_err(|_| io::Error::other("could not initialize remote-control session security"))?;
        Ok(Self {
            listen: file.listen,
            url: format!("https://{authority}"),
            tls: Arc::new(tls),
            auth: Arc::new(Auth {
                authority,
                username: digest::digest(&digest::SHA256, file.username.as_bytes()),
                password: digest::digest(&digest::SHA256, file.password.as_bytes()),
                signing,
                failures: Mutex::new(VecDeque::new()),
            }),
        })
    }

    pub(super) fn router(&self, app: Router) -> Router {
        app.route(LOGIN, post(login).layer(DefaultBodyLimit::max(4096)).with_state(self.auth.clone()))
            .layer(axum::middleware::from_fn_with_state(self.auth.clone(), authorize))
    }
}

fn single(headers: &HeaderMap, name: header::HeaderName) -> Option<&str> {
    let mut values = headers.get_all(name).iter();
    let first = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(first)
}

fn same_authority(a: &Authority, b: &Authority) -> bool {
    !a.as_str().contains('@')
        && a.host().eq_ignore_ascii_case(b.host())
        && a.port_u16().unwrap_or(443) == b.port_u16().unwrap_or(443)
}

fn valid_origin(headers: &HeaderMap, authority: &Authority) -> bool {
    single(headers, header::ORIGIN).and_then(|value| value.parse::<Uri>().ok()).is_some_and(|origin| {
        origin.scheme_str() == Some("https") && origin.authority().is_some_and(|a| same_authority(a, authority))
    })
}

async fn authorize(State(auth): State<Arc<Auth>>, request: Request, next: Next) -> Response {
    let headers = request.headers();
    let valid_host = single(headers, header::HOST)
        .and_then(|s| s.parse::<Authority>().ok())
        .is_some_and(|host| same_authority(&host, &auth.authority));
    let is_upgrade = headers.contains_key(header::UPGRADE);
    let origin_required = is_upgrade || request.method() == Method::POST;
    let cross_site = headers.get_all("sec-fetch-site").iter().any(|site| site != "none" && site != "same-origin");
    if !valid_host
        || cross_site
        || ((origin_required || headers.contains_key(header::ORIGIN)) && !valid_origin(headers, &auth.authority))
    {
        return guarded(
            (StatusCode::FORBIDDEN, "Open the configured OpenRigCue HTTPS address directly.").into_response(),
        );
    }
    let login = request.method() == Method::POST && request.uri().path() == LOGIN;
    let authorized = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .any(|(name, value)| name == COOKIE && auth.valid_session(value));
    if login || authorized {
        guarded(next.run(request).await)
    } else if !is_upgrade && request.method() == Method::GET && request.uri().path() == "/" {
        sign_in(StatusCode::UNAUTHORIZED, "")
    } else {
        guarded(StatusCode::UNAUTHORIZED.into_response())
    }
}

fn guarded(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    response
}

fn sign_in(status: StatusCode, message: &'static str) -> Response {
    guarded(
        (
            status,
            Html(format!(
                r#"<!doctype html><html lang="en"><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1"><title>OpenRigCue sign in</title>
<style>body{{font:1rem system-ui;background:#17191d;color:#fff;margin:2rem auto;max-width:24rem;padding:1rem}}
label{{display:block;margin:1rem 0}}input,button{{font:inherit;padding:.6rem;box-sizing:border-box;width:100%}}</style>
<h1>OpenRigCue</h1><p>{message}</p><form action="{LOGIN}" method="post">
<label>Username<input name="username" autocomplete="username" required autofocus></label>
<label>Password<input type="password" name="password" autocomplete="current-password" required></label>
<button type="submit">Sign in</button></form></html>"#
            )),
        )
            .into_response(),
    )
}

#[derive(Deserialize)]
struct Credentials {
    username: String,
    password: String,
}

async fn login(State(auth): State<Arc<Auth>>, Form(credentials): Form<Credentials>) -> Response {
    let mut failures = auth.failures.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let now = Instant::now();
    failures.retain(|time| now.duration_since(*time) < Duration::from_secs(30));
    if failures.len() >= 8 {
        return sign_in(StatusCode::TOO_MANY_REQUESTS, "Too many attempts. Wait 30 seconds and try again.");
    }
    let username = digest::digest(&digest::SHA256, credentials.username.as_bytes());
    let password = digest::digest(&digest::SHA256, credentials.password.as_bytes());
    if !bool::from(username.as_ref().ct_eq(auth.username.as_ref()) & password.as_ref().ct_eq(auth.password.as_ref())) {
        failures.push_back(now);
        return sign_in(StatusCode::UNAUTHORIZED, "Incorrect username or password.");
    }
    failures.clear();
    drop(failures);

    let Some(token) = auth.session_token() else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let mut response = Redirect::to("/").into_response();
    let cookie = format!("{COOKIE}={token}; Path=/; Secure; HttpOnly; SameSite=Strict; Max-Age={SESSION_SECONDS}");
    response.headers_mut().insert(header::SET_COOKIE, HeaderValue::from_str(&cookie).expect("base64 cookie"));
    response
}

fn now_seconds() -> Option<u64> {
    Some(SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs())
}

impl Auth {
    fn session_token(&self) -> Option<String> {
        let mut payload = [0; 24];
        payload[..8].copy_from_slice(&now_seconds()?.checked_add(SESSION_SECONDS)?.to_be_bytes());
        SystemRandom::new().fill(&mut payload[8..]).ok()?;
        let mut token = payload.to_vec();
        token.extend_from_slice(hmac::sign(&self.signing, &payload).as_ref());
        Some(URL_SAFE_NO_PAD.encode(token))
    }

    fn valid_session(&self, token: &str) -> bool {
        if token.len() != 75 {
            return false;
        }
        let Ok(decoded) = URL_SAFE_NO_PAD.decode(token) else { return false };
        decoded.len() == 56
            && hmac::verify(&self.signing, &decoded[..24], &decoded[24..]).is_ok()
            && now_seconds().is_some_and(|now| u64::from_be_bytes(decoded[..8].try_into().unwrap()) > now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, routing::get};
    use tower::ServiceExt;

    fn auth() -> Arc<Auth> {
        Arc::new(Auth {
            authority: "rig.example:33734".parse().unwrap(),
            username: digest::digest(&digest::SHA256, b"fixture"),
            password: digest::digest(&digest::SHA256, b"disposable-test-only"),
            signing: hmac::Key::new(hmac::HMAC_SHA256, b"fixture"),
            failures: Mutex::new(VecDeque::new()),
        })
    }

    #[test]
    fn configuration_must_be_private_and_never_reports_password_text() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        assert!(Setup::load(d.path()).unwrap().is_none());
        let f = d.path().join(FILE);
        std::fs::write(&f, "password = disposable-secret").unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(Setup::load(d.path()).err().unwrap().to_string().contains("chmod 600"));
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o600)).unwrap();
        let error = Setup::load(d.path()).err().unwrap().to_string();
        assert!(error.contains("invalid remote-control.toml"));
        assert!(!error.contains("disposable-secret"));
    }

    fn fixture(auth: Arc<Auth>) -> Router {
        Router::new()
            .route("/", get(|| async { "test rig UI" }))
            .route("/control", get(|| async { StatusCode::NO_CONTENT }))
            .route(LOGIN, post(login).with_state(auth.clone()))
            .layer(axum::middleware::from_fn_with_state(auth, authorize))
    }

    fn request(method: Method, path: &str) -> axum::http::request::Builder {
        axum::http::Request::builder().method(method).uri(path).header(header::HOST, "rig.example:33734")
    }

    #[tokio::test]
    async fn controls_and_websocket_upgrade_require_the_https_login() {
        let auth = auth();
        let router = fixture(auth.clone());
        let signed_out = router.clone().oneshot(request(Method::GET, "/").body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(signed_out.status(), StatusCode::UNAUTHORIZED);
        let submit = |password: &str| {
            request(Method::POST, LOGIN)
                .header(header::ORIGIN, "https://rig.example:33734")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(format!("username=fixture&password={password}")))
                .unwrap()
        };
        let denied = router.clone().oneshot(submit("wrong")).await.unwrap();
        assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);
        assert!(denied.headers().get(header::SET_COOKIE).is_none());
        let ok = router.clone().oneshot(submit("disposable-test-only")).await.unwrap();
        assert_eq!(ok.status(), StatusCode::SEE_OTHER);
        let cookie = ok.headers().get(header::SET_COOKIE).unwrap().to_str().unwrap();
        for attribute in ["; Secure", "; HttpOnly", "; SameSite=Strict", "; Path=/"] {
            assert!(cookie.contains(attribute));
        }
        let cookie = cookie.split(';').next().unwrap();
        for (credential, origin, expected) in [
            ("", "https://rig.example:33734", StatusCode::UNAUTHORIZED),
            (cookie, "http://rig.example:33734", StatusCode::FORBIDDEN),
            (cookie, "https://rig.example:33734", StatusCode::NO_CONTENT),
        ] {
            let req = request(Method::GET, "/control")
                .header(header::UPGRADE, "websocket")
                .header(header::ORIGIN, origin)
                .header(header::COOKIE, credential)
                .body(Body::empty())
                .unwrap();
            assert_eq!(router.clone().oneshot(req).await.unwrap().status(), expected);
        }
        let token = cookie.split_once('=').unwrap().1;
        assert!(auth.valid_session(token));
        let mut fresh = self::auth();
        Arc::get_mut(&mut fresh).unwrap().signing = hmac::Key::new(hmac::HMAC_SHA256, b"after restart");
        assert!(!fresh.valid_session(token));
    }

    #[tokio::test]
    async fn direct_https_controls_and_websocket_use_the_same_login() {
        use std::process::Command;
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        use tokio_rustls::rustls::{pki_types::ServerName, ClientConfig, RootCertStore};

        let fixture = tempfile::tempdir().unwrap();
        let certificate = fixture.path().join("cert.pem");
        let key = fixture.path().join("key.pem");
        let generated = Command::new("openssl")
            .args([
                "req",
                "-x509",
                "-newkey",
                "rsa:2048",
                "-nodes",
                "-days",
                "1",
                "-subj",
                "/CN=127.0.0.1",
                "-addext",
                "subjectAltName=IP:127.0.0.1",
                "-addext",
                "basicConstraints=critical,CA:FALSE",
                "-keyout",
            ])
            .arg(&key)
            .arg("-out")
            .arg(&certificate)
            .output()
            .expect("OpenSSL is needed to generate the test certificate");
        assert!(generated.status.success(), "test certificate generation failed");

        let local = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let config = Setup::from_file(
            fixture.path(),
            File {
                listen: address,
                hostname: "127.0.0.1".into(),
                certificate: certificate.clone(),
                private_key: key,
                username: "fixture".into(),
                password: "disposable-test-only".into(),
            },
        )
        .unwrap();
        let url = config.url.clone();
        let h = super::super::tests::harness();
        let stop = openrigcue_ui::host::ServerStop::new();
        let (ui, _host) = super::super::server_router(h.context.clone(), stop.clone());
        let remote =
            openrigcue_ui::host::RemoteUi { listener, router: config.router(ui.clone()), acceptor: config.tls.into() };
        let stop_at_end = stop.clone();
        let task =
            tokio::spawn(
                async move { openrigcue_ui::host::serve_with_stop_and_https(local, ui, Some(remote), stop).await },
            );
        let certificate_fixture = std::fs::read(&certificate).unwrap();
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .redirect(reqwest::redirect::Policy::none())
            .add_root_certificate(reqwest::Certificate::from_pem(&certificate_fixture).unwrap())
            .build()
            .unwrap();
        let unauthorized = client.get(&url).send().await.unwrap();
        assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);
        assert!(unauthorized.text().await.unwrap().contains("Sign in"));
        let login = client
            .post(format!("{url}{LOGIN}"))
            .header(header::ORIGIN, url.as_str())
            .form(&[("username", "fixture"), ("password", "disposable-test-only")])
            .send()
            .await
            .unwrap();
        assert_eq!(login.status(), StatusCode::SEE_OTHER);
        let cookie = login.headers()[header::SET_COOKIE].to_str().unwrap().split(';').next().unwrap();
        let page = client.get(&url).header(header::COOKIE, cookie).send().await.unwrap();
        assert_eq!(page.status(), StatusCode::OK);
        let remi = page
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .find(|v| v.starts_with("remi_session="))
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string();
        let mut roots = RootCertStore::empty();
        roots.add(CertificateDer::from_pem_file(&certificate).unwrap()).unwrap();
        let tls = ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let connector = tokio_rustls::TlsConnector::from(Arc::new(tls));
        for (cookies, expected) in [(remi.clone(), "401"), (format!("{cookie}; {remi}"), "101")] {
            let socket = tokio::net::TcpStream::connect(address).await.unwrap();
            let mut socket = connector.connect(ServerName::try_from("127.0.0.1").unwrap(), socket).await.unwrap();
            let request = format!("GET / HTTP/1.1\r\nHost: {address}\r\nOrigin: {url}\r\nCookie: {cookies}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n");
            socket.write_all(request.as_bytes()).await.unwrap();
            let mut status = String::new();
            tokio::time::timeout(Duration::from_secs(5), BufReader::new(socket).read_line(&mut status))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(status.split_ascii_whitespace().nth(1), Some(expected), "{status}");
        }
        tokio::task::spawn_blocking(move || stop_at_end.stop()).await.unwrap();
        task.await.unwrap().unwrap();
    }
}

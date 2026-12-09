//! Control traffic stays on loopback, including when it arrives over a user-managed SSH tunnel.
//! Browser requests must also identify the loopback UI as their destination and origin.

use axum::extract::Request;
use axum::http::{header, uri::Authority, HeaderMap, StatusCode, Uri};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

pub(super) async fn enforce(request: Request, next: Next) -> Response {
    if permits(request.headers()) {
        next.run(request).await
    } else {
        (StatusCode::FORBIDDEN, "OpenRigCue controls require a local browser origin.").into_response()
    }
}

fn permits(headers: &HeaderMap) -> bool {
    let mut hosts = headers.get_all(header::HOST).iter();
    let Some(host) =
        hosts.next().and_then(|value| value.to_str().ok()).and_then(|value| value.parse::<Authority>().ok())
    else {
        return false;
    };
    if hosts.next().is_some() || !(host.host() == "127.0.0.1" || host.host().eq_ignore_ascii_case("localhost")) {
        return false;
    }
    if headers.get_all("sec-fetch-site").iter().any(|value| value != "same-origin" && value != "none") {
        return false;
    }
    let same_origin = |value: &axum::http::HeaderValue| {
        let Some(uri) = value.to_str().ok().and_then(|value| value.parse::<Uri>().ok()) else {
            return false;
        };
        uri.scheme_str() == Some("http")
            && uri.authority().is_some_and(|source| {
                source.host().eq_ignore_ascii_case(host.host())
                    && source.port_u16().unwrap_or(80) == host.port_u16().unwrap_or(80)
            })
    };
    headers.get_all(header::ORIGIN).iter().all(same_origin) && headers.get_all(header::REFERER).iter().all(same_origin)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, routing::get, Router};
    use tower::ServiceExt;

    #[tokio::test]
    async fn only_local_and_same_origin_requests_reach_the_control_routes() {
        let app = Router::new()
            .route("/", get(|| async { StatusCode::NO_CONTENT }))
            .layer(axum::middleware::from_fn(enforce));
        for (host, origin, fetch_site, expected) in [
            ("127.0.0.1:33733", None, None, StatusCode::NO_CONTENT),
            ("localhost:43733", Some("http://localhost:43733"), Some("same-origin"), StatusCode::NO_CONTENT),
            ("rig.example:33733", None, None, StatusCode::FORBIDDEN),
            ("127.0.0.1:33733", Some("null"), None, StatusCode::FORBIDDEN),
            ("127.0.0.1:33733", Some("http://127.0.0.1:33734"), None, StatusCode::FORBIDDEN),
            ("127.0.0.1:33733", None, Some("cross-site"), StatusCode::FORBIDDEN),
        ] {
            let mut request = axum::http::Request::builder().uri("/").header(header::HOST, host);
            if let Some(origin) = origin {
                request = request.header(header::ORIGIN, origin);
            }
            if let Some(site) = fetch_site {
                request = request.header("sec-fetch-site", site);
            }
            let response = app.clone().oneshot(request.body(Body::empty()).unwrap()).await.unwrap();
            assert_eq!(response.status(), expected);
        }
    }
}

use super::*;
use std::collections::VecDeque;
use std::io::Cursor;
use zip::write::SimpleFileOptions;

struct FakeTransport {
    replies: VecDeque<Result<Vec<u8>>>,
    calls: Vec<BTreeMap<String, String>>,
}
impl FakeTransport {
    fn new(replies: Vec<Vec<u8>>) -> Self {
        Self { replies: replies.into_iter().map(Ok).collect(), calls: Vec::new() }
    }
}
impl Transport for FakeTransport {
    fn post(&mut self, fields: &[(&str, &str)], limit: u64) -> Result<Vec<u8>> {
        self.calls.push(fields.iter().map(|(key, value)| ((*key).into(), (*value).into())).collect());
        let bytes = self.replies.pop_front().expect("unexpected HTTP request")?;
        if bytes.len() as u64 > limit {
            bail!("fake body exceeds request limit");
        }
        Ok(bytes)
    }
}
fn target() -> Target {
    Target { game: "ac".into(), page: Page::Motion, vehicle: Vehicle::Game(0) }
}
fn archive(game: &str, vehicle: Value) -> Vec<u8> {
    zip_bytes(
        "tune.json",
        &serde_json::to_vec(&serde_json::json!({
            "game": game, "vehicle": vehicle, "srs_version":"2026.6.14.2", "motion_effects":{"roll":3}
        }))
        .unwrap(),
    )
}
fn zip_bytes(name: &str, content: &[u8]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file(name, SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated)).unwrap();
    zip.write_all(content).unwrap();
    zip.finish().unwrap().into_inner()
}
fn listing(version: u32) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({"resource^author/unsafe":{"current_version":version,"alias":"Driver"}}))
        .unwrap()
}
fn library() -> (tempfile::TempDir, Manifest) {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("profiles")).unwrap();
    (dir, Manifest { targets: vec![target()], ..Manifest::default() })
}
fn args() -> SyncArgs {
    SyncArgs {
        list: false,
        key_file: None,
        library_dir: None,
        game: vec![],
        vehicle: vec![],
        page: vec![],
        targets: None,
        all_games: false,
        refresh: false,
    }
}

#[test]
fn incremental_sync_uses_full_resource_ids_and_skips_unchanged_versions() {
    let (dir, mut manifest) = library();
    let bytes = archive("ac", serde_json::json!(0));
    let mut transport = FakeTransport::new(vec![listing(1), bytes.clone(), listing(1), listing(2), bytes.clone()]);
    let mut output = Vec::new();
    assert_eq!(sync(&mut transport, dir.path(), "secret", &mut manifest, false, &mut output).unwrap().downloaded, 1);
    let record = manifest.records.values().next().unwrap();
    assert_eq!(record.resource_id, "resource^author/unsafe");
    assert_eq!(fs::read(dir.path().join(&record.file)).unwrap(), bytes);
    assert!(read_profile_file(&bytes).is_ok());
    assert!(!record.file.contains("author"));
    assert_eq!(transport.calls[0]["action"], "list_resources");
    assert_eq!(transport.calls[0]["page"], "motion");
    assert_eq!(transport.calls[1]["resource_id"], "resource^author/unsafe");
    assert_eq!(transport.calls[1]["vehicle"], "0");
    assert_eq!(transport.calls[1]["version"], "1");
    assert_eq!(sync(&mut transport, dir.path(), "secret", &mut manifest, false, &mut output).unwrap().unchanged, 1);
    assert_eq!(transport.calls.len(), 3);
    assert_eq!(sync(&mut transport, dir.path(), "secret", &mut manifest, false, &mut output).unwrap().downloaded, 1);
    assert_eq!(transport.calls[4]["version"], "2");
    assert_eq!(read_manifest(dir.path()).unwrap().records.len(), 1);
    assert!(!String::from_utf8(output).unwrap().contains("secret"));
    assert!(!String::from_utf8(fs::read(dir.path().join("manifest.json")).unwrap()).unwrap().contains("secret"));
}
#[test]
fn invalid_download_does_not_replace_the_previous_version_or_leave_partial_files() {
    let (dir, mut manifest) = library();
    let mut transport = FakeTransport::new(vec![
        listing(1),
        archive("ac", serde_json::json!(0)),
        listing(2),
        b"secret malformed download".to_vec(),
    ]);
    sync(&mut transport, dir.path(), "secret", &mut manifest, false, &mut Vec::new()).unwrap();
    let before = fs::read(dir.path().join("manifest.json")).unwrap();
    let mut output = Vec::new();
    let counts = sync(&mut transport, dir.path(), "secret", &mut manifest, false, &mut output).unwrap();
    assert_eq!(counts.failures, 1);
    assert_eq!(fs::read(dir.path().join("manifest.json")).unwrap(), before);
    assert_eq!(fs::read_dir(dir.path().join("profiles")).unwrap().count(), 1);
    assert!(!String::from_utf8(output).unwrap().contains("secret"));
    assert_eq!(manifest.records.values().next().unwrap().remote_version, serde_json::json!(1));
}
#[test]
fn cached_listing_requires_no_key_or_network_and_shows_author_version_and_import_path() {
    let (dir, mut manifest) = library();
    let mut transport = FakeTransport::new(vec![listing(3), archive("ac", serde_json::json!(0))]);
    sync(&mut transport, dir.path(), "secret", &mut manifest, false, &mut Vec::new()).unwrap();
    let mut output = Vec::new();
    list_cached(dir.path(), &mut output).unwrap();
    let output = String::from_utf8(output).unwrap();
    assert!(output.contains("ac / 0 / motion"));
    assert!(output.contains("author \"Driver\" | version 3 | cached"));
    assert!(output.contains(dir.path().join(&manifest.records.values().next().unwrap().file).to_str().unwrap()));
    let mut args = args();
    args.list = true;
    args.library_dir = Some(dir.path().into());
    args.key_file = Some(dir.path().join("missing-key"));
    run(args).unwrap();
    assert_eq!(transport.calls.len(), 2);
}

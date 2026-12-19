use openrigcue_tools::firmware;
use std::{fs, io::Write};
#[test]
fn archive_import_selects_firmware_and_never_overwrites() {
    let mut cursor = std::io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut cursor);
        for (name, bytes) in [
            ("payload/image.bin", b"firmware".as_slice()),
            ("payload/updater.exe", b"never run".as_slice()),
            ("payload/load.bat", b"never run".as_slice()),
        ] {
            zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();
    }
    let tmp = tempfile::tempdir().unwrap();
    assert_eq!(firmware::import_archive(cursor.get_ref().clone(), tmp.path()).unwrap().len(), 1);
    assert!(!tmp.path().join("payload/updater.exe").exists());
    firmware::import_archive(cursor.get_ref().clone(), tmp.path()).unwrap();
    fs::write(tmp.path().join("payload/image.bin"), "existing").unwrap();
    assert!(firmware::import_archive(cursor.into_inner(), tmp.path()).is_err());
}

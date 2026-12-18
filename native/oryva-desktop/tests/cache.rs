use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

struct TestDirectory(PathBuf);

impl Drop for TestDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run(command: &str, root: &TestDirectory) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_oryva-desktop-core"))
        .arg(command)
        .arg(&root.0)
        .output()
        .unwrap();
    assert!(output.status.success());
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[test]
fn cache_commands_keep_offline_data_and_do_not_follow_links() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = TestDirectory(
        std::env::temp_dir().join(format!("oryva-cache-{}-{stamp}", std::process::id())),
    );
    for directory in [
        "Cache/nested",
        "Code Cache",
        "Service Worker",
        "IndexedDB",
        "private",
    ] {
        fs::create_dir_all(root.0.join(directory)).unwrap();
    }
    for (name, data) in [
        ("Cache/nested/http", "1234"),
        ("Code Cache/v8", "56"),
        ("Service Worker/sw", "789"),
        ("IndexedDB/offline", "music"),
        ("private/download", "audio"),
    ] {
        fs::write(root.0.join(name), data).unwrap();
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink(root.0.join("private"), root.0.join("Cache/nested/link")).unwrap();
        symlink(root.0.join("private"), root.0.join("Local Storage")).unwrap();
    }

    assert_eq!(run("cache-stats", &root), "[4,2,3,5,0,0]");
    run("clear-http-cache", &root);
    run("clear-http-cache", &root);
    assert_eq!(run("cache-stats", &root), "[0,0,3,5,0,0]");
    assert!(root.0.join("Cache").is_dir());
    assert!(root.0.join("Code Cache").is_dir());
    run("clear-covers-cache", &root);
    assert_eq!(run("cache-stats", &root), "[0,0,0,5,0,0]");
    assert_eq!(
        fs::read_to_string(root.0.join("private/download")).unwrap(),
        "audio"
    );
}

use std::env;
use std::fs::{self, Metadata};
use std::path::Path;
use std::process::ExitCode;

const CACHE: &str = "Cache";
const CODE_CACHE: &str = "Code Cache";
const SERVICE_WORKER: &str = "Service Worker";
const CACHE_DIRECTORIES: [&str; 6] = [
    CACHE,
    CODE_CACHE,
    SERVICE_WORKER,
    "IndexedDB",
    "Local Storage",
    "blob_storage",
];

#[cfg(windows)]
fn is_link(metadata: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn is_link(metadata: &Metadata) -> bool {
    metadata.is_symlink()
}

fn is_real_directory(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| !is_link(&metadata) && metadata.is_dir())
}

fn directory_size(path: &Path) -> u64 {
    if !is_real_directory(path) {
        return 0;
    }

    let mut total = 0_u64;
    let mut pending = vec![path.to_owned()];
    while let Some(directory) = pending.pop() {
        let Ok(entries) = fs::read_dir(directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(metadata) = fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if is_link(&metadata) {
                continue;
            }
            if metadata.is_dir() {
                pending.push(entry.path());
            } else if metadata.is_file() {
                total = total.saturating_add(metadata.len());
            }
        }
    }
    total
}

fn clear_directory_contents(path: &Path) {
    if !is_real_directory(path) {
        return;
    }
    let Ok(entries) = fs::read_dir(path) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(metadata) = fs::symlink_metadata(&path) else {
            continue;
        };
        // remove_dir_all is link-aware; a directory that is itself a link
        // is removed directly so its target and contents are left alone.
        if metadata.is_dir() && !is_link(&metadata) {
            let _ = fs::remove_dir_all(&path);
        } else if fs::remove_file(&path).is_err() && is_link(&metadata) {
            let _ = fs::remove_dir(&path);
        }
    }
}

fn main() -> ExitCode {
    let arguments: Vec<_> = env::args_os().skip(1).collect();
    let [command, user_data] = arguments.as_slice() else {
        eprintln!(
            "Usage: oryva-desktop-core <cache-stats|clear-http-cache|clear-covers-cache> <user-data>"
        );
        return ExitCode::from(2);
    };
    let root = Path::new(user_data);
    match command.to_str() {
        Some("cache-stats") => {
            let [http, code, workers, idb, local, blob] =
                CACHE_DIRECTORIES.map(|directory| directory_size(&root.join(directory)));
            println!("[{http},{code},{workers},{idb},{local},{blob}]");
        }
        Some("clear-http-cache") => {
            clear_directory_contents(&root.join(CACHE));
            clear_directory_contents(&root.join(CODE_CACHE));
        }
        Some("clear-covers-cache") => clear_directory_contents(&root.join(SERVICE_WORKER)),
        _ => return ExitCode::from(2),
    }
    ExitCode::SUCCESS
}

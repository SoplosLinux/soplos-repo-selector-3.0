// GPG key management, ported from 2.x's services/gpg_manager.py.

use serde::Serialize;
use std::collections::HashSet;
use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tauri_plugin_dialog::DialogExt;

use crate::privilege::quote;

const KEYRINGS_DIR: &str = "/usr/share/keyrings";
const ETC_KEYRINGS_DIR: &str = "/etc/apt/keyrings";

/// How long one file can take. Every official Debian keyring is in
/// /usr/share/keyrings, and a gpg that hangs must never hold the list.
const LIMIT: Duration = Duration::from_secs(3);

/// What gpg says of the first key of a file.
#[derive(Default, Debug, PartialEq)]
struct FirstKey {
    id: String,
    uid: String,
    fingerprint: String,
    expiry: Option<String>,
}

/// Reads `gpg --show-keys --with-colons` until the first key is complete.
/// Some keyrings have hundreds of keys and only the first one is shown.
/// The text can have bytes that are not UTF-8.
fn first_key(output: impl BufRead) -> FirstKey {
    let mut key = FirstKey::default();
    for line in output.split(b'\n').map_while(Result::ok) {
        let line = String::from_utf8_lossy(&line).into_owned();
        let parts: Vec<&str> = line.split(':').collect();
        match parts[0] {
            "pub" if !key.id.is_empty() => break,
            "pub" if parts.len() > 6 => {
                key.id = parts[4].to_string();
                key.expiry = parts[6].parse::<i64>().ok().and_then(chrono_like_iso);
            }
            "fpr" if parts.len() > 9 && key.fingerprint.is_empty() => key.fingerprint = parts[9].to_string(),
            "uid" if parts.len() > 9 => {
                // gpg writes the ":" of the text like this.
                key.uid = parts[9].replace("\\x3a", ":");
                break;
            }
            _ => {}
        }
    }
    key
}

fn read_key(path: &Path) -> FirstKey {
    let child = Command::new("gpg").args(["--show-keys", "--with-colons"]).arg(path).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn();
    let Ok(mut child) = child else { return FirstKey::default() };
    let (sender, receiver) = std::sync::mpsc::channel();
    if let Some(stdout) = child.stdout.take() {
        std::thread::spawn(move || {
            let _ = sender.send(first_key(std::io::BufReader::new(stdout)));
        });
    }
    let key = receiver.recv_timeout(LIMIT).unwrap_or_default();
    // It may still be writing the keys nobody reads.
    let _ = child.kill();
    let _ = child.wait();
    key
}

#[derive(Serialize, Clone)]
pub struct GpgKey {
    pub name: String,
    pub path: String,
    pub format: String,
    pub description: String,
    // True when no configured source references this key (by its full path
    // or its bare filename, the same two forms a Signed-By= line can use) —
    // the kind of leftover a removed repo's key becomes when only the
    // repo's .sources/.list file gets deleted. Computed from the same
    // reference check delete_gpg_key already uses to refuse deleting a
    // key that's still in use.
    pub unused: bool,
    pub fingerprint: String,
    pub expiry: Option<String>,
}

// The files that belong to an installed .deb (the individual files that
// debian-archive-keyring ships next to the merged one, or the -keyring
// package of a third party). They are never "unused" only because nothing
// points at them, unlike a key imported by hand for a repo that is gone.
// dpkg reads its whole database each time, so it is asked once for all.
fn dpkg_owned(paths: &[PathBuf]) -> HashSet<String> {
    if paths.is_empty() {
        return HashSet::new();
    }
    // It ends with an error when any of them has no owner; the rest is good.
    let output = Command::new("dpkg").arg("-S").args(paths).env("LC_ALL", "C").stderr(Stdio::null()).output();
    output.map(|out| owned_paths(&String::from_utf8_lossy(&out.stdout))).unwrap_or_default()
}

/// The paths of "package: /path" and "package, other: /path" lines.
fn owned_paths(output: &str) -> HashSet<String> {
    output.lines().filter_map(|line| line.split_once(": /")).map(|(_, path)| format!("/{path}")).collect()
}

/// Every file of apt's sources, with its text.
fn sources() -> Vec<(String, String)> {
    let mut paths = vec![PathBuf::from("/etc/apt/sources.list")];
    paths.extend(std::fs::read_dir("/etc/apt/sources.list.d").into_iter().flatten().flatten().map(|entry| entry.path()));
    paths.into_iter().filter_map(|path| Some((path.to_string_lossy().into_owned(), std::fs::read_to_string(&path).ok()?))).collect()
}

// Every configured source file that mentions this key, by its full path or
// its bare filename (both are valid in a Signed-By= line or a legacy
// `signed-by=` option). Shared by delete_gpg_key (which refuses to delete a
// referenced key without force=true) and the unused-key scan below.
fn references_to(key_path: &Path, sources: &[(String, String)]) -> Vec<String> {
    let basename = key_path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    sources.iter().filter(|(_, text)| text.contains(&basename)).map(|(path, _)| path.clone()).collect()
}

fn is_ascii_armored(path: &Path) -> bool {
    let Ok(bytes) = std::fs::read(path) else { return false };
    let header = String::from_utf8_lossy(&bytes[..bytes.len().min(100)]);
    header.contains("-----BEGIN PGP")
}

fn key_info(path: &Path, sources: &[(String, String)], owned: &HashSet<String>) -> GpgKey {
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let key = read_key(path);
    let description = match (key.uid.is_empty(), key.id.is_empty()) {
        (false, _) => key.uid,
        (true, false) => format!("ID: {}", key.id),
        _ => "GPG Key".to_string(),
    };
    let path = path.to_string_lossy().to_string();
    GpgKey {
        format: if name.ends_with(".asc") { "ASCII" } else { "GPG Binary" }.to_string(),
        description,
        unused: !owned.contains(&path) && references_to(Path::new(&path), sources).is_empty(),
        name,
        path,
        fingerprint: key.fingerprint,
        expiry: key.expiry,
    }
}

fn get_all_keys_blocking() -> Vec<GpgKey> {
    let mut paths = Vec::new();
    for dir in [KEYRINGS_DIR, ETC_KEYRINGS_DIR] {
        let Ok(entries) = std::fs::read_dir(dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = path.to_string_lossy().to_lowercase();
            if name.ends_with(".gpg") || name.ends_with(".asc") || name.ends_with(".pgp") {
                paths.push(path);
            }
        }
    }

    let (sources, owned) = (sources(), dpkg_owned(&paths));
    // A few at a time: one gpg for each file at once made the whole system
    // wait, and one after another takes as long as all of them together.
    let workers = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2).clamp(2, 6);
    let next = AtomicUsize::new(0);
    let mut keys: Vec<(usize, GpgKey)> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                scope.spawn(|| {
                    let mut found = Vec::new();
                    loop {
                        let at = next.fetch_add(1, Ordering::Relaxed);
                        let Some(path) = paths.get(at) else { return found };
                        found.push((at, key_info(path, &sources, &owned)));
                    }
                })
            })
            .collect();
        handles.into_iter().flat_map(|handle| handle.join().unwrap_or_default()).collect()
    });
    keys.sort_by_key(|(at, _)| *at);
    keys.into_iter().map(|(_, key)| key).collect()
}

#[tauri::command]
pub async fn list_gpg_keys() -> Vec<GpgKey> {
    tauri::async_runtime::spawn_blocking(get_all_keys_blocking).await.unwrap_or_default()
}

// No chrono dependency for one timestamp field — a minimal UTC epoch ->
// ISO-8601 conversion is enough and keeps this command's deps small.
fn chrono_like_iso(epoch_secs: i64) -> Option<String> {
    if epoch_secs <= 0 {
        return None;
    }
    let days = epoch_secs / 86400;
    let secs_of_day = epoch_secs % 86400;
    let (h, m, s) = (secs_of_day / 3600, (secs_of_day % 3600) / 60, secs_of_day % 60);

    // Civil-from-days algorithm (Howard Hinnant's public-domain date algorithm).
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m_month = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m_month <= 2 { y + 1 } else { y };

    Some(format!("{y:04}-{m_month:02}-{d:02}T{h:02}:{m:02}:{s:02}Z"))
}

#[tauri::command]
#[allow(non_snake_case)]
pub async fn import_gpg_key(sourcePath: String, keyName: Option<String>) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let source = Path::new(&sourcePath);
        if !source.exists() {
            return Err(format!("File {sourcePath} does not exist"));
        }
        let mut name = keyName.unwrap_or_else(|| source.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default());
        if !(name.ends_with(".gpg") || name.ends_with(".asc") || name.ends_with(".pgp")) {
            name.push_str(".gpg");
        }

        // /etc/apt/keyrings is the preferred destination, created here as
        // part of the SAME elevated script if it doesn't exist yet — one
        // pkexec prompt, not a separate one at every app launch (that
        // earlier version could hang indefinitely on a desktop with no
        // polkit authentication agent running, e.g. bare XFCE).
        let dst = format!("{ETC_KEYRINGS_DIR}/{name}");

        let (from, to) = (quote(&sourcePath), quote(&dst));
        let script = if is_ascii_armored(source) {
            format!("mkdir -p {ETC_KEYRINGS_DIR} && gpg --dearmor < {from} > {to} && chmod 644 {to}")
        } else {
            format!("mkdir -p {ETC_KEYRINGS_DIR} && cp -- {from} {to} && chmod 644 {to}")
        };

        crate::privilege::run_elevated(&script)?;
        Ok(dst)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
#[allow(non_snake_case)]
pub async fn export_gpg_key(srcPath: String, dstPath: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let src = Path::new(&srcPath);
        if !src.exists() {
            return Err(format!("Source {srcPath} does not exist"));
        }
        if let Some(parent) = Path::new(&dstPath).parent() {
            if !parent.as_os_str().is_empty() && !parent.exists() {
                std::fs::create_dir_all(parent).map_err(|_| format!("Permission denied creating destination directory {}", parent.display()))?;
            }
        }

        if is_ascii_armored(src) && dstPath.ends_with(".gpg") {
            let output = Command::new("gpg").args(["--dearmor", "-o", &dstPath]).arg(&srcPath).output().map_err(|e| e.to_string())?;
            if output.status.success() {
                Ok(dstPath)
            } else {
                Err(String::from_utf8_lossy(&output.stderr).to_string())
            }
        } else {
            std::fs::copy(&srcPath, &dstPath).map_err(|e| e.to_string())?;
            Ok(dstPath)
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
#[allow(non_snake_case)]
pub async fn delete_gpg_key(keyPath: String, force: bool) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let path = Path::new(&keyPath);
        if !path.exists() {
            return Err(format!("Key {keyPath} does not exist"));
        }

        let referenced_in = references_to(path, &sources());

        if !referenced_in.is_empty() && !force {
            return Err(format!("Key referenced in: {}", referenced_in.join(", ")));
        }

        match std::fs::remove_file(path) {
            Ok(()) => Ok(format!("Deleted {keyPath}")),
            Err(_) => {
                crate::privilege::run_elevated(&format!("rm -f -- {}", quote(&keyPath)))?;
                Ok(format!("Deleted {keyPath} (via pkexec)"))
            }
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn pick_gpg_key_file(app: tauri::AppHandle) -> Option<String> {
    tauri::async_runtime::spawn_blocking(move || {
        app.dialog()
            .file()
            .set_title("Select a GPG key")
            .add_filter("GPG key files", &["gpg", "asc", "pgp"])
            .blocking_pick_file()
            .and_then(|fp| fp.into_path().ok())
            .map(|p| p.to_string_lossy().to_string())
    })
    .await
    .unwrap_or(None)
}

#[tauri::command]
#[allow(non_snake_case)]
pub async fn pick_gpg_export_path(app: tauri::AppHandle, suggestedName: String) -> Option<String> {
    tauri::async_runtime::spawn_blocking(move || {
        app.dialog()
            .file()
            .set_title("Export GPG key")
            .set_file_name(&suggestedName)
            .blocking_save_file()
            .and_then(|fp| fp.into_path().ok())
            .map(|p| p.to_string_lossy().to_string())
    })
    .await
    .unwrap_or(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_key_of_a_file_is_the_one_shown() {
        let text = b"pub:-:4096:1:ABCD:1700000000:1900000000::-:::scESC::::::23::0:\nfpr:::::::::FINGER1:\nuid:-::::1700000000::HASH::Jos\xe9 \\x3a <a@b.c>::::::::::0:\nsub:-:4096:1:EF:::::::e::::::23:\nfpr:::::::::FINGER2:\npub:-:1:1:OTHER:1:::\n";
        let key = first_key(&text[..]);
        assert_eq!((key.id.as_str(), key.fingerprint.as_str()), ("ABCD", "FINGER1"));
        assert_eq!(key.uid, "Jos\u{fffd} : <a@b.c>");
        assert_eq!(key.expiry.as_deref(), Some("2030-03-17T17:46:40Z"));
        assert_eq!(first_key(&b""[..]), FirstKey::default());
    }

    #[test]
    fn the_owners_are_read_from_one_answer() {
        let owned = owned_paths("debian-archive-keyring: /usr/share/keyrings/a.gpg\na, b:amd64: /usr/share/keyrings/c.gpg\n");
        assert_eq!(owned, HashSet::from(["/usr/share/keyrings/a.gpg".to_string(), "/usr/share/keyrings/c.gpg".to_string()]));
    }

    #[test]
    #[ignore = "reads the keys of this machine"]
    fn the_keys_of_this_machine() {
        let start = std::time::Instant::now();
        let keys = get_all_keys_blocking();
        println!("{} keys in {:?}", keys.len(), start.elapsed());
        for key in &keys {
            println!("{} | {} | {} | {:?} | unused {}", key.name, key.description, key.fingerprint.len(), key.expiry, key.unused);
        }
    }
}

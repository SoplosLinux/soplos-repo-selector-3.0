// The repositories of APT: reads every file, saves the ones that changed and
// generates the ones of Debian. How a file is read and edited is in
// sources_file.rs; here is only what touches the disk.

use serde::Deserialize;
use std::collections::HashMap;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::privilege::quote;
use crate::sources_file::{self, Repo, FORMAT_DEB822_HEADER, GENERATED_BY_HEADER};

const SOURCES_LIST: &str = "/etc/apt/sources.list";
const SOURCES_PARTS: &str = "/etc/apt/sources.list.d";
const GPG_DIRS: [&str; 3] = ["/usr/share/keyrings", "/etc/apt/keyrings", "/etc/apt/trusted.gpg.d"];

/// Start of the errors the window explains in its own words (lib/errors.ts).
const CHECK_FAILED: &str = "check-failed:";
const FILE_CHANGED: &str = "file-changed:";

fn determine_file_for_repo(repo: &Repo) -> String {
    if repo.uri.contains("soplos") {
        return format!("{SOURCES_PARTS}/soplos.list");
    }
    let domain = repo.uri.split("://").last().unwrap_or("").split('/').next().filter(|d| !d.is_empty()).unwrap_or("custom");
    // apt ignores the files with any other character in their name.
    let name: String = format!("{domain}-{}", repo.distribution.trim().trim_matches('/'))
        .chars()
        .map(|c| match c {
            '/' => '-',
            c if c.is_ascii_alphanumeric() || c == '-' => c,
            _ => '_',
        })
        .collect();
    format!("{SOURCES_PARTS}/{name}.list")
}

/// Only the files of apt's sources are ever written or removed.
fn is_sources_file(path: &str) -> bool {
    path == SOURCES_LIST
        || path.strip_prefix(SOURCES_PARTS).and_then(|rest| rest.strip_prefix('/')).is_some_and(|name| {
            !name.contains('/') && !name.starts_with('.') && (name.ends_with(".list") || name.ends_with(".sources"))
        })
}

/// Resolves a GPG key path, same order as 2.x's RepoManager._find_gpg_key:
/// exact path, basename in the standard dirs, full-hostname substring match
/// (must run before the keyword fallback — a generic keyword like "debian"
/// would otherwise match an unrelated official Debian keyring before the
/// real per-repo key), then a loose keyword-from-URI fallback.
fn find_gpg_key(signed_by: &str, uri: &str) -> String {
    if !signed_by.is_empty() && Path::new(signed_by).exists() {
        return signed_by.to_string();
    }
    if !signed_by.is_empty() {
        let basename = Path::new(signed_by).file_name().and_then(|n| n.to_str()).unwrap_or("");
        for dir in GPG_DIRS {
            let candidate = Path::new(dir).join(basename);
            if candidate.exists() {
                return candidate.to_string_lossy().to_string();
            }
        }
    }

    if uri.is_empty() {
        return signed_by.to_string();
    }
    let after_scheme = uri.split("://").last().unwrap_or(uri);
    let hostname = after_scheme.split('/').next().unwrap_or("").to_lowercase();

    if !hostname.is_empty() {
        for dir in GPG_DIRS {
            let Ok(mut entries) = std::fs::read_dir(dir).map(|e| e.flatten().collect::<Vec<_>>()) else { continue };
            entries.sort_by_key(|e| e.file_name());
            for entry in entries {
                let name = entry.file_name().to_string_lossy().to_lowercase();
                if (name.ends_with(".gpg") || name.ends_with(".asc")) && name.contains(&hostname) {
                    return entry.path().to_string_lossy().to_string();
                }
            }
        }
    }

    const GENERIC: [&str; 15] = [
        "www", "dl", "download", "apt", "deb", "debian", "linux", "stable", "main", "archive", "repo", "release", "com", "org", "net",
    ];
    let keywords: Vec<String> = after_scheme
        .replace('/', ".")
        .split('.')
        .filter(|p| !p.is_empty() && p.len() > 2 && !GENERIC.contains(&p.to_lowercase().as_str()))
        .map(|p| p.to_lowercase())
        .collect();

    if !keywords.is_empty() {
        for dir in GPG_DIRS {
            let Ok(mut entries) = std::fs::read_dir(dir).map(|e| e.flatten().collect::<Vec<_>>()) else { continue };
            entries.sort_by_key(|e| e.file_name());
            for entry in entries {
                let name = entry.file_name().to_string_lossy().to_lowercase();
                if (name.ends_with(".gpg") || name.ends_with(".asc")) && keywords.iter().any(|kw| name.contains(kw)) {
                    return entry.path().to_string_lossy().to_string();
                }
            }
        }
    }

    signed_by.to_string()
}

/// What will be done to the sources: files with their new text, or None for
/// the ones that go. Kept in order, so a script always does the same.
type Changes = std::collections::BTreeMap<String, Option<String>>;

/// A folder only this user can look into, removed when it is no longer needed.
struct PrivateDir(PathBuf);

impl PrivateDir {
    fn new() -> Result<PrivateDir, String> {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let path = std::env::temp_dir().join(format!("soplos-repo-selector-{}-{nanos}", std::process::id()));
        std::fs::DirBuilder::new().mode(0o700).create(&path).map_err(|e| e.to_string())?;
        Ok(PrivateDir(path))
    }
}

impl Drop for PrivateDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Has apt read these files, in a folder of their own; the error is what apt says.
fn apt_reads(files: &[(String, String)]) -> Result<(), String> {
    let dir = PrivateDir::new()?;
    let (list, parts, lists) = (dir.0.join("sources.list"), dir.0.join("parts"), dir.0.join("lists"));
    std::fs::create_dir_all(&parts).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(lists.join("partial")).map_err(|e| e.to_string())?;
    std::fs::write(&list, "").map_err(|e| e.to_string())?;
    for (path, text) in files {
        let to = if path == SOURCES_LIST { list.clone() } else { parts.join(Path::new(path).file_name().unwrap_or_default()) };
        std::fs::write(to, text).map_err(|e| e.to_string())?;
    }
    let output = Command::new("apt-get")
        .arg("indextargets")
        .arg("-o")
        .arg(format!("Dir::Etc::sourcelist={}", list.display()))
        .arg("-o")
        .arg(format!("Dir::Etc::sourceparts={}", parts.display()))
        .arg("-o")
        .arg(format!("Dir::State::lists={}", lists.display()))
        .output()
        .map_err(|e| e.to_string())?;
    if output.status.success() {
        return Ok(());
    }
    // The folder of the check means nothing to whoever reads the message.
    Err(String::from_utf8_lossy(&output.stderr).replace(&format!("{}/", parts.display()), "").replace(&format!("{}/", dir.0.display()), "").trim().to_string())
}

/// Whether apt takes the sources as they would be left. When they were
/// already wrong for another reason, only what changes has to be right:
/// otherwise a broken file could never be repaired from here.
fn check(current: &[(String, String)], changes: &Changes) -> Result<(), String> {
    let mut after: Vec<(String, String)> = current.iter().filter(|(path, _)| !changes.contains_key(path)).cloned().collect();
    let written: Vec<(String, String)> = changes.iter().filter_map(|(path, text)| Some((path.clone(), text.clone()?))).collect();
    after.extend(written.iter().cloned());
    let Err(error) = apt_reads(&after) else { return Ok(()) };
    if apt_reads(current).is_err() && apt_reads(&written).is_ok() {
        return Ok(());
    }
    Err(format!("{CHECK_FAILED}{error}"))
}

/// Writes the changes as root, all with one password, and then runs `more`.
fn apply(changes: &Changes, before: &[String], more: &[&str]) -> Result<(), String> {
    if changes.is_empty() {
        return Ok(());
    }
    if let Some(path) = changes.keys().find(|path| !is_sources_file(path)) {
        return Err(format!("Not a file of APT sources: {path}"));
    }
    check(&read_files(), changes)?;

    let dir = PrivateDir::new()?;
    let mut script = String::from("set -e\n");
    for line in before {
        script.push_str(line);
        script.push('\n');
    }
    for (n, (path, text)) in changes.iter().enumerate() {
        let to = quote(path);
        let Some(text) = text else {
            script.push_str(&format!("rm -f -- {to}\n"));
            continue;
        };
        let from = dir.0.join(n.to_string());
        std::fs::write(&from, text).map_err(|e| e.to_string())?;
        let mode = std::fs::metadata(path).map(|m| m.permissions().mode() & 0o777).unwrap_or(0o644);
        // Copied with root as its owner (moving it left the owner of the
        // window), and put in place in one step.
        let copy = quote(&format!("{path}.soplos-new"));
        script.push_str(&format!("install -D -o root -g root -m {mode:o} -- {} {copy}\nmv -f -- {copy} {to}\n", quote(&from.to_string_lossy())));
    }
    for line in more {
        script.push_str(line);
        script.push('\n');
    }
    crate::privilege::run_elevated(&script)
}

/// Every file of apt's sources with its text, as apt orders them.
fn read_files() -> Vec<(String, String)> {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(SOURCES_PARTS)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| is_sources_file(&path.to_string_lossy()))
        .collect();
    paths.sort();
    paths.insert(0, PathBuf::from(SOURCES_LIST));
    paths.into_iter().filter_map(|path| Some((path.to_string_lossy().into_owned(), std::fs::read_to_string(&path).ok()?))).collect()
}

fn get_all_repos_blocking() -> Vec<Repo> {
    read_files().iter().flat_map(|(path, text)| sources_file::read(path, text)).collect()
}

#[tauri::command]
pub async fn list_repos() -> Vec<Repo> {
    tauri::async_runtime::spawn_blocking(get_all_repos_blocking).await.unwrap_or_default()
}

/// The changes that leave the files in `current` with these repositories.
/// `repos` is the whole list of the window: a file that says the same is not
/// among the changes, unless it has a line that apt refuses and is repaired.
fn plan_save(current: &[(String, String)], repos: Vec<Repo>, delete: Vec<String>) -> Result<Changes, String> {
    let mut by_file: HashMap<String, Vec<Repo>> = HashMap::new();
    for mut repo in repos {
        if repo.file.is_empty() {
            repo.file = determine_file_for_repo(&repo);
        }
        by_file.entry(repo.file.clone()).or_default().push(repo);
    }
    let mut changes = Changes::new();
    for (path, wanted) in by_file {
        let text = current.iter().find(|(other, _)| *other == path).map(|(_, text)| text.as_str()).unwrap_or("");
        let stamp = sources_file::stamp(text);
        // Its places are those of another text: something else changed it.
        if wanted.iter().any(|repo| repo.stamp.as_ref().is_some_and(|known| *known != stamp)) {
            return Err(format!("{FILE_CHANGED}{path}"));
        }
        // A file that was to be deleted and gets a new repository starts again.
        let text = if delete.contains(&path) { "" } else { text };
        let edited = sources_file::edit(&path, text, &wanted);
        if edited != text {
            changes.insert(path, Some(edited));
        }
    }
    for path in delete {
        changes.entry(path).or_insert(None);
    }
    Ok(changes)
}

#[tauri::command]
#[allow(non_snake_case)]
pub async fn save_repos(repos: Vec<Repo>, filesToDelete: Vec<String>) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || apply(&plan_save(&read_files(), repos, filesToDelete)?, &[], &[])).await.map_err(|e| e.to_string())?
}

#[derive(Deserialize)]
pub struct GenerateSourcesInput {
    pub distros: Vec<String>,
    pub components: Vec<String>,
    pub backports: bool,
    #[serde(rename = "debSrc")]
    pub deb_src: bool,
    pub mirror: String,
}

const DEBIAN_KEYRING: &str = "/usr/share/keyrings/debian-archive-keyring.gpg";
const SECURITY_URI: &str = "https://security.debian.org/debian-security/";

fn deb822_file(types: &str, uris: &str, suites: &str, components: &str, signed_by: &str) -> String {
    let mut lines = vec![GENERATED_BY_HEADER.to_string(), FORMAT_DEB822_HEADER.to_string(), String::new()];
    lines.push(format!("Types: {types}"));
    lines.push(format!("URIs: {uris}"));
    lines.push(format!("Suites: {suites}"));
    if !components.is_empty() {
        lines.push(format!("Components: {components}"));
    }
    lines.push(format!("Signed-By: {signed_by}"));
    lines.push(String::new());
    lines.join("\n")
}

/// Generates one independent `.sources` file per suite (updates/security/
/// proposed-updates/backports each get their own file too), matching 2.x's
/// Sources Generator exactly: Types/URIs/Suites/Components/Signed-By per
/// file, pointing non-rolling suites at security.debian.org for the
/// security line, and sid/unstable/experimental never get -updates or
/// -security companions since those suites don't have them.
#[tauri::command]
pub async fn generate_sources(input: GenerateSourcesInput) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let types = if input.deb_src { "deb deb-src" } else { "deb" };
        let components = input.components.join(" ");
        let mut new_files: HashMap<String, String> = HashMap::new();

        const ROLLING: [&str; 3] = ["sid", "unstable", "experimental"];

        for distro in &input.distros {
            let base_name = format!("{SOURCES_PARTS}/debian-{distro}.sources");
            new_files.insert(base_name, deb822_file(types, &input.mirror, distro, &components, DEBIAN_KEYRING));

            if !ROLLING.contains(&distro.as_str()) {
                let updates_name = format!("{SOURCES_PARTS}/debian-{distro}-updates.sources");
                new_files.insert(updates_name, deb822_file(types, &input.mirror, &format!("{distro}-updates"), &components, DEBIAN_KEYRING));

                let security_name = format!("{SOURCES_PARTS}/debian-{distro}-security.sources");
                new_files.insert(security_name, deb822_file(types, SECURITY_URI, &format!("{distro}-security"), &components, DEBIAN_KEYRING));
            }

            if distro == "testing" {
                let proposed_name = format!("{SOURCES_PARTS}/debian-{distro}-proposed-updates.sources");
                new_files.insert(proposed_name, deb822_file(types, &input.mirror, &format!("{distro}-proposed-updates"), &components, DEBIAN_KEYRING));
            }

            // sid and experimental have none, and apt fails when they are asked for.
            if input.backports && !ROLLING.contains(&distro.as_str()) {
                let backports_name = format!("{SOURCES_PARTS}/debian-{distro}-backports.sources");
                new_files.insert(backports_name, deb822_file(types, &input.mirror, &format!("{distro}-backports"), &components, DEBIAN_KEYRING));
            }
        }

        // Clean up any previously generated debian-*.sources that the new
        // selection no longer covers.
        let mut to_delete = Vec::new();
        if let Ok(entries) = std::fs::read_dir(SOURCES_PARTS) {
            for entry in entries.flatten() {
                let path = entry.path();
                let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                if name.starts_with("debian-") && name.ends_with(".sources") {
                    let path_str = path.to_string_lossy().to_string();
                    if !new_files.contains_key(&path_str) {
                        to_delete.push(path_str);
                    }
                }
            }
        }

        let mut changes: Changes = new_files.into_iter().map(|(path, content)| (path, Some(content))).collect();
        changes.extend(to_delete.into_iter().map(|path| (path, None)));
        apply(&changes, &[], &["apt-get clean", "apt-get autoclean", "apt-get update"])
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The .sources file that takes the place of a .list one.
fn modern_path(path: &str) -> Option<String> {
    if path == SOURCES_LIST {
        return Some(format!("{SOURCES_PARTS}/debian.sources"));
    }
    is_sources_file(path).then(|| path.strip_suffix(".list").map(|name| format!("{name}.sources"))).flatten()
}

/// Rewrites a whole .list file in DEB822, with every repository it has.
#[tauri::command]
pub async fn modernize_file(file: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let new_file = modern_path(&file).ok_or("Not a legacy .list repository")?;
        if Path::new(&new_file).exists() {
            return Err(format!("{new_file} already exists"));
        }
        let text = std::fs::read_to_string(&file).map_err(|e| e.to_string())?;
        let changes = Changes::from([(new_file, Some(sources_file::modernized(&text, find_gpg_key)?)), (file.clone(), None)]);
        apply(&changes, &[format!("cp -- {} {}", quote(&file), quote(&format!("{file}.bak")))], &[])
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str, text: &str) -> (String, String) {
        (format!("{SOURCES_PARTS}/{name}"), text.to_string())
    }

    #[test]
    fn only_the_files_that_change_are_written() {
        let current = [file("a.list", "deb [arch=amd64] http://a s main\n"), file("b.list", "deb http://b s main\n")];
        let mut repos = sources_file::read(&current[0].0, &current[0].1);
        assert!(plan_save(&current, repos.clone(), vec![]).unwrap().is_empty());
        repos[0].disabled = true;
        let changes = plan_save(&current, repos, vec![]).unwrap();
        assert_eq!(changes, Changes::from([(current[0].0.clone(), Some("# deb [arch=amd64] http://a s main\n".into()))]));
    }

    #[test]
    fn a_new_repository_joins_its_file_and_a_damaged_line_is_repaired() {
        let current = [
            file("soplos.list", "deb http://soplos.example/a s main\n"),
            file("v.list", "deb arch=amd64 signed-by=/k.gpg https://v.example/code stable main\n"),
        ];
        let mut repos: Vec<Repo> = current.iter().flat_map(|(path, text)| sources_file::read(path, text)).collect();
        repos.push(Repo { repo_type: "deb".into(), uri: "http://soplos.example/b".into(), distribution: "s".into(), components: "main".into(), ..Default::default() });
        let changes = plan_save(&current, repos, vec![]).unwrap();
        assert_eq!(changes[&current[0].0].as_deref(), Some("deb http://soplos.example/a s main\ndeb http://soplos.example/b s main\n"));
        assert_eq!(changes[&current[1].0].as_deref(), Some("deb [arch=amd64 signed-by=/k.gpg] https://v.example/code stable main\n"));
    }

    #[test]
    fn a_file_changed_by_something_else_is_not_overwritten() {
        let old = file("a.list", "deb http://a s main\n");
        let repos = sources_file::read(&old.0, &old.1);
        let now = [file("a.list", "deb http://other s main\ndeb http://a s main\n")];
        assert!(plan_save(&now, repos, vec![]).unwrap_err().starts_with(FILE_CHANGED));
    }

    #[test]
    fn deleting_and_adding_in_the_same_file_starts_again() {
        let current = [file("n-s.list", "deb http://n s old\n")];
        let new = Repo { repo_type: "deb".into(), uri: "http://n/x".into(), distribution: "s".into(), components: "new".into(), ..Default::default() };
        let changes = plan_save(&current, vec![new], vec![current[0].0.clone()]).unwrap();
        assert!(changes[&current[0].0].as_ref().unwrap().ends_with("\n\ndeb http://n/x s new\n"));
        assert_eq!(plan_save(&current, vec![], vec![current[0].0.clone()]).unwrap()[&current[0].0], None);
    }

    #[test]
    fn nothing_outside_the_sources_is_written() {
        for path in ["/etc/passwd", "/etc/apt/sources.list.d/../x.list", "/etc/apt/sources.list.d/a/b.list", "/etc/apt/sources.list.d/a.conf", "/etc/apt/sources.list.dx/a.list"] {
            assert!(!is_sources_file(path), "{path}");
            assert!(apply(&Changes::from([(path.to_string(), None)]), &[], &[]).is_err());
        }
        assert_eq!(modern_path(SOURCES_LIST).unwrap(), "/etc/apt/sources.list.d/debian.sources");
        assert_eq!(modern_path("/etc/apt/sources.list.d/a.list").unwrap(), "/etc/apt/sources.list.d/a.sources");
        assert_eq!(modern_path("/etc/apt/sources.list.d/a.sources"), None);
        let odd = Repo { uri: "http://x';reboot:80/a".into(), distribution: "./".into(), ..Default::default() };
        assert_eq!(determine_file_for_repo(&odd), "/etc/apt/sources.list.d/x__reboot_80-_.list");
    }

    #[test]
    fn apt_refuses_what_it_cannot_read_and_a_broken_file_can_be_repaired() {
        let good = file("good.list", "deb http://g.example/debian stable main\n");
        let broken = file("v.list", "deb arch=amd64 signed-by=/k.gpg https://v.example/code stable main\n");
        let change = |(path, text): &(String, String)| Changes::from([(path.clone(), Some(text.clone()))]);
        check(&[good.clone()], &change(&file("n.list", "deb [arch=amd64] http://n.example/debian stable main\n"))).unwrap();
        let error = check(&[good.clone()], &change(&broken)).unwrap_err();
        assert!(error.starts_with(CHECK_FAILED) && error.contains("v.list") && !error.contains("/tmp"), "{error}");
        // The system is already broken: another change is possible, a wrong one is not.
        check(&[good.clone(), broken.clone()], &change(&file("n.list", "deb http://n.example/debian stable main\n"))).unwrap();
        assert!(check(&[broken.clone()], &change(&file("w.list", "deb x\n"))).is_err());
        let healed = sources_file::edit(&broken.0, &broken.1, &sources_file::read(&broken.0, &broken.1));
        check(&[good, broken.clone()], &Changes::from([(broken.0.clone(), Some(healed))])).unwrap();
    }

    // Copies of the files of this machine: disables, enables, removes and
    // modernizes each one, and has apt read the result. Writes nothing in /etc.
    #[test]
    #[ignore = "reads the sources of this machine"]
    fn the_sources_of_this_machine_survive_every_change() {
        let current = read_files();
        assert!(!current.is_empty());
        for (path, text) in &current {
            let repos = sources_file::read(path, text);
            println!("{path}: {} repositories", repos.len());
            assert!(plan_save(&current, repos.clone(), vec![]).unwrap().is_empty());
            for n in 0..repos.len() {
                let mut changed = repos.clone();
                changed[n].disabled = !changed[n].disabled;
                check(&current, &plan_save(&current, changed, vec![]).unwrap()).unwrap();
                let mut fewer = repos.clone();
                fewer.remove(n);
                if !fewer.is_empty() {
                    check(&current, &plan_save(&current, fewer, vec![]).unwrap()).unwrap();
                }
            }
            if let Some(new) = modern_path(path) {
                let text = sources_file::modernized(text, find_gpg_key).unwrap();
                println!("{text}");
                check(&current, &Changes::from([(new, Some(text)), (path.clone(), None)])).unwrap();
            }
        }
    }
}

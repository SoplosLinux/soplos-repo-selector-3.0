// Privileged-execution helper, gated by a real polkit policy
// (resources/polkit/org.soplos.reposelector.policy, installed to
// /usr/share/polkit-1/actions/). Every privileged operation goes through
// run_elevated(): it writes the script to a private temp file, then spawns
// `pkexec <this binary> --run-privileged-script <path>`, which main()
// catches before Tauri starts and routes to run_privileged_script_file
// below. polkit authorizes pkexec to run this specific binary under the
// declared action; nothing else on the system gets that authorization only
// because it also happens to call pkexec. Same pattern as soplos-welcome-3.0.

use std::fs;
use std::io::Write;
use std::process::Command;

/// Reads the script written by run_elevated, deletes the temp file (it may
/// contain repo URIs or paths — no reason to leave it lying around after
/// use) and runs it via `sh -c`. Returns the process exit code.
pub fn run_privileged_script_file(path: &str) -> i32 {
    let script = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("soplos-repo-selector: could not read privileged script at {path}: {e}");
            return 1;
        }
    };
    let _ = fs::remove_file(path);

    match Command::new("sh").arg("-c").arg(&script).status() {
        Ok(status) => status.code().unwrap_or(1),
        Err(e) => {
            eprintln!("soplos-repo-selector: failed to run privileged script: {e}");
            1
        }
    }
}

fn self_exe_path() -> String {
    std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| "soplos-repo-selector".to_string())
}

/// A text as one word for the shell, whatever it has inside.
pub fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

fn write_script(script: &str) -> std::io::Result<std::path::PathBuf> {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
    let path = std::env::temp_dir().join(format!("soplos-repo-selector-privileged-{}-{nanos}.sh", std::process::id()));
    // Always a new file, that only this user can read from the start.
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path)?;
    file.write_all(script.as_bytes())?;
    Ok(path)
}

/// Runs `script` as root via the polkit-gated self-exec, blocking until it
/// finishes. Used for every pkexec operation in this app (saving repo
/// files, modernizing, GPG key import/delete, creating /etc/apt/keyrings).
pub fn run_elevated(script: &str) -> Result<(), String> {
    let path = write_script(script).map_err(|e| e.to_string())?;
    let result = Command::new("pkexec").arg(self_exe_path()).arg("--run-privileged-script").arg(&path).output();
    // run_privileged_script_file on the other side deletes the temp file
    // after reading it; this cleans it up on our side too in case pkexec
    // itself failed (auth cancelled) before ever invoking that path.
    let _ = fs::remove_file(&path);

    match result {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => Err(String::from_utf8_lossy(&out.stderr).to_string()),
        Err(e) => Err(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::quote;

    #[test]
    fn a_name_with_quotes_is_only_a_name_for_the_shell() {
        for name in ["plain.gpg", "l'horta.gpg", "a'; touch /tmp/x; '", "$(reboot) `x` \"y\""] {
            let out = std::process::Command::new("sh").arg("-c").arg(format!("printf %s {}", quote(name))).output().unwrap();
            assert_eq!(String::from_utf8_lossy(&out.stdout), name);
        }
    }
}

// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // Privileged-helper mode: this same binary, re-invoked by pkexec under
    // the polkit action declared in org.soplos.reposelector.policy, instead
    // of a separate helper executable. Must be checked before Tauri starts,
    // since this path never opens a window — it just runs the script and
    // exits with its exit code. See privilege::run_elevated.
    let args: Vec<String> = std::env::args().collect();
    if args.len() == 3 && args[1] == "--run-privileged-script" {
        std::process::exit(soplos_repo_selector_lib::run_privileged_script_file(&args[2]));
    }

    // WebKitGTK's DMA-BUF renderer can leave the window blank on virtual GPUs, and
    // turning it off makes WebKitGTK 2.54 draw only the parts that change, so the
    // window shows in pieces. The renderer stays on and uses shared memory instead
    // of the GPU. Must be set before the webview initializes, so it happens here.
    if soplos_repo_selector_lib::is_running_in_vm()
        && std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none()
        && std::env::var_os("WEBKIT_DMABUF_RENDERER_FORCE_SHM").is_none()
    {
        std::env::set_var("WEBKIT_DMABUF_RENDERER_FORCE_SHM", "1");
    }

    soplos_repo_selector_lib::run()
}

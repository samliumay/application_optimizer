// Prevents an additional console window on Windows in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // `<this binary> agy-guard browser|none` is Antigravity's PreToolUse hook (docs/engines.md). It is
    // answered before anything else: no logging, no single-instance check, no GTK, no window, so the
    // hook is fast and a tool call never brings a running window forward.
    let args: Vec<String> = std::env::args_os()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    if let Some(code) = giga_engine::guard::dispatch_from_args(&args) {
        std::process::exit(code);
    }

    // WebKitGTK's DMA-BUF renderer draws a blank window under X11/XWayland on some GPUs ("Failed to
    // create GBM buffer"). Switch it off there unless the person chose otherwise. This runs before
    // any other thread exists, so changing the environment is sound.
    #[cfg(target_os = "linux")]
    {
        let x11 = std::env::var_os("WAYLAND_DISPLAY").is_none()
            || std::env::var("GDK_BACKEND").is_ok_and(|b| b.starts_with("x11"));
        if x11 && std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none() {
            // SAFETY: single-threaded at this point (start of main).
            unsafe { std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1") };
        }
    }
    application_optimizer_desktop_lib::run();
}

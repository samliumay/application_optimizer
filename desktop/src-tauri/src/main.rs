// Prevents an additional console window on Windows in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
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

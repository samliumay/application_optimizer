//! Debug builds only (`AO_DESKTOP_IPC_PROBE=1`): proves from inside the main window that its page
//! cannot call Tauri. Once the page has loaded, a script tries a command and puts the outcome in
//! the document title, which is printed on stderr as `ipc-probe: …`. Expected: `refused`.

use tauri::{Runtime, WebviewWindowBuilder};

const SCRIPT: &str = r#"
window.addEventListener('load', async () => {
  let result;
  const ipc = window.__TAURI_INTERNALS__;
  if (!ipc || typeof ipc.invoke !== 'function') {
    result = 'no ipc object';
  } else {
    try { await ipc.invoke('launcher_state'); result = 'ALLOWED (launcher_state)'; }
    catch (e) {
      try { await ipc.invoke('plugin:dialog|message', { message: 'x' }); result = 'ALLOWED (dialog)'; }
      catch (e2) { result = 'refused: ' + String(e).slice(0, 120) + ' | ' + String(e2).slice(0, 120); }
    }
  }
  result += ' | tauri global: ' + (typeof window.__TAURI__);
  const before = document.title;
  document.title = 'ipc-probe: ' + result;
  setTimeout(() => { document.title = before; }, 200);
});
"#;

pub fn attach<'a, R: Runtime, M: tauri::Manager<R>>(
    builder: WebviewWindowBuilder<'a, R, M>,
) -> WebviewWindowBuilder<'a, R, M> {
    builder
        .initialization_script(SCRIPT)
        .on_document_title_changed(|_window, title| {
            if title.starts_with("ipc-probe:") {
                eprintln!("{title}");
            }
        })
}

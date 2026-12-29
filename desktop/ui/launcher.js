// The launcher page: shows what the app is doing and sends the button presses to Rust.
// It is the app's own local page (tauri://localhost) and may call only the five launcher_*
// commands (capabilities/launcher.json). The server's page, in the main window, has no such access.
//
// Everything is inside a block: the webview already owns some global names (window.ipc is
// read-only), and a top-level `const` with such a name would stop the whole script.
{
  'use strict';

  const tauri = window.__TAURI_INTERNALS__; // injected by Tauri; there is no global window.__TAURI__
  const $ = (id) => document.getElementById(id);

  // Shows the section for state.phase and fills it in. Text goes in with textContent only.
  const render = (state) => {
    for (const s of document.querySelectorAll('section')) s.hidden = s.id !== state.phase;
    switch (state.phase) {
      case 'starting':
        $('step').textContent = state.step;
        break;
      case 'need_folder':
        $('reason').textContent = state.reason;
        break;
      case 'running':
        $('pid').textContent = String(state.pid);
        $('checkout').textContent = state.checkout;
        $('url').textContent = state.url;
        break;
      case 'error':
        $('error_title').textContent = state.title;
        $('error_detail').textContent = state.detail;
        $('error_log').textContent = state.log;
        $('error_log').hidden = !state.log;
        $('choose_again').hidden = !state.can_choose_folder;
        break;
    }
  };

  const poll = async () => {
    try {
      render(await tauri.invoke('launcher_state'));
    } catch (e) {
      // Should not happen; if it does, say so instead of spinning forever.
      $('step').textContent = 'The app is not answering: ' + String(e);
    }
    setTimeout(poll, 300);
  };

  document.addEventListener('click', (event) => {
    const button = event.target.closest('button[data-cmd]');
    if (button) tauri.invoke(button.dataset.cmd).catch((e) => console.error(button.dataset.cmd, e));
  });

  poll();
}

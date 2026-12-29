# Application Optimizer Desktop

A desktop window for Application Optimizer, built with [Tauri 2](https://tauri.app) (Rust). It does
not replace the Python app; it runs it for you:

1. finds your clone of this repository (the folder with `app.py`);
2. starts `python3 app.py` on a free port on `127.0.0.1`, with a new random secret each launch;
3. waits until the server answers, then shows its page in the window;
4. shows whether Auto-Apply is on in the tray;
5. stops the server, and everything it started, when you quit.

v0.1.0 is for Linux. The window and the menu entry are called "Application Optimizer"; the terminal
command is `unemployment-defeater-giga`, with `appopt` as a short alias.

## Install

```bash
cd desktop
npm ci                       # the Tauri CLI, pinned
npm run build:appimage       # → src-tauri/target/release/bundle/appimage/Application-Optimizer_0.1.0_amd64.AppImage
scripts/install-linux.sh src-tauri/target/release/bundle/appimage/Application-Optimizer_0.1.0_amd64.AppImage
unemployment-defeater-giga   # or: appopt, or "Application Optimizer" in the app menu
```

`install-linux.sh` works like the LearnHarness and Hanami Planner installers. Everything stays in your
home folder:

| What | Where |
|---|---|
| The app (the newest version is started) | `~/Applications/Application-Optimizer-<version>-x86_64.AppImage` |
| The command | `~/.local/bin/unemployment-defeater-giga` |
| A short alias (a symlink to the command) | `~/.local/bin/appopt` |
| The menu entry | `~/.local/share/applications/application-optimizer.desktop` |
| The icon | `~/.local/share/icons/hicolor/128x128/apps/application-optimizer.png` |

- Pass a `SHA256SUMS.txt` as the second argument to check the AppImage before installing it.
- Run it again with a newer AppImage to update.
- `scripts/install-linux.sh --uninstall` removes all of the above. It removes the command, the alias and
  the menu entry only if this script wrote them, and it never touches your clone, `config/` or `data/`.
- On first install the script also tells the app which clone to run: the one the script sits in.

## Which Python code it runs

The Python code is **not** built into the AppImage in v0.1.0. The app runs a clone of this repository,
found in this order:

1. `APPLICATION_OPTIMIZER_HOME`, if set. If it does not point to a clone, the app says so and stops;
   it never falls back to another folder.
2. The folder the app is in, or one above it: a build inside the clone
   (`desktop/src-tauri/target/release/`) or an AppImage saved inside the clone.
3. The folder remembered in `~/.config/io.github.samliumay.applicationoptimizer/settings.json`
   (written by **Choose folder…** and by `install-linux.sh`).
4. Otherwise the app asks: **Choose folder…**, and remembers the answer.

A folder counts as a clone if it has `app.py`, `core/` and `static/index.html`. Your profile, CVs and
job database stay in that clone's `config/` and `data/`, exactly as with `python3 app.py`.

Python: `APPLICATION_OPTIMIZER_PYTHON` if set (a path or a name on `PATH`), else the clone's
`.venv/bin/python3`, else `python3` on `PATH`. It must be 3.12 or newer. Node.js, the browser and the AI
engine are still needed for Auto-Apply; the page shows what is missing, as before.

The server's output goes to `~/.local/share/io.github.samliumay.applicationoptimizer/logs/server.log`.
If it stops while starting, the window shows the end of that log.

## If the server is already running

If you started `python3 app.py` yourself on the same clone, the app does not start a second server on
the same data. It offers **Use the running server** (the window then shows it; quitting the window
leaves it running) or **Quit**. It finds such a server by looking for a Python process running that
clone's `app.py`, and reads its `--port`.

Starting the app a second time only brings the open window forward.

## Closing the window and the tray

- Closing the window **quits** the app and stops the server, unless Auto-Apply is working.
- If Auto-Apply is on, or an application is running, closing asks first:
  **Keep running in the tray** (it keeps applying in your name) or **Stop Auto-Apply and quit**.
- The tray menu has **Open Application Optimizer**, the Auto-Apply status (read from the server every
  5 seconds: "Auto-Apply: on, applying now", "…waiting for the next round", "Auto-Apply: off"), and
  **Quit**, which says "Quit (stops Auto-Apply)" when it would.
- Without a tray (no AppIndicator support), closing with Auto-Apply on offers only "Stop Auto-Apply and
  quit" or "Cancel".
- Quitting stops the server with SIGTERM to its whole process group (the server stops a running
  application first), then SIGKILL after 10 seconds for anything left. If the app itself crashes or is
  killed, Linux sends the server SIGTERM too. Auto-Apply stays switched on in `data/`; it continues the
  next time the server starts, as it does with `python3 app.py`.

## Security

The window shows `http://127.0.0.1:<port>`, the server's own page. That page also shows text from job
sites, so the app treats it as untrusted:

- **No Tauri access for that page.** Tauri only lets a page call what a capability file grants it. The
  only capability (`src-tauri/capabilities/launcher.json`) is for the small local launcher window, and
  even that may only call the five `launcher_*` commands (state, try again, choose folder, use the
  running server, quit), none of which take a path or URL from the page. The main window has no
  capability, no remote-URL capability exists, and `withGlobalTauri` is off. A debug build started with
  `AO_DESKTOP_IPC_PROBE=1` tries a command from inside the page and prints Tauri's refusal.
- **Navigation is locked to that exact origin** (scheme, host and port). Other `http(s)` and `mailto`
  links open in your browser; `file:`, `data:`, `javascript:` and other schemes are blocked. A link that
  opens a new window never gets a second webview: same-origin ones (the CV PDF) are fetched by the app
  and opened in your PDF viewer from `$XDG_RUNTIME_DIR/application-optimizer/` (private, in memory);
  others go to the browser. A same-origin download (Export CSV) is saved to your Downloads folder.
- **No web inspector in release builds.**
- **A per-launch secret.** The server already refuses other computers, other websites (the `Origin`
  check) and DNS rebinding (the `Host` check). It cannot tell apart other programs on this computer,
  including ones run by another user account, since every account shares `127.0.0.1`. So the app starts
  it with a random 256-bit secret in `APPLICATION_OPTIMIZER_TOKEN`, and the server (`desktop_auth.py`)
  then answers only requests that carry it: the app's own checks send the `X-Desktop-Token` header, and
  the window gets an `HttpOnly`, `SameSite=Strict` cookie once from `/desktop/session`. Everything else
  gets 403. The server removes the secret from its environment at start, so the AI engine and the browser
  it drives never see it. Without the variable (`python3 app.py` by hand) nothing changes.
- **The secret only goes to the app's own server.** The port is free when the app picks it, but until
  Python binds it another program could (the port is visible to every account in the server's command
  line). So the app sends nothing to the port until `/proc` shows that the socket listening there belongs
  to the server process it started (`src-tauri/src/listener.rs`), and each port attempt gets a new
  secret. A server "already running" on the folder is offered only if it is your own process and it
  really listens on its port.
- **Outside the AppImage's environment.** Programs the app starts (the server, and through it the AI
  engine and the browser; `xdg-open`) get your own environment, not the AppImage's library paths and
  GTK theme.

**Not covered:** malware running as your own user (it can read the secret from the server's
environment, or your `config/` and `data/` directly), and a server you started by hand (it has no
secret, as before).

## Develop

```bash
cd desktop
npm ci
APPLICATION_OPTIMIZER_HOME=/path/to/clone npm run dev   # debug build with the web inspector
npm test                                                # cargo test: unit tests + config checks
npm run lint                                            # cargo fmt --check, cargo clippy -D warnings
npm run build                                           # .deb, then the AppImage
```

Layout: `src-tauri/src/` holds one small module per job (`checkout`, `python`, `server`, `running`,
`web_guard`, `tray`, `windows`, `launcher`, `startup`; see the top of `lib.rs`). `ui/` is the launcher
page (plain HTML, CSS and JS, no build step). `src-tauri/tests/security_config.rs` fails if someone
gives the main window a capability, adds a plugin permission or a remote URL, loosens the launcher's
CSP, turns on devtools in release or adds an unpinned dependency.

Every crate and npm package is pinned to an exact version. The Rust tests start a fake server
(`src-tauri/tests/fixtures/fake_server.py`) to test port picking, the readiness check, the secret header
and stopping the whole process group.

### Building the AppImage

- `npm run build:appimage` builds it as `Application-Optimizer` (via `tauri.appimage.conf.json`):
  `linuxdeploy` fails with "Failed to run ldd" when the product name has a space. Plain
  `npm run tauri build` makes the `.deb` but stops at the AppImage for that reason.
- The AppImage step downloads `linuxdeploy` on first use.
- If `linuxdeploy` fails while stripping (new system libraries on Arch), build with `NO_STRIP=true`.
- `ERROR: Failed to deploy library: /usr/lib/vmware/lib/libgdk_pixbuf-2.0.so.0/…`: the GTK plugin
  searches all of `/usr/lib` and finds VMware's private copy. Rerun `linuxdeploy` by hand on the AppDir
  Tauri left behind, with a copy of the GTK plugin whose library `find` skips that folder:

  ```bash
  B=src-tauri/target/release/bundle/appimage; T=$(mktemp -d); cp -r "$B/tools/." "$T"
  sed -i "s|find \"\$directory\" \\\\( -type l|find \"\$directory\" -path '*/vmware/*' -prune -o \\\\( -type l|" "$T/linuxdeploy-plugin-gtk.sh"
  PATH="$T:$PATH" ARCH=x86_64 OUTPUT="$B/Application-Optimizer_0.1.0_amd64.AppImage" \
    "$T"/linuxdeploy-*-x86_64.AppImage --appimage-extract-and-run \
    --appdir "$B/Application-Optimizer.AppDir" --plugin gtk --output appimage
  ```

## Later

- Freezing the Python code into the app (PyInstaller or a bundled interpreter), so no clone is needed.
- macOS and Windows builds (the code compiles there; the process-group and `/proc` parts are Linux-only).

# Unemployment Solver Giga Desktop

The desktop app, built with [Tauri 2](https://tauri.app). The app's server (the Rust code in
[`rust/`](../rust)) is built into it. The app:

1. finds your app folder (your clone of this repository, with `config/` and `data/`);
2. binds a free port on `127.0.0.1` itself and starts the server inside the app on it
   (`giga_server::serve`), with a new random secret each launch that exists only in the app's memory;
3. shows the server's page in the window;
4. shows whether Auto-Apply is on in the tray;
5. stops the server, and the browser worker it may be running, when you quit.

v0.1.2 is for Linux. The window and the menu entry are called "Unemployment Solver Giga"; the command
is `unemployment-solver-giga`, also as `unemployment-defeater-giga` and `appopt`.

Do not run two servers on one folder (the app and `giga serve`): the app notices a server already
running on its folder and offers to use it instead.

## Install

```bash
cd desktop
npm ci                       # the Tauri CLI, pinned
npm run build:appimage       # → src-tauri/target/release/bundle/appimage/Unemployment-Solver-Giga_0.1.2_amd64.AppImage
scripts/install-linux.sh src-tauri/target/release/bundle/appimage/Unemployment-Solver-Giga_0.1.2_amd64.AppImage
unemployment-solver-giga     # or "Unemployment Solver Giga" in the app menu
```

`install-linux.sh` works like the LearnHarness and Hanami Planner installers. Everything stays in your
home folder:

| What | Where |
|---|---|
| The app (the newest version is started) | `~/Applications/Unemployment-Solver-Giga-<version>-x86_64.AppImage` |
| The command | `~/.local/bin/unemployment-solver-giga` |
| The other command names, as symlinks to it | `~/.local/bin/unemployment-defeater-giga`, `~/.local/bin/appopt` |
| The menu entry | `~/.local/share/applications/unemployment-solver-giga.desktop` |
| The icon | `~/.local/share/icons/hicolor/128x128/apps/unemployment-solver-giga.png` |

- **`unemployment-defeater-giga` and `appopt`:** made, or pointed here if an older launcher of this
  app has them. A file of those names that the installer did not write is never touched.
- Pass a `SHA256SUMS.txt` as the last argument to check the AppImage before installing it.
- Run it again with a newer AppImage to update.
- `scripts/install-linux.sh --uninstall` removes the Rust build's files above (the command names only if
  they point at it). It never touches your clone, `config/` or `data/`.
- On first install the script also tells the app which folder to run: the clone the script sits in.

## Which folder it runs on

The app runs on one folder, the *root*, that holds `config/` and `data/` (for you: your clone). It is
found in this order:

1. `APPLICATION_OPTIMIZER_HOME`, if set. If it does not point to such a folder, the app says so and
   stops; it never falls back to another folder.
2. The folder the app is in, or one above it: a build inside the clone
   (`desktop/src-tauri/target/release/`) or an AppImage saved inside the clone. Only a folder that is
   yours (or root's) and that other accounts cannot write to counts, and the same goes for its `config/`,
   `data/` and profile files, so an AppImage started from `/tmp/x/` never runs on settings
   someone else put there.
3. The folder remembered in `~/.config/io.github.samliumay.unemploymentsolvergiga/settings.json`
   (written by **Choose folder…** and by `install-linux.sh`).
4. Otherwise the app asks: **Choose folder…**, and remembers the answer.

A folder counts if it has `config/profile.json` or `config/profile.example.json`
(`Root::looks_like_root`, the same rule as `giga`). Missing `config/*.json` files are made from the
examples on first start.

Node.js, the browser and the AI engine are needed for Auto-Apply; the page shows what is missing.

The log (the app's and the server's, through `tracing`; `GIGA_LOG=debug` for more) goes to
`~/.local/share/io.github.samliumay.unemploymentsolvergiga/logs/server.log`, readable only by you. It
starts fresh at each launch. If the server cannot start, the window shows the end of that log.

## If a server is already running

If a server already runs on the same folder (`giga serve`), the app does not start a second one on the
same data. It offers **Use the running
server** (the window then shows it; quitting the window leaves it running) or **Quit**. It finds such a
server through `/proc`: a process of yours running `giga serve` whose root (`--root`,
`APPLICATION_OPTIMIZER_HOME`, its current folder) is that folder, and reads its `--port`. It talks to it
only once `/proc` shows that this very process holds the port. A server that answers only its own
window (403: another desktop app's server) is reported as such.

Starting the app a second time only brings the open window forward.

## Closing the window and the tray

- Closing the window **quits** the app and stops the server, unless Auto-Apply is working.
- If Auto-Apply is on, or an application is running, closing asks first:
  **Keep running in the tray** (it keeps applying in your name) or **Stop Auto-Apply and quit**.
- The tray menu has **Open Unemployment Solver Giga**, the Auto-Apply status ("Auto-Apply: on, applying
  now", "…waiting for the next round", "Auto-Apply: off"), and **Quit**, which says "Quit (stops
  Auto-Apply)" when it would. The status is read from the built-in server every 5 seconds, in the app
  itself (no HTTP); for a server someone else started, from its `/api/auto/status`.
- Without a tray (no AppIndicator support), closing with Auto-Apply on offers only "Stop Auto-Apply and
  quit" or "Cancel".
- Quitting (also on SIGTERM, SIGINT or SIGHUP) stops the server: it stops taking requests, and a running
  browser worker gets SIGTERM to its whole process group, then SIGKILL after a few seconds. Auto-Apply
  stays switched on in `data/`; it continues the next time the app starts, as with `giga serve`.

## Antigravity's guard hook

Antigravity sessions run a PreToolUse hook before every tool call (see [docs/engines.md](../docs/engines.md)).
Inside the desktop app the hook is the app itself: `main()` answers `agy-guard browser|none` before
anything else (no log, no single-instance check, no GTK or window, nothing written).

- **From the AppImage** the hook is the AppImage file: `"$APPIMAGE" agy-guard <mode>`. The binary
  inside the AppImage's mount needs the environment the AppImage's `AppRun` sets up, which the
  programs the app starts do not get, so the AppImage is started again for each tool call and sets it
  up itself. This is used only when the app really runs from that AppImage (`$APPDIR` holds the
  running binary) and the file is yours and not writable by others (`giga_engine::agy::appimage_of`).
- **Otherwise** (a plain build, the `.deb`) it is the running binary: `<exe> agy-guard <mode>`.

`src-tauri/tests/agy_guard.rs` runs the built binary as the hook. With
`APPIMAGE_UNDER_TEST=<the AppImage>` its ignored test also writes a real hooks.json and runs the command
in it through `sh` with the cleaned environment (`unshare -rn cargo test --test agy_guard -- --ignored`).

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
  links open in your browser (`xdg-open`); `file:`, `data:`, `javascript:` and other schemes are blocked.
  A link that opens a new window never gets a second webview: same-origin ones (the CV PDF) are fetched
  by the app and opened in your PDF viewer from `$XDG_RUNTIME_DIR/unemployment-solver-giga/` (private,
  in memory); others go to the browser. A same-origin download (Export CSV) is saved to your Downloads
  folder under a plain file name.
- **No web inspector in release builds.**
- **A per-launch secret.** The server refuses other computers, other websites (the `Origin` check) and
  DNS rebinding (the `Host` check). It cannot tell apart other programs on this computer, including ones
  run by another user account, since every account shares `127.0.0.1`. So the app starts it with a
  random 256-bit secret, and the server then answers only requests that carry it: the window gets an
  `HttpOnly`, `SameSite=Strict` cookie once from `/desktop/session`, and the app's own requests send
  the `X-Desktop-Token` header. Everything else gets 403. The secret is handed to the server as a value
  inside the app: it is in no environment variable, file or log, so the AI engine and the browser never
  see it.
- **No port race.** The app binds the port itself and gives the bound socket to the server, so no other
  program can take the port between choosing and binding it (the `/proc` check of who listens is needed
  only for a server found running, above).
- **Outside the AppImage's environment.** Programs the app starts (the AI engine, `npx
  @playwright/mcp`, the browser, `xdg-open`) get your own environment (`giga_core::childenv`), not the
  AppImage's library paths and GTK theme.
- **A panic stays a 500.** Release builds unwind on panic (no `panic = "abort"`), so a bug in one request
  ends as an error answer instead of closing the app in the middle of an application.

**Not covered:** malware running as your own user (it can read the app's memory, or your `config/` and
`data/` directly), and a server you started by hand (it has no secret, as before).

## Develop

```bash
cd desktop
npm ci
APPLICATION_OPTIMIZER_HOME=/path/to/clone npm run dev   # debug build with the web inspector
npm test                                                # cargo test: unit tests, config checks, the guard
npm run lint                                            # cargo fmt --check, cargo clippy -D warnings
npm run build                                           # .deb, then the AppImage
```

Layout: `src-tauri/src/` holds one small module per job (`checkout`, `startup`, `running`, `logs`,
`web_guard`, `tray`, `windows`, `launcher`; see the top of `lib.rs`). The server, the engines and the
root folder come from `rust/crates/` (`giga-server`, `giga-engine`, `giga-core`, path dependencies
pinned to the workspace version). `ui/` is the launcher page (plain HTML, CSS and JS, no build step).
`src-tauri/tests/security_config.rs` fails if someone gives the main window a capability, adds a plugin
permission or a remote URL, loosens the launcher's CSP, turns on devtools in release, adds an unpinned
dependency, gives the build the old app's identity (`applicationoptimizer`) back, or puts the secret
into the environment.

Every crate and npm package is pinned to an exact version.

### Building the AppImage

- `npm run build:appimage` builds it as `Unemployment-Solver-Giga` (via `tauri.appimage.conf.json`):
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
  PATH="$T:$PATH" ARCH=x86_64 OUTPUT="$B/Unemployment-Solver-Giga_0.1.2_amd64.AppImage" \
    "$T"/linuxdeploy-*-x86_64.AppImage --appimage-extract-and-run \
    --appdir "$B/Unemployment-Solver-Giga.AppDir" --plugin gtk --output appimage
  ```

## Later

- macOS and Windows builds (the code compiles there; the `/proc` parts are Linux-only).

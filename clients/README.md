# Freefall clients for Windows and Linux

Rust workspace: `core` (shared, OS-neutral), `windows`, `linux`. The macOS
client is the Swift package in `app/` (moving to `clients/macos/`). Layout,
technology choice and first tasks: `MONOREPO.md`.

```
make test-clients       # every Rust test, plus end-to-end runs against the real brain with the fake model
make test-windows       # Windows crate only
make test-linux         # Linux crate only
make build-clients      # release binaries
make build-windows-exe  # freefall-windows.exe, cross-built on Linux or macOS
```

Every test runs on any OS: the OS seams (`core/src/backend.rs`: capture,
accessibility, input, process identity) have fakes (`core/src/fakes.rs`) that
never capture the real screen or touch the real pointer or keyboard. The
end-to-end tests start the brain with the scripted fake model
(`scripts/fake_brain.py`, loopback only, no key) when `FREEFALL_PYTHON` points
at a Python with the brain installed; `make test-clients` sets it.

Try a client against a local brain, with the fakes:

```
cargo run --manifest-path clients/Cargo.toml -p freefall-linux -- --fake --text "show me a dry run"
```

## Windows client

`freefall-windows.exe` runs on Windows 10 (1703 or later) and Windows 11,
next to the brain. Build it on Windows with Rust
(`cargo build --locked --release --manifest-path clients/Cargo.toml -p freefall-windows`),
or cross-build it on Linux or macOS with `make build-windows-exe` (needs
`rustup target add x86_64-pc-windows-gnu` and mingw-w64). It is a console
program; run it from a terminal:

```
REM Terminal 1, in the repository (Python 3.11 or later): the brain on
REM ws://127.0.0.1:8765/v1/session. Set your model keys first (set OPENROUTER_API_KEY=...)
REM and pick the models as in the main README (freefall serve --provider ...).
py -m venv .venv
.venv\Scripts\pip install -e .
.venv\Scripts\freefall serve

REM Terminal 2: the client. A dry run of the whole screen:
freefall-windows.exe --text "find the search box"
REM A dry run that sees only Notepad:
freefall-windows.exe --private notepad --text "..."
REM Acts in Notepad, through accessibility:
freefall-windows.exe --private notepad --mode background --text "..."
```

- Full-screen capture is the default. `--private NAME` (an executable name,
  with or without `.exe`, or `pid:N`) binds the session to one running app
  instance (pid plus process creation time). Frames then show only that
  app's windows: each draws itself (PrintWindow), so another app's window
  over it never shows. No window, no frame; the app exiting stops capture
  for good. When several processes of one app have windows open, the one in
  front is used; otherwise pass `pid:N` (Task Manager, Details).
- Accessibility (UI Automation) reads only the bound app's windows, one call
  per window. Password fields are never read or listed, and typing into them
  is refused.
- Background mode acts through UI Automation only, never with your pointer
  or keyboard: element commands, single left clicks (the element under the
  point, even under another window, is pressed as a click would press it, or
  marked if it is a text field), typing into the field last clicked or
  focused (its value is set, then read back), and return (the window's
  default button, else the key sent to a classic Win32 field's own window).
  Other keys, right and double clicks, drags and scrolls are refused, and
  the brain's planner is told so (it recognises the `freefall-windows/`
  client name). Focus is virtual: the app's window is never raised, so you
  keep typing in your own apps.
- Esc twice stops the session (a low-level keyboard hook). If the hook
  stops, the session stops too.
- Drive mode (your real pointer and keyboard) is not available on Windows
  yet.

Limits today:

- Under Wine the window list, capture, Esc twice and whole sessions run, but
  Wine's UI Automation reads no element inside a window and its PrintWindow
  draws nothing for another process, so the element table, background mode
  and Private-mode pixels are checked only on real Windows, by the
  end-to-end test below.
- Apps running as administrator cannot be read or acted on from a client
  that is not.
- Store (UWP) apps draw inside a frame window that belongs to another
  process (ApplicationFrameHost), so `--private` does not fit them yet.
- Scaled displays (above 100%) and apps that are not DPI aware are not
  tested yet.
- Return reaches only classic Win32 fields directly; in WPF, UWP and browser
  apps it needs a default button in the window.
- The exe is not signed, so SmartScreen may warn the first time.

The end-to-end test opens Win32 fixture apps (`windows/fixture/main.rs`) on
the desktop it runs on and presses Esc twice with SendInput, so run it where
nobody is using the desktop (CI does). With `FREEFALL_PYTHON` (a Python with
the brain installed) it also runs whole sessions:

```
set FREEFALL_WINDOWS_E2E=1
cargo test --locked --manifest-path clients/Cargo.toml -p freefall-windows --features e2e-fixture --test win_e2e -- --nocapture
```

From Linux it also runs under Wine 9 with `CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUNNER=wine`
and `--target x86_64-pc-windows-gnu`; what Wine cannot do is left out and
said on stderr. Sessions there need a brain outside Wine: start
`scripts/fake_brain.py --provider fake:file` with `FREEFALL_FAKE_SCRIPT_FILE`,
and pass its URL and that file as `FREEFALL_E2E_BRAIN` and
`FREEFALL_E2E_SCRIPT`.

## Linux client

`freefall-linux` runs in an X11 session: "Ubuntu on Xorg", "GNOME on Xorg",
KDE Plasma (X11), Xfce, MATE, Cinnamon. Wayland sessions are not supported
yet; the client says so and stops. It needs the accessibility bus
(`at-spi2-core`, installed with every major desktop) and an X server with the
XRes and XInput 2.2 extensions (Xorg has both).

```
make brain                     # terminal 1: the brain, ws://127.0.0.1:8765/v1/session
cargo build --locked --release --manifest-path clients/Cargo.toml -p freefall-linux
clients/target/release/freefall-linux --text "find the search box"                       # dry-run, whole screen
clients/target/release/freefall-linux --private gedit --text "..."                       # dry-run, gedit only
clients/target/release/freefall-linux --private gedit --mode background --text "..."     # acts in gedit
```

- Full-screen capture is the default. `--private NAME` (a window class, a
  process name or `pid:N`) binds the session to one running app instance
  (pid plus process start time). Frames then show only that app's windows:
  read from their own pixmaps under a compositing window manager, and
  otherwise from the screen with every part another app covers painted black.
  No window, no frame; the app exiting stops capture for good.
- Accessibility (AT-SPI) reads only the bound app. Password fields are never
  read or listed, and typing into them is refused.
- Background mode acts through accessibility only, never with your pointer or
  keyboard: element commands, single left clicks (the element under the point
  is pressed, or focused if it is a field), typing into the field it last
  clicked or focused (else the app's focused field), and return. Other keys,
  right and double clicks, drags and scrolls are refused, and the brain's
  planner is told so (it recognises the `freefall-linux/` client name).
  Focus is virtual: the app's window is never raised, so you keep typing in
  your own apps.
- Esc twice stops the session (XInput2 raw key events from the whole X
  server). If that listener dies, the session stops too.
- Drive mode (your real pointer and keyboard) is not available on Linux.

Limits today:

- Tested with GTK 3 apps. Qt, Chromium, Electron and Firefox apps expose
  AT-SPI too, but some only after accessibility is switched on, for example
  with `gsettings set org.gnome.desktop.interface toolkit-accessibility true`,
  `QT_LINUX_ACCESSIBILITY_ALWAYS_ON=1` for Qt, or
  `--force-renderer-accessibility` for Chromium and Electron apps. Without
  it the app lists no elements and clicks find nothing to press.
- Flatpak and Snap apps, and HiDPI scaling (`GDK_SCALE`, `QT_SCALE_FACTOR`),
  are not tested yet.

The end-to-end test starts its own Xvfb, session bus, AT-SPI bus and GTK
fixture apps (`linux/fixture/fixture_app.py`), with openbox and xcompmgr for
the window manager cases, and kills them all when it ends. It never touches
your own display:

```
sudo apt-get install xvfb dbus-daemon at-spi2-core python3-gi gir1.2-gtk-3.0 xdotool openbox xcompmgr
make test-linux-e2e
```

Dependencies are pinned exactly in `Cargo.toml` and fixed with checksums in
`Cargo.lock`; build with `--locked`. Add one only pinned, with a reason.

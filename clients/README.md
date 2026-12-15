# Freefall clients for Windows and Linux

Rust workspace: `core` (shared, OS-neutral), `windows`, `linux`. The macOS
client is the Swift package in `app/` (moving to `clients/macos/`). Layout,
technology choice and first tasks: `MONOREPO.md`.

```
make test-clients       # every Rust test, plus end-to-end runs against the real brain with the fake model
make test-windows       # Windows crate only
make test-linux         # Linux crate only
make build-clients      # release binaries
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

# Freefall repository layout and the Windows and Linux clients

Freefall has one brain and one client per OS. The brain (Python) plans. Each
client captures the screen, reads accessibility, and acts. They speak one
protocol, written down in `protocol/` and checked against every
implementation by tests.

## Layout

```
src/freefall/          Python brain
tests/                     brain tests
app/                       macOS client (Swift app, headless client, FixtureApp)
clients/
  core/                    Rust: protocol, session, safety, privacy, fakes (Windows and Linux)
  windows/                 Rust: Windows backends and the freefall-windows binary
  linux/                   Rust: Linux backends and the freefall-linux binary
  scripts/fake_brain.py    the real brain with the scripted fake model, for client tests
  Cargo.toml, Cargo.lock   Rust workspace, every dependency pinned
protocol/
  freefall-protocol.v1.json   the protocol as JSON Schema (2020-12)
  README.md
pyproject.toml             builds the brain
Makefile                   one target per part
```

The brain and the macOS client will later move to `brain/` and
`clients/macos/`.

## Build and test

| Part | Build | Test |
|---|---|---|
| Brain | `make venv` | `make test-brain` |
| macOS client | `make app` | `make test-macos` |
| Windows client | `make build-clients` | `make test-windows` |
| Linux client | `make build-clients` | `make test-linux` |
| Linux client on a real X server | | `make test-linux-e2e` (Xvfb, AT-SPI and GTK 3 fixture apps; Linux only) |
| All Rust clients | | `make test-clients` (adds end-to-end runs against the real brain with the fake model) |
| Protocol | | `make test-protocol` (the spec against the brain, the Swift client and the Rust clients) |
| Everything | | `make test-all` |

Every client test runs on any OS. The OS seams (capture, accessibility,
input, process identity) have fakes that never capture the real screen or
touch the real pointer or keyboard. The Linux end-to-end test is the
exception: it runs the real backends, on a private Xvfb it starts and stops.

Try a client against a local brain with the fakes:

```
make brain        # terminal 1: ws://127.0.0.1:8765/v1/session
cargo run --manifest-path clients/Cargo.toml -p freefall-windows -- --fake --text "show me a dry run"
```

## Why Rust for Windows and Linux

- It is strong on both OSes for capture (Windows.Graphics.Capture for a
  monitor or one window; X11 Composite or the ScreenCast portal on Linux),
  for reading the target app's accessibility tree only (UI Automation,
  AT-SPI), and for acting without taking the user's pointer.
- Every dependency stays pinned exactly: `=x.y.z` in Cargo.toml, checksums in
  Cargo.lock, `--locked` everywhere.
- All client logic is tested with fakes on any OS. Each OS ships one binary.
- A client that posts input benefits from memory safety.

The brain stays Python and ships inside each installer.

## Rules every client keeps

- Dry-run is the default mode: plan every event, post nothing.
- Full-screen capture is the default. Private mode binds the session to one
  app instance (pid plus process start time) and fails closed: no window
  means no frame, and a frame from anything else, or after the process exits
  or its pid is reused, stops capture for good.
- Accessibility reads only the bound target. Secure text fields and
  everything under them are never read or listed. Another app's name never
  goes to the brain.
- Esc twice stops everything. A client without UI denies every confirmation.
- The brain listens on loopback only.

## Help wanted: first tasks

Windows, in order (what works and its limits are in `README.md`):

1. Done: process identity (OpenProcess plus GetProcessTimes) and the
   top-level window list (visible, not cloaked).
2. Done with GDI: BitBlt of the monitor for full screen; for Private mode
   each target window draws itself (PrintWindow with its DWM content),
   composited and masked. Next: Windows.Graphics.Capture, one item per
   target window, for apps PrintWindow cannot draw.
3. Done: accessibility with UI Automation on the target's windows, one cache
   request per window, then `uia::to_ax`.
4. Done: act without the pointer: Invoke, Toggle, SelectionItem,
   ExpandCollapse and ValuePattern, the default button for return. Focus is
   virtual: SetFocus would raise the window and take the user's keyboard.
5. Done: low-level hooks for Esc twice and user takeover. Drive mode only:
   `keys::records` to SendInput, refused while the user holds a modifier.
6. Done: a Win32 fixture app with an end-to-end test, in CI. Next: an MSI
   with the brain.

Linux, in order (X11 works: what it does and its limits are in
`README.md`):

1. Done: X11. The window list (the XRes client pid, else `_NET_WM_PID`, plus
   the /proc start time), full-screen capture from the root window, Private
   mode from the target's windows only (their Composite pixmaps under a
   compositing window manager, else the screen with other apps painted
   black).
2. Done: accessibility over AT-SPI, only the application whose pid is the
   target, then `atspi::to_ax`.
3. Done: act without the pointer with Action and EditableText. Focus is
   virtual: Component.GrabFocus would raise the window and take the user's
   keyboard.
4. Wayland: the ScreenCast portal (monitor or window source) with PipeWire,
   and the RemoteDesktop portal for drive mode.
5. Esc twice: done on X11 (XInput2 raw events); the GlobalShortcuts portal on
   Wayland.
6. Done: an end-to-end test with Xvfb, at-spi2-core and GTK fixture apps, in
   CI. Next: an AppImage with the brain.
7. Drive mode on X11 with XTest, once the safety gate knows Linux shortcuts
   (its confirm and safe key lists are the Mac's).

## Credit

The Windows key and pointer mapping (`clients/windows/src/keys.rs`) is ported
from the Windows port in the aievolutionpl/Voice-control-agent fork
(`src/freefall/act/windows.py`, MIT,
https://github.com/aievolutionpl/Voice-control-agent/blob/main/LICENSE).

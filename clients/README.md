# Freefall clients for Windows and Linux

Rust workspace: `core` (shared, OS-neutral), `windows`, `linux`. The macOS
client is the Swift package in `app/` (moving to `clients/macos/`). Layout,
technology choice and first tasks: `MONOREPO.md`.

```
make test-clients       # every Rust test, plus end-to-end runs against the real brain with the fake model
make test-windows       # Windows crate only
make test-linux         # Linux crate only
make build-clients      # release binaries
make build-windows-exe  # freefall-app.exe and freefall-windows.exe, cross-built on Linux or macOS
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

Two programs for Windows 10 (1703 or later) and Windows 11: `freefall-app.exe`,
the app people run, and `freefall-windows.exe`, a console program that runs
one session from a terminal. Build both on Windows with Rust
(`cargo build --locked --release --manifest-path clients/Cargo.toml -p freefall-windows`),
or cross-build them on Linux or macOS with `make build-windows-exe` (needs
`rustup target add x86_64-pc-windows-gnu` and mingw-w64).

### The app

`freefall-app.exe` has no console and nothing to type in. An orange Drop
waits in the corner by the clock (bottom right, above the taskbar), and an
icon by the clock holds the menu: the mode, Settings and Quit. The Drop does
not follow your pointer: it leaves its corner only to fly where the AI acts,
waits there between steps, and goes back when the request is over.

- Hold Ctrl+Space anywhere and speak; let go to send. If another app holds
  Ctrl+Space, the keys are Ctrl+Shift+Space, and the Drop says so at start.
  Esc twice, or the Stop button under the Drop, stops at any time.
- The Drop shows what it heard, what it says and its state (Listening,
  Thinking, Working, Done). It flies to each point before it acts there; in
  Show only it flies there instead of acting. Before a risky step (a send, a
  delete, a purchase) it asks on a pill with Cancel and Now; the countdown
  waits while the pointer is on it, and running out means no.
- Modes: Drive (your real pointer and keyboard, the default; the first
  request asks before anything moves, and touching the mouse or keyboard
  takes over), Background (acts inside the app in front through UI
  Automation, without your pointer) and Show only (a dry run; the first time
  it only previewed something, it says how to let it act).
- Open things by name: "abre o YouTube", "abre o WhatsApp", "abre a pasta de
  Downloads", "open Notepad". Apps are found among what Start lists (desktop
  and Store apps) by their name, with common English and Portuguese names
  ("bloco de notas", "calculadora", "configurações", "zap"); sites by name
  (YouTube, Google, Gmail, WhatsApp Web, Instagram, Netflix, ...) or address
  ("youtube.com"); folders by name, in English or Portuguese, or by path.
  These open at once, with no AI call. A name it does not know goes to the
  AI, which finds another way. While it works in Drive mode the AI opens
  things the same way (`open "name"`). It never opens a program or a file by
  its path, a network path, or an address other than http, https and
  ms-settings.
- Drive mode never presses Win+L (it would lock the computer): the AI is told
  so, and the client refuses it however the keys come.
- Drive mode types text by pasting it (Ctrl+V), so apps that correct as you
  type, like the Windows 11 Notepad, get the text whole instead of scrambled.
  Whatever you had copied (text, a picture, files, and the forms apps add,
  like HTML or PNG) is saved first and put back right after, and the pasted
  text is kept out of clipboard history. Only when another app holds the
  clipboard, it holds more than 256 MB, or a key is held, the text goes key
  by key: each character by its own key on your keyboard layout, and a
  letter with no key of its own (an accent on a US layout) one at a time,
  after the app has read the last one.
- Long text (a letter, a story, notes) is written in parts of up to 1000
  characters, one per step, each going on where the last one ended: a
  model's reply has room for about 1500 characters.
- One run of the app is one conversation: the brain keeps its last six
  requests in memory (what was asked, done and said; never on disk, and
  forgotten after an hour without requests). So "pesquisa um jogo na Steam"
  right after "abre a Steam" searches in the Steam app, and "sim, pode" answers
  the question it just asked. A question or a request for advice ("me
  recomenda um jogo") is answered in the bubble, which stays long enough to
  read. A long task is planned as steps, with up to 40 turns and 15 minutes.
  When a request ends without finishing, the bubble says why: out of steps,
  out of time, a key the AI refused.
- "Otimiza meu computador" (or "deixa o PC mais rápido", "speed up my
  computer") runs a full upkeep in Windows Settings, one step after another:
  temporary files, Storage Sense on, heavy startup apps off (never security,
  drivers, audio or sync), power mode on best performance and transparency
  and animations off, Windows Update checked, and a look at what is heavy in
  Task Manager; then it says what it changed. It never empties Downloads or
  the Recycle Bin, never uninstalls or ends an app, and never restarts the
  computer unless you ask for that.
- The first start opens Settings: pick the AI and its model, and paste its
  key. Keys go to the Windows Credential Manager, never to a file, and leave
  it only for the brain process the app starts. Voice needs a speech-to-text
  key: Gemini, Groq (both have free keys) or OpenAI. With one of those as
  the AI, its key does both; with another (Anthropic, say, which has no
  speech-to-text), the Voice menu picks one and a second key goes under it.
- The brain is packed inside the exe. On first use it is unpacked to
  `%LOCALAPPDATA%\Freefall` and its packages are installed with the Python
  on the computer (3.11 or newer, from python.org); that takes a few minutes
  once. A Freefall checkout with a `.venv` above the exe's folder is used
  instead (a developer's setup). Settings are in `%APPDATA%\Freefall\settings.txt`,
  and a crash is written to `%LOCALAPPDATA%\Freefall\app.log`.
- Opening a different `freefall-app.exe` (a new version) while one runs
  closes the running one, as Quit in its menu would, and starts in its
  place. Opening the same exe again only shows where the running one is.
- The Drop is left out of screen captures, its own and other apps', and
  hides while the pointer is hidden (a video, a game, typing). Thirty
  seconds after a request it rests, and is not drawn again until the next
  one.

### The console program

`freefall-windows.exe` runs next to a brain you start yourself:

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
- Drive mode (your real pointer and keyboard) is only in the app, which
  asks for consent first; the console program refuses it.
- `open "name"` (an app, a site or a folder) runs only in a session bound to
  no app: a dry run finds what the name means and opens nothing, and a
  session bound with `--private` refuses it.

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
- The app has run under Wine only: push to talk (with a recorded file in
  place of the microphone), the Drop's states and flights, the icon's menu,
  Settings and Esc twice. Wine shows neither the icon by the clock nor the
  Drop's soft edges, and has no microphone here, so those wait for a real
  Windows.
- Ctrl+Space is also the autocomplete key in some editors and switches the
  input method on some keyboards: while the app runs it is the app's.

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
- Opening apps, sites and folders by name (`open "name"`) is not available
  yet: the client says so, and the brain asks the model instead.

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

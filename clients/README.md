# Freefall clients for Windows and Linux

Rust workspace: `core` (shared, OS-neutral), `windows` (the console client),
`windows-app` (the Windows app), `linux` (the console client), `linux-app`
(the Linux app), `app-core` (what the two apps share). The macOS client is the Swift
package in `app/` (moving to `clients/macos/`). Layout, technology choice and
first tasks: `MONOREPO.md`.

```
make test-clients       # every Rust test, plus end-to-end runs against the real brain with the fake model
make test-windows       # Windows crates only (the console client, the app and what the apps share)
make check-windows      # type-check the real Windows backends from any OS (needs the msvc target in rustup)
make test-linux         # Linux crates only (the console client, the app and what the apps share)
make check-linux        # type-check the Linux backends for x86_64 Linux from any OS (rustup target)
make e2e-linux          # Linux only: real backends against Xvfb, at-spi2-core and GTK windows
make appimage-linux     # Linux x86_64 only: AppImage with the bundled brain (never published)
make appimage-linux-app # Linux x86_64 only: the Linux app's AppImage, brain inside (never published)
make build-clients      # release binaries
make build-windows-exe  # freefall-app.exe (the app) and freefall-windows.exe (the console), cross-built
```

The Windows client's real backends, its fixture app, end-to-end test and MSI
packaging: `windows/README.md`.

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

Modes: dry-run (the default), background (needs `--private`: it acts only on
the bound app), guide (explain, point and draw; the client refuses every
acting command itself) and drive (needs the app's consent flow, so the
headless binaries refuse it).

## Windows app

`freefall-app.exe` (the `windows-app` crate) is the app people run on
Windows 10 (1703 or later) and Windows 11; the console client
`freefall-windows.exe` is described in `windows/README.md`. Build the app on
Windows with Rust
(`cargo build --locked --release --manifest-path clients/Cargo.toml -p freefall-windows-app`),
or cross-build both programs on Linux or macOS with `make build-windows-exe`
(needs `rustup target add x86_64-pc-windows-gnu` and mingw-w64).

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
  things the same way (`open "name"`): the app tells the brain it opens by
  name (the `open` capability), and the brain then gives the AI the Windows
  app's prompts. It never opens a program or a file by its path, a network
  path, or an address other than http, https and a Settings page
  (`ms-settings:` and a page name; the brain refuses every other scheme too).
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
  read. A long task is planned as steps, with up to 40 turns in Drive mode
  (20 in the others) and 15 minutes. When a request ends without finishing,
  the bubble says why: out of steps, out of time, a key the AI refused.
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
- The brain the app starts gets a fresh owner token (`FREEFALL_OWNER_TOKEN`,
  see Owner proof below) and the app's sessions prove it: that is what lets
  the brain run Drive mode for the app and leave confirmations to its pill.
  A brain at an address set in Settings was not started by the app, so there
  Drive mode needs that brain's own `drive_allowed`.
- Opening a different `freefall-app.exe` (a new version) while one runs
  closes the running one, as Quit in its menu would, and starts in its
  place. Opening the same exe again only shows where the running one is.
- The Drop is left out of screen captures, its own and other apps', and
  hides while the pointer is hidden (a video, a game, typing). Thirty
  seconds after a request it rests, and is not drawn again until the next
  one.

How Background mode acts:

- It binds the session to the app in front when you ask: that one running
  instance (pid plus process creation time). Frames then show only that
  app's windows: each draws itself (PrintWindow), so another app's window
  over it never shows. No window, no frame; the app exiting stops capture
  for good.
- Accessibility (UI Automation) reads only the bound app's windows, one call
  per window. Password fields are never read or listed, and typing into them
  is refused. A dialog (class `#32770`, or a window UI Automation calls a
  dialog or modal) is marked as one for the brain's safety check.
- It acts through UI Automation only, never with your pointer or keyboard:
  element commands, single left clicks (the element under the point, even
  under another window, is pressed as a click would press it, or marked if
  it is a text field), typing into the field last clicked or focused (its
  value is set, then read back), and return (the window's default button,
  else the key sent to a classic Win32 field's own window). Other keys,
  right and double clicks, drags and scrolls are refused, and the brain's
  prompt for the app leaves them out. Focus is virtual: the app's window is
  never raised, so you keep typing in your own apps.
- Esc twice stops the session (a low-level keyboard hook). If the hook
  stops, the session stops too.
- `open "name"` runs only in a session bound to no app: a dry run finds what
  the name means and opens nothing, and a session bound to an app refuses it.

Limits today:

- Under Wine the window list, capture, Esc twice and whole sessions run, but
  Wine's UI Automation reads no element inside a window and its PrintWindow
  draws nothing for another process, so the element table, background mode
  and Private-mode pixels are checked only on real Windows, by the
  end-to-end test below.
- Apps running as administrator cannot be read or acted on from a client
  that is not.
- Store (UWP) apps draw inside a frame window that belongs to another
  process (ApplicationFrameHost), so Background mode does not fit them yet.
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

The app's end-to-end test opens Win32 fixture apps (`windows-app/fixture/main.rs`)
on the desktop it runs on and presses Esc twice with SendInput, so run it
where nobody is using the desktop (CI does). With `FREEFALL_PYTHON` (a Python
with the brain installed) it also runs whole sessions, through
`freefall-app-session.exe` (one session from a terminal with the app's own
backends, built only with the test feature):

```
set FREEFALL_WINDOWS_E2E=1
cargo test --locked --manifest-path clients/Cargo.toml -p freefall-windows-app --features e2e-fixture --test win_e2e -- --nocapture
```

From Linux it also runs under Wine 9 with `CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUNNER=wine`
and `--target x86_64-pc-windows-gnu`; what Wine cannot do is left out and
said on stderr. Sessions there need a brain outside Wine: start
`scripts/fake_brain.py --provider fake:file` with `FREEFALL_FAKE_SCRIPT_FILE`,
and pass its URL and that file as `FREEFALL_E2E_BRAIN` and
`FREEFALL_E2E_SCRIPT`.

## Linux app

`freefall-linux-app` (the `linux-app` crate) is the app people run on
Linux, the Windows app's twin: the same Drop, session worker, brain start,
settings and words (the `app-core` crate, shared by both apps), on the
Linux client's backends (X11 or the Wayland portals, XTest, AT-SPI, the
Esc-twice monitor; see Linux client below). It ships as one file,
`Freefall-App-x86_64.AppImage`, with the brain and its own Python inside:

```
make appimage-linux-app   # Linux x86_64: .scratch/appimage/Freefall-App-x86_64.AppImage (never published)
chmod +x Freefall-App-x86_64.AppImage && ./Freefall-App-x86_64.AppImage
```

The build (`linux-app/packaging/build-appimage.sh`) is the Linux client's:
the same pinned and checked downloads (CPython 3.12 from
python-build-standalone, appimagetool, the type-2 runtime), the brain
installed wheels only, build paths remapped and checked for. It needs
libpipewire-0.3-dev and clang (`--no-pipewire` builds without Wayland
capture). Opening the AppImage needs FUSE, as every AppImage does, and
PipeWire's library on the computer (installed with every current desktop);
without it a box says what to install.

There is no terminal and nothing to type in. An orange Drop waits in the
bottom-right corner of the main screen, above the panel. It does not follow
your pointer: it leaves its corner only to fly where the AI acts, waits
there between steps, and goes back when the request is over.

- Hold Ctrl+Space anywhere and speak; let go to send. If another app holds
  Ctrl+Space, the keys are Ctrl+Shift+Space, and the Drop says so at start.
  Or click the Drop, speak, and click it again to send (Esc cancels). Esc
  twice, or the Stop button under the Drop, stops at any time.
- A right click on the Drop opens its menu, with the pointer or the arrow
  keys and Enter: the mode (Drive, Background, Show only), Settings, Quit.
- The Drop shows what it heard, what it says and its state, flies to each
  point before it acts there, and asks on a pill with Cancel and Now before
  a risky step, as on Windows. Drive mode asks once before it first moves
  your pointer, in a box (zenity or kdialog; without either, on the
  Settings page).
- Settings is a page in your browser, served by the app on 127.0.0.1 at an
  address only it knows: the AI, its model and key, the voice and its key,
  Drive mode. The first start opens it. Keys go to `~/.config/freefall/keys`
  (readable by you alone, 0600 in a 0700 folder) and leave it only for the
  brain the app starts; with no key saved, one exported in the environment
  (`GROQ_API_KEY`, ...) is used. Voice needs a speech-to-text key: Gemini,
  Groq (both have free keys) or OpenAI. Settings are in
  `~/.config/freefall/settings.txt`.
- The microphone is the desktop's own recorder (`parecord`, `pw-record` or
  `arecord`): no audio library is linked.
- Open things by name, at once and with no AI call: apps by the names the
  desktop lists (in your language or in English, or what they are: "Text
  Editor", "Navegador web"), sites by name or address, folders every user
  has (Downloads, Documentos, Área de Trabalho, ...) or by path, the
  settings app, the file manager, the terminal and the browser. A name it
  does not know goes to the AI, which finds another way. Apps start with
  `gio launch` (else `gtk-launch`, else their entry's own command), the
  rest with `xdg-open` or `gio open`. Nothing else opens: no files, no
  programs by path, no other kinds of address.
- The brain is the AppImage's own Python; a Freefall checkout with a
  `.venv` above the program's folder is used instead (a developer's setup).
  The app starts it hidden, with a fresh owner token (as on Windows) and
  `serve --only-named-hosted`: the safety check and speech-to-text use a
  hosted service only when it was named (the voice in Settings is), never
  because a key is in the environment. It stops with the app. Its log is
  `~/.local/share/freefall/brain.log`, and a crash is written to
  `~/.local/share/freefall/app.log`.
- Opening the same AppImage again only shows where the running one is;
  opening a different one (a new version) closes the running one, as Quit
  would, and starts in its place.
- The Drop is hidden from the session's screenshots, never takes the AI's
  clicks, stays above other windows, and hides while a full-screen window is
  in front and no request runs.

Limits today:

- It has run on a virtual X display (Xvfb, no compositor), with stand-ins
  for the recorder, the browser and the dialogs (the Settings page itself
  ran in Chromium). A real desktop, a real microphone and Wayland have not
  run yet.
- On Wayland the Drop is an XWayland window, and XWayland sees no keys
  pressed in Wayland apps: there you click the Drop to talk. The screen and
  Drive mode go through the portals, which ask first (see Linux client).
- Without a compositor the Drop is drawn without soft edges.

## Linux client

```
freefall-linux [--brain URL] [--text TEXT] [--mode dry-run|background|guide] [--private NAME|pid:N]
               [--max-width N]
```

Screenshots are scaled down by a whole factor to at most 1920 px wide.
`--max-width N` (320 to 7680) sets another cap. A vision model on this
computer (Ollama, LM Studio, vLLM) can take over a minute to read a 1920 px
screenshot on a small GPU or the CPU; `--max-width 1280` sends 960 px on a
1920-wide screen and answers much sooner (public #1225). The brain gives a
model server on this computer up to 300 s per read, and a timeout with one
names this flag.

| Part | X11 | Wayland |
|---|---|---|
| Full screen (default) | root window, RandR monitors | ScreenCast portal, monitor source, PipeWire (`pipewire` feature) |
| Private mode (fail closed) | the target's own window pixmaps (Composite) on a black frame; windows by `_NET_WM_PID` plus /proc start time; a window shows only after Damage reports the app redrew all of it since its pixmap was made (first redirect, map, resize) | ScreenCast portal, window source (the compositor streams that one window) |
| Accessibility (Private mode only) | AT-SPI over zbus, only connections whose pid (and start time) is the target, checked again for every bus name met while walking; password text never read; full-screen runs never touch AT-SPI | same |
| Background mode | AT-SPI Action (a press-like action only, never "action 0"), EditableText, Component.GrabFocus; pointer and keyboard untouched; coordinate input refused | same |
| Drive mode | XTest (refused while the user holds a modifier) | RemoteDesktop portal |
| Esc twice | XInput2 raw events; XTest input is tagged as the agent's | GlobalShortcuts portal stop shortcut (default Super+Esc), stops everything at once; counts only when the compositor reports the keys it bound |

Background mode needs a working stop monitor: without one (no XInput2, or a
stop shortcut the compositor did not bind) only dry-run and guide run.
Portal calls time out (10 s for a call, 120 s for a dialog answer).
After the Wayland portal opens the stream, Freefall waits up to 5 seconds
for the first usable PipeWire frame. If the portal omits the stream size
or reports an empty size, Freefall uses the frame dimensions.
The capture links only to the portal's own stream: by its `pipewire-serial`
(ScreenCast v6), or, from an older portal, by the node id that session
returned, and only when the portal's PipeWire remote lists that node. If it
does not, capture is refused; it never falls back to another node, such as
a camera.
Frames come as 32-bit RGB in shared memory or, for compositors that share
only DMA-BUFs and require a modifier (niri), as linear DMA-BUFs, which the
CPU reads directly. Tiled DMA-BUF layouts are not offered. If the compositor
and Freefall find no format in common, PipeWire's error ("no more input
formats") stops capture at once instead of after the 5 seconds.

`--private NAME` matches /proc comm, the executable name, X11 WM_CLASS or the
AT-SPI application name; two running instances are refused (use `pid:N`).
The client sends `platform: "linux"` in session.create (the core derives it
from the client name).

What has run where:

- macOS: every pure part (pixels and JPEG, window ownership, paint tracking,
  the AT-SPI walk over a scripted bus, key maps, XInput2 mapping, portal
  parsing, target resolution, the stop-monitor rule) is unit-tested;
  `make check-linux` type-checks and clippy-checks all Linux code except the
  `pipewire` module.
- Real Linux (Ubuntu 24.04, Xvfb, throwaway machine): `scripts/e2e.sh`
  passes, and `pw.rs` type-checks against libpipewire. The Wayland portals
  at runtime have not run; the AppImage script has run there (see the PR).
- Wayland Private mode: the portal does not say which process owns the
  window the user picked, so the binding is the user's pick in the dialog.

The AppImage script remaps build paths in the binary (`--remap-path-prefix`),
drops pip's `direct_url.json`, and fails if the home or repo path appears in
the client, the brain or its metadata.

Hosted services (public #1250): the brain the AppImage or the Windows client
starts by itself keeps the shell's keys but runs with `serve
--only-named-hosted`, so the safety check and speech-to-text use a hosted
model only when you named one (`decider` / `stt` in the config file,
`FREEFALL_DECIDER` / `FREEFALL_STT`, `--decider` / `--stt`). Both
clients print at the start of every run which hosted services the brain sends
the screen, text or audio to, from its `session.created`; a job an older brain
does not report is printed as "an unknown service". `Freefall.AppImage brain`
and `freefall-brain.cmd` run by hand do not add the flag.

Consent before the first frame: a run without `--text` connects, prints
"connected, no screen sent" and exits. It sends no frame, and the client
builds no screen or input backend for it (on Wayland no screen-share dialog).
A real run with `--text` names those hosted services, and the brain itself
when `--brain` is on another machine, then waits for Enter before its first
frame (`--yes` accepts without asking; no terminal and no `--yes` sends no
frame). What is shared and how to stop is printed after the yes. The yes is
kept per recipient in `~/.freefall/client-consent.json`
(`%USERPROFILE%\.freefall` on Windows), and a run that names a service not
accepted yet asks again, as the Mac app's disclosure does. `--fake` runs send
the fixture frame and do not ask.

Owner proof: a launcher that starts the brain (AppRun, `freefall.cmd`, the
Windows client's own start) gives it a fresh 32-byte token in
`FREEFALL_OWNER_TOKEN`, and the client the same token with
`FREEFALL_OWNER_BRAIN` naming that brain's URL. The client proves the token
with HMAC-SHA256 over a fresh nonce in `session.create` and stops with "brain
not verified" before any frame unless the brain proves it back in
`session.created` (the Mac app's handshake, `core/src/owner.rs`). A brain the
launch did not start is used but named: "brain not verified: this launch did
not start the brain". The Windows client starts its brain on the next free
port when another program (not a Freefall brain) holds the asked one.
`FREEFALL_OWNER_BRAIN` names the brain the token is for, so a token in the
environment is never offered to a brain at another address. Until the proof
matches, the client acts on nothing the brain sends. A brain started with a
token serves only the Freefall that started it, so a second launch while it
runs (a second AppImage, Start menu entry or terminal run) is refused: the
client says another Freefall is running and to close it first, and exits 3.

Dependencies are pinned exactly in `Cargo.toml` and fixed with checksums in
`Cargo.lock`; build with `--locked`. Add one only pinned, with a reason.
Linux: `x11rb` 0.13.2, `zbus` 5.13.2 (pure Rust), `jpeg-encoder` 0.6.1 (pure
Rust, all OSes), `pipewire` 0.9.2 (optional, needs libpipewire-0.3 and clang).

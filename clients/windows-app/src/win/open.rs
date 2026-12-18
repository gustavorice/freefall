//! `open "name"` for real: the Start menu's apps, the known folders and
//! ShellExecute. What a name means is decided in [`crate::launch`].
//!
//! The apps come from the shell's Apps folder (what Start lists: desktop and
//! Store apps), else from the Start menu's shortcuts. The list is kept a
//! minute and read ahead when a session starts. Shell calls run on a
//! short-lived thread with single-threaded COM, as the shell wants.

use std::path::Path;
use std::sync::Mutex;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use freefall_client_core::backend::{Opened, Opener};
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::UI::Shell::{
    BHID_EnumItems, FOLDERID_AppsFolder, FOLDERID_CommonPrograms, FOLDERID_Desktop, FOLDERID_Documents,
    FOLDERID_Downloads, FOLDERID_Music, FOLDERID_Pictures, FOLDERID_Profile, FOLDERID_Programs, FOLDERID_Videos,
    IEnumShellItems, IShellItem, KF_FLAG_DEFAULT, SHGetKnownFolderItem, SHGetKnownFolderPath, SIGDN,
    SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow, SW_SHOWNORMAL};
use windows::core::{GUID, PCWSTR, w};

use crate::launch::{self, App, Env, Known};

const KEEP_APPS: Duration = Duration::from_secs(60);
const MAX_APPS: usize = 3000;
/// ShellExecute returns once the app or the browser has the request; a
/// browser that is still starting can take a while.
const LAUNCH_WAIT: Duration = Duration::from_secs(8);

static APPS: Mutex<Option<(Instant, Vec<App>)>> = Mutex::new(None);

pub struct WinOpener;

impl WinOpener {
    /// Reads the Start menu's apps meanwhile, so the first `open` is quick.
    pub fn new() -> Self {
        std::thread::spawn(|| sta(|| drop(apps())));
        WinOpener
    }
}

impl Default for WinOpener {
    fn default() -> Self {
        Self::new()
    }
}

impl Opener for WinOpener {
    fn resolve(&mut self, name: &str) -> Result<Opened, String> {
        let name = name.to_string();
        std::thread::spawn(move || sta(|| launch::resolve(&name, &mut RealEnv)))
            .join()
            .map_err(|_| "open_failed: reading the Start menu failed".to_string())?
    }

    fn launch(&mut self, what: &Opened) -> Result<&'static str, String> {
        let target = what.target.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(sta(|| shell_open(&target)));
        });
        match rx.recv_timeout(LAUNCH_WAIT) {
            Ok(r) => r.map(|()| "shell"),
            Err(_) => Err("open_timeout".into()),
        }
    }
}

/// `f` with single-threaded COM on this (new) thread.
fn sta<T>(f: impl FnOnce() -> T) -> T {
    let inited = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) }.is_ok();
    let r = f();
    if inited {
        unsafe { CoUninitialize() };
    }
    r
}

struct RealEnv;

impl Env for RealEnv {
    fn apps(&mut self) -> Vec<App> {
        apps()
    }

    fn is_dir(&self, path: &str) -> bool {
        Path::new(path).is_dir()
    }

    fn known(&self, k: Known) -> Option<String> {
        let id = match k {
            Known::Downloads => FOLDERID_Downloads,
            Known::Documents => FOLDERID_Documents,
            Known::Desktop => FOLDERID_Desktop,
            Known::Pictures => FOLDERID_Pictures,
            Known::Music => FOLDERID_Music,
            Known::Videos => FOLDERID_Videos,
            Known::Profile => FOLDERID_Profile,
            // Not folders on disk: the shell's own names open them.
            Known::ThisPc | Known::RecycleBin => return None,
        };
        known_path(&id).filter(|p| self.is_dir(p))
    }
}

/// The Start menu's apps, read at most once a minute.
fn apps() -> Vec<App> {
    let mut cache = APPS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, list)) = cache.as_ref() {
        if at.elapsed() < KEEP_APPS {
            return list.clone();
        }
    }
    let list = match apps_folder() {
        Ok(list) if !list.is_empty() => list,
        _ => start_menu_shortcuts(),
    };
    *cache = Some((Instant::now(), list.clone()));
    list
}

/// The shell's Apps folder: every app Start lists, each opened by
/// `shell:AppsFolder\<its id>`.
fn apps_folder() -> windows::core::Result<Vec<App>> {
    let mut out = Vec::new();
    unsafe {
        let folder: IShellItem = SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None)?;
        let items: IEnumShellItems = folder.BindToHandler(None, &BHID_EnumItems)?;
        while out.len() < MAX_APPS {
            let mut item = [None];
            let mut fetched = 0u32;
            items.Next(&mut item, Some(&mut fetched))?;
            let Some(item) = item[0].take() else { break };
            if let (Some(name), Some(id)) = (
                display(&item, SIGDN_NORMALDISPLAY),
                display(&item, SIGDN_PARENTRELATIVEPARSING),
            ) {
                out.push(App {
                    name,
                    launch: format!("shell:AppsFolder\\{id}"),
                });
            }
        }
    }
    Ok(out)
}

fn display(item: &IShellItem, kind: SIGDN) -> Option<String> {
    unsafe {
        let p = item.GetDisplayName(kind).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.filter(|s| !s.trim().is_empty())
    }
}

/// The shortcuts in the Start menu's Programs folders (all users', then
/// this user's), where the Apps folder is not there.
fn start_menu_shortcuts() -> Vec<App> {
    let mut out = Vec::new();
    for id in [FOLDERID_CommonPrograms, FOLDERID_Programs] {
        if let Some(dir) = known_path(&id) {
            walk(Path::new(&dir), 0, &mut out);
        }
    }
    out
}

fn walk(dir: &Path, depth: u32, out: &mut Vec<App>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        if out.len() >= MAX_APPS {
            return;
        }
        let path = entry.path();
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_dir() && depth < 4 {
            walk(&path, depth + 1, out);
        } else if kind.is_file() && path.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk")) {
            if let (Some(name), Some(launch)) = (path.file_stem().and_then(|s| s.to_str()), path.to_str()) {
                out.push(App {
                    name: name.to_string(),
                    launch: launch.to_string(),
                });
            }
        }
    }
}

fn known_path(id: &GUID) -> Option<String> {
    unsafe {
        let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s
    }
}

/// Open an app id, a web address, a Settings page or a folder in front.
fn shell_open(target: &str) -> Result<(), String> {
    let file: Vec<u16> = target.encode_utf16().chain(Some(0)).collect();
    let code = unsafe {
        // The user's talk key just reached this process, so it may bring a
        // window forward: let what it opens come to the front too.
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(file.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
        .0 as isize
    };
    if code > 32 {
        Ok(())
    } else {
        Err(format!("open_failed: Windows could not open it (error {code})"))
    }
}

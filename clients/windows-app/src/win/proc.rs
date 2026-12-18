//! Process identity: a pid plus its creation time, so a reused pid never
//! passes for the app the session is bound to.

use std::path::PathBuf;

use freefall_client_core::privacy::{ProcessProbe, TargetBinding};
use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{
    GetExitCodeProcess, GetProcessTimes, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE, QueryFullProcessImageNameW, WaitForSingleObject,
};
use windows::core::PWSTR;

/// GetExitCodeProcess's answer for a process that still runs.
const STILL_ACTIVE: u32 = 259;

struct Process(HANDLE);

impl Process {
    fn open(pid: u32) -> Option<Process> {
        if pid == 0 {
            return None;
        }
        // Limited information is granted for nearly every process, elevated
        // ones included.
        unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }
            .ok()
            .map(Process)
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// When the process was created (FILETIME: 100 ns ticks since 1601), while
/// it still runs.
pub fn start_time(pid: u32) -> Option<u64> {
    let p = Process::open(pid)?;
    let mut code = 0u32;
    unsafe { GetExitCodeProcess(p.0, &mut code) }.ok()?;
    if code != STILL_ACTIVE {
        return None;
    }
    let (mut created, mut exited, mut kernel, mut user) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    unsafe { GetProcessTimes(p.0, &mut created, &mut exited, &mut kernel, &mut user) }.ok()?;
    let t = (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
    (t != 0).then_some(t)
}

pub fn binding(pid: u32) -> Option<TargetBinding> {
    start_time(pid).map(|start_time| TargetBinding { pid, start_time })
}

/// The executable's full path.
pub fn exe_path(pid: u32) -> Option<PathBuf> {
    let p = Process::open(pid)?;
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    unsafe { QueryFullProcessImageNameW(p.0, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len) }.ok()?;
    Some(PathBuf::from(String::from_utf16_lossy(
        &buf[..(len as usize).min(buf.len())],
    )))
}

/// The executable's file name, e.g. `notepad.exe`.
pub fn exe_name(pid: u32) -> Option<String> {
    let path = exe_path(pid)?;
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty())
}

/// Wait up to `ms` for the process to end. True once it has.
pub fn wait_for_exit(pid: u32, ms: u32) -> bool {
    let Ok(h) = (unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) }) else {
        return false;
    };
    let ended = unsafe { WaitForSingleObject(h, ms) } == WAIT_OBJECT_0;
    unsafe {
        let _ = CloseHandle(h);
    }
    ended
}

pub struct ProcProbe;

impl ProcessProbe for ProcProbe {
    fn start_time(&self, pid: u32) -> Option<u64> {
        start_time(pid)
    }
}

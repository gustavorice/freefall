//! The brain and its installer end with the app, even when the app crashes
//! or is killed: the app puts itself in a job object that kills every
//! process in it when its last handle closes, and its children inherit it
//! (a venv's python.exe starts the real interpreter as a child of its own).

use std::mem::size_of;

use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_BREAKAWAY_OK, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject,
};
use windows::Win32::System::Threading::GetCurrentProcess;
use windows::core::PCWSTR;

/// Once, at start. The job's handle stays open until the process ends.
pub fn end_children_with_this_process() -> Result<(), String> {
    unsafe {
        let job = CreateJobObjectW(None, PCWSTR::null()).map_err(|e| format!("job object: {e}"))?;
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        // Breakaway stays possible for what must outlive the app: the web
        // browser it opens a link in (`spawn_outside`).
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_BREAKAWAY_OK;
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const _,
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
        .map_err(|e| format!("job object: {e}"))?;
        AssignProcessToJobObject(job, GetCurrentProcess()).map_err(|e| format!("job object: {e}"))
    }
}

/// Start a program that must not end with the app (the web browser).
pub fn spawn_outside(cmd: &mut std::process::Command) -> std::io::Result<std::process::Child> {
    use std::os::windows::process::CommandExt;
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
    cmd.creation_flags(CREATE_BREAKAWAY_FROM_JOB)
        .spawn()
        .or_else(|_| cmd.creation_flags(0).spawn())
}

//! API keys in the Windows Credential Manager ("Freefall/GEMINI_API_KEY"),
//! never in a file: they leave it only for the brain process the app starts.

use windows::Win32::Security::Credentials::{
    CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree, CredReadW, CredWriteW,
};
use windows::core::{PCWSTR, PWSTR};

fn target(name: &str) -> Vec<u16> {
    format!("Freefall/{name}").encode_utf16().chain(Some(0)).collect()
}

/// The key saved under `name` (an environment variable's name).
pub fn read(name: &str) -> Option<String> {
    let t = target(name);
    let mut cred: *mut CREDENTIALW = std::ptr::null_mut();
    unsafe {
        CredReadW(PCWSTR(t.as_ptr()), CRED_TYPE_GENERIC, None, &mut cred).ok()?;
        let c = &*cred;
        let bytes = if c.CredentialBlob.is_null() {
            Vec::new()
        } else {
            std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize).to_vec()
        };
        CredFree(cred as *const _);
        String::from_utf8(bytes).ok().filter(|k| !k.is_empty())
    }
}

pub fn write(name: &str, key: &str) -> Result<(), String> {
    let mut t = target(name);
    let mut user: Vec<u16> = "freefall".encode_utf16().chain(Some(0)).collect();
    let mut blob = key.as_bytes().to_vec();
    let cred = CREDENTIALW {
        Type: CRED_TYPE_GENERIC,
        TargetName: PWSTR(t.as_mut_ptr()),
        CredentialBlobSize: blob.len() as u32,
        CredentialBlob: blob.as_mut_ptr(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        UserName: PWSTR(user.as_mut_ptr()),
        ..Default::default()
    };
    let r = unsafe { CredWriteW(&cred, 0) }.map_err(|e| format!("Credential Manager: {e}"));
    blob.fill(0);
    r
}

pub fn delete(name: &str) {
    let t = target(name);
    unsafe {
        let _ = CredDeleteW(PCWSTR(t.as_ptr()), CRED_TYPE_GENERIC, None);
    }
}

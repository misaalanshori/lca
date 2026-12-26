//! NFR-14 on Windows: replace a file's inherited DACL with one explicit entry
//! granting only the current user full control, so the file is owner-only
//! regardless of the parent directory's permissions.
//!
//! It lives in **this** crate (gh #630) because the grant store writes a file
//! that carries the user's own decisions and had no such treatment: `lca-tools`
//! owns the *capability* credential files, and it re-exports this one function
//! so both writers use one ACE sequence rather than two that can drift. The
//! crate root keeps `deny(unsafe_code)`; this module is the documented
//! exemption (as `lca-tools`' pty module is for that crate).
//!
//! `unsafe` is required because the Win32 security API is FFI. Every handle and
//! buffer is released on every path, and the SID buffer outlives the ACE that
//! points into it.

use std::os::windows::ffi::OsStrExt;
use std::ptr;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    EXPLICIT_ACCESS_W, NO_MULTIPLE_TRUSTEE, SE_FILE_OBJECT, SET_ACCESS, SetEntriesInAclW,
    SetNamedSecurityInfoW, TRUSTEE_IS_SID, TRUSTEE_IS_USER, TRUSTEE_W,
};
use windows_sys::Win32::Security::{
    ACL, DACL_SECURITY_INFORMATION, GetTokenInformation, NO_INHERITANCE,
    PROTECTED_DACL_SECURITY_INFORMATION, SUB_CONTAINERS_AND_OBJECTS_INHERIT, TOKEN_QUERY,
    TOKEN_USER, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::FILE_ALL_ACCESS;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// Apply an owner-only DACL to `path`.
pub fn set_owner_only(path: &std::path::Path) -> Result<(), String> {
    // SAFETY: the calls below are the documented Win32 sequence for
    // setting a file DACL. `token` is closed and `acl` is freed on every
    // exit; `buffer` (which owns the SID the ACE points at) lives until
    // the end of the block, after `SetEntriesInAclW` has copied the SID.
    unsafe {
        let mut token: HANDLE = ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(format!(
                "OpenProcessToken failed: {}",
                std::io::Error::last_os_error()
            ));
        }

        let mut len = 0u32;
        GetTokenInformation(token, TokenUser, ptr::null_mut(), 0, &mut len);
        if len == 0 {
            CloseHandle(token);
            return Err(format!(
                "GetTokenInformation size failed: {}",
                std::io::Error::last_os_error()
            ));
        }
        let mut buffer = vec![0u64; len.div_ceil(8) as usize];
        if GetTokenInformation(token, TokenUser, buffer.as_mut_ptr().cast(), len, &mut len) == 0 {
            CloseHandle(token);
            return Err(format!(
                "GetTokenInformation failed: {}",
                std::io::Error::last_os_error()
            ));
        }
        let sid = (*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid;

        let inheritance = if path.is_dir() {
            SUB_CONTAINERS_AND_OBJECTS_INHERIT
        } else {
            NO_INHERITANCE
        };
        let entry = EXPLICIT_ACCESS_W {
            grfAccessPermissions: FILE_ALL_ACCESS,
            grfAccessMode: SET_ACCESS,
            grfInheritance: inheritance,
            Trustee: TRUSTEE_W {
                pMultipleTrustee: ptr::null_mut(),
                MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
                TrusteeForm: TRUSTEE_IS_SID,
                TrusteeType: TRUSTEE_IS_USER,
                ptstrName: sid.cast::<u16>(),
            },
        };
        let mut acl: *mut ACL = ptr::null_mut();
        let entries = SetEntriesInAclW(1, &entry, ptr::null(), &mut acl);
        CloseHandle(token);
        if entries != 0 {
            return Err(format!("SetEntriesInAclW failed: error {entries}"));
        }

        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let result = SetNamedSecurityInfoW(
            wide.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            acl,
            ptr::null(),
        );
        LocalFree(acl.cast());
        if result != 0 {
            return Err(format!("SetNamedSecurityInfoW failed: error {result}"));
        }
    }
    Ok(())
}

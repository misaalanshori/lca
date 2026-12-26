//! NFR-14 on Windows: the owner-only DACL a written file gets is **verifiable**.
//!
//! The setter lives in the crate (`src/owner_only.rs`) and is shared with
//! `lca-tools`' credential files (gh #630 moved it here so the grant store could
//! use it too). This row asks Windows what it did: `SE_DACL_PROTECTED` means
//! inheritance is off, which is the only cheap, deterministic half of "the file
//! no longer takes the directory's ACL" - the ACEs themselves are checked by the
//! credential path's own row through the same setter.
//!
//! It used to live beside the setter in `lca-tools`; a dependency cannot see
//! another crate's `#[cfg(test)]` items, so the query moved here with the row
//! rather than being made public for a test.
#![cfg(windows)]
#![allow(unsafe_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

/// Whether `path`'s DACL is protected (inheritance disabled). The write sets
/// `PROTECTED_DACL_SECURITY_INFORMATION`, so this is the cheap, verifiable half
/// of "the file no longer inherits the directory ACL".
fn dacl_is_protected(path: &std::path::Path) -> Result<bool, String> {
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{GetNamedSecurityInfoW, SE_FILE_OBJECT};
    use windows_sys::Win32::Security::{
        DACL_SECURITY_INFORMATION, SE_DACL_PROTECTED, SECURITY_DESCRIPTOR,
    };

    // SAFETY: `GetNamedSecurityInfoW` allocates the returned descriptor with
    // `LocalAlloc`, so `LocalFree` below is the matching release for exactly this
    // pointer; `sd` is a `*mut c_void` local, the `wide` path buffer outlives the
    // call, and the field read happens before the free.
    unsafe {
        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut sd: *mut core::ffi::c_void = ptr::null_mut();
        let result = GetNamedSecurityInfoW(
            wide.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            &mut sd,
        );
        if result != 0 {
            return Err(format!("GetNamedSecurityInfoW failed: error {result}"));
        }
        let control = (*sd.cast::<SECURITY_DESCRIPTOR>()).Control;
        LocalFree(sd.cast());
        Ok(control & SE_DACL_PROTECTED != 0)
    }
}

// Verifies: NFR-14, gh #630 - the setter leaves a protected DACL behind, and a
// fresh file from the same directory does not have one (so the assertion is
// about the setter, not about the profile's defaults).
#[test]
fn set_owner_only_protects_the_file() {
    let dir = std::env::temp_dir().join(format!("lca-acl-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    let control = dir.join("untouched.json");
    std::fs::write(&control, b"{}").expect("write");
    let file = dir.join("grants.json");
    std::fs::write(&file, b"{}").expect("write");
    lca_permissions::set_owner_only(&file).expect("set owner-only");
    assert!(
        dacl_is_protected(&file).expect("query DACL"),
        "the DACL must be protected (inheritance off)"
    );
    assert!(
        !dacl_is_protected(&control).expect("query DACL"),
        "a file the setter never touched inherits, which is what the write replaced"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

fn dacl_summary(path: &std::path::Path) -> Result<(u16, u8, u8), String> {
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{GetNamedSecurityInfoW, SE_FILE_OBJECT};
    use windows_sys::Win32::Security::{ACE_HEADER, ACL, DACL_SECURITY_INFORMATION};

    // SAFETY: GetNamedSecurityInfoW allocates the descriptor; GetAce borrows
    // into it while it is live; LocalFree releases it once after the copy.
    unsafe {
        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut dacl: *mut ACL = ptr::null_mut();
        let mut sd: *mut core::ffi::c_void = ptr::null_mut();
        let result = GetNamedSecurityInfoW(
            wide.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            &mut dacl,
            ptr::null_mut(),
            &mut sd,
        );
        if result != 0 {
            return Err(format!("GetNamedSecurityInfoW failed: error {result}"));
        }
        let count = (*dacl).AceCount;
        let mut ace: *mut core::ffi::c_void = ptr::null_mut();
        if windows_sys::Win32::Security::GetAce(dacl, 0, &mut ace) == 0 {
            LocalFree(sd.cast());
            return Err("GetAce failed".to_string());
        }
        let header = *ace.cast::<ACE_HEADER>();
        LocalFree(sd.cast());
        Ok((count, header.AceType, header.AceFlags))
    }
}

#[test]
fn a_private_file_cannot_be_opened_while_it_is_written() {
    let dir = lca_testkit::scratch_path("lca-private-share");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    let path = dir.join("secret.json");
    let handle = lca_permissions::create_private(&path).expect("create_private");
    let err = std::fs::File::open(&path).expect_err("share mode 0 denies another open");
    assert!(
        err.raw_os_error() == Some(32) || err.kind() == std::io::ErrorKind::PermissionDenied,
        "expected a sharing violation, got {err:?}"
    );
    drop(handle);
    std::fs::File::open(&path).expect("opens after close");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_private_file_has_a_protected_list() {
    let dir = lca_testkit::scratch_path("lca-private-dacl");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    let path = dir.join("secret.json");
    let _handle = lca_permissions::create_private(&path).expect("create_private");
    assert!(
        dacl_is_protected(&path).expect("query DACL"),
        "create_private applies a protected owner-only DACL"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_file_made_in_a_private_folder_inherits_only_the_owner() {
    use windows_sys::Win32::Security::INHERITED_ACE;
    let root = lca_testkit::scratch_path("lca-private-folder");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("mkdir");
    let folder = root.join("private");
    lca_permissions::create_private_dir(&folder).expect("create_private_dir");
    let child = folder.join("child.json");
    std::fs::write(&child, b"{}").expect("write child");
    let (count, ace_type, flags) = dacl_summary(&child).expect("query child DACL");
    assert_eq!(count, 1, "only the owner's ACE is inherited");
    assert_eq!(ace_type, 0, "an allow ACE");
    assert_ne!(
        flags & (INHERITED_ACE as u8),
        0,
        "inherited from the folder"
    );
    let _ = std::fs::remove_dir_all(&root);
}

//! The Windows ConPTY implementation: the console, the attribute list, the
//! spawn and the drain-then-close order (gh #629 §4). Split from `pty/mod.rs`
//! at the gate-11 ceiling; the public type and its dispatch are unchanged.

use std::path::Path;

#[cfg(windows)]
pub(super) struct Inner {
    /// Host end of the console input (keystrokes in).
    input: std::fs::File,
    /// Host end of the console output (terminal bytes out).
    output: std::fs::File,
    /// Bytes drained while the console was being closed (gh #629 §4).
    ///
    /// Closing a ConPTY writes the console's remaining frames into the output pipe
    /// **synchronously**, so the close deadlocks unless something is reading. The
    /// drain thread collects what it reads here, `read` serves it before the pipe,
    /// and a caller that waited before reading still gets the child's last output.
    pending: Vec<u8>,
    console: windows_conpty::Console,
    child: windows_conpty::ProcessHandle,
    /// Whole-tree kill, same identity the Job Object path uses. Unconditional: a
    /// session without one has no floor under a killed LCA (gh #617).
    job: crate::ops::windows_job::Job,
}

// ---------------------------------------------------------------------------
// Windows: ConPTY
// ---------------------------------------------------------------------------

#[cfg(windows)]
#[allow(unsafe_code)] // documented crate exemption: ConPTY handles
mod windows_conpty {
    use std::os::windows::io::FromRawHandle;
    use std::path::Path;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Console::{
        COORD, ClosePseudoConsole, CreatePseudoConsole, HPCON, ResizePseudoConsole,
    };
    use windows_sys::Win32::System::Pipes::CreatePipe;
    use windows_sys::Win32::System::Threading::{
        CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DeleteProcThreadAttributeList,
        EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess, INFINITE,
        InitializeProcThreadAttributeList, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE,
        PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOEXW, STARTUPINFOW, TerminateProcess,
        UpdateProcThreadAttribute, WaitForSingleObject,
    };

    /// A pseudo-console. The host owns the input-write and output-read
    /// ends as `File`s; this owns only the console itself.
    pub struct Console {
        hpc: Option<HPCON>,
    }

    impl Console {
        /// Whether the console has already been closed (the close is idempotent).
        pub fn is_closed(&self) -> bool {
            self.hpc.is_none()
        }

        /// Build the console plus the two host-side pipe ends
        /// (input-to-console write, console-output read).
        ///
        /// Every failure path closes the handles it had already created (gh #629
        /// §4): a half-built pseudoconsole used to leak both pipe pairs - two kernel
        /// objects per failed spawn - and on a machine retrying a spawn in a loop
        /// that is a slow handle leak nobody could see.
        pub fn new(rows: u16, cols: u16) -> std::io::Result<(Console, HANDLE, HANDLE)> {
            let mut input_read: HANDLE = std::ptr::null_mut();
            let mut input_write: HANDLE = std::ptr::null_mut();
            let mut output_read: HANDLE = std::ptr::null_mut();
            let mut output_write: HANDLE = std::ptr::null_mut();
            // SAFETY: the four `&mut HANDLE` slots are stack locals initialised to
            // null just above; `CreatePipe` only writes them once it has succeeded, so
            // a failure leaves the nulls and the `last_os_error` branch reads none.
            unsafe {
                if CreatePipe(&mut input_read, &mut input_write, std::ptr::null(), 0) == 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if CreatePipe(&mut output_read, &mut output_write, std::ptr::null(), 0) == 0 {
                    let err = std::io::Error::last_os_error();
                    // The first pair is already ours and nothing will take it.
                    CloseHandle(input_read);
                    CloseHandle(input_write);
                    return Err(err);
                }
            }
            let mut hpc: HPCON = 0;
            let size = COORD {
                X: cols as i16,
                Y: rows as i16,
            };
            // SAFETY: valid pipe handles and a writable HPCON slot; ConPTY
            // duplicates the handles it keeps.
            if unsafe { CreatePseudoConsole(size, input_read, output_write, 0, &mut hpc) } != 0 {
                let err = std::io::Error::last_os_error();
                // All four are still this process's: the console that would have
                // owned two of them was never created (gh #629 §4).
                // SAFETY: the four handles are open and owned here; `hpc` is 0.
                unsafe {
                    CloseHandle(input_read);
                    CloseHandle(input_write);
                    CloseHandle(output_read);
                    CloseHandle(output_write);
                }
                return Err(err);
            }
            // SAFETY: both handles are the ones `CreatePipe` just returned and
            // `CreatePseudoConsole` duplicated a copy of, so closing this process's
            // originals is exactly right - the console keeps its own ends, and the
            // child sees EOF once that console closes.
            unsafe {
                CloseHandle(input_read);
                CloseHandle(output_write);
            }
            Ok((Console { hpc: Some(hpc) }, input_write, output_read))
        }

        /// Resize; the program receives the new buffer size.
        pub fn resize(&self, rows: u16, cols: u16) -> std::io::Result<()> {
            let Some(hpc) = self.hpc else { return Ok(()) };
            // SAFETY: `hpc` is the live `HPCON` this console owns until its `Drop`,
            // and `ResizePseudoConsole` takes the size **by value** as a `COORD`, so
            // there is no pointer into Rust memory for the callee to write through.
            if unsafe {
                ResizePseudoConsole(
                    hpc,
                    COORD {
                        X: cols as i16,
                        Y: rows as i16,
                    },
                )
            } != 0
            {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        }

        /// End the session: closing the console releases the output pipe
        /// so readers see EOF, and conhost signals its clients.
        pub fn close(&mut self) {
            if let Some(hpc) = self.hpc.take() {
                // SAFETY: valid HPCON, closed exactly once (taken above).
                unsafe { ClosePseudoConsole(hpc) };
            }
        }
    }

    // SAFETY: a pseudo-console handle is an owned kernel object usable
    // from any thread; it is only touched through the ConPTY API and
    // closed exactly once in Drop. This keeps the capability engine
    // (and therefore the host store data) Send, which WasiView requires.
    unsafe impl Send for Console {}

    // Gh #571: the `unsafe impl Send` above is a promise about the *fields*, so a
    // field added later (an `Rc`, a `*mut c_void` with no owning rule) must fail
    // to compile rather than quietly break it. A `const` assertion runs at
    // compile time and adds no code.
    const _: fn() = || {
        fn assert_send<T: Send>() {}
        assert_send::<Console>();
        assert_send::<ProcessHandle>();
    };

    impl Drop for Console {
        fn drop(&mut self) {
            self.close();
        }
    }

    /// A spawned console-attached process.
    pub struct ProcessHandle {
        handle: HANDLE,
        pid: u32,
    }

    impl ProcessHandle {
        /// Whether the process has exited, without waiting on it: a
        /// zero-time Wait on the handle answers in microseconds.
        pub fn exited(&self) -> bool {
            // WAIT_OBJECT_0 is zero: the object is signaled.
            // SAFETY: the handle is open for this process's lifetime.
            let signaled = unsafe {
                windows_sys::Win32::System::Threading::WaitForSingleObject(self.handle, 0)
            };
            signaled == 0
        }

        /// The spawned process id, for Job Object attachment.
        pub fn pid(&self) -> Option<u32> {
            (self.pid != 0).then_some(self.pid)
        }

        /// Block until exit; returns the exit code.
        pub fn wait(&mut self) -> i32 {
            // SAFETY: `self.handle` is the process handle this `ProcessHandle` owns
            // and closes in `Drop`; `WaitForSingleObject` and `GetExitCodeProcess`
            // only read it, and `code` is a local `u32` they write.
            unsafe {
                WaitForSingleObject(self.handle, INFINITE);
                let mut code: u32 = 0;
                if GetExitCodeProcess(self.handle, &mut code) != 0 {
                    code as i32
                } else {
                    -1
                }
            }
        }

        /// Terminate the process.
        pub fn kill(&mut self) {
            // SAFETY: valid handle for a process we created.
            unsafe {
                TerminateProcess(self.handle, 1);
                WaitForSingleObject(self.handle, INFINITE);
            }
        }
    }

    // SAFETY: an owned process handle, terminated/waited only through the
    // Win32 process API from any thread; closed exactly once in Drop.
    unsafe impl Send for ProcessHandle {}

    impl Drop for ProcessHandle {
        fn drop(&mut self) {
            // SAFETY: the handle is ours; closed exactly once.
            unsafe { CloseHandle(self.handle) };
        }
    }

    /// A `CreateProcessW` Unicode environment block: the inherited variables
    /// with `envs` merged over them, each `KEY=VALUE` NUL-terminated and the
    /// whole block NUL-terminated. Empty when there are no overrides, so the
    /// caller passes `nullptr` and inherits as before.
    fn environment_block(envs: &[(&str, &str)]) -> Vec<u16> {
        if envs.is_empty() {
            return Vec::new();
        }
        let mut merged: std::collections::BTreeMap<std::ffi::OsString, std::ffi::OsString> =
            std::env::vars_os().collect();
        for (key, value) in envs {
            merged.insert((*key).to_string().into(), (*value).to_string().into());
        }
        let mut block = Vec::new();
        for (key, value) in merged {
            let mut entry = key.to_string_lossy().into_owned();
            entry.push('=');
            entry.push_str(&value.to_string_lossy());
            block.extend(entry.encode_utf16());
            block.push(0);
        }
        block.push(0);
        block
    }

    /// Spawn `program args` in `cwd` attached to `console`, with `envs`
    /// merged over the inherited environment (the same contract as
    /// [`std::process::Command::envs`]).
    pub fn spawn_with_console(
        program: &str,
        args: &[String],
        cwd: &Path,
        console: &Console,
        envs: &[(&str, &str)],
    ) -> std::io::Result<ProcessHandle> {
        let quote = |arg: &str| {
            if arg.contains(' ') || arg.contains('"') {
                format!("\"{}\"", arg.replace('"', "\\\""))
            } else {
                arg.to_string()
            }
        };
        let mut cmdline = format!("\"{program}\"");
        for arg in args {
            cmdline.push(' ');
            cmdline.push_str(&quote(arg));
        }
        let mut cmdline_wide: Vec<u16> = cmdline.encode_utf16().chain(std::iter::once(0)).collect();
        let cwd = crate::process::without_verbatim(cwd);
        let cwd_wide: Vec<u16> = cwd
            .to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();

        let mut attr_size: usize = 0;
        // SAFETY: this is the documented first call of a two-call sequence - a null
        // `lpAttributeList` is legal and makes the API report the size it needs into
        // `attr_size`, writing no list at all.
        unsafe {
            InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut attr_size);
        }
        if attr_size == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut attr_list = vec![0u8; attr_size];
        // Gh #629 §4: the list is a heap block that only
        // `DeleteProcThreadAttributeList` frees, and the two failure returns below
        // skipped it - a leak per failed spawn. A guard makes every path (including
        // a future early `?`) free it exactly once.
        struct AttrListGuard(*mut core::ffi::c_void);
        impl Drop for AttrListGuard {
            fn drop(&mut self) {
                if !self.0.is_null() {
                    // SAFETY: the pointer is the block
                    // `InitializeProcThreadAttributeList` initialised, deleted exactly
                    // once (this guard), after `CreateProcessW` has consumed it.
                    unsafe { DeleteProcThreadAttributeList(self.0) };
                }
            }
        }
        // SAFETY: `attr_list` is sized from `attr_size`, which the two-call probe
        // above measured with a null list, and `InitializeProcThreadAttributeList`
        // writes at most that many bytes into a buffer this function owns.
        if unsafe {
            InitializeProcThreadAttributeList(
                attr_list.as_mut_ptr() as *mut _,
                1,
                0,
                &mut attr_size,
            )
        } == 0
        {
            return Err(std::io::Error::last_os_error());
        }
        let attr_guard = AttrListGuard(attr_list.as_mut_ptr() as *mut core::ffi::c_void);
        // SAFETY: `STARTUPINFOW` is plain-old-data that Win32 documents as
        // zero-initialised before use, and `mem::zeroed` on it produces no invalid
        // bit pattern; the `cb` field is then set explicitly just below.
        let zeroed_startup: STARTUPINFOW = unsafe { std::mem::zeroed() };
        let mut startup = STARTUPINFOEXW {
            StartupInfo: STARTUPINFOW {
                cb: std::mem::size_of::<STARTUPINFOEXW>() as u32,
                ..zeroed_startup
            },
            lpAttributeList: attr_list.as_mut_ptr() as *mut _,
        };
        // The child's std handles must be explicitly invalid, or a parent
        // with redirected stdio (a test harness, a daemon, an editor) leaks
        // those handles into the pty child and its output never reaches the
        // pseudoconsole pipe. Wezterm's `pseudocon` sets exactly this trio
        // for exactly this reason.
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        startup.StartupInfo.hStdInput = INVALID_HANDLE_VALUE;
        startup.StartupInfo.hStdOutput = INVALID_HANDLE_VALUE;
        startup.StartupInfo.hStdError = INVALID_HANDLE_VALUE;
        // PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE takes the HPCON *value*
        // itself as lpValue, with cbSize = sizeof(HPCON). Microsoft's own
        // sample and wezterm's `procthreadattr::set_pty` both pass it this
        // way. Passing the address of a local instead makes
        // UpdateProcThreadAttribute return success while the child is born
        // on a fresh default console - the pty pipe then never receives a
        // byte. That mismatch was the root cause of the Windows pty
        // quarantine; see docs/platform-notes.md.
        let hpc_value = console.hpc.unwrap_or(0);
        // SAFETY: `startup.lpAttributeList` is the block
        // `InitializeProcThreadAttributeList` allocated with room for exactly this
        // one attribute and still owns at this point; `cbSize` is
        // `size_of::<HPCON>()`, the size `PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE`
        // documents; `lpValue` is the `HPCON` **value** (not its address), which
        // that pseudo-attribute requires - a pointer makes the call succeed while
        // the child is born on a fresh console (`docs/platform-notes.md`, the
        // Windows pty quarantine); both out-parameters are optional and passed
        // null. The call writes only into that attribute block.
        let updated = unsafe {
            UpdateProcThreadAttribute(
                startup.lpAttributeList,
                0,
                PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
                hpc_value as *const core::ffi::c_void,
                std::mem::size_of::<HPCON>(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if updated == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut info = PROCESS_INFORMATION::default();
        // An empty override list inherits the parent environment (the
        // documented `lpEnvironment = null` case); otherwise build a merged
        // Unicode block, since `CreateProcessW` replaces rather than merges.
        let mut env_block = environment_block(envs);
        let env_ptr: *const core::ffi::c_void = if env_block.is_empty() {
            std::ptr::null()
        } else {
            env_block.as_mut_ptr() as *const core::ffi::c_void
        };
        // SAFETY: all pointers valid and owned across the call;
        // CreateProcessW may mutate the buffers we own.
        let created = unsafe {
            CreateProcessW(
                std::ptr::null(),
                cmdline_wide.as_mut_ptr(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
                env_ptr,
                cwd_wide.as_ptr(),
                &startup.StartupInfo,
                &mut info,
            )
        };
        // The list is freed by `attr_guard` on every path, including the failure
        // return below (gh #629 §4).
        drop(attr_guard);
        if created == 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: close the thread handle we do not need; the process
        // handle transfers to ProcessHandle below.
        unsafe { CloseHandle(info.hThread) };
        Ok(ProcessHandle {
            handle: info.hProcess,
            pid: info.dwProcessId,
        })
    }

    /// Wrap a raw pipe end as a `File`.
    pub fn file_from_pipe(handle: HANDLE) -> std::fs::File {
        // SAFETY: caller transfers ownership of an open pipe handle.
        unsafe { std::fs::File::from_raw_handle(handle as *mut _) }
    }
}

#[cfg(windows)]
pub(super) fn spawn_impl(
    program: &str,
    args: &[String],
    cwd: &Path,
    rows: u16,
    cols: u16,
    envs: &[(&str, &str)],
) -> std::io::Result<Inner> {
    let (console, input_write, output_read) = windows_conpty::Console::new(rows, cols)?;
    let input = windows_conpty::file_from_pipe(input_write);
    let output = windows_conpty::file_from_pipe(output_read);
    let mut child = windows_conpty::spawn_with_console(program, args, cwd, &console, envs)?;
    // The Job Object *is* this platform's death-of-owner floor (gh #617): closing
    // its handle - which is what process death does - kills the tree. A session
    // without one can outlive LCA, so refuse it here for the same reason
    // `spawn_direct` refuses (gh #322) instead of handing back a session whose tree
    // cannot be killed.
    let Some(job) = child.pid().and_then(crate::ops::windows_job::Job::attach) else {
        child.kill();
        return Err(std::io::Error::other(
            "cannot assign the pty session's process to a Job Object",
        ));
    };
    Ok(Inner {
        input,
        output,
        pending: Vec::new(),
        console,
        child,
        job,
    })
}

/// How much output a close-time drain will hold for the reader (gh #629 §4).
///
/// `ClosePseudoConsole` cannot return until conhost has written everything it holds
/// into the output pipe, so the drain must keep reading for as long as the close
/// runs - there is no "read a little and stop" that is safe. 4 MiB bounds what a
/// long-running child can leave behind when its reader never asked for it; past
/// that, the tail is dropped rather than growing the session's memory without limit.
///
/// ponytail: 4 MiB per session, raise it if a real workload loses a tail it needed.
#[cfg(windows)]
const PENDING_CAP: usize = 4 * 1024 * 1024;

/// Close the console **while draining** its output (gh #629 §4).
///
/// The deadlock this exists for: `ClosePseudoConsole` flushes the console's
/// remaining frames into `output_write` synchronously and returns only when they
/// have been taken. A child that wrote more than the pipe's capacity (64 KiB) and
/// exited before anyone read leaves that pipe full, so the close never returns -
/// and it is called from `wait`, from `kill`, and from `read`'s end-of-stream
/// branch, so every one of those paths could hang the session forever on the very
/// thread the caller needed.
///
/// The reader runs in a scoped thread and hands what it reads back through
/// `pending`, so waiting first and reading after still delivers the tail. The
/// close is idempotent (`hpc.take`), so a second call is a no-op with no thread.
#[cfg(windows)]
/// Bytes the console has already written to `output`, without blocking.
///
/// `None` means the console side is gone (a broken pipe); `Some(0)` means simply
/// nothing yet. The primitive `read_impl` already uses for the same reason.
#[allow(unsafe_code)] // the peek is over an owned pipe end; see the SAFETY note
fn peek_available(reader: &std::fs::File) -> Option<u32> {
    use std::os::windows::io::AsRawHandle;
    let mut available: u32 = 0;
    // SAFETY: the handle belongs to `reader`, which the caller holds for the call;
    // the buffer arguments are optional and passed null; `&mut available` is a local
    // `u32` the API only writes.
    let ok = unsafe {
        windows_sys::Win32::System::Pipes::PeekNamedPipe(
            reader.as_raw_handle(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            &mut available,
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(available)
}

/// Move whatever is available from `reader` into `out`, bounded by
/// [`PENDING_CAP`]. `None` is a broken pipe, `Some(false)` nothing to move.
fn drain_once(reader: &mut &std::fs::File, out: &mut Vec<u8>) -> Option<bool> {
    use std::io::Read as _;
    let available = peek_available(reader)?;
    if available == 0 {
        return Some(false);
    }
    let mut chunk = [0u8; 8192];
    match reader.read(&mut chunk) {
        Ok(0) | Err(_) => None,
        Ok(read) => {
            let room = PENDING_CAP.saturating_sub(out.len());
            out.extend_from_slice(&chunk[..read.min(room)]);
            Some(true)
        }
    }
}

/// Move everything the console has already written into `pending`, without
/// blocking (gh #629 §4).
///
/// The wait path calls this on every poll. A pty child that writes more than the
/// output pipe holds **blocks on its own output and never exits**, so a wait that
/// reads nothing can never observe an exit - and the close that would drain it is
/// only reached after the exit. That deadlock the close-time drain alone cannot fix,
/// which is what CI 47599799657 measured: the row timed out with the child still
/// writing.
fn drain_available(inner: &mut Inner) {
    let Inner {
        output, pending, ..
    } = inner;
    let mut reader: &std::fs::File = output;
    while drain_once(&mut reader, pending) == Some(true) {}
}

#[allow(unsafe_code)] // the peek is over an owned pipe end; see the SAFETY note
pub(super) fn close_console_drained(inner: &mut Inner) {
    use std::sync::atomic::{AtomicBool, Ordering};

    if inner.console.is_closed() {
        return;
    }
    let Inner {
        output,
        console,
        pending,
        ..
    } = inner;
    // Set by the calling thread the instant the close returns. The drainer must
    // **not** wait for EOF: whether the console's write end closes when the close
    // returns is conhost's business, and the first version of this function joined a
    // thread blocked on a read that never came back - the Windows row timed out at
    // 120 s (CI 47595666714). `ClosePseudoConsole` only returns after its flush is
    // complete, so once this flag is set the pipe holds everything there will ever be,
    // and "drain what is available, then stop" is exact.
    let closed = AtomicBool::new(false);
    let sink = std::sync::Mutex::new(Vec::<u8>::new());
    std::thread::scope(|scope| {
        let sink = &sink;
        let closed = &closed;
        scope.spawn(move || {
            let mut reader = &*output;
            loop {
                let moved = {
                    let mut out = sink.lock().unwrap_or_else(|poison| poison.into_inner());
                    drain_once(&mut reader, &mut out)
                };
                match moved {
                    Some(true) => {}
                    // The console side is gone: nothing more can come.
                    None => return,
                    Some(false) => {
                        if closed.load(Ordering::SeqCst) {
                            return;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(2));
                    }
                }
            }
        });
        console.close();
        closed.store(true, Ordering::SeqCst);
    });
    let mut tail = sink.into_inner().unwrap_or_default();
    let room = PENDING_CAP.saturating_sub(pending.len());
    tail.truncate(room);
    pending.extend_from_slice(&tail);
}

#[cfg(windows)]
// The crate exemption for raw handles covers this function the same
// way it covers `windows_conpty`: the peek is over an owned pipe end.
#[allow(unsafe_code)]
pub(super) fn read_impl(inner: &mut Inner, max: usize) -> std::io::Result<Option<Vec<u8>>> {
    // The ConPTY output pipe reaches EOF only when the console is
    // closed, and the console is closed after the child is waited -
    // which callers do after this function reports the end of the
    // stream. A reader waiting for that EOF was therefore waiting on
    // its own next call: every Windows pty consumer deadlocked into a
    // timeout (conformance, the ui panel, the conformance diff all
    // tripped over it). Peek first, so no data is "nothing yet" like
    // the nonblocking master on POSIX, and report the end of the
    // stream when the child has exited and the pipe has drained.
    // Bytes a close-time drain already took off the pipe (gh #629 §4): serve them
    // before the pipe, or a caller that waited first would lose the tail.
    if !inner.pending.is_empty() {
        let take = max.min(inner.pending.len());
        return Ok(Some(inner.pending.drain(..take).collect()));
    }
    use std::os::windows::io::AsRawHandle;
    let mut available: u32 = 0;
    // SAFETY: `inner.output.as_raw_handle()` is this console's live pipe end (held
    // by `inner` for the call), the buffer arguments are optional and passed null,
    // and `&mut available` is a local `u32` the API only writes.
    let ok = unsafe {
        windows_sys::Win32::System::Pipes::PeekNamedPipe(
            inner.output.as_raw_handle() as *mut _,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            &mut available,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        let err = std::io::Error::last_os_error();
        return match err.kind() {
            // Broken pipe: the console side is gone; that is EOF.
            std::io::ErrorKind::BrokenPipe => Ok(None),
            std::io::ErrorKind::UnexpectedEof => Ok(None),
            _ => Err(err),
        };
    }
    if available > 0 {
        let chunk = crate::process::read_up_to(&mut inner.output, max)?;
        return Ok(chunk);
    }
    let exited = inner.child.exited();
    if !exited {
        // Nothing yet: yield the CPU rather than hammering. The
        // ConPTY pump lives in this same process, and a reader in a
        // tight loop on a loaded runner can crowd out the very thread
        // whose output it is waiting for. Two milliseconds is
        // imperceptible to a frame poll.
        std::thread::sleep(std::time::Duration::from_millis(2));
        return Ok(Some(Vec::new()));
    }
    // The child is gone and the pipe is empty - but ConPTY can hold
    // the program's output in its own conversion pipeline until the
    // console goes away, and a fast child (cmd /C echo) exits before
    // anything it wrote reaches the pipe: tests saw only the
    // console's opening escape sequences. Closing the console is the
    // documented flush - wait_impl's comment says it releases the
    // output pipe for exactly this reason - and it is idempotent
    // (hpc.take), so the reader can do it too: the final bytes come
    // out, then the next call reads the EOF that follows.
    //
    // Gh #629 §4: drained, because this close has exactly the deadlock `wait`'s
    // does - the console can be holding more than the pipe will take, and this
    // thread is the one that would have to read it.
    close_console_drained(inner);
    if !inner.pending.is_empty() {
        let take = max.min(inner.pending.len());
        return Ok(Some(inner.pending.drain(..take).collect()));
    }
    crate::process::read_up_to(&mut inner.output, max)
}

#[cfg(windows)]
pub(super) fn write_impl(inner: &mut Inner, bytes: &[u8]) -> std::io::Result<u64> {
    crate::process::write_all(&mut inner.input, bytes)
}

#[cfg(windows)]
pub(super) fn resize_impl(inner: &mut Inner, rows: u16, cols: u16) -> std::io::Result<()> {
    inner.console.resize(rows, cols)
}

#[cfg(windows)]
pub(super) fn wait_impl(inner: &mut Inner) -> std::io::Result<i32> {
    let code = inner.child.wait();
    // Closing the console releases the output pipe so readers see EOF - and it
    // flushes the console's remaining frames into that pipe synchronously, so it
    // runs **while this thread drains** (gh #629 §4). Without that, a child that
    // wrote more than 64 KiB and exited before anyone read deadlocks this call
    // forever.
    close_console_drained(inner);
    Ok(code)
}

#[cfg(windows)]
pub(super) fn try_wait_impl(inner: &mut Inner) -> std::io::Result<Option<i32>> {
    // Keep the pipe moving while polling (gh #629 §4): without this a chatty child
    // blocks on a full output pipe and never exits, so this wait would never observe
    // one. The bytes are kept for the next `read`.
    drain_available(inner);
    // A zero-time wait on the process handle answers in microseconds; once it is
    // signalled, `wait()` returns immediately with the code.
    if inner.child.exited() {
        return Ok(Some(inner.child.wait()));
    }
    Ok(None)
}

#[cfg(windows)]
pub(super) fn kill_impl(inner: &mut Inner) {
    // The job is unconditional now (gh #617): the tree kill is the job kill, and
    // `TerminateJobObject` on an already-empty job is a no-op like the group kill.
    inner.job.kill();
    inner.child.kill();
    // Same drain-then-close rule as `wait_impl` (gh #629 §4): a kill is not a
    // licence to deadlock on a full console pipe.
    close_console_drained(inner);
}

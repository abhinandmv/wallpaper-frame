//! Overlapped named pipe usable from a reader and a writer thread at once, plus the
//! per-user pipe name and security descriptor.
//!
//! Overlapped I/O matters here: on a synchronous handle Windows serialises all I/O on the
//! file object, so a blocked read would also block every write.

use crate::protocol::{read_frame, write_frame};
use serde::{Serialize, de::DeserializeOwned};
use std::ffi::c_void;
use std::io::{self, Read, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{
    GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
    TokenUser,
};
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Pipes::*;
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, OpenProcessToken, WaitForSingleObject,
};
use windows::core::{HSTRING, PCWSTR, PWSTR};

pub(crate) fn raw(h: &OwnedHandle) -> HANDLE {
    HANDLE(h.as_raw_handle())
}

/// Takes ownership of a handle a Win32 call just returned.
pub(crate) fn own(h: HANDLE) -> OwnedHandle {
    // SAFETY: callers pass a valid handle that nothing else owns or closes.
    unsafe { OwnedHandle::from_raw_handle(h.0) }
}

pub(crate) fn io_err(e: windows::core::Error) -> io::Error {
    // HRESULT_FROM_WIN32 keeps the Win32 code in the low 16 bits, which std maps to kinds.
    io::Error::from_raw_os_error(e.code().0 & 0xFFFF)
}

fn is(e: &windows::core::Error, code: WIN32_ERROR) -> bool {
    e.code() == code.to_hresult()
}

fn event() -> io::Result<OwnedHandle> {
    // SAFETY: plain manual-reset, unnamed event.
    unsafe { CreateEventW(None, true, false, PCWSTR::null()) }
        .map(own)
        .map_err(io_err)
}

pub(crate) struct Pipe {
    handle: OwnedHandle,
    write_lock: Mutex<()>,
}

impl Pipe {
    fn h(&self) -> HANDLE {
        raw(&self.handle)
    }

    /// Runs one overlapped operation to completion and returns the bytes transferred.
    fn io(
        &self,
        start: impl FnOnce(*mut OVERLAPPED) -> windows::core::Result<()>,
    ) -> io::Result<usize> {
        let ev = event()?;
        let mut ov = OVERLAPPED {
            hEvent: raw(&ev),
            ..Default::default()
        };
        match start(&mut ov) {
            Ok(()) => {}
            Err(e) if is(&e, ERROR_IO_PENDING) => {}
            Err(e) => return Err(io_err(e)),
        }
        let mut n = 0u32;
        // SAFETY: `ov` stays alive until the operation completes because we wait here.
        unsafe { GetOverlappedResult(self.h(), &ov, &mut n, true) }.map_err(io_err)?;
        Ok(n as usize)
    }

    pub(crate) fn send<T: Serialize>(&self, msg: &T) -> io::Result<()> {
        let _guard = self.write_lock.lock().unwrap_or_else(|p| p.into_inner());
        write_frame(&mut &*self, msg)
    }

    pub(crate) fn recv<T: DeserializeOwned>(&self) -> io::Result<T> {
        read_frame(&mut &*self)
    }

    /// Unframed bytes; only for exercising the peer's frame validation.
    pub(crate) fn send_raw(&self, bytes: &[u8]) -> io::Result<()> {
        let _guard = self.write_lock.lock().unwrap_or_else(|p| p.into_inner());
        (&*self).write_all(bytes)
    }

    /// Server side: create the single instance of a fresh pipe only the current user can open.
    pub(crate) fn create(name: &str) -> io::Result<Pipe> {
        let sddl = format!("D:P(A;;GA;;;SY)(A;;GA;;;{})", current_user_sid()?);
        let mut sd = PSECURITY_DESCRIPTOR::default();
        // SAFETY: valid SDDL string and out pointer; the descriptor is freed below.
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                &HSTRING::from(sddl),
                SDDL_REVISION_1,
                &mut sd,
                None,
            )
        }
        .map_err(io_err)?;
        let sa = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: false.into(),
        };
        // SAFETY: `sa` and its descriptor are valid for the duration of the call.
        let h = unsafe {
            CreateNamedPipeW(
                &HSTRING::from(name),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                64 * 1024,
                64 * 1024,
                0,
                Some(&sa),
            )
        };
        let err = io::Error::last_os_error();
        // SAFETY: `sd` was allocated by LocalAlloc inside the conversion call above.
        unsafe { LocalFree(Some(HLOCAL(sd.0))) };
        if h.is_invalid() {
            return Err(err);
        }
        Ok(Pipe {
            handle: own(h),
            write_lock: Mutex::new(()),
        })
    }

    /// Server side: wait for a client, polling `keep_waiting` every 50 ms.
    /// `Ok(false)` means `keep_waiting` gave up first.
    pub(crate) fn accept(&self, mut keep_waiting: impl FnMut() -> bool) -> io::Result<bool> {
        let ev = event()?;
        let mut ov = OVERLAPPED {
            hEvent: raw(&ev),
            ..Default::default()
        };
        // SAFETY: `ov` outlives the operation: every path below waits for or cancels it.
        match unsafe { ConnectNamedPipe(self.h(), Some(&mut ov)) } {
            Ok(()) => return Ok(true),
            Err(e) if is(&e, ERROR_PIPE_CONNECTED) => return Ok(true),
            Err(e) if is(&e, ERROR_IO_PENDING) => {}
            Err(e) => return Err(io_err(e)),
        }
        let mut n = 0u32;
        loop {
            // SAFETY: valid event handle.
            if unsafe { WaitForSingleObject(raw(&ev), 50) } == WAIT_OBJECT_0 {
                // SAFETY: the operation has completed; `ov` is still alive.
                unsafe { GetOverlappedResult(self.h(), &ov, &mut n, false) }.map_err(io_err)?;
                return Ok(true);
            }
            if !keep_waiting() {
                // SAFETY: cancel then wait, so the kernel is done with `ov` before it drops.
                unsafe {
                    let _ = CancelIoEx(self.h(), Some(&ov));
                    let _ = GetOverlappedResult(self.h(), &ov, &mut n, true);
                }
                return Ok(false);
            }
        }
    }

    pub(crate) fn client_pid(&self) -> io::Result<u32> {
        let mut pid = 0;
        // SAFETY: valid pipe handle and out pointer.
        unsafe { GetNamedPipeClientProcessId(self.h(), &mut pid) }.map_err(io_err)?;
        Ok(pid)
    }

    pub(crate) fn server_pid(&self) -> io::Result<u32> {
        let mut pid = 0;
        // SAFETY: valid pipe handle and out pointer.
        unsafe { GetNamedPipeServerProcessId(self.h(), &mut pid) }.map_err(io_err)?;
        Ok(pid)
    }

    /// Server side: drop the current client and make pending and future I/O fail.
    pub(crate) fn disconnect(&self) {
        // SAFETY: valid pipe handle; failures only mean there was nothing to cancel.
        unsafe {
            let _ = DisconnectNamedPipe(self.h());
            let _ = CancelIoEx(self.h(), None);
        }
    }

    /// Client side: open `name`, retrying while the server is busy or not there yet.
    pub(crate) fn open(name: &str, timeout: Duration) -> io::Result<Pipe> {
        let deadline = Instant::now() + timeout;
        loop {
            // SAFETY: plain CreateFileW; SQOS identification stops the server impersonating us.
            let r = unsafe {
                CreateFileW(
                    &HSTRING::from(name),
                    (GENERIC_READ | GENERIC_WRITE).0,
                    FILE_SHARE_NONE,
                    None,
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                    None,
                )
            };
            match r {
                Ok(h) => {
                    return Ok(Pipe {
                        handle: own(h),
                        write_lock: Mutex::new(()),
                    });
                }
                Err(e)
                    if (is(&e, ERROR_PIPE_BUSY) || is(&e, ERROR_FILE_NOT_FOUND))
                        && Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(e) => return Err(io_err(e)),
            }
        }
    }
}

impl Read for &Pipe {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let h = self.h();
        let len = buf.len().min(u32::MAX as usize);
        // SAFETY: `buf` outlives the operation because `io` waits for completion.
        self.io(|ov| unsafe { ReadFile(h, Some(&mut buf[..len]), None, Some(ov)) })
    }
}

impl Write for &Pipe {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let h = self.h();
        let len = buf.len().min(u32::MAX as usize);
        // SAFETY: `buf` outlives the operation because `io` waits for completion.
        self.io(|ov| unsafe { WriteFile(h, Some(&buf[..len]), None, Some(ov)) })
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn current_user_sid() -> io::Result<String> {
    let mut token = HANDLE::default();
    // SAFETY: pseudo handle of our own process; token is owned right after.
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }.map_err(io_err)?;
    let token = own(token);
    let mut len = 0u32;
    // SAFETY: size query; the expected "buffer too small" error is ignored.
    let _ = unsafe { GetTokenInformation(raw(&token), TokenUser, None, 0, &mut len) };
    let mut buf = vec![0u64; (len as usize).div_ceil(8)];
    // SAFETY: `buf` is at least `len` bytes and 8-byte aligned.
    unsafe {
        GetTokenInformation(
            raw(&token),
            TokenUser,
            Some(buf.as_mut_ptr().cast::<c_void>()),
            len,
            &mut len,
        )
    }
    .map_err(io_err)?;
    // SAFETY: GetTokenInformation(TokenUser) filled `buf` with a TOKEN_USER.
    let user = unsafe { &*buf.as_ptr().cast::<TOKEN_USER>() };
    let mut s = PWSTR::null();
    // SAFETY: the SID points into `buf`, still alive; `s` is freed with LocalFree.
    unsafe { ConvertSidToStringSidW(user.User.Sid, &mut s) }.map_err(io_err)?;
    // SAFETY: `s` is a valid NUL-terminated string from the call above.
    let sid = unsafe { s.to_string() }.map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e));
    // SAFETY: allocated by ConvertSidToStringSidW with LocalAlloc.
    unsafe { LocalFree(Some(HLOCAL(s.0.cast()))) };
    sid
}

/// `\\.\pipe\wallpaper-frame-<user SID>-<random>`; new for every worker launch.
pub(crate) fn new_pipe_name() -> io::Result<String> {
    use std::hash::{BuildHasher, RandomState};
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    // Unguessability is a bonus: the DACL and the client PID check are the actual guards.
    let a = RandomState::new().hash_one((nanos, std::process::id()));
    let b = RandomState::new().hash_one(a);
    Ok(format!(
        r"\\.\pipe\wallpaper-frame-{}-{a:016x}{b:016x}",
        current_user_sid()?
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipe_name_is_per_user_and_random() {
        let a = new_pipe_name().unwrap();
        let b = new_pipe_name().unwrap();
        assert!(a.starts_with(r"\\.\pipe\wallpaper-frame-S-1-"), "{a}");
        assert_ne!(a, b);
    }

    #[test]
    fn first_instance_flag_refuses_a_second_server() {
        let name = new_pipe_name().unwrap();
        let _first = Pipe::create(&name).unwrap();
        assert!(Pipe::create(&name).is_err());
    }

    #[test]
    fn duplex_frames_in_process() {
        let name = new_pipe_name().unwrap();
        let server = std::sync::Arc::new(Pipe::create(&name).unwrap());
        let s2 = server.clone();
        let t = std::thread::spawn(move || {
            assert!(s2.accept(|| true).unwrap());
            let got: String = s2.recv().unwrap();
            s2.send(&format!("{got}!")).unwrap();
        });
        let client = Pipe::open(&name, Duration::from_secs(5)).unwrap();
        assert_eq!(client.server_pid().unwrap(), std::process::id());
        client.send(&"hi".to_string()).unwrap();
        assert_eq!(client.recv::<String>().unwrap(), "hi!");
        t.join().unwrap();
        assert_eq!(server.client_pid().unwrap(), std::process::id());
    }
}

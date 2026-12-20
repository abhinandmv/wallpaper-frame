use std::path::PathBuf;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{FALSE, HANDLE, HWND, LPARAM, RECT, TRUE, WPARAM};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectBasicProcessIdList,
    JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
    TerminateJobObject,
};
use windows::Win32::System::Threading::{
    CREATE_SUSPENDED, CreateProcessW, OpenThread, PROCESS_INFORMATION, ResumeThread,
    STARTUPINFOW, SuspendThread, THREAD_SUSPEND_RESUME, TerminateProcess,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GWL_EXSTYLE, GWL_STYLE, GetWindow, GetWindowLongPtrW,
    GetWindowThreadProcessId, IsWindow, IsWindowVisible, MSG, MsgWaitForMultipleObjects,
    PM_NOREMOVE, PM_QS_SENDMESSAGE, PeekMessageW, PostMessageW, QS_SENDMESSAGE, SWP_FRAMECHANGED,
    SWP_NOACTIVATE, SWP_NOZORDER, SWP_SHOWWINDOW, SetParent, SetWindowLongPtrW, SetWindowPos,
    WM_CLOSE, WS_BORDER, WS_CAPTION, WS_CHILD, WS_DLGFRAME, WS_EX_APPWINDOW, WS_EX_CLIENTEDGE,
    WS_EX_DLGMODALFRAME, WS_EX_NOPARENTNOTIFY, WS_EX_STATICEDGE, WS_EX_TOOLWINDOW,
    WS_EX_WINDOWEDGE, WS_MAXIMIZE, WS_MAXIMIZEBOX, WS_MINIMIZE, WS_MINIMIZEBOX, WS_POPUP,
    WS_SYSMENU, WS_THICKFRAME, WS_VISIBLE,
};
use windows::core::{HSTRING, Owned, PCWSTR, PWSTR};

use crate::{Error, Result, build_command_line};

/// What to run.
#[derive(Clone, Debug)]
pub struct AppSpec {
    /// Absolute path of the program. Started directly, never through a shell
    /// or a PATH search.
    pub exe: PathBuf,
    pub args: Vec<String>,
    /// Working directory; `None` inherits ours.
    pub work_dir: Option<PathBuf>,
    /// How long to wait for the program's window.
    pub window_timeout: Duration,
}

impl AppSpec {
    pub fn new(exe: impl Into<PathBuf>) -> Self {
        AppSpec {
            exe: exe.into(),
            args: Vec::new(),
            work_dir: None,
            window_timeout: Duration::from_secs(15),
        }
    }
}

/// A running program whose window is embedded in a wallpaper window.
/// Dropping it closes the program (see [`AppWallpaper::close`]).
pub struct AppWallpaper {
    job: Option<Owned<HANDLE>>,
    window: HWND,
    bounds: RECT,
    paused: bool,
    /// Threads we suspended, so we resume exactly those.
    suspended: Vec<Owned<HANDLE>>,
}

/// How long `close` lets the program exit by itself before killing the job.
const CLOSE_GRACE: Duration = Duration::from_millis(1500);

impl AppWallpaper {
    /// Starts `spec`, waits for its main window and embeds it into `parent`
    /// at `bounds` (client coordinates of `parent`). On any error everything
    /// that was started is killed.
    pub fn launch(spec: &AppSpec, parent: HWND, bounds: RECT) -> Result<Self> {
        if !spec.exe.is_absolute() || !spec.exe.is_file() {
            return Err(Error::BadSpec("program must be an absolute path to an existing file"));
        }
        if spec.work_dir.as_ref().is_some_and(|d| !d.is_dir()) {
            return Err(Error::BadSpec("working directory does not exist"));
        }
        let exe = spec.exe.to_str().ok_or(Error::BadSpec("program path is not valid Unicode"))?;
        let mut cmd: Vec<u16> = build_command_line(exe, &spec.args)?
            .encode_utf16()
            .chain([0])
            .collect();

        let job = create_kill_on_close_job()?;
        let exe_w = HSTRING::from(spec.exe.as_os_str());
        let dir_w = spec.work_dir.as_ref().map(|d| HSTRING::from(d.as_os_str()));
        let dir = dir_w.as_ref().map_or(PCWSTR::null(), |d| PCWSTR(d.as_ptr()));
        let startup = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            ..Default::default()
        };
        let mut info = PROCESS_INFORMATION::default();
        // SAFETY: all strings are NUL-terminated and outlive the call; `cmd` is
        // a writable buffer as CreateProcessW requires. Started suspended so it
        // cannot spawn children before it is in the job.
        unsafe {
            CreateProcessW(
                &exe_w,
                Some(PWSTR(cmd.as_mut_ptr())),
                None,
                None,
                false,
                CREATE_SUSPENDED,
                None,
                dir,
                &startup,
                &mut info,
            )?
        };
        // SAFETY: CreateProcessW succeeded, so both handles are ours to close.
        let (process, thread) = unsafe { (Owned::new(info.hProcess), Owned::new(info.hThread)) };
        // SAFETY: valid job and process handles.
        if let Err(e) = unsafe { AssignProcessToJobObject(*job, *process) } {
            // SAFETY: the process is ours and has not run a single instruction.
            let _ = unsafe { TerminateProcess(*process, 1) };
            return Err(e.into());
        }
        // SAFETY: the primary thread handle from CreateProcessW.
        unsafe { ResumeThread(*thread) };

        let mut me = AppWallpaper {
            job: Some(job),
            window: HWND::default(),
            bounds,
            paused: false,
            suspended: Vec::new(),
        };
        me.window = me.wait_for_window(spec.window_timeout)?;
        embed(me.window, parent, bounds)?;
        Ok(me)
    }

    /// The embedded window.
    pub fn window(&self) -> HWND {
        self.window
    }

    /// Ids of all processes currently in the job (the program and its children).
    pub fn pid_list(&self) -> Vec<u32> {
        self.job.as_ref().map_or_else(Vec::new, |job| job_pids(**job))
    }

    /// Moves/resizes the window (client coordinates of the parent). While
    /// paused the change is remembered and applied on resume.
    pub fn resize(&mut self, bounds: RECT) -> Result<()> {
        self.bounds = bounds;
        if self.paused {
            return Ok(());
        }
        place(self.window, bounds, false)
    }

    pub fn is_paused(&self) -> bool {
        self.paused
    }

    /// Suspends or resumes every thread of every process in the job.
    pub fn set_paused(&mut self, paused: bool) -> Result<()> {
        if paused == self.paused {
            return Ok(());
        }
        if paused {
            self.suspend_all()?;
            self.paused = true;
            return Ok(());
        }
        for thread in self.suspended.drain(..) {
            // SAFETY: a thread handle we opened with THREAD_SUSPEND_RESUME.
            unsafe { ResumeThread(*thread) };
        }
        self.paused = false;
        place(self.window, self.bounds, false)
    }

    /// Asks the program to close (WM_CLOSE), waits briefly, then kills
    /// whatever is left in the job. Returns `true` if everything exited by
    /// itself. Dropping does the same.
    pub fn close(mut self) -> bool {
        self.shutdown()
    }

    fn shutdown(&mut self) -> bool {
        let Some(job) = self.job.take() else { return true };
        for thread in self.suspended.drain(..) {
            // SAFETY: a thread handle we opened with THREAD_SUSPEND_RESUME.
            unsafe { ResumeThread(*thread) };
        }
        self.paused = false;
        // SAFETY: posting never blocks; a stale handle just fails.
        let asked = unsafe {
            IsWindow(Some(self.window)).as_bool()
                && PostMessageW(Some(self.window), WM_CLOSE, WPARAM(0), LPARAM(0)).is_ok()
        };
        let deadline = Instant::now() + if asked { CLOSE_GRACE } else { Duration::ZERO };
        let mut exited = job_pids(*job).is_empty();
        while !exited && Instant::now() < deadline {
            pump_sent_messages(Duration::from_millis(20));
            exited = job_pids(*job).is_empty();
        }
        // SAFETY: valid job handle. Closing it (drop) would also kill, but this
        // kills now rather than when the last handle to the job goes away.
        let _ = unsafe { TerminateJobObject(*job, 1) };
        exited
    }

    fn suspend_all(&mut self) -> Result<()> {
        let pids = self.pid_list();
        // SAFETY: snapshot of all threads; handle closed by Owned.
        let snap = unsafe { Owned::new(CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0)?) };
        let mut entry = THREADENTRY32 {
            dwSize: size_of::<THREADENTRY32>() as u32,
            ..Default::default()
        };
        // SAFETY: `entry.dwSize` is set as the ToolHelp API requires.
        let mut more = unsafe { Thread32First(*snap, &mut entry) }.is_ok();
        while more {
            if pids.contains(&entry.th32OwnerProcessID) {
                // SAFETY: plain open of a thread id from the snapshot; it may
                // have exited meanwhile, which just fails.
                if let Ok(t) = unsafe { OpenThread(THREAD_SUSPEND_RESUME, false, entry.th32ThreadID) } {
                    // SAFETY: we own `t`; closed by Owned.
                    let t = unsafe { Owned::new(t) };
                    // SAFETY: valid thread handle with suspend rights.
                    if unsafe { SuspendThread(*t) } != u32::MAX {
                        self.suspended.push(t);
                    }
                }
            }
            // SAFETY: same snapshot and entry as above.
            more = unsafe { Thread32Next(*snap, &mut entry) }.is_ok();
        }
        Ok(())
    }

    fn wait_for_window(&self, timeout: Duration) -> Result<HWND> {
        let deadline = Instant::now() + timeout;
        loop {
            let pids = self.pid_list();
            if pids.is_empty() {
                return Err(Error::Exited);
            }
            if let Some(w) = find_main_window(&pids) {
                return Ok(w);
            }
            if Instant::now() >= deadline {
                return Err(Error::NoWindow(timeout));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for AppWallpaper {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn create_kill_on_close_job() -> Result<Owned<HANDLE>> {
    // SAFETY: anonymous job with default security; closed by Owned.
    let job = unsafe { Owned::new(CreateJobObjectW(None, PCWSTR::null())?) };
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: pointer and size describe `limits`, the struct this class expects.
    unsafe {
        SetInformationJobObject(
            *job,
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of_val(&limits) as u32,
        )?
    };
    Ok(job)
}

/// Same layout as JOBOBJECT_BASIC_PROCESS_ID_LIST, with room for many ids.
#[repr(C)]
struct PidList {
    assigned: u32,
    listed: u32,
    ids: [usize; 256],
}

fn job_pids(job: HANDLE) -> Vec<u32> {
    let mut list = PidList { assigned: 0, listed: 0, ids: [0; 256] };
    // SAFETY: pointer and size describe `list`, which matches the C layout.
    let ok = unsafe {
        QueryInformationJobObject(
            Some(job),
            JobObjectBasicProcessIdList,
            (&raw mut list).cast(),
            size_of::<PidList>() as u32,
            None,
        )
    };
    // shortcut: a job with more than 256 processes reports an error here and
    // looks empty; wallpaper programs never get near that.
    if ok.is_err() {
        return Vec::new();
    }
    list.ids[..list.listed as usize].iter().map(|&p| p as u32).collect()
}

struct Search<'a> {
    pids: &'a [u32],
    found: Option<HWND>,
}

/// A visible, unowned top-level window that is not a tool window and belongs
/// to one of `pids`.
fn find_main_window(pids: &[u32]) -> Option<HWND> {
    unsafe extern "system" fn visit(hwnd: HWND, lparam: LPARAM) -> windows::core::BOOL {
        // SAFETY: lparam is the &mut Search passed below, alive for the call.
        let search = unsafe { &mut *(lparam.0 as *mut Search) };
        let mut pid = 0;
        // SAFETY: plain queries on a window handle EnumWindows gave us.
        let candidate = unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            search.pids.contains(&pid)
                && IsWindowVisible(hwnd).as_bool()
                && GetWindow(hwnd, GW_OWNER).is_err()
                && GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 == 0
        };
        if candidate {
            search.found = Some(hwnd);
            return FALSE;
        }
        TRUE
    }
    let mut search = Search { pids, found: None };
    // SAFETY: the callback only uses `search` during this call. It returns
    // FALSE to stop early, which EnumWindows reports as an error; ignore it.
    let _ = unsafe { EnumWindows(Some(visit), LPARAM(&raw mut search as isize)) };
    search.found
}

fn embed(window: HWND, parent: HWND, bounds: RECT) -> Result<()> {
    let drop_style = WS_POPUP | WS_CAPTION | WS_THICKFRAME | WS_SYSMENU | WS_MINIMIZEBOX
        | WS_MAXIMIZEBOX | WS_BORDER | WS_DLGFRAME | WS_MINIMIZE | WS_MAXIMIZE;
    let drop_ex = WS_EX_APPWINDOW | WS_EX_WINDOWEDGE | WS_EX_CLIENTEDGE | WS_EX_DLGMODALFRAME
        | WS_EX_STATICEDGE;
    // SAFETY: style changes on a live window; Windows allows this cross-process.
    // Child style must be set before SetParent, per its documentation.
    unsafe {
        let style = GetWindowLongPtrW(window, GWL_STYLE) as u32;
        let style = (style & !drop_style.0) | WS_CHILD.0 | WS_VISIBLE.0;
        SetWindowLongPtrW(window, GWL_STYLE, style as isize);
        let ex = GetWindowLongPtrW(window, GWL_EXSTYLE) as u32;
        // NOPARENTNOTIFY: otherwise the program's exit would block on a
        // WM_PARENTNOTIFY sent to our (possibly busy) thread.
        let ex = (ex & !drop_ex.0) | WS_EX_TOOLWINDOW.0 | WS_EX_NOPARENTNOTIFY.0;
        SetWindowLongPtrW(window, GWL_EXSTYLE, ex as isize);
        SetParent(window, Some(parent))?;
    }
    place(window, bounds, true)
}

fn place(window: HWND, b: RECT, frame_changed: bool) -> Result<()> {
    let mut flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW;
    if frame_changed {
        flags |= SWP_FRAMECHANGED;
    }
    // SAFETY: positions a window handle; a dead window just fails.
    unsafe { SetWindowPos(window, None, b.left, b.top, b.right - b.left, b.bottom - b.top, flags)? };
    Ok(())
}

/// Waits up to `wait`, answering messages other threads *send* to us (such
/// as the closing program's) without touching our posted-message queue.
fn pump_sent_messages(wait: Duration) {
    let mut msg = MSG::default();
    // SAFETY: waiting with no handles; PeekMessage with PM_NOREMOVE only
    // dispatches inbound sent messages, leaving the caller's queue intact.
    unsafe {
        MsgWaitForMultipleObjects(None, false, wait.as_millis() as u32, QS_SENDMESSAGE);
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE | PM_QS_SENDMESSAGE);
    }
}

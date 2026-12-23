//! UI side: launch, contain, watch and restart the worker.

use crate::link::{HEARTBEAT_ARG, PARENT_ARG, PIPE_ARG};
use crate::pipe::{Pipe, io_err, new_pipe_name, own, raw};
use crate::protocol::{Command, Hello, Report};
use std::collections::{BTreeMap, VecDeque};
use std::io::{self, Write};
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Diagnostics::Debug::{MiniDumpWithThreadInfo, MiniDumpWriteDump};
use windows::Win32::System::JobObjects::*;
use windows::Win32::System::Threading::*;
use windows::core::{HSTRING, PCWSTR, PWSTR};

/// How to launch and supervise the worker.
#[derive(Debug, Clone)]
pub struct WorkerSpec {
    pub exe: PathBuf,
    /// Arguments before the pipe arguments the supervisor appends.
    pub args: Vec<String>,
    pub heartbeat_interval: Duration,
    /// No frame from the worker for this long → it is hung and gets restarted.
    pub heartbeat_timeout: Duration,
    /// Launch → `Ready` must happen within this.
    pub connect_timeout: Duration,
    /// Per-process commit limit for the worker (Job Object), in bytes.
    pub memory_limit: Option<usize>,
    pub backoff_base: Duration,
    pub backoff_max: Duration,
    /// `crash_limit` crashes within `crash_window` → [`Status::Failed`], no more restarts.
    pub crash_limit: usize,
    pub crash_window: Duration,
    /// Where minidumps and `restarts.log` go; `None` disables both.
    pub crash_dir: Option<PathBuf>,
    pub keep_dumps: usize,
    /// Write a minidump of a hung worker before killing it.
    pub dump_on_hang: bool,
}

impl WorkerSpec {
    /// `exe` with defaults suited to the app.
    pub fn new(exe: impl Into<PathBuf>) -> Self {
        WorkerSpec {
            exe: exe.into(),
            args: Vec::new(),
            heartbeat_interval: Duration::from_secs(2),
            heartbeat_timeout: Duration::from_secs(15),
            connect_timeout: Duration::from_secs(20),
            memory_limit: None,
            backoff_base: Duration::from_millis(500),
            backoff_max: Duration::from_secs(30),
            crash_limit: 5,
            crash_window: Duration::from_secs(5 * 60),
            crash_dir: std::env::var_os("LOCALAPPDATA")
                .map(|d| Path::new(&d).join("wallpaper-frame").join("crashes")),
            keep_dumps: 5,
            dump_on_hang: true,
        }
    }

    /// This same exe, started with `--worker`.
    pub fn current_exe() -> io::Result<Self> {
        let mut spec = Self::new(std::env::current_exe()?);
        spec.args.push("--worker".into());
        Ok(spec)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Starting,
    Running,
    /// Waiting out the backoff after crash number `attempt` within the crash window.
    Restarting {
        attempt: u32,
        reason: String,
    },
    Stopped,
    /// Gave up (crash loop, protocol mismatch, exe won't start). [`Supervisor::restart`] retries.
    Failed {
        reason: String,
    },
}

enum Msg {
    Restart,
    Shutdown(Duration),
    Detach,
    Seen { generation: u64, ready: bool },
    Closed { generation: u64, reason: String },
    Fatal { generation: u64, reason: String },
}

/// Last state-bearing commands, replayed to every new worker.
#[derive(Default)]
struct Replay {
    settings: Option<Command>,
    wallpapers: BTreeMap<String, Command>,
    properties: BTreeMap<String, Command>,
    playback: BTreeMap<String, Command>,
    paused: bool,
}

impl Replay {
    /// Returns false for commands that only make sense to a live worker.
    fn record(&mut self, cmd: &Command) -> bool {
        match cmd {
            Command::ApplySettings { .. } => self.settings = Some(cmd.clone()),
            Command::SetWallpaper { monitor, .. } => {
                _ = self.wallpapers.insert(monitor.clone(), cmd.clone())
            }
            Command::SetProperties { monitor, .. } => {
                _ = self.properties.insert(monitor.clone(), cmd.clone())
            }
            Command::SetPlayback { monitor, .. } => {
                _ = self.playback.insert(monitor.clone(), cmd.clone())
            }
            Command::Pause => self.paused = true,
            Command::Resume => self.paused = false,
            Command::ArrangeWidgets { .. } | Command::Ping { .. } | Command::Shutdown => {
                return false;
            }
        }
        true
    }

    fn commands(&self) -> impl Iterator<Item = &Command> {
        let pause = self.paused.then_some(&Command::Pause);
        self.settings
            .iter()
            .chain(self.wallpapers.values())
            .chain(self.properties.values())
            .chain(self.playback.values())
            .chain(pause)
    }
}

#[derive(Default)]
struct Shared {
    status: Mutex<Option<Status>>,
    /// Sender into the live worker's writer thread; `Some` only after `Ready`.
    conn: Mutex<Option<Sender<Command>>>,
    replay: Mutex<Replay>,
    worker_pid: Mutex<Option<u32>>,
    pipe_name: Mutex<Option<String>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// Owns the worker process. Dropping it closes the job, which kills the worker.
pub struct Supervisor {
    shared: Arc<Shared>,
    control: Sender<Msg>,
    reports: Receiver<Report>,
    statuses: Receiver<Status>,
    thread: Option<JoinHandle<()>>,
}

impl Supervisor {
    pub fn start(spec: WorkerSpec) -> io::Result<Supervisor> {
        let job = new_job(spec.memory_limit)?;
        let shared = Arc::new(Shared::default());
        let (control, rx) = mpsc::channel();
        let (report_tx, reports) = mpsc::channel();
        let (status_tx, statuses) = mpsc::channel();
        let mut monitor = Monitor {
            spec,
            shared: shared.clone(),
            rx,
            tx: control.clone(),
            report_tx,
            status_tx,
            _job: job,
            generation: 0,
        };
        let thread = thread::Builder::new()
            .name("wf-worker-supervisor".into())
            .spawn(move || monitor.run())?;
        Ok(Supervisor {
            shared,
            control,
            reports,
            statuses,
            thread: Some(thread),
        })
    }

    /// Sends to the worker. Settings, wallpapers, properties and pause state are also kept and
    /// replayed after a restart, so they succeed even while no worker is connected.
    pub fn send(&self, cmd: Command) -> io::Result<()> {
        let mut replay = lock(&self.shared.replay);
        let kept = replay.record(&cmd);
        match &*lock(&self.shared.conn) {
            Some(tx) if tx.send(cmd).is_ok() => Ok(()),
            _ if kept => Ok(()),
            _ => Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "worker is not running",
            )),
        }
    }

    pub fn pause(&self) -> io::Result<()> {
        self.send(Command::Pause)
    }

    pub fn resume(&self) -> io::Result<()> {
        self.send(Command::Resume)
    }

    /// Everything the worker reports, heartbeats included, across restarts.
    pub fn reports(&self) -> &Receiver<Report> {
        &self.reports
    }

    /// Every status change, in order.
    pub fn status_changes(&self) -> &Receiver<Status> {
        &self.statuses
    }

    pub fn status(&self) -> Status {
        lock(&self.shared.status)
            .clone()
            .unwrap_or(Status::Starting)
    }

    pub fn worker_pid(&self) -> Option<u32> {
        *lock(&self.shared.worker_pid)
    }

    /// Name of the current worker's pipe (diagnostics and tests).
    pub fn pipe_name(&self) -> Option<String> {
        lock(&self.shared.pipe_name).clone()
    }

    /// Stops the worker gracefully and starts a fresh one; also leaves [`Status::Failed`].
    pub fn restart(&self) {
        let _ = self.control.send(Msg::Restart);
    }

    /// Asks the worker to exit, kills it after `timeout`, and stops supervising.
    pub fn shutdown(&mut self, timeout: Duration) -> Status {
        if let Some(t) = self.thread.take() {
            let _ = self.control.send(Msg::Shutdown(timeout));
            let _ = t.join();
        }
        self.status()
    }
}

impl Drop for Supervisor {
    fn drop(&mut self) {
        if let Some(t) = self.thread.take() {
            // No graceful stop: the job closing is what takes the worker down.
            let _ = self.control.send(Msg::Detach);
            let _ = t.join();
        }
    }
}

enum Outcome {
    Crashed(String),
    Fatal(String),
    Restart,
    Stopped,
    Detached,
}

struct Child {
    process: OwnedHandle,
    pid: u32,
}

impl Child {
    fn exit_code(&self) -> Option<u32> {
        // SAFETY: valid process handle.
        if unsafe { WaitForSingleObject(raw(&self.process), 0) } != WAIT_OBJECT_0 {
            return None;
        }
        let mut code = 0;
        // SAFETY: valid process handle and out pointer.
        unsafe { GetExitCodeProcess(raw(&self.process), &mut code) }.ok()?;
        Some(code)
    }

    fn wait(&self, timeout: Duration) -> Option<u32> {
        // SAFETY: valid process handle.
        unsafe {
            WaitForSingleObject(
                raw(&self.process),
                timeout.as_millis().min(u32::MAX as u128 - 1) as u32,
            )
        };
        self.exit_code()
    }

    fn kill(&self) {
        // SAFETY: valid process handle; failure means it already exited.
        let _ = unsafe { TerminateProcess(raw(&self.process), 1) };
        self.wait(Duration::from_secs(5));
    }
}

struct Monitor {
    spec: WorkerSpec,
    shared: Arc<Shared>,
    rx: Receiver<Msg>,
    tx: Sender<Msg>,
    report_tx: Sender<Report>,
    status_tx: Sender<Status>,
    _job: OwnedHandle,
    generation: u64,
}

impl Monitor {
    fn set_status(&self, s: Status) {
        *lock(&self.shared.status) = Some(s.clone());
        let _ = self.status_tx.send(s);
    }

    fn run(&mut self) {
        let mut crashes: VecDeque<Instant> = VecDeque::new();
        self.set_status(Status::Starting);
        loop {
            let outcome = self.run_once();
            *lock(&self.shared.conn) = None;
            *lock(&self.shared.worker_pid) = None;
            let failed = match outcome {
                Outcome::Detached => return,
                Outcome::Stopped => return self.set_status(Status::Stopped),
                Outcome::Restart => {
                    crashes.clear();
                    self.set_status(Status::Starting);
                    continue;
                }
                Outcome::Fatal(reason) => Some(reason),
                Outcome::Crashed(reason) => {
                    self.log(&format!("worker crashed: {reason}"));
                    let now = Instant::now();
                    crashes.push_back(now);
                    while crashes
                        .front()
                        .is_some_and(|t| now.duration_since(*t) > self.spec.crash_window)
                    {
                        crashes.pop_front();
                    }
                    if crashes.len() >= self.spec.crash_limit {
                        Some(format!(
                            "worker crashed {} times within {:?}; giving up. Last: {reason}",
                            crashes.len(),
                            self.spec.crash_window
                        ))
                    } else {
                        let attempt = crashes.len() as u32;
                        let delay = self
                            .spec
                            .backoff_base
                            .saturating_mul(1 << (attempt - 1).min(16))
                            .min(self.spec.backoff_max);
                        self.set_status(Status::Restarting { attempt, reason });
                        match self.wait_control(Some(delay)) {
                            Some(Outcome::Stopped) => return self.set_status(Status::Stopped),
                            Some(Outcome::Detached) => return,
                            Some(_) => crashes.clear(),
                            None => {}
                        }
                        None
                    }
                }
            };
            if let Some(reason) = failed {
                self.log(&format!("worker failed: {reason}"));
                self.set_status(Status::Failed { reason });
                match self.wait_control(None) {
                    Some(Outcome::Restart) => {
                        crashes.clear();
                        self.set_status(Status::Starting);
                    }
                    Some(Outcome::Stopped) => return self.set_status(Status::Stopped),
                    _ => return,
                }
            }
        }
    }

    /// Waits for a control message while no worker runs. `None` = timed out.
    fn wait_control(&self, timeout: Option<Duration>) -> Option<Outcome> {
        let deadline = timeout.map(|t| Instant::now() + t);
        loop {
            let msg = match deadline {
                Some(d) => match self
                    .rx
                    .recv_timeout(d.saturating_duration_since(Instant::now()))
                {
                    Ok(m) => m,
                    Err(RecvTimeoutError::Timeout) => return None,
                    Err(RecvTimeoutError::Disconnected) => return Some(Outcome::Detached),
                },
                None => self.rx.recv().ok()?,
            };
            match msg {
                Msg::Restart => return Some(Outcome::Restart),
                Msg::Shutdown(_) => return Some(Outcome::Stopped),
                Msg::Detach => return Some(Outcome::Detached),
                _ => {} // stale messages from a dead worker
            }
        }
    }

    fn run_once(&mut self) -> Outcome {
        self.generation += 1;
        let generation = self.generation;
        let launch = (|| -> io::Result<(Pipe, Child)> {
            let name = new_pipe_name()?;
            let pipe = Pipe::create(&name)?;
            *lock(&self.shared.pipe_name) = Some(name.clone());
            let child = spawn(&self.spec, &name, &self._job)?;
            Ok((pipe, child))
        })();
        let (pipe, child) = match launch {
            Ok(v) => v,
            Err(e) => {
                return Outcome::Fatal(format!(
                    "cannot start worker {}: {e}",
                    self.spec.exe.display()
                ));
            }
        };
        *lock(&self.shared.worker_pid) = Some(child.pid);

        // Accept until the client really is our worker; anyone else is disconnected.
        let deadline = Instant::now() + self.spec.connect_timeout;
        let mut early: Option<Outcome> = None;
        loop {
            let accepted = pipe.accept(|| {
                if let Some(o) = self.poll_control(&child, Duration::ZERO) {
                    early = Some(o);
                    return false;
                }
                child.exit_code().is_none() && Instant::now() < deadline
            });
            if let Some(o) = early {
                return o;
            }
            match accepted {
                Ok(true) if pipe.client_pid().ok() == Some(child.pid) => break,
                Ok(true) => {
                    self.log("refused a pipe client that is not the worker");
                    pipe.disconnect();
                }
                Ok(false) | Err(_) => {
                    let why = match child.exit_code() {
                        Some(code) => {
                            format!("worker exited with code {code:#x} before connecting")
                        }
                        None => "worker did not connect in time".into(),
                    };
                    child.kill();
                    return Outcome::Crashed(why);
                }
            }
        }

        let pipe = Arc::new(pipe);
        let (wtx, wrx) = mpsc::channel::<Command>();
        let writer = pipe.clone();
        let reader = pipe.clone();
        let (tx, report_tx) = (self.tx.clone(), self.report_tx.clone());
        let threads = thread::Builder::new()
            .name("wf-worker-writer".into())
            .spawn(move || {
                for cmd in wrx {
                    if writer.send(&cmd).is_err() {
                        break;
                    }
                }
            });
        let threads = threads.and_then(|_| {
            thread::Builder::new()
                .name("wf-worker-reader".into())
                .spawn(move || read_loop(generation, &reader, &tx, &report_tx))
        });
        if let Err(e) = threads {
            child.kill();
            return Outcome::Crashed(format!("cannot start pipe threads: {e}"));
        }

        let outcome = self.watch(generation, &child, &wtx);
        drop(wtx);
        *lock(&self.shared.conn) = None;
        pipe.disconnect();
        if child.exit_code().is_none() {
            child.kill();
        }
        outcome
    }

    /// Handles a control message during a worker's life; `None` for anything else.
    fn poll_control(&self, child: &Child, wait: Duration) -> Option<Outcome> {
        match self.rx.recv_timeout(wait) {
            Ok(Msg::Restart) => {
                self.stop_gracefully(child, Duration::from_secs(3));
                Some(Outcome::Restart)
            }
            Ok(Msg::Shutdown(t)) => {
                self.stop_gracefully(child, t);
                Some(Outcome::Stopped)
            }
            Ok(Msg::Detach) | Err(RecvTimeoutError::Disconnected) => Some(Outcome::Detached),
            _ => None,
        }
    }

    fn stop_gracefully(&self, child: &Child, timeout: Duration) {
        if let Some(tx) = &*lock(&self.shared.conn) {
            let _ = tx.send(Command::Shutdown);
        }
        if child.wait(timeout).is_none() {
            self.log("worker ignored shutdown; terminating");
            child.kill();
        }
    }

    fn watch(&self, generation: u64, child: &Child, wtx: &Sender<Command>) -> Outcome {
        let mut ready = false;
        let mut last_seen = Instant::now();
        loop {
            let msg = match self.rx.recv_timeout(Duration::from_millis(100)) {
                Ok(m) => Some(m),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return Outcome::Detached,
            };
            match msg {
                Some(Msg::Seen {
                    generation: g,
                    ready: r,
                }) if g == generation => {
                    last_seen = Instant::now();
                    if r && !ready {
                        ready = true;
                        let replay = lock(&self.shared.replay);
                        for cmd in replay.commands() {
                            let _ = wtx.send(cmd.clone());
                        }
                        *lock(&self.shared.conn) = Some(wtx.clone());
                        drop(replay);
                        self.set_status(Status::Running);
                    }
                }
                Some(Msg::Closed {
                    generation: g,
                    reason,
                }) if g == generation => {
                    // Give an exiting worker a moment so we can report its exit code.
                    return Outcome::Crashed(match child.wait(Duration::from_secs(2)) {
                        Some(code) => format!("worker exited with code {code:#x} ({reason})"),
                        None => format!("connection lost: {reason}"),
                    });
                }
                Some(Msg::Fatal {
                    generation: g,
                    reason,
                }) if g == generation => return Outcome::Fatal(reason),
                Some(Msg::Restart) => {
                    self.stop_gracefully(child, Duration::from_secs(3));
                    return Outcome::Restart;
                }
                Some(Msg::Shutdown(t)) => {
                    self.stop_gracefully(child, t);
                    return Outcome::Stopped;
                }
                Some(Msg::Detach) => return Outcome::Detached,
                _ => {}
            }
            if let Some(code) = child.exit_code() {
                return Outcome::Crashed(format!("worker exited with code {code:#x}"));
            }
            let limit = if ready {
                self.spec.heartbeat_timeout
            } else {
                self.spec.connect_timeout
            };
            if last_seen.elapsed() > limit {
                let what = if ready {
                    "no heartbeat"
                } else {
                    "no handshake"
                };
                let mut reason = format!("{what} for {:?}; worker hung", last_seen.elapsed());
                if self.spec.dump_on_hang
                    && let Some(dir) = &self.spec.crash_dir
                {
                    match write_dump(dir, child, self.spec.keep_dumps) {
                        Ok(p) => reason += &format!("; dump at {}", p.display()),
                        Err(e) => reason += &format!("; dump failed: {e}"),
                    }
                }
                child.kill();
                return Outcome::Crashed(reason);
            }
        }
    }

    /// Appends to `restarts.log` in the crash dir (truncated past 256 KiB).
    fn log(&self, line: &str) {
        let Some(dir) = &self.spec.crash_dir else {
            return;
        };
        let path = dir.join("restarts.log");
        let _ = std::fs::create_dir_all(dir);
        let truncate = std::fs::metadata(&path).is_ok_and(|m| m.len() > 256 * 1024);
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(!truncate)
            .write(true)
            .truncate(truncate)
            .open(&path);
        if let Ok(mut f) = file {
            let secs = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
            let _ = writeln!(f, "{secs} {line}");
        }
    }
}

fn read_loop(generation: u64, pipe: &Pipe, tx: &Sender<Msg>, reports: &Sender<Report>) {
    let result = (|| -> Result<(), String> {
        let hello: Hello = pipe.recv().map_err(|e| format!("handshake failed: {e}"))?;
        if let Err(reason) = hello.check() {
            let _ = tx.send(Msg::Fatal { generation, reason });
            return Ok(());
        }
        pipe.send(&Hello::current())
            .map_err(|e| format!("handshake failed: {e}"))?;
        loop {
            let report: Report = pipe.recv().map_err(|e| e.to_string())?;
            let _ = tx.send(Msg::Seen {
                generation,
                ready: report == Report::Ready,
            });
            let _ = reports.send(report);
        }
    })();
    if let Err(reason) = result {
        let _ = tx.send(Msg::Closed { generation, reason });
    }
}

fn new_job(memory_limit: Option<usize>) -> io::Result<OwnedHandle> {
    // SAFETY: unnamed job with default security.
    let job = own(unsafe { CreateJobObjectW(None, PCWSTR::null()) }.map_err(io_err)?);
    let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    info.BasicLimitInformation.LimitFlags =
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION;
    if let Some(limit) = memory_limit {
        info.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_PROCESS_MEMORY;
        info.ProcessMemoryLimit = limit;
    }
    // SAFETY: `info` is the struct matching JobObjectExtendedLimitInformation, sized correctly.
    unsafe {
        SetInformationJobObject(
            raw(&job),
            JobObjectExtendedLimitInformation,
            (&raw const info).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    }
    .map_err(io_err)?;
    Ok(job)
}

/// MSVC-runtime quoting, so `std::env::args` in the worker gets the exact strings back.
fn quote(arg: &str, out: &mut String) {
    if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
        out.push_str(arg);
        return;
    }
    out.push('"');
    let mut slashes = 0;
    for c in arg.chars() {
        match c {
            '\\' => slashes += 1,
            '"' => {
                out.extend(std::iter::repeat_n('\\', slashes * 2 + 1));
                out.push('"');
                slashes = 0;
            }
            _ => {
                out.extend(std::iter::repeat_n('\\', slashes));
                out.push(c);
                slashes = 0;
            }
        }
    }
    out.extend(std::iter::repeat_n('\\', slashes * 2));
    out.push('"');
}

fn command_line(spec: &WorkerSpec, pipe_name: &str) -> String {
    let hb = spec.heartbeat_interval.as_millis().to_string();
    let parent = std::process::id().to_string();
    let exe = spec.exe.to_string_lossy();
    let tail = [PIPE_ARG, pipe_name, HEARTBEAT_ARG, &hb, PARENT_ARG, &parent];
    let mut line = String::new();
    for a in std::iter::once(exe.as_ref())
        .chain(spec.args.iter().map(String::as_str))
        .chain(tail)
    {
        if !line.is_empty() {
            line.push(' ');
        }
        quote(a, &mut line);
    }
    line
}

/// Starts the worker suspended, puts it in the job, then lets it run.
fn spawn(spec: &WorkerSpec, pipe_name: &str, job: &OwnedHandle) -> io::Result<Child> {
    let mut cmd: Vec<u16> = command_line(spec, pipe_name)
        .encode_utf16()
        .chain([0])
        .collect();
    let si = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut pi = PROCESS_INFORMATION::default();
    // SAFETY: `cmd` is a writable NUL-terminated buffer; `si`/`pi` are valid; no handle inheritance.
    unsafe {
        CreateProcessW(
            &HSTRING::from(spec.exe.as_os_str()),
            Some(PWSTR(cmd.as_mut_ptr())),
            None,
            None,
            false,
            CREATE_SUSPENDED,
            None,
            PCWSTR::null(),
            &si,
            &mut pi,
        )
    }
    .map_err(io_err)?;
    let (process, thread) = (own(pi.hProcess), own(pi.hThread));
    let child = Child {
        process,
        pid: pi.dwProcessId,
    };
    // SAFETY: valid job and process handles.
    if let Err(e) = unsafe { AssignProcessToJobObject(raw(job), raw(&child.process)) } {
        child.kill();
        return Err(io_err(e));
    }
    // SAFETY: valid thread handle of the suspended main thread.
    unsafe { ResumeThread(raw(&thread)) };
    Ok(child)
}

fn write_dump(dir: &Path, child: &Child, keep: usize) -> io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let path = dir.join(format!("worker-{secs}-{}.dmp", child.pid));
    let file = std::fs::File::create(&path)?;
    // SAFETY: full-access process handle from CreateProcess, open file handle.
    let r = unsafe {
        MiniDumpWriteDump(
            raw(&child.process),
            child.pid,
            HANDLE(file.as_raw_handle()),
            MiniDumpWithThreadInfo,
            None,
            None,
            None,
        )
    };
    drop(file);
    if let Err(e) = r {
        let _ = std::fs::remove_file(&path);
        return Err(io_err(e));
    }
    let mut dumps: Vec<_> = std::fs::read_dir(dir)?
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "dmp"))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    dumps.sort();
    for (_, old) in dumps.iter().take(dumps.len().saturating_sub(keep)) {
        let _ = std::fs::remove_file(old);
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting_matches_msvc_rules() {
        let cases = [
            ("plain", "plain"),
            ("", "\"\""),
            ("a b", "\"a b\""),
            ("a\"b", "\"a\\\"b\""),
            (r"C:\x y\", r#""C:\x y\\""#),
        ];
        for (arg, want) in cases {
            let mut s = String::new();
            quote(arg, &mut s);
            assert_eq!(s, want, "{arg}");
        }
    }

    #[test]
    fn replay_keeps_latest_per_monitor() {
        let mut r = Replay::default();
        let wp = |m: &str, p: &str| Command::SetWallpaper {
            monitor: m.into(),
            wallpaper: Some(serde_json::json!(p)),
        };
        assert!(r.record(&wp("a", "1")));
        assert!(r.record(&wp("a", "2")));
        assert!(r.record(&wp("b", "3")));
        assert!(r.record(&Command::Pause));
        assert!(!r.record(&Command::Ping { id: 1 }));
        assert!(!r.record(&Command::ArrangeWidgets {
            monitor: "a".into()
        }));
        let got: Vec<_> = r.commands().cloned().collect();
        assert_eq!(got, vec![wp("a", "2"), wp("b", "3"), Command::Pause]);
        r.record(&Command::Resume);
        assert_eq!(r.commands().count(), 2);
    }

    #[test]
    fn replay_keeps_latest_playback_per_monitor_after_wallpapers() {
        let mut r = Replay::default();
        let pb = |m: &str, paused: bool| Command::SetPlayback {
            monitor: m.into(),
            paused,
            muted: false,
            widgets_paused: paused,
        };
        let settings = Command::ApplySettings {
            settings: serde_json::json!({}),
        };
        assert!(r.record(&pb("a", true)));
        assert!(r.record(&pb("b", true)));
        assert!(r.record(&pb("a", false)));
        assert!(r.record(&settings));
        let wp = Command::SetWallpaper {
            monitor: "a".into(),
            wallpaper: None,
        };
        assert!(r.record(&wp));
        let got: Vec<_> = r.commands().cloned().collect();
        assert_eq!(got, vec![settings, wp, pb("a", false), pb("b", true)]);
    }
}

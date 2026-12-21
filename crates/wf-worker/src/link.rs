//! Worker side of the pipe.

use crate::pipe::{Pipe, io_err};
use crate::protocol::{Command, Hello, Report};
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

pub(crate) const PIPE_ARG: &str = "--wf-pipe";
pub(crate) const HEARTBEAT_ARG: &str = "--wf-heartbeat-ms";
pub(crate) const PARENT_ARG: &str = "--wf-parent";

/// True when this process was launched by a [`crate::Supervisor`].
pub fn is_worker_launch() -> bool {
    std::env::args().any(|a| a == PIPE_ARG)
}

fn arg_value(name: &str) -> Option<String> {
    let mut args = std::env::args();
    args.by_ref().find(|a| a == name)?;
    args.next()
}

/// The worker's connection to its supervisor.
///
/// Call [`tick`](Self::tick) from the main/render loop at least once per heartbeat interval:
/// heartbeats are only sent while ticks keep coming, so a hung loop gets the worker restarted
/// even though the heartbeat thread itself is fine. When [`commands`](Self::commands) reports
/// a disconnect, the supervisor is gone: clean up and exit.
pub struct WorkerLink {
    pipe: Arc<Pipe>,
    commands: Receiver<Command>,
    ticked: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
}

impl Drop for WorkerLink {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl WorkerLink {
    /// Connects using the arguments the supervisor put on our command line.
    pub fn connect_from_args() -> io::Result<WorkerLink> {
        Self::connect_from_args_with(Hello::current())
    }

    #[doc(hidden)]
    /// Test hook: handshake with an arbitrary `Hello`.
    pub fn connect_from_args_with(hello: Hello) -> io::Result<WorkerLink> {
        let name = arg_value(PIPE_ARG).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "not launched as a worker (no --wf-pipe)",
            )
        })?;
        let heartbeat = Duration::from_millis(
            arg_value(HEARTBEAT_ARG)
                .and_then(|v| v.parse().ok())
                .unwrap_or(2000),
        );
        let parent = arg_value(PARENT_ARG).and_then(|v| v.parse().ok());
        Self::connect(&name, heartbeat, parent, hello)
    }

    fn connect(
        name: &str,
        heartbeat: Duration,
        parent: Option<u32>,
        hello: Hello,
    ) -> io::Result<WorkerLink> {
        let pipe = Arc::new(Pipe::open(name, Duration::from_secs(10))?);
        if let Some(parent) = parent
            && pipe.server_pid()? != parent
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "pipe server is not our supervisor",
            ));
        }
        pipe.send(&hello)?;
        let theirs: Hello = pipe.recv()?;
        theirs
            .check()
            .map_err(|why| io::Error::new(io::ErrorKind::InvalidData, why))?;
        pipe.send(&Report::Ready)?;

        let (tx, commands) = mpsc::channel();
        let reader = pipe.clone();
        thread::Builder::new()
            .name("wf-worker-link-reader".into())
            .spawn(move || {
                // Ends on pipe break (supervisor gone) or when the link is dropped.
                while let Ok(cmd) = reader.recv::<Command>() {
                    if tx.send(cmd).is_err() {
                        break;
                    }
                }
            })?;

        let ticked = Arc::new(AtomicBool::new(true));
        let stop = Arc::new(AtomicBool::new(false));
        let (beat_pipe, beat_ticked, beat_stop) = (pipe.clone(), ticked.clone(), stop.clone());
        thread::Builder::new()
            .name("wf-worker-heartbeat".into())
            .spawn(move || {
                let mut cpu = CpuSampler::new();
                loop {
                    thread::sleep(heartbeat);
                    if beat_stop.load(Ordering::Relaxed) {
                        break;
                    }
                    if !beat_ticked.swap(false, Ordering::Relaxed) {
                        continue;
                    }
                    let (ram_bytes, cpu_percent) = (ram_bytes(), cpu.sample());
                    if beat_pipe
                        .send(&Report::Heartbeat {
                            ram_bytes,
                            cpu_percent,
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })?;

        Ok(WorkerLink {
            pipe,
            commands,
            ticked,
            stop,
        })
    }

    /// Incoming commands. `recv` failing (disconnected) means the supervisor is gone.
    pub fn commands(&self) -> &Receiver<Command> {
        &self.commands
    }

    pub fn send(&self, report: &Report) -> io::Result<()> {
        self.pipe.send(report)
    }

    /// Marks the main loop as alive; see the type docs.
    pub fn tick(&self) {
        self.ticked.store(true, Ordering::Relaxed);
    }

    #[doc(hidden)]
    /// Test hook: write bytes that bypass framing.
    pub fn send_raw(&self, bytes: &[u8]) -> io::Result<()> {
        self.pipe.send_raw(bytes)
    }
}

fn ram_bytes() -> u64 {
    let mut c = PROCESS_MEMORY_COUNTERS::default();
    // SAFETY: pseudo handle of our own process, correctly sized out struct.
    match unsafe {
        GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut c,
            size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        )
    } {
        Ok(()) => c.WorkingSetSize as u64,
        Err(_) => 0,
    }
}

struct CpuSampler {
    last_cpu: u64,
    last_at: Instant,
    cores: f32,
}

impl CpuSampler {
    fn new() -> Self {
        let cores = thread::available_parallelism().map_or(1, |n| n.get()) as f32;
        CpuSampler {
            last_cpu: cpu_time_100ns().unwrap_or(0),
            last_at: Instant::now(),
            cores,
        }
    }

    /// Percent of the whole machine since the previous sample.
    fn sample(&mut self) -> f32 {
        let Ok(now_cpu) = cpu_time_100ns() else {
            return 0.0;
        };
        let wall = self.last_at.elapsed().as_nanos() as f32 / 100.0;
        let used = now_cpu.saturating_sub(self.last_cpu) as f32;
        self.last_cpu = now_cpu;
        self.last_at = Instant::now();
        if wall <= 0.0 {
            0.0
        } else {
            (used / wall / self.cores * 100.0).min(100.0)
        }
    }
}

fn cpu_time_100ns() -> io::Result<u64> {
    let (mut c, mut e, mut k, mut u) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    // SAFETY: pseudo handle of our own process, valid out pointers.
    unsafe { GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u) }
        .map_err(io_err)?;
    let ft = |f: FILETIME| (u64::from(f.dwHighDateTime) << 32) | u64::from(f.dwLowDateTime);
    Ok(ft(k) + ft(u))
}

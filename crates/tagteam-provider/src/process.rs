#[cfg(any(test, feature = "test-doubles"))]
use std::collections::VecDeque;
use std::ffi::{CString, OsStr, OsString};
use std::fs;
use std::io::{self, Write as _};
use std::os::fd::RawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
#[cfg(any(test, feature = "test-doubles"))]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
#[cfg(any(test, feature = "test-doubles"))]
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use crate::cancel::Cancel;

/// A pid plus its start time, so a recycled pid is never mistaken for the original (§12.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessStamp {
    pub pid: u32,
    pub start: u64,
}

impl ProcessStamp {
    pub fn current() -> io::Result<Self> {
        Self::of(std::process::id())?.ok_or_else(|| io::Error::other("own process not found"))
    }

    /// `pid`'s stamp; `None` when no process has the pid.
    pub fn of(pid: u32) -> io::Result<Option<Self>> {
        Ok(start_of(pid)?.map(|start| Self { pid, start }))
    }

    /// Exact pid and start-time match. Anything undeterminable counts as live.
    pub fn is_live(&self) -> bool {
        self.liveness() != Liveness::Dead
    }

    /// What an exact pid and start-time match finds (§12.6), keeping apart a start time that
    /// could not be read, which `is_live` counts as live (§13.6).
    pub fn liveness(&self) -> Liveness {
        match start_of(self.pid) {
            Ok(Some(start)) if start == self.start => Liveness::Live,
            Ok(_) => Liveness::Dead,
            Err(e) => Liveness::Unknown(e.to_string()),
        }
    }
}

/// A `ProcessStamp`'s holder, by an exact pid and start-time match (§12.6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Liveness {
    /// The pid runs, and it started exactly when the stamp says.
    Live,
    /// No process has the pid, or one that started at another time has it.
    Dead,
    /// The pid's start time could not be read, as an `EPERM` gives for another user's process,
    /// which may be a recycled pid: it counts as live, but may not be (§13.6).
    Unknown(String),
}

/// Field `n` (3 or later) of `/proc/<pid>/stat`, counted after the last `)`; `None` when no
/// process has the pid.
#[cfg(target_os = "linux")]
fn stat_field(pid: u32, n: usize) -> io::Result<Option<u64>> {
    let stat = match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(s) => s,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let after = stat
        .rfind(')')
        .map(|i| &stat[i + 1..])
        .ok_or_else(|| io::Error::other("bad stat"))?;
    // `after` starts at field 3.
    after
        .split_whitespace()
        .nth(n - 3)
        .and_then(|f| f.parse().ok())
        .map(Some)
        .ok_or_else(|| io::Error::other("bad stat"))
}

/// `/proc/<pid>/stat` field 22.
#[cfg(target_os = "linux")]
pub(crate) fn start_of(pid: u32) -> io::Result<Option<u64>> {
    stat_field(pid, 22)
}

/// `/proc/<pid>/stat` field 4. `None` when no process has the pid, or it has no parent.
#[cfg(target_os = "linux")]
pub(crate) fn parent_of(pid: u32) -> io::Result<Option<u32>> {
    Ok(stat_field(pid, 4)?
        .and_then(|p| u32::try_from(p).ok())
        .filter(|p| *p > 0))
}

/// `proc_pidinfo(PROC_PIDTBSDINFO)`; `None` when no process has the pid.
#[cfg(target_os = "macos")]
fn bsd_info(pid: u32) -> io::Result<Option<libc::proc_bsdinfo>> {
    // SAFETY: `proc_bsdinfo` is a C struct of plain integers; the zeroed value is a valid
    // bit pattern for it and is fully overwritten by `proc_pidinfo` below on success.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    // SAFETY: `info` is a correctly sized, writable proc_bsdinfo.
    let n = unsafe {
        libc::proc_pidinfo(
            pid as libc::c_int,
            libc::PROC_PIDTBSDINFO,
            0,
            (&raw mut info).cast(),
            size,
        )
    };
    if n == size {
        return Ok(Some(info));
    }
    let e = io::Error::last_os_error();
    if e.raw_os_error() == Some(libc::ESRCH) {
        Ok(None)
    } else {
        Err(e)
    }
}

/// `proc_pidinfo(PROC_PIDTBSDINFO)` start time, in microseconds.
#[cfg(target_os = "macos")]
pub(crate) fn start_of(pid: u32) -> io::Result<Option<u64>> {
    Ok(bsd_info(pid)?.map(|info| info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec))
}

/// `pbi_ppid` of the same `proc_bsdinfo`. `None` when no process has the pid, or it has no
/// parent.
#[cfg(target_os = "macos")]
pub(crate) fn parent_of(pid: u32) -> io::Result<Option<u32>> {
    Ok(bsd_info(pid)?.map(|info| info.pbi_ppid).filter(|p| *p > 0))
}

/// What to run, and the environment and directory to run it in (§12.3 step 8, §12.5). The
/// child starts from this process's environment: `remove` is applied first, then `set`, so a
/// name in both ends up set.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SpawnSpec {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub set: Vec<(OsString, OsString)>,
    pub remove: Vec<OsString>,
    pub cwd: Option<PathBuf>,
}

/// How a captured child ended (`run_captured`, `run_bounded`). A captured output can hold a
/// secret (`find -w`'s), so `Debug` shows lengths only.
#[derive(Clone, PartialEq, Eq)]
pub enum Captured {
    /// It exited, and both its pipes closed. `code` is its exit code, or `signal` the signal
    /// that ended it.
    Exited {
        code: Option<i32>,
        signal: Option<i32>,
        stdout: Vec<u8>,
        stderr: Vec<u8>,
    },
    /// It ran past the timeout and its group was killed, or it exited but its output stayed
    /// open past the drain grace (a grandchild held a pipe): half an output is never returned.
    TimedOut,
    /// The cancel token was set: its group was killed, or it was never spawned.
    Interrupted(i32),
    /// It could not be spawned, or its wait failed.
    SpawnFailed(String),
}

impl std::fmt::Debug for Captured {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Captured::Exited {
                code,
                signal,
                stdout,
                stderr,
            } => f
                .debug_struct("Exited")
                .field("code", code)
                .field("signal", signal)
                .field("stdout", &format_args!("<{} bytes>", stdout.len()))
                .field("stderr", &format_args!("<{} bytes>", stderr.len()))
                .finish(),
            Captured::TimedOut => f.write_str("TimedOut"),
            Captured::Interrupted(signal) => f.debug_tuple("Interrupted").field(signal).finish(),
            Captured::SpawnFailed(why) => f.debug_tuple("SpawnFailed").field(why).finish(),
        }
    }
}

/// How a child run with its output discarded ended (`run_discarded`). It has no output to hold,
/// and no case for a drain that ran late.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Discarded {
    /// It exited. `code` is its exit code, or `signal` the signal that ended it.
    Exited {
        code: Option<i32>,
        signal: Option<i32>,
    },
    /// It ran past the timeout and its group was killed.
    TimedOut,
    /// The cancel token was set: its group was killed, or it was never spawned.
    Interrupted(i32),
    /// It could not be spawned, or its wait failed.
    SpawnFailed(String),
}

impl From<Captured> for Discarded {
    /// What a captured run's ending says of a discarded one: the output is dropped.
    fn from(c: Captured) -> Self {
        match c {
            Captured::Exited { code, signal, .. } => Discarded::Exited { code, signal },
            Captured::TimedOut => Discarded::TimedOut,
            Captured::Interrupted(signal) => Discarded::Interrupted(signal),
            Captured::SpawnFailed(why) => Discarded::SpawnFailed(why),
        }
    }
}

/// How often a wait under a cancel token looks at it (today's cancel latency). The exit itself
/// wakes the wait at once.
const SLICE: Duration = Duration::from_millis(10);
/// How long a bounded run waits for the output pipes to close once the child has exited: a
/// grandchild that inherited a pipe keeps it open after the child.
pub(crate) const DRAIN_GRACE: Duration = Duration::from_secs(2);

/// What an `ExitWatch` has seen of its child.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Watched {
    /// The child has exited and is still unreaped: its pid names its zombie, and the process
    /// group it leads, until its owner reaps it.
    Exited,
    /// It has not exited yet.
    Pending,
    /// The watch could not tell: `waitid` failed, or its thread could not start or ended without
    /// an answer.
    Failed(String),
}

/// A child's exit, noticed at once without polling (H4): a thread blocks in
/// `waitid(WEXITED | WNOWAIT)` on its pid and reports when it returns. `WNOWAIT` leaves the child
/// unreaped, so its pid cannot be recycled, and a `killpg` of it cannot reach another group, until
/// the owner reaps it. The owner reaps only once `wait` has answered `Exited` or `Failed`, so the
/// thread never waits on a reaped pid.
#[derive(Debug)]
pub struct ExitWatch {
    rx: mpsc::Receiver<Result<(), String>>,
    answer: Option<Watched>,
}

impl ExitWatch {
    /// Starts watching `pid`, an unreaped child of this process.
    pub fn start(pid: u32) -> ExitWatch {
        let (tx, rx) = mpsc::channel();
        let answer = thread::Builder::new()
            .name("exit-watch".into())
            .spawn(move || {
                let _ = tx.send(exited(pid));
            })
            .err()
            .map(|e| Watched::Failed(format!("could not start the exit watch: {e}")));
        ExitWatch { rx, answer }
    }

    /// Waits up to `timeout` for the exit. `Exited` and `Failed` are final, and are answered
    /// again at once. `Duration::MAX` waits until the answer comes.
    pub fn wait(&mut self, timeout: Duration) -> Watched {
        if let Some(answer) = &self.answer {
            return answer.clone();
        }
        let answer = match self.rx.recv_timeout(timeout) {
            Ok(Ok(())) => Watched::Exited,
            Ok(Err(e)) => Watched::Failed(e),
            Err(RecvTimeoutError::Timeout) => return Watched::Pending,
            Err(RecvTimeoutError::Disconnected) => {
                Watched::Failed("the exit watch ended without an answer".into())
            }
        };
        self.answer = Some(answer.clone());
        answer
    }
}

/// Blocks until `pid`, a child of this process, has exited, and leaves it unreaped.
fn exited(pid: u32) -> Result<(), String> {
    let pid: libc::id_t = pid;
    loop {
        // SAFETY: `info` is a zeroed `siginfo_t` that `waitid` fills in; WNOWAIT leaves the child
        // waitable, so its owner still reaps it.
        let rc = unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            libc::waitid(libc::P_PID, pid, &mut info, libc::WEXITED | libc::WNOWAIT)
        };
        if rc == 0 {
            return Ok(());
        }
        let e = io::Error::last_os_error();
        if e.kind() != io::ErrorKind::Interrupted {
            return Err(e.to_string());
        }
    }
}

/// The `Command` for `spec`: its program, arguments, environment and directory.
fn command(spec: &SpawnSpec) -> Command {
    let mut cmd = Command::new(&spec.program);
    cmd.args(&spec.args);
    for name in &spec.remove {
        cmd.env_remove(name);
    }
    for (name, value) in &spec.set {
        cmd.env(name, value);
    }
    if let Some(dir) = &spec.cwd {
        cmd.current_dir(dir);
    }
    cmd
}

/// Non-interactive: its own process group, stdin null, stdout and stderr captured, the group
/// killed (`killpg`) on `timeout` or when `cancel` is set (looked at every 10 ms while it waits;
/// the exit is noticed at once). A token already set spawns nothing (§12.5: the wait for the
/// login check is a cancellation point).
pub fn run_captured(spec: &SpawnSpec, timeout: Duration, cancel: &Cancel) -> Captured {
    run_bounded(spec, None, timeout, Some(cancel))
}

/// `run_captured` with an optional stdin, written to the child on a thread of its own, and an
/// optional cancel token: without one, only the exit or the deadline ends the wait.
pub fn run_bounded(
    spec: &SpawnSpec,
    stdin: Option<Vec<u8>>,
    timeout: Duration,
    cancel: Option<&Cancel>,
) -> Captured {
    bounded(spec, stdin, Output::Pipe, timeout, cancel, DRAIN_GRACE)
}

/// `run_captured` for a child whose output nobody wants (D6.2): stdin, stdout and stderr are all
/// null, so it buffers nothing, no drain thread exists, and a descendant that outlives it holds
/// no pipe. Its own process group, and the kill of that group on `timeout` or when `cancel`
/// is set, are `run_captured`'s. A token already set spawns nothing.
pub fn run_discarded(spec: &SpawnSpec, timeout: Duration, cancel: &Cancel) -> Discarded {
    bounded(spec, None, Output::Null, timeout, Some(cancel), DRAIN_GRACE).into()
}

/// Where a bounded child's stdout and stderr go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Output {
    /// Piped, drained on threads, and returned once both close within the grace.
    Pipe,
    /// `/dev/null`: nothing is drained or returned.
    Null,
}

/// The one bounded runner (H4). A token already set spawns nothing. The child leads a process
/// group of its own; its stdin is `stdin`'s bytes, written on a detached thread, or null. On
/// `timeout`, or when `cancel` is set, the whole group is killed and the child reaped. With
/// `Output::Pipe`, both pipes must then close within `grace`, or the run is `TimedOut`: half an
/// output is never returned.
pub(crate) fn bounded(
    spec: &SpawnSpec,
    stdin: Option<Vec<u8>>,
    output: Output,
    timeout: Duration,
    cancel: Option<&Cancel>,
    grace: Duration,
) -> Captured {
    if let Some(signal) = cancel.and_then(Cancel::requested) {
        return Captured::Interrupted(signal);
    }
    let out = || match output {
        Output::Pipe => Stdio::piped(),
        Output::Null => Stdio::null(),
    };
    let mut cmd = command(spec);
    // §14.1: a group of its own, so a Ctrl-C at the terminal never reaches it, and a timeout
    // or a cancel kills whatever it started too. Its stdin is null or a pipe and its output is
    // piped or null, so the background group never stops it for touching the terminal.
    cmd.process_group(0)
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(out())
        .stderr(out());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return Captured::SpawnFailed(e.to_string()),
    };
    if let (Some(bytes), Some(mut pipe)) = (stdin, child.stdin.take()) {
        // A child that stops reading fails the write (`EPIPE`), and one that exits closes the
        // pipe. A descendant that inherits stdin and never reads leaves the writer parked on a
        // full pipe: it costs one thread, as `drain`'s doc accepts.
        thread::spawn(move || {
            let _ = pipe.write_all(&bytes);
        });
    }
    let pipes = match output {
        Output::Pipe => Some((drain(child.stdout.take()), drain(child.stderr.take()))),
        Output::Null => None,
    };
    let exit = ExitWatch::start(child.id());
    let status = match wait_running(&mut Spawned { child, exit }, timeout, cancel) {
        Ok(status) => status,
        Err(ended) => return ended,
    };
    let (stdout, stderr) = match pipes {
        None => (Vec::new(), Vec::new()),
        Some((out, err)) => {
            // The child is reaped now, so its group id may name another group once its last
            // member goes: whatever still holds a pipe is left alone rather than killed by a
            // stale id.
            let until = Instant::now() + grace;
            let both = collect(&out, until, cancel)
                .and_then(|stdout| Ok((stdout, collect(&err, until, cancel)?)));
            match both {
                Ok(both) => both,
                Err(Unfinished::Late) => return Captured::TimedOut,
                Err(Unfinished::Interrupted(signal)) => return Captured::Interrupted(signal),
            }
        }
    };
    Captured::Exited {
        code: status.code(),
        signal: status.signal(),
        stdout,
        stderr,
    }
}

/// What `wait_running` needs from a running child, so its paths are testable.
trait Running {
    /// The exit watch's answer within `timeout`.
    fn watch(&mut self, timeout: Duration) -> Watched;
    /// Whether a kill of the child's group, or of the child alone, was sent.
    fn kill_group(&mut self) -> bool;
    /// Reaps the child, which has exited or been killed.
    fn reap(&mut self) -> io::Result<ExitStatus>;
}

/// A spawned child and the watch on its exit.
struct Spawned {
    child: Child,
    exit: ExitWatch,
}

impl Running for Spawned {
    fn watch(&mut self, timeout: Duration) -> Watched {
        self.exit.wait(timeout)
    }

    fn kill_group(&mut self) -> bool {
        kill_group(&mut self.child)
    }

    fn reap(&mut self) -> io::Result<ExitStatus> {
        self.child.wait()
    }
}

/// Waits for the child to exit, or for the deadline or the token. Without a token it is one wait
/// to the deadline, which the exit ends early; with one, the wait looks at it every `SLICE`. On
/// the deadline or the token, its whole group is killed and, once the watch has seen the child
/// go, the child is reaped; `Err` is then how the run ended. A failed watch kills and reaps the
/// same way and is a `SpawnFailed`. Nothing is reaped before the watch has answered, so its
/// thread never waits on a reaped, recycled pid.
fn wait_running(
    run: &mut dyn Running,
    timeout: Duration,
    cancel: Option<&Cancel>,
) -> Result<ExitStatus, Captured> {
    // A timeout too long to add to the clock is no deadline at all.
    let deadline = Instant::now().checked_add(timeout);
    let ended = loop {
        let left = deadline.map_or(Duration::MAX, |at| {
            at.saturating_duration_since(Instant::now())
        });
        let slice = if cancel.is_some() {
            left.min(SLICE)
        } else {
            left
        };
        match run.watch(slice) {
            Watched::Exited => return run.reap().map_err(|e| Captured::SpawnFailed(e.to_string())),
            Watched::Failed(why) => {
                if run.kill_group() {
                    let _ = run.reap();
                }
                return Err(Captured::SpawnFailed(why));
            }
            Watched::Pending => {}
        }
        if let Some(signal) = cancel.and_then(Cancel::requested) {
            break Captured::Interrupted(signal);
        }
        if deadline.is_some_and(|at| Instant::now() >= at) {
            break Captured::TimedOut;
        }
    };
    // The killed leader becomes a zombie, which the watch sees. Only when no kill could be sent
    // may the child still run, and both waits would block for as long as it does, so then it
    // returns at once; the watch's thread ends by itself when the child exits.
    if run.kill_group() {
        run.watch(Duration::MAX);
        let _ = run.reap();
    }
    Err(ended)
}

/// Kills the child's whole group, without reaping it, and says whether a kill was sent. The
/// child leads the group (`process_group(0)`) and is not reaped yet, so its pid still names that
/// group and no other. `killpg` can fail with the child already gone: on macOS it fails
/// (`EPERM`) once the leader has exited and nothing else is left in its group. Then the child
/// alone is killed, which succeeds on an exited child too. Only when both fail may the child
/// still run.
fn kill_group(child: &mut Child) -> bool {
    let group = child.id() as libc::pid_t;
    // SAFETY: killpg(2) takes two integers and touches no memory of ours.
    let sent = unsafe { libc::killpg(group, libc::SIGKILL) } == 0;
    sent || child.kill().is_ok()
}

#[cfg(test)]
thread_local! {
    /// Drain threads the current thread has started, for the tests that prove there are none.
    static DRAINS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Reads a pipe to its end on a thread and sends what it read. The thread is detached, so a
/// pipe that never closes costs one parked thread, not a hang.
pub(crate) fn drain<R: io::Read + Send + 'static>(pipe: Option<R>) -> mpsc::Receiver<Vec<u8>> {
    #[cfg(test)]
    DRAINS.with(|n| n.set(n.get() + 1));
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut p) = pipe {
            let _ = p.read_to_end(&mut buf);
        }
        let _ = tx.send(buf);
    });
    rx
}

/// Why a pipe's bytes are not all there.
enum Unfinished {
    Late,
    Interrupted(i32),
}

/// The drained bytes, once the pipe closes by `until`. Under a token the wait is sliced, so the
/// token is checked here as in the child's own wait; without one it is a single wait.
fn collect(
    rx: &mpsc::Receiver<Vec<u8>>,
    until: Instant,
    cancel: Option<&Cancel>,
) -> Result<Vec<u8>, Unfinished> {
    let Some(cancel) = cancel else {
        return rx
            .recv_timeout(until.saturating_duration_since(Instant::now()))
            .map_err(|_| Unfinished::Late);
    };
    loop {
        let left = until.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left.min(SLICE)) {
            Ok(bytes) => return Ok(bytes),
            Err(RecvTimeoutError::Disconnected) => return Err(Unfinished::Late),
            Err(RecvTimeoutError::Timeout) => {}
        }
        if let Some(signal) = cancel.requested() {
            return Err(Unfinished::Interrupted(signal));
        }
        if Instant::now() >= until {
            return Err(Unfinished::Late);
        }
    }
}

/// The session: tagteam's foreground process group, stdio inherited, and exactly `inherit`
/// passed without `FD_CLOEXEC` (cleared in `pre_exec`, Decision 3). Every other descriptor
/// tagteam holds is `O_CLOEXEC` (std's default), so no other child ever holds a reservation.
/// `spawn` returns once the child has exec'd, so a signal sent to its pid after that reaches
/// the launch command itself.
pub fn spawn_session(spec: &SpawnSpec, inherit: Option<RawFd>) -> io::Result<Child> {
    spawn_session_with(spec, inherit, Stdio::inherit())
}

/// `spawn_session` with the child's standard output sent to `stdout`.
pub fn spawn_session_with(
    spec: &SpawnSpec,
    inherit: Option<RawFd>,
    stdout: Stdio,
) -> io::Result<Child> {
    let mut cmd = command(spec);
    cmd.stdout(stdout);
    if let Some(fd) = inherit {
        // SAFETY: the closure runs in the forked child before exec, where only
        // async-signal-safe work is allowed: it makes two fcntl(2) calls on an integer and
        // reads errno, and allocates nothing.
        unsafe {
            cmd.pre_exec(move || keep_across_exec(fd));
        }
    }
    cmd.spawn()
}

/// Clears `FD_CLOEXEC` on `fd`, in the child (`spawn_session`).
fn keep_across_exec(fd: RawFd) -> io::Result<()> {
    // SAFETY: fcntl(2) with F_GETFD takes and returns integers.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: as above, with F_SETFD.
    if unsafe { libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// The plain path (§12.1): `exec`; returns only the error. On success this process becomes the
/// launch command, with its pid, its terminal and its exit status.
pub fn exec_command(spec: &SpawnSpec) -> io::Error {
    command(spec).exec()
}

/// `PATH` lookup of `name`: the first executable regular file, as a shell finds it (§12.1).
/// A name with a `/` is not searched for, and an empty `PATH` entry is the current directory.
/// The result is absolute unless `name` itself was a relative path.
pub fn find_on_path(name: &str, path: Option<&OsStr>) -> Option<PathBuf> {
    if name.is_empty() {
        return None;
    }
    if name.contains('/') {
        let p = PathBuf::from(name);
        return executable_file(&p).then_some(p);
    }
    for dir in path?.as_bytes().split(|b| *b == b':') {
        let dir = if dir.is_empty() {
            Path::new(".")
        } else {
            Path::new(OsStr::from_bytes(dir))
        };
        let mut candidate = dir.join(name);
        if candidate.is_relative() {
            match std::env::current_dir() {
                Ok(cwd) => candidate = cwd.join(candidate),
                Err(_) => continue,
            }
        }
        if executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

/// A regular file (symlinks followed) this user may execute, as `access(X_OK)` decides.
fn executable_file(p: &Path) -> bool {
    if !fs::metadata(p).is_ok_and(|m| m.is_file()) {
        return false;
    }
    let Ok(c) = CString::new(p.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: `c` is a NUL-terminated path that outlives the call; access(2) only reads it.
    unsafe { libc::access(c.as_ptr(), libc::X_OK) == 0 }
}

/// §12.5: the child's code, `128 + signal` when a signal ended it.
pub fn exit_code(status: ExitStatus) -> i32 {
    match (status.code(), status.signal()) {
        (Some(code), _) => code,
        (None, Some(signal)) => 128 + signal,
        (None, None) => 1,
    }
}

/// This process's real user ID (`getuid(2)`). D9.2: launchd runs a user's agents in the
/// `gui/<uid>` domain. D9.3: `loginctl` is asked about this uid when `$USER` is unset.
pub fn current_uid() -> u32 {
    // SAFETY: getuid(2) takes no arguments, has no preconditions and cannot fail.
    unsafe { libc::getuid() }
}

/// The port engine tests script (Decision 10). `SystemSpawner` calls `run_captured`.
pub trait ProcessSpawner: Send + Sync {
    fn run_captured(&self, spec: &SpawnSpec, timeout: Duration, cancel: &Cancel) -> Captured;

    /// A run whose output is discarded (D6.2's notifier). `SystemSpawner` nulls all three
    /// streams. The default, for a double that only scripts `run_captured`, runs that and drops
    /// the output.
    fn run_discarded(&self, spec: &SpawnSpec, timeout: Duration, cancel: &Cancel) -> Discarded {
        self.run_captured(spec, timeout, cancel).into()
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SystemSpawner;

impl ProcessSpawner for SystemSpawner {
    fn run_captured(&self, spec: &SpawnSpec, timeout: Duration, cancel: &Cancel) -> Captured {
        run_captured(spec, timeout, cancel)
    }

    fn run_discarded(&self, spec: &SpawnSpec, timeout: Duration, cancel: &Cancel) -> Discarded {
        run_discarded(spec, timeout, cancel)
    }
}

/// Tests: replies in order (a discarded run's too), recording each spec. A token already set answers `Interrupted`, as
/// a real spawn does, and leaves the next reply queued; with no reply left the spawn fails, as
/// a missing launch command would.
#[cfg(any(test, feature = "test-doubles"))]
#[derive(Default)]
pub struct ScriptedSpawner {
    replies: Mutex<VecDeque<Captured>>,
    specs: Mutex<Vec<SpawnSpec>>,
    discards: AtomicUsize,
}

#[cfg(any(test, feature = "test-doubles"))]
impl ScriptedSpawner {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&self, c: Captured) {
        self.replies
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push_back(c);
    }

    /// How many of the recorded runs were `run_discarded`.
    pub fn discards(&self) -> usize {
        self.discards.load(Ordering::SeqCst)
    }

    pub fn specs(&self) -> Vec<SpawnSpec> {
        self.specs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

#[cfg(any(test, feature = "test-doubles"))]
impl ProcessSpawner for ScriptedSpawner {
    fn run_captured(&self, spec: &SpawnSpec, _timeout: Duration, cancel: &Cancel) -> Captured {
        self.specs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(spec.clone());
        if let Some(signal) = cancel.requested() {
            return Captured::Interrupted(signal);
        }
        self.replies
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front()
            .unwrap_or_else(|| Captured::SpawnFailed("no reply scripted".into()))
    }

    /// Records the spec and answers from the same queue as `run_captured`, its output dropped.
    fn run_discarded(&self, spec: &SpawnSpec, timeout: Duration, cancel: &Cancel) -> Discarded {
        self.discards.fetch_add(1, Ordering::SeqCst);
        self.run_captured(spec, timeout, cancel).into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::fs::File;
    use std::io::Read as _;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{PermissionsExt, symlink};

    use crate::fork_guard;

    #[test]
    fn this_process_is_live_and_a_changed_start_is_not() {
        let me = ProcessStamp::current().unwrap();
        assert!(me.is_live());
        assert!(
            !ProcessStamp {
                start: me.start + 1,
                ..me
            }
            .is_live()
        );
    }

    #[test]
    fn of_stamps_a_running_process_as_current_does_and_finds_none_for_a_missing_pid() {
        assert_eq!(
            ProcessStamp::of(std::process::id()).unwrap(),
            Some(ProcessStamp::current().unwrap())
        );
        assert_eq!(ProcessStamp::of(i32::MAX as u32).unwrap(), None);
    }

    #[test]
    fn liveness_tells_a_live_stamp_from_a_dead_one() {
        let me = ProcessStamp::current().unwrap();
        assert_eq!(me.liveness(), Liveness::Live);
        let restarted = ProcessStamp {
            start: me.start + 1,
            ..me
        };
        assert_eq!(restarted.liveness(), Liveness::Dead);
        let gone = ProcessStamp {
            pid: i32::MAX as u32,
            start: 0,
        };
        assert_eq!(gone.liveness(), Liveness::Dead);
        assert!(!gone.is_live());
    }

    #[test]
    fn parent_of_the_current_process_is_its_parent() {
        use crate::liveness::{ProcessProbe, SystemProcessProbe};
        let parent = std::os::unix::process::parent_id();
        assert_eq!(parent_of(std::process::id()).unwrap(), Some(parent));
        assert_eq!(
            SystemProcessProbe.parent_pid(std::process::id()),
            Some(parent)
        );
        assert_eq!(
            parent_of(i32::MAX as u32).unwrap(),
            None,
            "no process has it"
        );
        assert_eq!(SystemProcessProbe.parent_pid(i32::MAX as u32), None);
    }

    #[test]
    fn an_exited_child_is_not_live() {
        let _fork = crate::FORK_GUARD
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let stamp = ProcessStamp {
            pid: child.id(),
            start: 0,
        };
        child.wait().unwrap();
        assert!(!stamp.is_live());
    }

    fn spec(program: &str, args: &[&str]) -> SpawnSpec {
        SpawnSpec {
            program: PathBuf::from(program),
            args: args.iter().map(OsString::from).collect(),
            ..SpawnSpec::default()
        }
    }

    /// `/bin/sh -c script`.
    fn sh(script: &str) -> SpawnSpec {
        spec("/bin/sh", &["-c", script])
    }

    /// A shell that leaves a background grandchild writing `marker` a second later, then waits
    /// 30 s: whatever kills only the shell lets the grandchild write.
    fn with_grandchild(marker: &Path) -> SpawnSpec {
        sh(&format!(
            "(sleep 1; echo alive > '{}') & sleep 30",
            marker.display()
        ))
    }

    /// Waits for a shell to write its pid to `file`.
    fn pid_in(file: &Path) -> libc::pid_t {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let written = fs::read_to_string(file).ok();
            if let Some(pid) = written.and_then(|t| t.trim().parse().ok()) {
                return pid;
            }
            assert!(Instant::now() < deadline, "the shell never wrote its pid");
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn own_group() -> libc::pid_t {
        // SAFETY: getpgrp(2) takes no arguments and cannot fail.
        unsafe { libc::getpgrp() }
    }

    fn group_of(pid: libc::pid_t) -> libc::pid_t {
        // SAFETY: getpgid(2) only reads the process table; `pid` is a child that is still
        // running and not yet reaped, so it names that child and no other process.
        let group = unsafe { libc::getpgid(pid) };
        assert!(group > 0, "getpgid: {}", io::Error::last_os_error());
        group
    }

    #[test]
    fn a_captured_child_returns_its_code_and_both_outputs() {
        let _fork = fork_guard();
        let got = run_captured(
            &sh("printf out; printf err >&2; exit 3"),
            Duration::from_secs(5),
            &Cancel::new(),
        );
        assert_eq!(
            got,
            Captured::Exited {
                code: Some(3),
                signal: None,
                stdout: b"out".to_vec(),
                stderr: b"err".to_vec(),
            }
        );
    }

    #[test]
    fn a_captured_child_killed_by_a_signal_reports_the_signal() {
        let _fork = fork_guard();
        let got = run_captured(&sh("kill -TERM $$"), Duration::from_secs(5), &Cancel::new());
        assert!(
            matches!(
                got,
                Captured::Exited {
                    code: None,
                    signal: Some(15),
                    ..
                }
            ),
            "{got:?}"
        );
    }

    #[test]
    fn a_captured_child_gets_the_spec_s_environment_and_directory() {
        let _fork = fork_guard();
        let d = tempfile::tempdir().unwrap();
        let env = SpawnSpec {
            set: vec![("TAGTEAM_PROBE".into(), "on".into())],
            remove: vec!["PATH".into(), "TAGTEAM_PROBE".into()],
            ..spec("/usr/bin/env", &[])
        };
        let Captured::Exited {
            code: Some(0),
            stdout,
            ..
        } = run_captured(&env, Duration::from_secs(5), &Cancel::new())
        else {
            panic!("env did not run");
        };
        let lines: Vec<&str> = std::str::from_utf8(&stdout).unwrap().lines().collect();
        assert!(
            lines.contains(&"TAGTEAM_PROBE=on"),
            "set wins over remove: {lines:?}"
        );
        assert!(!lines.iter().any(|l| l.starts_with("PATH=")), "{lines:?}");
        let pwd = SpawnSpec {
            cwd: Some(d.path().to_path_buf()),
            ..sh("pwd -P")
        };
        let Captured::Exited { stdout, .. } =
            run_captured(&pwd, Duration::from_secs(5), &Cancel::new())
        else {
            panic!("pwd did not run");
        };
        let canonical = fs::canonicalize(d.path()).unwrap();
        assert_eq!(stdout, format!("{}\n", canonical.display()).into_bytes());
    }

    #[test]
    fn a_captured_child_reads_no_terminal() {
        // stdin is /dev/null: a child that reads it sees end of file at once.
        let _fork = fork_guard();
        let got = run_captured(&sh("cat"), Duration::from_secs(5), &Cancel::new());
        assert!(
            matches!(&got, Captured::Exited { code: Some(0), stdout, .. } if stdout.is_empty()),
            "{got:?}"
        );
    }

    #[test]
    fn a_captured_child_leads_a_process_group_of_its_own() {
        let _fork = fork_guard();
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("pid");
        let script = sh(&format!("echo $$ > '{}'; sleep 1", file.display()));
        let run =
            thread::spawn(move || run_captured(&script, Duration::from_secs(5), &Cancel::new()));
        let pid = pid_in(&file);
        let group = group_of(pid);
        assert!(matches!(
            run.join().unwrap(),
            Captured::Exited { code: Some(0), .. }
        ));
        assert_eq!(group, pid, "the child leads its own group");
        assert_ne!(
            group,
            own_group(),
            "never the caller's, the terminal's foreground group"
        );
    }

    #[test]
    fn a_timeout_kills_the_child_s_whole_group() {
        let _fork = fork_guard();
        let d = tempfile::tempdir().unwrap();
        let marker = d.path().join("alive");
        let started = Instant::now();
        let got = run_captured(
            &with_grandchild(&marker),
            Duration::from_millis(200),
            &Cancel::new(),
        );
        assert_eq!(got, Captured::TimedOut);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "not the shell's 30 s"
        );
        thread::sleep(Duration::from_millis(1500));
        assert!(!marker.exists(), "the grandchild died with its group");
    }

    #[test]
    fn a_cancel_kills_the_child_s_whole_group_and_names_the_signal() {
        let _fork = fork_guard();
        let d = tempfile::tempdir().unwrap();
        let marker = d.path().join("alive");
        let cancel = Cancel::new();
        let signaller = cancel.clone();
        let sender = thread::spawn(move || {
            thread::sleep(Duration::from_millis(200));
            signaller.request(15);
        });
        let started = Instant::now();
        let got = run_captured(&with_grandchild(&marker), Duration::from_secs(30), &cancel);
        sender.join().unwrap();
        assert_eq!(got, Captured::Interrupted(15));
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(
            cancel.requested(),
            Some(15),
            "the wait reads the token, never takes it"
        );
        thread::sleep(Duration::from_millis(1500));
        assert!(!marker.exists(), "the grandchild died with its group");
    }

    #[test]
    fn a_token_already_set_spawns_nothing() {
        let _fork = fork_guard();
        let d = tempfile::tempdir().unwrap();
        let marker = d.path().join("ran");
        let cancel = Cancel::new();
        cancel.request(2);
        let got = run_captured(
            &sh(&format!("echo ran > '{}'", marker.display())),
            Duration::from_secs(5),
            &cancel,
        );
        assert_eq!(got, Captured::Interrupted(2));
        thread::sleep(Duration::from_millis(300));
        assert!(!marker.exists());
    }

    #[test]
    fn a_program_that_cannot_be_spawned_is_a_spawn_failure() {
        let _fork = fork_guard();
        let got = run_captured(
            &spec("/nonexistent/tagteam-probe", &[]),
            Duration::from_secs(5),
            &Cancel::new(),
        );
        assert!(matches!(got, Captured::SpawnFailed(_)), "{got:?}");
    }

    #[test]
    fn output_held_open_past_the_grace_is_never_half_reported() {
        // The shell exits at once, but a grandchild keeps its stdout open for 2 s.
        let _fork = fork_guard();
        let got = capture(
            &sh("sleep 2 & printf partial"),
            Duration::from_secs(5),
            &Cancel::new(),
            Duration::from_millis(200),
        );
        assert_eq!(got, Captured::TimedOut);
    }

    #[test]
    fn a_cancel_while_the_output_drains_is_an_interruption() {
        let _fork = fork_guard();
        let cancel = Cancel::new();
        let signaller = cancel.clone();
        let sender = thread::spawn(move || {
            thread::sleep(Duration::from_millis(200));
            signaller.request(1);
        });
        let started = Instant::now();
        let got = capture(
            &sh("sleep 3 & printf partial"),
            Duration::from_secs(5),
            &cancel,
            Duration::from_secs(5),
        );
        sender.join().unwrap();
        assert_eq!(got, Captured::Interrupted(1));
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    /// The runner as `capture` was, with its grace a parameter; the tests above call it.
    fn capture(spec: &SpawnSpec, timeout: Duration, cancel: &Cancel, grace: Duration) -> Captured {
        bounded(spec, None, Output::Pipe, timeout, Some(cancel), grace)
    }

    /// `pid`, a child of this process, is not reaped yet (running, or a zombie): `waitid` answers
    /// for it, and fails with ECHILD once it is reaped.
    fn unreaped(pid: u32) -> bool {
        // SAFETY: `info` is a zeroed siginfo_t that waitid fills in; WNOHANG and WNOWAIT make it
        // return at once and reap nothing.
        unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            libc::waitid(
                libc::P_PID,
                pid,
                &mut info,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            ) == 0
        }
    }

    /// `f`'s result from a thread of its own, or a panic once `limit` has passed: a wait that only
    /// a tick or a deadline would end fails here instead of hanging.
    fn within<T: Send + 'static>(limit: Duration, f: impl FnOnce() -> T + Send + 'static) -> T {
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let _ = tx.send(f());
        });
        rx.recv_timeout(limit).expect("it did not return in time")
    }

    #[derive(Debug, PartialEq)]
    enum Did {
        Watch(Duration),
        Kill,
        Reap,
    }

    /// A child whose exit-watch answers are scripted, recording what the wait did to it (the role
    /// `security.rs`'s `FakeChild` had).
    struct FakeRun {
        answers: VecDeque<Watched>,
        killable: bool,
        did: Vec<Did>,
    }

    impl FakeRun {
        fn new(answers: Vec<Watched>) -> Self {
            Self {
                answers: answers.into(),
                killable: true,
                did: Vec::new(),
            }
        }
        fn unkillable(mut self) -> Self {
            self.killable = false;
            self
        }
    }

    impl Running for FakeRun {
        fn watch(&mut self, timeout: Duration) -> Watched {
            self.did.push(Did::Watch(timeout));
            self.answers.pop_front().expect("unexpected extra watch")
        }
        fn kill_group(&mut self) -> bool {
            self.did.push(Did::Kill);
            self.killable
        }
        fn reap(&mut self) -> io::Result<ExitStatus> {
            self.did.push(Did::Reap);
            Ok(ExitStatus::from_raw(3 << 8))
        }
    }

    #[test]
    fn an_exit_watch_sees_the_exit_and_leaves_the_child_unreaped() {
        let _fork = fork_guard();
        let mut child = Command::new("/bin/sh")
            .args(["-c", "exit 3"])
            .spawn()
            .unwrap();
        let pid = child.id();
        let mut watch = ExitWatch::start(pid);
        assert_eq!(watch.wait(Duration::from_secs(10)), Watched::Exited);
        assert!(
            unreaped(pid),
            "WNOWAIT: the pid still names the zombie, and its group"
        );
        assert_eq!(
            watch.wait(Duration::ZERO),
            Watched::Exited,
            "Exited stays Exited"
        );
        assert_eq!(
            child.wait().unwrap().code(),
            Some(3),
            "the owner reaps it, status and all"
        );
        assert!(!unreaped(pid));
    }

    #[test]
    fn an_exit_watch_on_a_running_child_is_pending_until_it_ends() {
        let _fork = fork_guard();
        let mut child = Command::new("/bin/sh")
            .args(["-c", "sleep 30"])
            .spawn()
            .unwrap();
        let mut watch = ExitWatch::start(child.id());
        assert_eq!(watch.wait(Duration::from_millis(50)), Watched::Pending);
        child.kill().unwrap();
        assert_eq!(watch.wait(Duration::from_secs(10)), Watched::Exited);
        child.wait().unwrap();
    }

    #[test]
    fn an_exit_watch_on_a_pid_that_is_not_a_child_fails() {
        // waitid: ECHILD. This process is not its own child.
        let mut watch = ExitWatch::start(std::process::id());
        assert!(matches!(
            watch.wait(Duration::from_secs(10)),
            Watched::Failed(_)
        ));
    }

    #[test]
    fn without_a_token_the_wait_asks_the_watch_once_for_the_whole_timeout() {
        // H4: no polling sleep; the exit wakes the one wait.
        let mut run = FakeRun::new(vec![Watched::Exited]);
        let status = wait_running(&mut run, Duration::from_secs(60), None).unwrap();
        assert_eq!(status.code(), Some(3));
        assert!(
            matches!(run.did.as_slice(), [Did::Watch(d), Did::Reap] if *d > Duration::from_secs(59)),
            "{:?}",
            run.did
        );
    }

    #[test]
    fn under_a_token_the_wait_looks_at_it_every_10_ms_and_never_kills_a_child_that_exits() {
        // Replaces security.rs's `a_child_that_exits_in_time_is_left_alone`.
        let mut run = FakeRun::new(vec![Watched::Pending, Watched::Pending, Watched::Exited]);
        let status = wait_running(&mut run, Duration::from_secs(60), Some(&Cancel::new())).unwrap();
        assert_eq!(status.code(), Some(3));
        assert_eq!(run.did.len(), 4, "{:?}", run.did);
        assert!(
            run.did[..3]
                .iter()
                .all(|d| matches!(d, Did::Watch(t) if *t <= SLICE))
        );
        assert_eq!(run.did[3], Did::Reap);
    }

    #[test]
    fn a_set_token_kills_the_group_then_waits_for_the_watch_then_reaps() {
        let cancel = Cancel::new();
        cancel.request(15);
        let mut run = FakeRun::new(vec![Watched::Pending, Watched::Exited]);
        assert_eq!(
            wait_running(&mut run, Duration::from_secs(60), Some(&cancel)).unwrap_err(),
            Captured::Interrupted(15)
        );
        assert_eq!(
            run.did[1..],
            [Did::Kill, Did::Watch(Duration::MAX), Did::Reap]
        );
    }

    #[test]
    fn a_deadline_kills_the_group_then_waits_for_the_watch_then_reaps() {
        // Replaces security.rs's `a_child_past_its_deadline_is_killed_and_reaped`.
        let mut run = FakeRun::new(vec![Watched::Pending, Watched::Exited]);
        assert_eq!(
            wait_running(&mut run, Duration::ZERO, None).unwrap_err(),
            Captured::TimedOut
        );
        assert_eq!(
            run.did,
            [
                Did::Watch(Duration::ZERO),
                Did::Kill,
                Did::Watch(Duration::MAX),
                Did::Reap
            ]
        );
    }

    #[test]
    fn a_child_no_kill_reaches_is_neither_waited_for_nor_reaped() {
        // Replaces security.rs's `a_child_that_cannot_be_killed_is_not_waited_for`: a wait or a
        // reap would block for as long as the child runs.
        let mut past = FakeRun::new(vec![Watched::Pending]).unkillable();
        assert_eq!(
            wait_running(&mut past, Duration::ZERO, None).unwrap_err(),
            Captured::TimedOut
        );
        assert_eq!(past.did, [Did::Watch(Duration::ZERO), Did::Kill]);
        let mut failed = FakeRun::new(vec![Watched::Failed("boom".into())]).unkillable();
        let got = wait_running(&mut failed, Duration::from_secs(60), None);
        assert!(
            matches!(&got, Err(Captured::SpawnFailed(m)) if m.contains("boom")),
            "{got:?}"
        );
        assert_eq!(failed.did[1..], [Did::Kill]);
    }

    #[test]
    fn a_failed_watch_kills_and_reaps_the_child_and_is_a_spawn_failure() {
        // Replaces security.rs's `a_failed_try_wait_kills_and_reaps_the_child`.
        let mut run = FakeRun::new(vec![Watched::Failed("boom".into())]);
        let got = wait_running(&mut run, Duration::from_secs(60), None);
        assert!(
            matches!(&got, Err(Captured::SpawnFailed(m)) if m.contains("boom")),
            "{got:?}"
        );
        assert_eq!(run.did[1..], [Did::Kill, Did::Reap]);
    }

    #[test]
    fn a_timeout_too_long_for_the_clock_is_no_deadline() {
        let _fork = fork_guard();
        let got = within(Duration::from_secs(10), || {
            run_bounded(&sh("exit 0"), None, Duration::MAX, None)
        });
        assert!(
            matches!(got, Captured::Exited { code: Some(0), .. }),
            "{got:?}"
        );
    }

    #[test]
    fn a_child_s_exit_ends_a_bounded_run_without_waiting_out_its_timeout() {
        // H4: with no token the one wait is to the deadline, an hour away; the exit ends it.
        let _fork = fork_guard();
        let got = within(Duration::from_secs(10), || {
            run_bounded(&sh("exit 4"), None, Duration::from_secs(3600), None)
        });
        assert!(
            matches!(got, Captured::Exited { code: Some(4), .. }),
            "{got:?}"
        );
    }

    #[test]
    fn stdin_reaches_a_bounded_child_whole() {
        // 200 KB, past a pipe's buffer: the writer and the drains run beside the wait.
        let _fork = fork_guard();
        let input: Vec<u8> = (0..200_000u32).map(|i| b'a' + (i % 26) as u8).collect();
        let got = run_bounded(
            &sh("cat"),
            Some(input.clone()),
            Duration::from_secs(10),
            None,
        );
        let Captured::Exited {
            code: Some(0),
            stdout,
            ..
        } = got
        else {
            panic!("cat did not run")
        };
        assert!(stdout == input, "{} bytes came back", stdout.len());
    }

    #[test]
    fn a_cancel_interrupts_a_bounded_run_fed_on_stdin_and_kills_its_group() {
        let _fork = fork_guard();
        let d = tempfile::tempdir().unwrap();
        let marker = d.path().join("alive");
        let cancel = Cancel::new();
        let signaller = cancel.clone();
        let sender = thread::spawn(move || {
            thread::sleep(Duration::from_millis(200));
            signaller.request(15);
        });
        let started = Instant::now();
        let got = run_bounded(
            &with_grandchild(&marker),
            Some(b"never read".to_vec()),
            Duration::from_secs(30),
            Some(&cancel),
        );
        sender.join().unwrap();
        assert_eq!(got, Captured::Interrupted(15));
        assert!(started.elapsed() < Duration::from_secs(5));
        thread::sleep(Duration::from_millis(1500));
        assert!(!marker.exists(), "the grandchild died with its group");
    }

    #[test]
    fn a_child_killed_at_its_deadline_is_reaped_before_the_run_returns() {
        let _fork = fork_guard();
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("pid");
        let script = sh(&format!("echo $$ > '{}'; sleep 30", file.display()));
        assert_eq!(
            run_bounded(&script, None, Duration::from_millis(500), None),
            Captured::TimedOut
        );
        assert!(!unreaped(pid_in(&file) as u32), "no zombie is left behind");
    }

    #[test]
    fn a_zombie_leader_s_group_is_killed_through_the_kill_fallback() {
        // H4, H14: the leader has exited and nothing else is in its group. macOS refuses killpg
        // (EPERM); the kill of the zombie is what goes, and the child is still reaped with its code.
        let _fork = fork_guard();
        let mut child = Command::new("/bin/sh")
            .args(["-c", "exit 0"])
            .process_group(0)
            .spawn()
            .unwrap();
        let pid = child.id();
        assert_eq!(
            ExitWatch::start(pid).wait(Duration::from_secs(10)),
            Watched::Exited
        );
        #[cfg(target_os = "macos")]
        // SAFETY: killpg(2) with signal 0 only checks; `pid` is an unreaped child of this process.
        assert_eq!(
            unsafe { libc::killpg(pid as libc::pid_t, 0) },
            -1,
            "killpg alone fails here"
        );
        assert!(kill_group(&mut child), "the kill fallback was sent");
        assert_eq!(child.wait().unwrap().code(), Some(0));
    }

    #[test]
    fn a_session_passes_exactly_the_one_descriptor_it_is_given() {
        let _fork = fork_guard();
        let (keep, other) = (
            File::open("/dev/null").unwrap(),
            File::open("/dev/null").unwrap(),
        );
        let (k, o) = (keep.as_raw_fd(), other.as_raw_fd());
        let inherited = sh(&format!("test -e /dev/fd/{k} && ! test -e /dev/fd/{o}"));
        let status = spawn_session(&inherited, Some(k)).unwrap().wait().unwrap();
        assert!(status.success(), "the child sees {k} and only {k}");
        // SAFETY: fcntl(2) with F_GETFD on a descriptor `keep` owns.
        let flags = unsafe { libc::fcntl(k, libc::F_GETFD) };
        assert_ne!(
            flags & libc::FD_CLOEXEC,
            0,
            "only the child's copy lost FD_CLOEXEC"
        );
        let none = sh(&format!("! test -e /dev/fd/{k} && ! test -e /dev/fd/{o}"));
        let status = spawn_session(&none, None).unwrap().wait().unwrap();
        assert!(
            status.success(),
            "without `inherit`, no descriptor reaches the child"
        );
    }

    #[test]
    fn a_captured_child_inherits_no_launch_reservation() {
        // Decision 3, the counterpart of the session's descriptor test: the login check runs
        // through `run_captured` while the launch holds its reservation, and a check that kept
        // the descriptor would keep the account session-owned for as long as it ran.
        let _fork = fork_guard();
        let d = tempfile::tempdir().unwrap();
        let reservation = crate::reservation::LaunchReservation::create(d.path()).unwrap();
        let fd = reservation.fd();
        let probe = sh(&format!(
            "if test -e /dev/fd/{fd}; then echo held; else echo none; fi"
        ));

        let got = SystemSpawner.run_captured(&probe, Duration::from_secs(5), &Cancel::new());

        assert!(
            matches!(&got, Captured::Exited { code: Some(0), stdout, .. } if stdout == b"none\n"),
            "{got:?}"
        );
        // The probe sees the descriptor where it is passed on.
        let mut session = spawn_session(
            &SpawnSpec {
                args: vec!["-c".into(), format!("test -e /dev/fd/{fd}").into()],
                ..spec("/bin/sh", &[])
            },
            Some(fd),
        )
        .unwrap();
        assert!(session.wait().unwrap().success(), "a session holds {fd}");
    }

    #[test]
    fn a_session_with_a_closed_descriptor_is_not_spawned() {
        let _fork = fork_guard();
        let err = spawn_session(&sh("exit 0"), Some(10_000)).unwrap_err();
        assert_eq!(err.raw_os_error(), Some(libc::EBADF));
    }

    #[test]
    fn a_session_s_stdout_goes_where_it_is_sent() {
        let _fork = fork_guard();
        let mut child = spawn_session_with(&sh("echo out"), None, Stdio::piped()).unwrap();
        let mut out = String::new();
        child
            .stdout
            .take()
            .unwrap()
            .read_to_string(&mut out)
            .unwrap();
        assert!(child.wait().unwrap().success());
        assert_eq!(out, "out\n");
    }

    #[test]
    fn a_session_stays_in_the_caller_s_process_group() {
        // §14.1: `claude` stays in the terminal's foreground group, so a Ctrl-C reaches it.
        let _fork = fork_guard();
        let mut child = spawn_session(&spec("/bin/sleep", &["5"]), None).unwrap();
        let group = group_of(child.id() as libc::pid_t);
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(group, own_group());
    }

    #[test]
    fn a_session_gets_the_spec_s_environment_and_directory() {
        let _fork = fork_guard();
        let d = tempfile::tempdir().unwrap();
        let canonical = fs::canonicalize(d.path()).unwrap();
        let session = SpawnSpec {
            set: vec![("TAGTEAM_PROBE".into(), "on".into())],
            cwd: Some(d.path().to_path_buf()),
            ..sh(&format!(
                "test \"$TAGTEAM_PROBE\" = on && test \"$(pwd -P)\" = '{}'",
                canonical.display()
            ))
        };
        let status = spawn_session(&session, None).unwrap().wait().unwrap();
        assert!(status.success());
    }

    /// Set in the copy of this test binary that the exec test starts, naming its scratch dir.
    const EXEC_PROBE: &str = "TAGTEAM_TEST_EXEC_PROBE";

    #[test]
    fn exec_replaces_the_process_and_returns_only_its_error() {
        if let Some(dir) = std::env::var_os(EXEC_PROBE) {
            // The copy. A program that cannot run returns the error, and the process carries
            // on; one that can replaces it, keeping its pid.
            let dir = PathBuf::from(dir);
            let missing = exec_command(&spec("/nonexistent/tagteam-probe", &[]));
            fs::write(dir.join("missing"), format!("{:?}", missing.kind())).unwrap();
            let replaced = SpawnSpec {
                set: vec![("TAGTEAM_PROBE".into(), "on".into())],
                cwd: Some(dir.clone()),
                ..sh("echo \"$$ $TAGTEAM_PROBE $(pwd -P)\" > exec")
            };
            let err = exec_command(&replaced);
            panic!("exec returned: {err}");
        }
        let _fork = fork_guard();
        let d = tempfile::tempdir().unwrap();
        let mut copy = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "process::tests::exec_replaces_the_process_and_returns_only_its_error",
                "--test-threads=1",
            ])
            .env(EXEC_PROBE, d.path())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let pid = copy.id();
        let status = copy.wait().unwrap();
        assert!(status.success(), "{status:?}");
        assert_eq!(
            fs::read_to_string(d.path().join("missing")).unwrap(),
            "NotFound"
        );
        let canonical = fs::canonicalize(d.path()).unwrap();
        assert_eq!(
            fs::read_to_string(d.path().join("exec")).unwrap(),
            format!("{pid} on {}\n", canonical.display()),
            "the shell ran as the copy itself, with the spec's environment and directory"
        );
    }

    #[test]
    fn the_first_executable_regular_file_on_path_is_found() {
        let d = tempfile::tempdir().unwrap();
        let dir = |name: &str| {
            let p = d.path().join(name);
            fs::create_dir_all(&p).unwrap();
            p
        };
        let file = |path: &Path, mode: u32| {
            fs::write(path, "#!/bin/sh\n").unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        };
        let (plain, holder, real, first, linked) = (
            dir("plain"),
            dir("holder"),
            dir("real"),
            dir("first"),
            dir("linked"),
        );
        file(&plain.join("claude"), 0o644);
        fs::create_dir(holder.join("claude")).unwrap();
        file(&real.join("claude"), 0o755);
        file(&first.join("claude"), 0o755);
        symlink(real.join("claude"), linked.join("claude")).unwrap();
        let path = |dirs: &[&Path]| {
            let joined: Vec<String> = dirs.iter().map(|p| p.display().to_string()).collect();
            OsString::from(joined.join(":"))
        };
        // Neither a file without the execute bit nor a directory is a match; an empty entry
        // (the current directory, which holds no `claude`) is passed over.
        let p = path(&[&plain, &holder, Path::new(""), &real]);
        assert_eq!(find_on_path("claude", Some(&p)), Some(real.join("claude")));
        let p = path(&[&first, &real]);
        assert_eq!(
            find_on_path("claude", Some(&p)),
            Some(first.join("claude")),
            "PATH order"
        );
        let p = path(&[&linked]);
        assert_eq!(
            find_on_path("claude", Some(&p)),
            Some(linked.join("claude")),
            "a link to an executable counts, as itself"
        );
        assert_eq!(find_on_path("nothing-here", Some(&p)), None);
        assert_eq!(find_on_path("claude", None), None, "no PATH, nothing found");
        assert_eq!(find_on_path("", Some(&p)), None);
        assert_eq!(
            find_on_path("/bin/sh", Some(OsStr::new(""))),
            Some(PathBuf::from("/bin/sh")),
            "a name with a slash is taken as it is"
        );
        let unexecutable = plain.join("claude").display().to_string();
        assert_eq!(find_on_path(&unexecutable, Some(&p)), None);
    }

    #[test]
    fn the_exit_code_is_the_child_s_or_128_plus_the_signal() {
        assert_eq!(exit_code(ExitStatus::from_raw(0)), 0);
        assert_eq!(exit_code(ExitStatus::from_raw(3 << 8)), 3);
        assert_eq!(exit_code(ExitStatus::from_raw(libc::SIGTERM)), 143);
        assert_eq!(exit_code(ExitStatus::from_raw(libc::SIGINT)), 130);
        let _fork = fork_guard();
        let killed = Command::new("/bin/sh")
            .args(["-c", "kill -KILL $$"])
            .status()
            .unwrap();
        assert_eq!(exit_code(killed), 137);
    }

    #[test]
    fn the_current_uid_owns_the_files_this_process_creates() {
        use std::os::unix::fs::MetadataExt;
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("mine");
        fs::write(&file, "").unwrap();
        assert_eq!(fs::metadata(&file).unwrap().uid(), current_uid());
    }

    #[test]
    fn the_system_spawner_runs_the_spec() {
        let _fork = fork_guard();
        let got =
            SystemSpawner.run_captured(&sh("printf ok"), Duration::from_secs(5), &Cancel::new());
        assert!(
            matches!(&got, Captured::Exited { code: Some(0), stdout, .. } if stdout == b"ok"),
            "{got:?}"
        );
    }

    #[test]
    fn a_discarded_child_is_never_given_a_pipe_to_fill_or_to_hold() {
        // D6.2: stdin, stdout and stderr are null, so a chatty child buffers nothing, a
        // descendant holds no pipe that delays the return, and no drain thread exists.
        let _fork = fork_guard();
        let drains = DRAINS.with(Cell::get);
        let started = Instant::now();
        let got = SystemSpawner.run_discarded(
            &sh("yes | head -c 10000000; yes | head -c 1000000 >&2; exit 3"),
            Duration::from_secs(10),
            &Cancel::new(),
        );
        assert_eq!(
            got,
            Discarded::Exited {
                code: Some(3),
                signal: None
            }
        );
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
        // A descendant outlives the child: with pipes, the return would wait out the 2 s drain
        // grace and report a timeout.
        let started = Instant::now();
        let got = run_discarded(
            &sh("sleep 2 & exit 0"),
            Duration::from_secs(10),
            &Cancel::new(),
        );
        assert_eq!(
            got,
            Discarded::Exited {
                code: Some(0),
                signal: None
            }
        );
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(
            DRAINS.with(Cell::get),
            drains,
            "no drain thread was spawned"
        );
        // Control: a captured run does spawn two.
        run_captured(&sh("exit 0"), Duration::from_secs(5), &Cancel::new());
        assert_eq!(DRAINS.with(Cell::get), drains + 2);
    }

    #[test]
    fn a_discarded_child_is_killed_with_its_group_on_the_timeout_or_a_cancel() {
        let _fork = fork_guard();
        let started = Instant::now();
        let got = run_discarded(&sh("sleep 30"), Duration::from_millis(200), &Cancel::new());
        assert_eq!(got, Discarded::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(5));
        let cancelled = Cancel::new();
        cancelled.request(15);
        assert_eq!(
            run_discarded(&sh("sleep 30"), Duration::from_secs(10), &cancelled),
            Discarded::Interrupted(15),
            "a set token spawns nothing"
        );
        assert!(matches!(
            run_discarded(
                &spec("/nonexistent/program", &[]),
                Duration::from_secs(5),
                &Cancel::new()
            ),
            Discarded::SpawnFailed(_)
        ));
    }

    #[test]
    fn the_scripted_spawner_records_a_discarded_run_s_spec_and_replies_from_the_same_queue() {
        let s = ScriptedSpawner::new();
        s.push(Captured::TimedOut);
        s.push(Captured::Exited {
            code: Some(1),
            signal: None,
            stdout: b"never kept".to_vec(),
            stderr: vec![],
        });
        let (one, timeout, quiet) = (sh("one"), Duration::from_secs(10), Cancel::new());
        assert_eq!(s.run_discarded(&one, timeout, &quiet), Discarded::TimedOut);
        assert_eq!(
            s.run_discarded(&one, timeout, &quiet),
            Discarded::Exited {
                code: Some(1),
                signal: None
            }
        );
        assert!(matches!(
            s.run_discarded(&one, timeout, &quiet),
            Discarded::SpawnFailed(_)
        ));
        assert_eq!((s.specs(), s.discards()), (vec![one; 3], 3));
    }

    #[test]
    fn the_scripted_spawner_replies_in_order_and_records_every_spec() {
        let s = ScriptedSpawner::new();
        let reply = Captured::Exited {
            code: Some(0),
            signal: None,
            stdout: b"{}".to_vec(),
            stderr: vec![],
        };
        s.push(Captured::TimedOut);
        s.push(reply.clone());
        let (one, two) = (
            sh("one"),
            SpawnSpec {
                cwd: Some("/w".into()),
                ..sh("two")
            },
        );
        let (timeout, quiet) = (Duration::from_secs(10), Cancel::new());
        assert_eq!(s.run_captured(&one, timeout, &quiet), Captured::TimedOut);
        assert_eq!(s.run_captured(&two, timeout, &quiet), reply);
        assert!(
            matches!(
                s.run_captured(&one, timeout, &quiet),
                Captured::SpawnFailed(_)
            ),
            "nothing scripted is a spawn failure"
        );
        s.push(Captured::TimedOut);
        let cancelled = Cancel::new();
        cancelled.request(15);
        assert_eq!(
            s.run_captured(&two, timeout, &cancelled),
            Captured::Interrupted(15),
            "a set token wins, as for a real spawn"
        );
        assert_eq!(
            s.run_captured(&one, timeout, &quiet),
            Captured::TimedOut,
            "and leaves the reply queued"
        );
        assert_eq!(
            s.specs(),
            vec![one.clone(), two.clone(), one.clone(), two, one]
        );
    }
}

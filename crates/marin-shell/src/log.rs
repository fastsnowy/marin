//! Persistent diagnostic and crash logging for desktop runs.
//!
//! - Rotates and writes `<state>/logs/marin.log` (`marin.1.log`..`marin.4.log` kept across
//!   restarts so relaunching after a crash never overwrites the crashed run's trace).
//! - Tees OS-level `stdout` and `stderr` (Rust `println!`/`eprintln!`, FFmpeg `av_log`, QuickJS,
//!   and platform warnings) into `marin.log` while forwarding every byte to the original streams.
//! - On Windows GUI-subsystem builds (`windows_subsystem = "windows"`), attaches to the parent
//!   console (`AttachConsole(ATTACH_PARENT_PROCESS)`) when launched from PowerShell or `cmd.exe`
//!   so console output is visible instead of discarded.
//! - Installs a Rust panic hook (with stack backtrace) and native crash handlers (Win32 SEH on
//!   Windows, fatal POSIX signals on macOS) that flush synchronously to `<state>/logs/crash.log`.

use std::backtrace::Backtrace;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};

use marin_player_core::{jst, state};

const SESSION_LOG: &str = "marin.log";
const CRASH_LOG: &str = "crash.log";
const ROTATED_SESSIONS: usize = 4;
const MAX_SESSION_LOG_BYTES: u64 = 4 * 1024 * 1024;
const MAX_CRASH_LOG_BYTES: u64 = 1024 * 1024;
const TRUNCATED_NOTE: &[u8] = b"\n... [marin.log capped at 4 MiB for this session] ...\n";

struct GlobalLog {
    dir: PathBuf,
    session: Arc<Mutex<SessionLog>>,
    #[cfg(windows)]
    has_console_or_redirect: bool,
}

static GLOBAL: OnceLock<GlobalLog> = OnceLock::new();

pub struct SessionLog {
    file: File,
    written: u64,
    limit: u64,
    capped: bool,
}

impl SessionLog {
    fn create(path: &Path, limit: u64) -> io::Result<Self> {
        let file = OpenOptions::new().create(true).write(true).truncate(true).open(path)?;
        Ok(Self { file, written: 0, limit, capped: false })
    }

    pub fn write_chunk(&mut self, bytes: &[u8]) {
        if bytes.is_empty() || self.capped {
            return;
        }
        let remaining = self.limit.saturating_sub(self.written) as usize;
        if bytes.len() <= remaining {
            if self.file.write_all(bytes).is_ok() {
                self.written += bytes.len() as u64;
                let _ = self.file.flush();
            }
        } else {
            if remaining > 0 {
                let _ = self.file.write_all(&bytes[..remaining]);
                self.written += remaining as u64;
            }
            let _ = self.file.write_all(TRUNCATED_NOTE);
            let _ = self.file.flush();
            self.capped = true;
        }
    }

    /// Writes a fatal/crash block bypassing the normal cap so the crash reason at the end of a
    /// long session is never truncated.
    fn write_unbounded(&mut self, bytes: &[u8]) {
        let _ = self.file.write_all(bytes);
        let _ = self.file.sync_all();
    }
}

/// Shifts `marin.log` -> `marin.1.log` .. `marin.<keep>.log` when `marin.log` is non-empty.
pub fn rotate_session_logs(dir: &Path, keep: usize) {
    if keep == 0 {
        return;
    }
    let current = dir.join(SESSION_LOG);
    if !current.metadata().is_ok_and(|m| m.len() > 0) {
        return;
    }
    for idx in (1..keep).rev() {
        let src = dir.join(format!("marin.{idx}.log"));
        let dst = dir.join(format!("marin.{}.log", idx + 1));
        if src.exists() {
            let _ = fs::rename(&src, &dst);
        }
    }
    let _ = fs::rename(&current, dir.join("marin.1.log"));
}

/// Appends `report` to `<dir>/crash.log` (rotating to `crash.1.log` past `MAX_CRASH_LOG_BYTES`)
/// and syncs it to disk.
pub fn append_crash_report(dir: &Path, report: &str) -> Option<PathBuf> {
    fs::create_dir_all(dir).ok()?;
    let path = dir.join(CRASH_LOG);
    if path.metadata().is_ok_and(|m| m.len() >= MAX_CRASH_LOG_BYTES) {
        let _ = fs::rename(&path, dir.join("crash.1.log"));
    }
    let mut file = OpenOptions::new().create(true).append(true).open(&path).ok()?;
    file.write_all(report.as_bytes()).ok()?;
    let _ = file.sync_all();
    Some(path)
}

pub fn format_panic_report(
    thread_name: &str,
    location: Option<(&str, u32, u32)>,
    payload: &str,
    backtrace: &str,
    timestamp: &str,
) -> String {
    let loc = match location {
        Some((file, line, col)) => format!("{file}:{line}:{col}"),
        None => "<unknown>".to_owned(),
    };
    format!(
        "\n================================================================================\n\
         [CRASH] {timestamp}  marin v{} ({}/{})  pid={}\n\
         thread: {thread_name}\n\
         location: {loc}\n\
         panic: {payload}\n\
         stack backtrace:\n\
         {backtrace}\n\
         ================================================================================\n",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        std::process::id(),
    )
}

pub fn format_fatal_report(message: &str, timestamp: &str) -> String {
    format!(
        "\n================================================================================\n\
         [FATAL] {timestamp}  marin v{} ({}/{})  pid={}\n\
         error: {message}\n\
         ================================================================================\n",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        std::process::id(),
    )
}

/// Decodes complete UTF-8 prefixes across arbitrary byte chunks, holding 1..=3 trailing bytes of
/// an incomplete multi-byte character for the next chunk.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub fn decode_utf8_chunk(pending: &mut Vec<u8>, incoming: &[u8]) -> String {
    pending.extend_from_slice(incoming);
    let mut out = String::new();
    loop {
        match std::str::from_utf8(pending) {
            Ok(valid) => {
                out.push_str(valid);
                pending.clear();
                break;
            }
            Err(e) => {
                let valid_up_to = e.valid_up_to();
                if valid_up_to > 0 {
                    // SAFETY: `valid_up_to` is guaranteed by `Utf8Error` to be valid UTF-8.
                    let valid = unsafe { std::str::from_utf8_unchecked(&pending[..valid_up_to]) };
                    out.push_str(valid);
                    pending.drain(..valid_up_to);
                }
                match e.error_len() {
                    Some(bad_len) => {
                        out.push('\u{FFFD}');
                        pending.drain(..bad_len);
                    }
                    None => break,
                }
            }
        }
    }
    out
}

/// Flushes tee pipes cleanly when dropped at the end of `main()`.
pub struct LogGuard {
    platform: Option<PlatformTee>,
    session: Option<Arc<Mutex<SessionLog>>>,
}

impl Drop for LogGuard {
    fn drop(&mut self) {
        let _ = io::stdout().flush();
        let _ = io::stderr().flush();
        if let Some(platform) = self.platform.take() {
            platform.shutdown();
        }
        if let Some(session) = &self.session
            && let Ok(mut guard) = session.lock()
        {
            let _ = guard.file.flush();
        }
    }
}

fn is_child_process() -> bool {
    std::env::var_os(crate::start::CHILD_PROCESS_ENV).is_some_and(|v| !v.is_empty() && v != "0")
}

/// Picks the session log file inside `dir`, rotating `marin.log` only for primary processes.
/// Child processes log to `marin-child-<pid>.log` so they do not rotate or truncate the running
/// parent's active `marin.log`.
fn prepare_session_log_path(dir: &Path, is_child: bool, pid: u32) -> PathBuf {
    if is_child {
        dir.join(format!("marin-child-{pid}.log"))
    } else {
        rotate_session_logs(dir, ROTATED_SESSIONS);
        dir.join(SESSION_LOG)
    }
}

/// Initializes session logging, stdout/stderr teeing, the panic hook, and OS crash handlers.
pub fn init() -> LogGuard {
    let dir = state::logs_dir();
    let _ = fs::create_dir_all(&dir);
    let session_path = prepare_session_log_path(&dir, is_child_process(), std::process::id());
    let session = match SessionLog::create(&session_path, MAX_SESSION_LOG_BYTES) {
        Ok(mut log) => {
            let now = jst::rfc3339(jst::now_ms());
            let args: Vec<String> = std::env::args().collect();
            let header = format!(
                "=== marin v{} ({}/{}) pid={} started={} args={args:?} ===\n",
                env!("CARGO_PKG_VERSION"),
                std::env::consts::OS,
                std::env::consts::ARCH,
                std::process::id(),
                now,
            );
            log.write_chunk(header.as_bytes());
            Some(Arc::new(Mutex::new(log)))
        }
        Err(_) => None,
    };

    let (platform, has_stream) = match &session {
        Some(s) => PlatformTee::install(&dir, &session_path, s.clone()),
        None => (None, true),
    };
    #[cfg(not(windows))]
    let _ = has_stream;

    if let Some(s) = &session {
        let _ = GLOBAL.set(GlobalLog {
            dir: dir.clone(),
            session: s.clone(),
            #[cfg(windows)]
            has_console_or_redirect: has_stream,
        });
    }

    install_panic_hook();

    LogGuard { platform, session }
}

/// Records a fatal startup/CLI error to `stderr`, `marin.log`, and `crash.log` (and shows an error
/// dialog on Windows when double-clicked with no console attached).
pub fn fatal(message: &str) {
    eprintln!("marin: {message}");
    let now = jst::rfc3339(jst::now_ms());
    let report = format_fatal_report(message, &now);
    let dir = GLOBAL.get().map_or_else(state::logs_dir, |g| g.dir.clone());
    if let Some(g) = GLOBAL.get()
        && let Ok(mut s) = g.session.try_lock()
    {
        s.write_unbounded(report.as_bytes());
    }
    let crash_path = append_crash_report(&dir, &report).unwrap_or_else(|| dir.join(CRASH_LOG));
    #[cfg(windows)]
    notify_headless_fatal(message, &crash_path);
    #[cfg(not(windows))]
    let _ = crash_path;
}

/// Opens `<state>/logs` in Finder (macOS) or Explorer (Windows).
pub fn open_logs_dir() {
    let dir = state::logs_dir();
    let _ = fs::create_dir_all(&dir);
    println!("settings: open logs dir {}", dir.display());
    #[cfg(target_os = "macos")]
    let mut cmd = Command::new("open");
    #[cfg(windows)]
    let mut cmd = Command::new("explorer");
    #[cfg(not(any(target_os = "macos", windows)))]
    let mut cmd = Command::new("xdg-open");
    let _ = cmd
        .arg(&dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let thread = std::thread::current();
        let thread_name = thread.name().unwrap_or("unnamed");
        let location = info.location().map(|l| (l.file(), l.line(), l.column()));
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_owned()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "Box<dyn Any>".to_owned()
        };
        let bt = Backtrace::force_capture().to_string();
        let now = jst::rfc3339(jst::now_ms());
        let report = format_panic_report(thread_name, location, &payload, &bt, &now);

        // Write directly to crash.log and marin.log synchronously before returning, so even an
        // aborting or background-thread panic is persisted immediately on disk.
        let dir = GLOBAL.get().map_or_else(state::logs_dir, |g| g.dir.clone());
        let crash_path = append_crash_report(&dir, &report).unwrap_or_else(|| dir.join(CRASH_LOG));
        if let Some(g) = GLOBAL.get()
            && let Ok(mut s) = g.session.try_lock()
        {
            s.write_unbounded(report.as_bytes());
        }
        let _ = io::stderr().write_all(report.as_bytes());
        let _ = io::stderr().flush();

        #[cfg(windows)]
        {
            let summary = match location {
                Some((f, l, _)) => format!("panic in {thread_name} ({f}:{l}): {payload}"),
                None => format!("panic in {thread_name}: {payload}"),
            };
            notify_headless_fatal(&summary, &crash_path);
        }
        #[cfg(not(windows))]
        let _ = crash_path;
    }));
}

fn format_u64_hex(mut val: u64, out: &mut [u8]) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for slot in out.iter_mut().rev() {
        *slot = HEX[(val & 0xF) as usize];
        val >>= 4;
    }
}

fn format_u64_dec(mut val: u64, out: &mut [u8; 12]) -> usize {
    if val == 0 {
        out[0] = b'0';
        return 1;
    }
    let mut tmp = [0u8; 12];
    let mut n = 0;
    while val > 0 && n < tmp.len() {
        tmp[n] = b'0' + (val % 10) as u8;
        val /= 10;
        n += 1;
    }
    for i in 0..n {
        out[i] = tmp[n - 1 - i];
    }
    n
}

// ---------------------------------------------------------------------------------------------
// macOS pipe tee & fatal signal handler
// ---------------------------------------------------------------------------------------------

#[cfg(target_os = "macos")]
use macos::PlatformTee;

#[cfg(target_os = "macos")]
mod macos {
    use std::ffi::{CString, c_int, c_void};
    use std::os::unix::io::AsRawFd;
    use std::path::Path;
    use std::sync::atomic::{AtomicI32, AtomicPtr, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread::JoinHandle;

    use super::{CRASH_LOG, SessionLog, format_u64_dec, format_u64_hex};

    const F_SETFD: c_int = 2;
    const FD_CLOEXEC: c_int = 1;
    const O_WRONLY: c_int = 0x0001;
    const O_CREAT: c_int = 0x0200;
    const O_APPEND: c_int = 0x0008;
    const SIGILL: c_int = 4;
    const SIGABRT: c_int = 6;
    const SIGBUS: c_int = 10;
    const SIGSEGV: c_int = 11;
    const SA_SIGINFO: c_int = 0x0040;
    const SA_NODEFER: c_int = 0x0010;
    const SA_RESETHAND: c_int = 0x0004;

    #[repr(C)]
    struct SigInfo {
        _si_signo: c_int,
        _si_errno: c_int,
        _si_code: c_int,
        _si_pid: i32,
        _si_uid: u32,
        _si_status: c_int,
        si_addr: *mut c_void,
        _pad: [usize; 10],
    }

    #[repr(C)]
    struct SigAction {
        sa_sigaction: usize,
        sa_mask: u32,
        sa_flags: c_int,
    }

    unsafe extern "C" {
        fn pipe(fds: *mut c_int) -> c_int;
        fn dup(fd: c_int) -> c_int;
        fn dup2(src: c_int, dst: c_int) -> c_int;
        fn close(fd: c_int) -> c_int;
        fn read(fd: c_int, buf: *mut c_void, count: usize) -> isize;
        fn write(fd: c_int, buf: *const c_void, count: usize) -> isize;
        fn fcntl(fd: c_int, cmd: c_int, ...) -> c_int;
        fn open(path: *const i8, oflag: c_int, ...) -> c_int;
        fn fsync(fd: c_int) -> c_int;
        fn sigaction(sig: c_int, act: *const SigAction, oact: *mut SigAction) -> c_int;
        fn raise(sig: c_int) -> c_int;
    }

    static SESSION_FD: AtomicI32 = AtomicI32::new(-1);
    static ORIG_ERR_FD: AtomicI32 = AtomicI32::new(-1);
    static CRASH_PATH_CSTR: AtomicPtr<i8> = AtomicPtr::new(std::ptr::null_mut());

    pub struct PlatformTee {
        orig_out: c_int,
        orig_err: c_int,
        out_thread: Option<JoinHandle<()>>,
        err_thread: Option<JoinHandle<()>>,
    }

    impl PlatformTee {
        pub fn install(
            dir: &Path,
            _session_path: &Path,
            session: Arc<Mutex<SessionLog>>,
        ) -> (Option<Self>, bool) {
            if let Ok(guard) = session.lock() {
                let fd = unsafe { dup(guard.file.as_raw_fd()) };
                if fd >= 0 {
                    unsafe {
                        let _ = fcntl(fd, F_SETFD, FD_CLOEXEC);
                    }
                    SESSION_FD.store(fd, Ordering::Release);
                }
            }
            if let Ok(cstr) = CString::new(dir.join(CRASH_LOG).to_string_lossy().as_bytes()) {
                CRASH_PATH_CSTR.store(cstr.into_raw(), Ordering::Release);
            }

            let orig_out = unsafe { dup(1) };
            let orig_err = unsafe { dup(2) };
            if orig_out >= 0 {
                unsafe {
                    let _ = fcntl(orig_out, F_SETFD, FD_CLOEXEC);
                }
            }
            if orig_err >= 0 {
                unsafe {
                    let _ = fcntl(orig_err, F_SETFD, FD_CLOEXEC);
                }
                ORIG_ERR_FD.store(orig_err, Ordering::Release);
            }

            install_signal_handlers();

            let mut out_pipe = [-1, -1];
            let mut err_pipe = [-1, -1];
            if unsafe { pipe(out_pipe.as_mut_ptr()) } != 0 {
                return (None, orig_out >= 0 || orig_err >= 0);
            }
            if unsafe { pipe(err_pipe.as_mut_ptr()) } != 0 {
                unsafe {
                    let _ = close(out_pipe[0]);
                    let _ = close(out_pipe[1]);
                }
                return (None, orig_out >= 0 || orig_err >= 0);
            }

            unsafe {
                let _ = fcntl(out_pipe[0], F_SETFD, FD_CLOEXEC);
                let _ = fcntl(err_pipe[0], F_SETFD, FD_CLOEXEC);
                let _ = dup2(out_pipe[1], 1);
                let _ = dup2(err_pipe[1], 2);
                let _ = close(out_pipe[1]);
                let _ = close(err_pipe[1]);
            }

            let out_thread = spawn_reader("marin-log-out", out_pipe[0], orig_out, session.clone());
            let err_thread = spawn_reader("marin-log-err", err_pipe[0], orig_err, session);
            (
                Some(Self { orig_out, orig_err, out_thread, err_thread }),
                orig_out >= 0 || orig_err >= 0,
            )
        }

        pub fn shutdown(mut self) {
            unsafe {
                if self.orig_out >= 0 {
                    let _ = dup2(self.orig_out, 1);
                } else {
                    let _ = close(1);
                }
                if self.orig_err >= 0 {
                    let _ = dup2(self.orig_err, 2);
                } else {
                    let _ = close(2);
                }
            }
            if let Some(t) = self.out_thread.take() {
                let _ = t.join();
            }
            if let Some(t) = self.err_thread.take() {
                let _ = t.join();
            }
            unsafe {
                if self.orig_out >= 0 {
                    let _ = close(self.orig_out);
                }
                if self.orig_err >= 0 {
                    ORIG_ERR_FD.store(-1, Ordering::Release);
                    let _ = close(self.orig_err);
                }
            }
        }
    }

    fn spawn_reader(
        name: &str,
        read_fd: c_int,
        orig_fd: c_int,
        session: Arc<Mutex<SessionLog>>,
    ) -> Option<JoinHandle<()>> {
        std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                let mut buf = [0u8; 4096];
                loop {
                    let n = unsafe { read(read_fd, buf.as_mut_ptr().cast(), buf.len()) };
                    if n <= 0 {
                        break;
                    }
                    let chunk = &buf[..n as usize];
                    if orig_fd >= 0 {
                        write_all_fd(orig_fd, chunk);
                    }
                    if let Ok(mut guard) = session.lock() {
                        guard.write_chunk(chunk);
                    }
                }
                unsafe {
                    let _ = close(read_fd);
                }
            })
            .ok()
    }

    fn write_all_fd(fd: c_int, mut data: &[u8]) {
        while !data.is_empty() {
            let n = unsafe { write(fd, data.as_ptr().cast(), data.len()) };
            if n <= 0 {
                break;
            }
            data = &data[n as usize..];
        }
    }

    fn install_signal_handlers() {
        let act = SigAction {
            sa_sigaction: fatal_signal_handler as *const () as usize,
            sa_mask: 0,
            sa_flags: SA_SIGINFO | SA_RESETHAND | SA_NODEFER,
        };
        for sig in [SIGSEGV, SIGBUS, SIGILL, SIGABRT] {
            unsafe {
                let _ = sigaction(sig, &act, std::ptr::null_mut());
            }
        }
    }

    extern "C" fn fatal_signal_handler(sig: c_int, info: *const SigInfo, _ucontext: *mut c_void) {
        let name: &[u8] = match sig {
            SIGSEGV => b"SIGSEGV",
            SIGBUS => b"SIGBUS",
            SIGILL => b"SIGILL",
            SIGABRT => b"SIGABRT",
            _ => b"SIGNAL",
        };
        let addr = if info.is_null() {
            0usize
        } else {
            unsafe { (*info).si_addr as usize }
        };
        let mut buf = [0u8; 160];
        let mut pos = 0;
        let mut push = |bytes: &[u8]| {
            let take = bytes.len().min(buf.len() - pos);
            buf[pos..pos + take].copy_from_slice(&bytes[..take]);
            pos += take;
        };
        push(b"\n=== [FATAL SIGNAL] ");
        push(name);
        push(b" (");
        let mut dec = [0u8; 12];
        let dec_len = format_u64_dec(sig.unsigned_abs() as u64, &mut dec);
        push(&dec[..dec_len]);
        push(b") address=0x");
        let mut hex = [0u8; 16];
        format_u64_hex(addr as u64, &mut hex);
        push(&hex);
        push(b" ===\n");
        let msg = &buf[..pos];

        let sfd = SESSION_FD.load(Ordering::Acquire);
        if sfd >= 0 {
            write_all_fd(sfd, msg);
            unsafe {
                let _ = fsync(sfd);
            }
        }
        let efd = ORIG_ERR_FD.load(Ordering::Acquire);
        if efd >= 0 {
            write_all_fd(efd, msg);
        }
        let cpath = CRASH_PATH_CSTR.load(Ordering::Acquire);
        if !cpath.is_null() {
            let cfd = unsafe { open(cpath, O_WRONLY | O_CREAT | O_APPEND, 0o644u32) };
            if cfd >= 0 {
                write_all_fd(cfd, msg);
                unsafe {
                    let _ = fsync(cfd);
                    let _ = close(cfd);
                }
            }
        }
        unsafe {
            let _ = raise(sig);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Windows console attach, pipe tee, SEH crash handler & headless fatal dialog
// ---------------------------------------------------------------------------------------------

#[cfg(windows)]
use win::PlatformTee;
#[cfg(windows)]
use win::notify_headless_fatal;

#[cfg(windows)]
mod win {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread::JoinHandle;

    use super::{CRASH_LOG, GLOBAL, SessionLog, decode_utf8_chunk, format_u64_dec, format_u64_hex};

    type Handle = *mut c_void;

    const INVALID_HANDLE_VALUE: Handle = (-1isize) as Handle;
    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
    const STD_ERROR_HANDLE: u32 = -12i32 as u32;
    const FILE_TYPE_UNKNOWN: u32 = 0;
    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;
    const OPEN_EXISTING: u32 = 3;
    const OPEN_ALWAYS: u32 = 4;
    const FILE_ATTRIBUTE_NORMAL: u32 = 0x0000_0080;
    const FILE_END: u32 = 2;
    const DUPLICATE_SAME_ACCESS: u32 = 2;
    const EXCEPTION_CONTINUE_SEARCH: i32 = 0;
    const MB_OK_ERROR_FOREGROUND: u32 = 0x0001_0010;

    #[repr(C)]
    struct ExceptionRecord {
        exception_code: u32,
        _exception_flags: u32,
        _exception_record: *mut ExceptionRecord,
        exception_address: *mut c_void,
        _number_parameters: u32,
        _exception_information: [usize; 15],
    }

    #[repr(C)]
    struct ExceptionPointers {
        exception_record: *const ExceptionRecord,
        _context_record: *const c_void,
    }

    type TopLevelExceptionFilter = Option<unsafe extern "system" fn(*const ExceptionPointers) -> i32>;

    #[allow(suspicious_runtime_symbol_definitions)]
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn AttachConsole(process_id: u32) -> i32;
        fn GetStdHandle(std_handle: u32) -> Handle;
        fn SetStdHandle(std_handle: u32, handle: Handle) -> i32;
        fn GetFileType(file: Handle) -> u32;
        fn GetConsoleMode(console: Handle, mode: *mut u32) -> i32;
        fn WriteConsoleW(
            console: Handle,
            buffer: *const c_void,
            chars_to_write: u32,
            chars_written: *mut u32,
            reserved: *mut c_void,
        ) -> i32;
        fn CreateFileW(
            file_name: *const u16,
            desired_access: u32,
            share_mode: u32,
            security_attributes: *const c_void,
            creation_disposition: u32,
            flags_and_attributes: u32,
            template_file: Handle,
        ) -> Handle;
        fn SetFilePointerEx(
            file: Handle,
            distance_to_move: i64,
            new_file_pointer: *mut i64,
            move_method: u32,
        ) -> i32;
        fn WriteFile(
            file: Handle,
            buffer: *const c_void,
            bytes_to_write: u32,
            bytes_written: *mut u32,
            overlapped: *mut c_void,
        ) -> i32;
        fn ReadFile(
            file: Handle,
            buffer: *mut c_void,
            bytes_to_read: u32,
            bytes_read: *mut u32,
            overlapped: *mut c_void,
        ) -> i32;
        fn FlushFileBuffers(file: Handle) -> i32;
        fn CreatePipe(
            read_pipe: *mut Handle,
            write_pipe: *mut Handle,
            pipe_attributes: *const c_void,
            size: u32,
        ) -> i32;
        fn CloseHandle(object: Handle) -> i32;
        fn GetCurrentProcess() -> Handle;
        fn GetCurrentThreadId() -> u32;
        fn DuplicateHandle(
            source_process: Handle,
            source_handle: Handle,
            target_process: Handle,
            target_handle: *mut Handle,
            desired_access: u32,
            inherit_handle: i32,
            options: u32,
        ) -> i32;
        fn SetUnhandledExceptionFilter(filter: TopLevelExceptionFilter) -> TopLevelExceptionFilter;
    }

    #[allow(suspicious_runtime_symbol_definitions)]
    #[link(name = "user32")]
    unsafe extern "system" {
        fn MessageBoxW(hwnd: Handle, text: *const u16, caption: *const u16, utype: u32) -> i32;
    }

    #[allow(suspicious_runtime_symbol_definitions)]
    unsafe extern "C" {
        fn _open_osfhandle(osfhandle: isize, flags: i32) -> i32;
        fn _dup2(fd1: i32, fd2: i32) -> i32;
        fn _close(fd: i32) -> i32;
    }

    static CRASH_PATH_W: AtomicPtr<u16> = AtomicPtr::new(std::ptr::null_mut());
    static SESSION_PATH_W: AtomicPtr<u16> = AtomicPtr::new(std::ptr::null_mut());
    static DIALOG_SHOWN: AtomicBool = AtomicBool::new(false);

    fn to_wide_null(s: &std::ffi::OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    fn is_valid_handle(h: Handle) -> bool {
        !h.is_null() && h != INVALID_HANDLE_VALUE && unsafe { GetFileType(h) } != FILE_TYPE_UNKNOWN
    }

    pub struct PlatformTee {
        orig_out: Handle,
        orig_err: Handle,
        out_write: Handle,
        err_write: Handle,
        out_thread: Option<JoinHandle<()>>,
        err_thread: Option<JoinHandle<()>>,
    }

    impl PlatformTee {
        pub fn install(
            dir: &Path,
            session_path: &Path,
            session: Arc<Mutex<SessionLog>>,
        ) -> (Option<Self>, bool) {
            let crash_wide = to_wide_null(dir.join(CRASH_LOG).as_os_str()).into_boxed_slice();
            CRASH_PATH_W.store(Box::into_raw(crash_wide) as *mut u16, Ordering::Release);
            let session_wide = to_wide_null(session_path.as_os_str()).into_boxed_slice();
            SESSION_PATH_W.store(Box::into_raw(session_wide) as *mut u16, Ordering::Release);
            unsafe {
                let _ = SetUnhandledExceptionFilter(Some(seh_handler));
            }

            let mut orig_out = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };
            let mut orig_err = unsafe { GetStdHandle(STD_ERROR_HANDLE) };
            if !is_valid_handle(orig_out)
                && !is_valid_handle(orig_err)
                && unsafe { AttachConsole(ATTACH_PARENT_PROCESS) } != 0
            {
                let conout: Vec<u16> = "CONOUT$\0".encode_utf16().collect();
                let con = unsafe {
                    CreateFileW(
                        conout.as_ptr(),
                        GENERIC_READ | GENERIC_WRITE,
                        FILE_SHARE_READ | FILE_SHARE_WRITE,
                        std::ptr::null(),
                        OPEN_EXISTING,
                        0,
                        std::ptr::null_mut(),
                    )
                };
                if is_valid_handle(con) {
                    orig_out = con;
                    orig_err = con;
                } else {
                    orig_out = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };
                    orig_err = unsafe { GetStdHandle(STD_ERROR_HANDLE) };
                }
            }
            let has_stream = is_valid_handle(orig_out) || is_valid_handle(orig_err);

            let (mut out_read, mut out_write) = (std::ptr::null_mut(), std::ptr::null_mut());
            let (mut err_read, mut err_write) = (std::ptr::null_mut(), std::ptr::null_mut());
            if unsafe { CreatePipe(&mut out_read, &mut out_write, std::ptr::null(), 0) } == 0 {
                return (None, has_stream);
            }
            if unsafe { CreatePipe(&mut err_read, &mut err_write, std::ptr::null(), 0) } == 0 {
                unsafe {
                    let _ = CloseHandle(out_read);
                    let _ = CloseHandle(out_write);
                }
                return (None, has_stream);
            }

            unsafe {
                let _ = SetStdHandle(STD_OUTPUT_HANDLE, out_write);
                let _ = SetStdHandle(STD_ERROR_HANDLE, err_write);
            }
            redirect_crt_fd(out_write, 1);
            redirect_crt_fd(err_write, 2);

            let out_dest = is_valid_handle(orig_out).then_some(orig_out as usize);
            let err_dest = is_valid_handle(orig_err).then_some(orig_err as usize);
            let out_thread = spawn_reader("marin-log-out", out_read as usize, out_dest, session.clone());
            let err_thread = spawn_reader("marin-log-err", err_read as usize, err_dest, session);

            (
                Some(Self { orig_out, orig_err, out_write, err_write, out_thread, err_thread }),
                has_stream,
            )
        }

        pub fn shutdown(mut self) {
            reset_crt_fds_to_nul();
            unsafe {
                let _ = SetStdHandle(STD_OUTPUT_HANDLE, self.orig_out);
                let _ = SetStdHandle(STD_ERROR_HANDLE, self.orig_err);
                let _ = CloseHandle(self.out_write);
                let _ = CloseHandle(self.err_write);
            }
            if let Some(t) = self.out_thread.take() {
                let _ = t.join();
            }
            if let Some(t) = self.err_thread.take() {
                let _ = t.join();
            }
        }
    }

    fn redirect_crt_fd(pipe_write: Handle, target_fd: i32) {
        unsafe {
            let proc = GetCurrentProcess();
            let mut dup_handle: Handle = std::ptr::null_mut();
            if DuplicateHandle(proc, pipe_write, proc, &mut dup_handle, 0, 0, DUPLICATE_SAME_ACCESS) != 0 {
                let fd = _open_osfhandle(dup_handle as isize, 0);
                if fd >= 0 {
                    let _ = _dup2(fd, target_fd);
                    let _ = _close(fd);
                } else {
                    let _ = CloseHandle(dup_handle);
                }
            }
        }
    }

    fn reset_crt_fds_to_nul() {
        let nul: Vec<u16> = "NUL\0".encode_utf16().collect();
        for target_fd in [1, 2] {
            unsafe {
                let h = CreateFileW(
                    nul.as_ptr(),
                    GENERIC_WRITE,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    std::ptr::null(),
                    OPEN_EXISTING,
                    0,
                    std::ptr::null_mut(),
                );
                if h != INVALID_HANDLE_VALUE && !h.is_null() {
                    let fd = _open_osfhandle(h as isize, 0);
                    if fd >= 0 {
                        let _ = _dup2(fd, target_fd);
                        let _ = _close(fd);
                    } else {
                        let _ = CloseHandle(h);
                    }
                }
            }
        }
    }

    fn spawn_reader(
        name: &str,
        read_handle: usize,
        orig_handle: Option<usize>,
        session: Arc<Mutex<SessionLog>>,
    ) -> Option<JoinHandle<()>> {
        std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                let read_h = read_handle as Handle;
                let orig_h = orig_handle.map(|h| h as Handle);
                let is_console = orig_h.is_some_and(|h| {
                    let mut mode = 0u32;
                    unsafe { GetConsoleMode(h, &mut mode) != 0 }
                });
                let mut pending_utf8 = Vec::new();
                let mut buf = [0u8; 4096];
                loop {
                    let mut read_bytes = 0u32;
                    let ok = unsafe {
                        ReadFile(
                            read_h,
                            buf.as_mut_ptr().cast(),
                            buf.len() as u32,
                            &mut read_bytes,
                            std::ptr::null_mut(),
                        )
                    };
                    if ok == 0 || read_bytes == 0 {
                        break;
                    }
                    let chunk = &buf[..read_bytes as usize];
                    if let Some(dest) = orig_h {
                        if is_console {
                            let text = decode_utf8_chunk(&mut pending_utf8, chunk);
                            write_console_wide(dest, &text);
                        } else {
                            write_handle_all(dest, chunk);
                        }
                    }
                    if let Ok(mut guard) = session.lock() {
                        guard.write_chunk(chunk);
                    }
                }
                if is_console && !pending_utf8.is_empty()
                    && let Some(dest) = orig_h
                {
                    let tail = String::from_utf8_lossy(&pending_utf8);
                    write_console_wide(dest, &tail);
                }
                unsafe {
                    let _ = CloseHandle(read_h);
                }
            })
            .ok()
    }

    fn write_console_wide(console: Handle, text: &str) {
        if text.is_empty() {
            return;
        }
        let wide: Vec<u16> = text.encode_utf16().collect();
        let mut rest = wide.as_slice();
        while !rest.is_empty() {
            let mut written = 0u32;
            let ok = unsafe {
                WriteConsoleW(
                    console,
                    rest.as_ptr().cast(),
                    rest.len() as u32,
                    &mut written,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 || written == 0 {
                break;
            }
            rest = &rest[written as usize..];
        }
    }

    fn write_handle_all(handle: Handle, mut data: &[u8]) {
        while !data.is_empty() {
            let mut written = 0u32;
            let ok = unsafe {
                WriteFile(
                    handle,
                    data.as_ptr().cast(),
                    data.len() as u32,
                    &mut written,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 || written == 0 {
                break;
            }
            data = &data[written as usize..];
        }
    }

    unsafe extern "system" fn seh_handler(pointers: *const ExceptionPointers) -> i32 {
        let (code, addr) = if !pointers.is_null() && unsafe { !(*pointers).exception_record.is_null() } {
            let rec = unsafe { &*(*pointers).exception_record };
            (rec.exception_code, rec.exception_address as usize)
        } else {
            (0, 0)
        };
        let tid = unsafe { GetCurrentThreadId() };
        let mut buf = [0u8; 160];
        let mut pos = 0;
        let mut push = |bytes: &[u8]| {
            let take = bytes.len().min(buf.len() - pos);
            buf[pos..pos + take].copy_from_slice(&bytes[..take]);
            pos += take;
        };
        push(b"\n=== [FATAL WIN32 EXCEPTION] code=0x");
        let mut hex8 = [0u8; 8];
        format_u64_hex(u64::from(code), &mut hex8);
        push(&hex8);
        push(b" address=0x");
        let mut hex16 = [0u8; 16];
        format_u64_hex(addr as u64, &mut hex16);
        push(&hex16);
        push(b" thread=");
        let mut dec = [0u8; 12];
        let dec_len = format_u64_dec(u64::from(tid), &mut dec);
        push(&dec[..dec_len]);
        push(b" ===\n");
        let msg = &buf[..pos];

        for slot in [&SESSION_PATH_W, &CRASH_PATH_W] {
            let path = slot.load(Ordering::Acquire);
            if !path.is_null() {
                append_raw_win32(path, msg);
            }
        }
        EXCEPTION_CONTINUE_SEARCH
    }

    fn append_raw_win32(wide_path: *const u16, msg: &[u8]) {
        unsafe {
            let h = CreateFileW(
                wide_path,
                GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null(),
                OPEN_ALWAYS,
                FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            );
            if h != INVALID_HANDLE_VALUE && !h.is_null() {
                let _ = SetFilePointerEx(h, 0, std::ptr::null_mut(), FILE_END);
                write_handle_all(h, msg);
                let _ = FlushFileBuffers(h);
                let _ = CloseHandle(h);
            }
        }
    }

    pub fn notify_headless_fatal(summary: &str, crash_path: &Path) {
        let headless_gui = GLOBAL.get().is_none_or(|g| !g.has_console_or_redirect);
        if !headless_gui
            || std::env::var_os("MARIN_STATE_DIR").is_some()
            || std::env::var_os("CI").is_some()
            || DIALOG_SHOWN.swap(true, Ordering::AcqRel)
        {
            return;
        }
        let body = format!(
            "エラーが発生したため終了しました。\n\n{summary}\n\nログ出力先:\n{}",
            crash_path.display()
        );
        let text = to_wide_null(std::ffi::OsStr::new(&body));
        let title = to_wide_null(std::ffi::OsStr::new("marin エラー"));
        unsafe {
            let _ = MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), MB_OK_ERROR_FOREGROUND);
        }
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
struct PlatformTee;

#[cfg(not(any(target_os = "macos", windows)))]
impl PlatformTee {
    fn install(
        _dir: &Path,
        _session_path: &Path,
        _session: Arc<Mutex<SessionLog>>,
    ) -> (Option<Self>, bool) {
        (None, true)
    }

    fn shutdown(self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_log_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "marin-log-test-{}-{}-{tag}",
            std::process::id(),
            jst::now_ms()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn rotates_non_empty_session_logs_up_to_keep_limit() {
        let dir = temp_log_dir("rotate");
        // Empty marin.log does not rotate.
        fs::write(dir.join("marin.log"), b"").unwrap();
        rotate_session_logs(&dir, 3);
        assert!(!dir.join("marin.1.log").exists());

        for run in ["run1", "run2", "run3", "run4"] {
            fs::write(dir.join("marin.log"), run.as_bytes()).unwrap();
            rotate_session_logs(&dir, 3);
        }
        assert!(!dir.join("marin.log").exists());
        assert_eq!(fs::read_to_string(dir.join("marin.1.log")).unwrap(), "run4");
        assert_eq!(fs::read_to_string(dir.join("marin.2.log")).unwrap(), "run3");
        assert_eq!(fs::read_to_string(dir.join("marin.3.log")).unwrap(), "run2");
        assert!(!dir.join("marin.4.log").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn session_log_caps_normal_writes_but_records_unbounded_crash_tail() {
        let dir = temp_log_dir("cap");
        let path = dir.join("marin.log");
        let mut log = SessionLog::create(&path, 16).unwrap();
        log.write_chunk(b"0123456789");
        log.write_chunk(b"abcdefghij");
        log.write_chunk(b"ignored");
        log.write_unbounded(b"[CRASH TAIL]\n");
        drop(log);
        let written = fs::read_to_string(&path).unwrap();
        assert!(written.starts_with("0123456789abcdef\n... [marin.log capped"));
        assert!(written.ends_with("[CRASH TAIL]\n"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn crash_report_appends_and_formats_thread_location_and_backtrace() {
        let dir = temp_log_dir("crash");
        let r1 = format_panic_report(
            "marin-video",
            Some(("crates/marin-shell/src/win/video.rs", 151, 9)),
            "device lost",
            "   0: marin::video",
            "2026-12-11T20:15:00+09:00",
        );
        let r2 = format_fatal_report("unknown option --bad", "2026-12-11T20:16:00+09:00");
        let path = append_crash_report(&dir, &r1).unwrap();
        append_crash_report(&dir, &r2).unwrap();
        let text = fs::read_to_string(path).unwrap();
        assert!(text.contains("[CRASH] 2026-12-11T20:15:00+09:00"));
        assert!(text.contains("thread: marin-video"));
        assert!(text.contains("location: crates/marin-shell/src/win/video.rs:151:9"));
        assert!(text.contains("panic: device lost"));
        assert!(text.contains("[FATAL] 2026-12-11T20:16:00+09:00"));
        assert!(text.contains("error: unknown option --bad"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn decode_utf8_chunk_preserves_multibyte_characters_split_across_reads() {
        let msg = "保存されている http://localhost:40772 に接続できませんでした\n";
        let bytes = msg.as_bytes();
        let mut pending = Vec::new();
        let mut out = String::new();
        // Feed 1, 2, 5 bytes at a time to split 3-byte Japanese UTF-8 sequences mid-codepoint.
        for chunk in bytes.chunks(2) {
            out.push_str(&decode_utf8_chunk(&mut pending, chunk));
        }
        assert!(pending.is_empty());
        assert_eq!(out, msg);
    }

    #[test]
    fn stack_number_formatters_render_hex_and_decimal_cleanly() {
        let mut h8 = [0u8; 8];
        format_u64_hex(0xC000_0005, &mut h8);
        assert_eq!(&h8, b"c0000005");
        let mut h16 = [0u8; 16];
        format_u64_hex(0x0000_7ff6_1234_abcd, &mut h16);
        assert_eq!(&h16, b"00007ff61234abcd");
        let mut dec = [0u8; 12];
        let n0 = format_u64_dec(0, &mut dec);
        assert_eq!(&dec[..n0], b"0");
        let n1 = format_u64_dec(42678, &mut dec);
        assert_eq!(&dec[..n1], b"42678");
    }

    #[test]
    fn child_process_uses_own_log_without_rotating_parent_log() {
        let dir = temp_log_dir("child");
        let parent_log = dir.join(SESSION_LOG);
        fs::write(&parent_log, b"parent active log\n").unwrap();

        let child_path = prepare_session_log_path(&dir, true, 4242);
        assert_eq!(child_path, dir.join("marin-child-4242.log"));
        assert_eq!(fs::read_to_string(&parent_log).unwrap(), "parent active log\n");
        assert!(!dir.join("marin.1.log").exists());

        let primary_path = prepare_session_log_path(&dir, false, 1001);
        assert_eq!(primary_path, parent_log);
        assert_eq!(fs::read_to_string(dir.join("marin.1.log")).unwrap(), "parent active log\n");
        let _ = fs::remove_dir_all(&dir);
    }
}

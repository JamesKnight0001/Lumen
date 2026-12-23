//! Starting the native build that `lumen run` made, so that the program
//! behaves as if it were the `lumen run` process: ending `lumen run` ends the
//! program, signals and Ctrl+C reach it once, and its exit code comes back.
//! Programs that the running program starts and leaves behind go on.

use std::path::Path;
use std::process::Command;

/// On Unix the program takes the place of this process, so every signal,
/// including `SIGKILL`, and the exit status are its own. A small shell that
/// stays behind removes the temporary directory when the program has ended.
#[cfg(unix)]
pub fn run_and_exit(mut program: Command, temporary_dir: &Path) -> std::io::Error {
    use std::os::unix::process::CommandExt;
    use std::process::Stdio;
    // The inner shell is left to the system, so the program gets no child that
    // it did not start. Its own process group keeps Ctrl+C away from it.
    let _ = Command::new("/bin/sh")
        .args([
            "-c",
            "(while kill -0 \"$1\" 2>/dev/null; do sleep 1; done; rm -rf \"$2\") &",
            "lumen-run-cleanup",
            &std::process::id().to_string(),
        ])
        .arg(temporary_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .status();
    let error = program.exec();
    // Still here: the program did not start.
    let _ = std::fs::remove_dir_all(temporary_dir);
    error
}

/// On Windows the program is a child in a job that the system ends together
/// with this process. Returns only if the program could not be started.
#[cfg(windows)]
pub fn run_and_exit(mut program: Command, temporary_dir: &Path) -> std::io::Error {
    // Ctrl+C reaches every process of the console, so the program gets it
    // directly. This process must outlive it to pass on the exit code.
    windows::stay_on_ctrl_c();
    let job = windows::kill_on_close_job();
    let status = program.spawn().and_then(|mut child| {
        // Without the job the program still runs; it only survives when this
        // process is ended from outside.
        if let Some(job) = job {
            windows::assign(job, &child);
        }
        child.wait()
    });
    let _ = std::fs::remove_dir_all(temporary_dir);
    match status {
        Ok(status) => std::process::exit(status.code().unwrap_or(1)),
        Err(error) => error,
    }
}

#[cfg(windows)]
mod windows {
    use std::ffi::c_void;
    use std::os::windows::io::AsRawHandle;

    type Handle = *mut c_void;

    const EXTENDED_LIMIT_INFORMATION: i32 = 9;
    const LIMIT_SILENT_BREAKAWAY_OK: u32 = 0x1000;
    const LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x2000;
    const CTRL_C_EVENT: u32 = 0;
    const CTRL_BREAK_EVENT: u32 = 1;

    #[repr(C)]
    #[derive(Default)]
    struct BasicLimits {
        process_user_time: i64,
        job_user_time: i64,
        limit_flags: u32,
        minimum_working_set: usize,
        maximum_working_set: usize,
        active_processes: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct ExtendedLimits {
        basic: BasicLimits,
        io_counters: [u64; 6],
        process_memory: usize,
        job_memory: usize,
        peak_process_memory: usize,
        peak_job_memory: usize,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateJobObjectW(attributes: *const c_void, name: *const u16) -> Handle;
        fn SetInformationJobObject(job: Handle, class: i32, info: *const c_void, size: u32) -> i32;
        fn AssignProcessToJobObject(job: Handle, process: Handle) -> i32;
        fn CloseHandle(handle: Handle) -> i32;
        fn SetConsoleCtrlHandler(
            handler: Option<unsafe extern "system" fn(u32) -> i32>,
            add: i32,
        ) -> i32;
    }

    unsafe extern "system" fn keep_running(event: u32) -> i32 {
        i32::from(event == CTRL_C_EVENT || event == CTRL_BREAK_EVENT)
    }

    pub fn stay_on_ctrl_c() {
        // SAFETY: the handler is a function that lives as long as the process
        // and touches no shared state.
        unsafe {
            SetConsoleCtrlHandler(Some(keep_running), 1);
        }
    }

    /// A job that ends its processes when its last handle closes, which the
    /// system does when this process ends for any reason. The handle stays
    /// open on purpose. Processes that a member starts are not members.
    pub fn kill_on_close_job() -> Option<Handle> {
        let mut limits = ExtendedLimits::default();
        limits.basic.limit_flags = LIMIT_KILL_ON_JOB_CLOSE | LIMIT_SILENT_BREAKAWAY_OK;
        // SAFETY: `limits` has the layout of JOBOBJECT_EXTENDED_LIMIT_INFORMATION
        // and outlives the call, which gets its size. The handle is closed
        // only if it cannot be configured, and is not used after that.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return None;
            }
            let set = SetInformationJobObject(
                job,
                EXTENDED_LIMIT_INFORMATION,
                std::ptr::addr_of!(limits).cast(),
                std::mem::size_of::<ExtendedLimits>() as u32,
            );
            if set == 0 {
                CloseHandle(job);
                return None;
            }
            Some(job)
        }
    }

    pub fn assign(job: Handle, child: &std::process::Child) {
        // SAFETY: both handles are open; `child` owns the process handle.
        unsafe {
            AssignProcessToJobObject(job, child.as_raw_handle().cast());
        }
    }
}

/// Other systems have no way to tie the two processes together.
#[cfg(not(any(unix, windows)))]
pub fn run_and_exit(mut program: Command, temporary_dir: &Path) -> std::io::Error {
    let status = program.status();
    let _ = std::fs::remove_dir_all(temporary_dir);
    match status {
        Ok(status) => std::process::exit(status.code().unwrap_or(1)),
        Err(error) => error,
    }
}

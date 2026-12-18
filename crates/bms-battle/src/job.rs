//! Ties tunnel child processes to this process's lifetime (docs/battle.md 12.4).
//!
//! On Windows every child is put into a job object created with
//! `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`. The job handle is never closed, so the OS closes it
//! when bms-battle exits for any reason (even `taskkill /F` or a crash) and terminates the
//! children with it. Failures are logged and never block the caller; `kill_on_drop` still
//! covers the normal paths. On other platforms this is a no-op.

#![allow(unsafe_code)]

use tokio::process::Child;

/// Assigns `child` to the process-wide kill-on-close job. Best effort.
pub fn bind_to_process_lifetime(child: &Child) {
    #[cfg(windows)]
    imp::bind(child);
    #[cfg(not(windows))]
    let _ = child;
}

#[cfg(windows)]
mod imp {
    use std::sync::OnceLock;
    use tokio::process::Child;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };

    /// Owned job handle that lives for the rest of the process.
    struct Job(HANDLE);

    // SAFETY: a job object handle is a process-wide kernel handle usable from any thread,
    // and this value is never mutated or closed after creation.
    unsafe impl Send for Job {}
    // SAFETY: see above; only shared reads of the handle value happen.
    unsafe impl Sync for Job {}

    fn create_job() -> Result<Job, std::io::Error> {
        // SAFETY: null attributes and null name are allowed; the result is checked below.
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: the struct is plain data for which all-zero is a valid value.
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: `handle` is a valid job handle and `info` is a live struct whose exact size is
        // passed with the matching information class.
        let ok = unsafe {
            SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                std::ptr::from_ref(&info).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if ok == 0 {
            let err = std::io::Error::last_os_error();
            // SAFETY: `handle` is valid, owned here, and not used afterwards.
            unsafe { CloseHandle(handle) };
            return Err(err);
        }
        Ok(Job(handle))
    }

    pub(super) fn bind(child: &Child) {
        static JOB: OnceLock<Option<Job>> = OnceLock::new();
        let job = JOB.get_or_init(|| match create_job() {
            Ok(job) => Some(job),
            Err(err) => {
                tracing::warn!("cannot create the tunnel job object: {err}");
                None
            }
        });
        let Some(job) = job else { return };
        let Some(process) = child.raw_handle() else {
            tracing::warn!("the tunnel process has already exited; not adding it to the job");
            return;
        };
        // SAFETY: both handles are valid: the job lives for the whole process, and `process`
        // is owned by `child`, which the caller keeps alive across this call.
        let ok = unsafe { AssignProcessToJobObject(job.0, process as HANDLE) };
        if ok == 0 {
            tracing::warn!(
                "cannot add the tunnel process to the job object: {}",
                std::io::Error::last_os_error()
            );
        }
    }
}

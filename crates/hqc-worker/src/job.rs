//! Windows job objects, what the worker has in place of process groups. A process started by one
//! that is in a job is in it too, whoever its parent is, so they can be ended together also
//! when a link of the parent chain is gone: Git Bash starts a command through a process that
//! exits, and a walk of the tree by parent pid does not reach the command.

use std::io;

use tokio::process::Child;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows_sys::Win32::System::Threading::WaitForSingleObject;

/// The job of one child of the worker. Unless it was [released](Job::release), what is still in
/// it ends when it is dropped, and when the worker's process ends, which closes the handle.
pub struct Job(HANDLE);

// SAFETY: the handle names a kernel object, not memory of a thread; the calls on it are
// thread-safe, and it is closed once, in `drop`.
unsafe impl Send for Job {}
// SAFETY: as above.
unsafe impl Sync for Job {}

impl Job {
    /// A new job with `child` in it; empty if `child` has already exited, so that the caller
    /// still reports the child's own exit status and output.
    pub fn of(child: &Child) -> io::Result<Job> {
        // SAFETY: no security attributes and no name: a new job whose handle no child inherits.
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = Job(handle);
        // No breakaway flags: MSYS (Git Bash) asks for `CREATE_BREAKAWAY_FROM_JOB` when its job
        // allows it, and its commands would get out.
        job.set_limits(JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE)?;
        let Some(process) = child.raw_handle() else {
            return Ok(job);
        };
        // SAFETY: both handles are open: the job's is ours, the process's is `child`'s.
        if unsafe { AssignProcessToJobObject(job.0, process) } == 0 {
            let e = io::Error::last_os_error();
            // SAFETY: the handle of `child`, still open; a wait of no time.
            if unsafe { WaitForSingleObject(process, 0) } != WAIT_OBJECT_0 {
                return Err(e);
            }
        }
        Ok(job)
    }

    /// Ends every process of the job.
    pub fn kill(&self) -> io::Result<()> {
        // SAFETY: our own open handle.
        if unsafe { TerminateJobObject(self.0, 1) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// Lets what is still in the job outlive it, as it does on Unix: what a process left
    /// running on purpose (a program the agent opened, git's detached maintenance).
    pub fn release(&self) -> io::Result<()> {
        self.set_limits(0)
    }

    /// [`Job::release`] after a child ended by itself: a failure is only logged.
    pub(crate) fn release_or_warn(&self) {
        if let Err(e) = self.release() {
            tracing::warn!(error = %e, "could not release a job object");
        }
    }

    fn set_limits(&self, flags: u32) -> io::Result<()> {
        // SAFETY: a structure of integers, for which all zeroes is "no limits".
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        info.BasicLimitInformation.LimitFlags = flags;
        // SAFETY: `info` is the structure of the information class, and its size is given.
        let ok = unsafe {
            SetInformationJobObject(
                self.0,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                std::mem::size_of_val(&info) as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        // SAFETY: our own handle, not used after this.
        unsafe { CloseHandle(self.0) };
    }
}

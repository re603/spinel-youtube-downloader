//! Makes sure helper programs (yt-dlp, ffmpeg) never outlive the app: they
//! are put into a Windows job object that ends its processes when the app
//! exits, however it exits.

use std::ffi::c_void;
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject,
};

fn job() -> Option<HANDLE> {
    static JOB: OnceLock<usize> = OnceLock::new();
    let handle = *JOB.get_or_init(|| {
        // SAFETY: plain Win32 calls; the handle is kept for the life of the
        // process and closed by Windows at exit, which is what ends the job.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return 0;
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            job as usize
        }
    });
    (handle != 0).then_some(handle as HANDLE)
}

/// Ties a started process, and everything it starts later, to the app's lifetime.
pub fn adopt(child: &tokio::process::Child) {
    if let (Some(job), Some(process)) = (job(), child.raw_handle()) {
        // SAFETY: both handles are valid for the duration of the call.
        unsafe {
            AssignProcessToJobObject(job, process as HANDLE);
        }
    }
}

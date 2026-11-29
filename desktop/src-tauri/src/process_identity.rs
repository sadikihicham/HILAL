// Native process identities cross the JS bridge as strings to preserve all bits.
#[cfg(target_os = "macos")]
pub fn read(pid: u32) -> Option<String> {
    use std::ffi::{c_int, c_void};

    // XNU <sys/proc_info_private.h>: PROC_PIDUNIQIDENTIFIERINFO (17).
    #[repr(C)]
    #[derive(Default)]
    struct UniqueIdentifier {
        uuid: [u8; 16],
        unique_id: u64,
        parent_unique_id: u64,
        pid_version: i32,
        original_parent_pid_version: i32,
        reserved3: u64,
        reserved4: u64,
    }

    extern "C" {
        fn proc_pidinfo(pid: c_int, flavor: c_int, arg: u64, buffer: *mut c_void, size: c_int) -> c_int;
    }

    let pid = c_int::try_from(pid).ok()?;
    let mut info = UniqueIdentifier::default();
    let size = std::mem::size_of::<UniqueIdentifier>() as c_int;
    // The buffer is writable and has the layout and size for this flavor.
    let written = unsafe { proc_pidinfo(pid, 17, 0, (&mut info as *mut UniqueIdentifier).cast(), size) };
    (written == size && info.unique_id != 0).then(|| info.unique_id.to_string())
}

#[cfg(target_os = "windows")]
pub fn read(pid: u32) -> Option<String> {
    use std::ffi::c_void;

    #[repr(C)]
    #[derive(Default)]
    struct FileTime {
        low: u32,
        high: u32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        fn GetProcessTimes(
            handle: *mut c_void,
            creation: *mut FileTime,
            exit: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }

    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    let mut creation = FileTime::default();
    let mut exit = FileTime::default();
    let mut kernel = FileTime::default();
    let mut user = FileTime::default();
    // Query only. All output pointers are writable FILETIMEs and the handle is closed.
    let success = unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let result = GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user);
        CloseHandle(handle);
        result != 0
    };
    let ticks = u64::from(creation.high) << 32 | u64::from(creation.low);
    (success && ticks != 0).then(|| ticks.to_string())
}

#[cfg(target_os = "linux")]
pub fn read(pid: u32) -> Option<String> {
    use std::os::unix::fs::MetadataExt;

    // procfs allocates a distinct directory inode for a new task. An evicted
    // inode may change even for a live task, in which case we ask again.
    let metadata = std::fs::metadata(format!("/proc/{pid}")).ok()?;
    Some(format!("{}:{}", metadata.dev(), metadata.ino()))
}

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
pub fn read(_pid: u32) -> Option<String> {
    None
}

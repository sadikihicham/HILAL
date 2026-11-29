// Native process identities cross the JS bridge as strings to preserve all bits.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub use self::posix::{read, Target};

#[cfg(target_os = "macos")]
mod posix {
    use std::ffi::c_void;
    use std::io;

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

    pub struct Target {
        pid: libc::pid_t,
        info: UniqueIdentifier,
    }

    impl Target {
        pub fn open(pid: u32) -> io::Result<Self> {
            let pid = libc::pid_t::try_from(pid).map_err(|_| io::ErrorKind::InvalidInput)?;
            if pid == 0 {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            let mut info = UniqueIdentifier::default();
            let size = std::mem::size_of::<UniqueIdentifier>() as libc::c_int;
            // The buffer is writable and has the layout and size for this flavor.
            let written = unsafe {
                libc::proc_pidinfo(pid, 17, 0, (&mut info as *mut UniqueIdentifier).cast(), size)
            };
            if written != size {
                return Err(io::Error::last_os_error());
            }
            if info.unique_id == 0 {
                return Err(io::ErrorKind::InvalidData.into());
            }
            Ok(Self { pid, info })
        }

        pub fn identity(&self) -> io::Result<String> {
            Ok(self.info.unique_id.to_string())
        }

        pub fn signal(&self, force: bool) -> io::Result<()> {
            // The kernel looks up the PID and its generation together, then
            // signals the referenced process subject to normal OS permissions.
            self.signal_version(self.info.pid_version, force)
        }

        fn signal_version(&self, version: i32, force: bool) -> io::Result<()> {
            #[repr(C)]
            struct AuditToken {
                val: [u32; 8],
            }

            type SignalWithAuditToken = unsafe extern "C" fn(*mut AuditToken, libc::c_int) -> libc::c_int;
            // Resolve the private interface at runtime so older systems can still
            // run HILAL. There is no fallback to a signal addressed only by PID.
            let symbol: *mut c_void = unsafe {
                libc::dlsym(libc::RTLD_DEFAULT, c"proc_signal_with_audittoken".as_ptr())
            };
            if symbol.is_null() {
                return Err(io::ErrorKind::Unsupported.into());
            }

            let mut token = AuditToken { val: [0; 8] };
            token.val[5] = self.pid as u32;
            token.val[7] = version as u32;
            let signal = if force { libc::SIGKILL } else { libc::SIGTERM };
            // XNU's libproc wrapper returns errno directly (0 on success).
            let send: SignalWithAuditToken = unsafe { std::mem::transmute(symbol) };
            let error = unsafe { send(&mut token, signal) };
            if error == 0 {
                Ok(())
            } else {
                Err(io::Error::from_raw_os_error(error))
            }
        }
    }

    pub fn read(pid: u32) -> Option<String> {
        Target::open(pid).ok()?.identity().ok()
    }

    #[cfg(test)]
    #[test]
    fn mismatched_pid_generation_is_rejected_by_the_kernel() {
        let mut child = std::process::Command::new("sleep").arg("10").spawn().unwrap();
        let target = Target::open(child.id()).unwrap();
        let wrong_version = target.info.pid_version.wrapping_add(1);
        for force in [false, true] {
            let result = target.signal_version(wrong_version, force);
            assert_eq!(result.unwrap_err().raw_os_error(), Some(libc::ESRCH));
            assert!(child.try_wait().unwrap().is_none());
        }
        child.kill().unwrap();
        child.wait().unwrap();
    }
}

#[cfg(target_os = "linux")]
mod posix {
    use std::fs::{File, Metadata};
    use std::io;
    use std::os::{fd::AsRawFd, unix::fs::MetadataExt};

    fn identity(metadata: Metadata) -> String {
        format!("{}:{}", metadata.dev(), metadata.ino())
    }

    pub struct Target(File);

    impl Target {
        pub fn open(pid: u32) -> io::Result<Self> {
            File::open(format!("/proc/{pid}")).map(Self)
        }

        pub fn identity(&self) -> io::Result<String> {
            // fstat checks the very same procfs handle used to send the signal.
            self.0.metadata().map(identity)
        }

        pub fn signal(&self, force: bool) -> io::Result<()> {
            let signal = if force { libc::SIGKILL } else { libc::SIGTERM };
            // Linux accepts an open /proc/PID directory as a process descriptor.
            // It remains bound to the original process, even after PID reuse.
            let result = unsafe {
                libc::syscall(
                    libc::SYS_pidfd_send_signal,
                    self.0.as_raw_fd(),
                    signal,
                    std::ptr::null::<libc::siginfo_t>(),
                    0_u32,
                )
            };
            if result == 0 {
                Ok(())
            } else {
                Err(io::Error::last_os_error())
            }
        }
    }

    pub fn read(pid: u32) -> Option<String> {
        std::fs::metadata(format!("/proc/{pid}")).ok().map(identity)
    }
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

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
pub fn read(_pid: u32) -> Option<String> {
    None
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
#[test]
fn bound_signal_respects_mode_and_rejects_exited_target() {
    use std::os::unix::process::ExitStatusExt;

    for (force, signal) in [(false, libc::SIGTERM), (true, libc::SIGKILL)] {
        let mut child = std::process::Command::new("sleep").arg("10").spawn().unwrap();
        let target = Target::open(child.id()).unwrap();
        assert_eq!(Some(target.identity().unwrap()), read(child.id()));
        target.signal(force).unwrap();
        assert_eq!(child.wait().unwrap().signal(), Some(signal));
        // Reaping the child invalidates the captured target before the second send.
        assert_eq!(target.signal(force).unwrap_err().raw_os_error(), Some(libc::ESRCH));
    }
}

use std::os::fd::RawFd;

use crate::device::IoctlRequest;

const KDSETMODE: IoctlRequest = 0x4B3A;
const KD_GRAPHICS: libc::c_int = 1;
const KD_TEXT: libc::c_int = 0;

/// Keeps the virtual console in graphics mode while the UI owns the display.
pub struct Console {
    fd: RawFd,
}

impl Console {
    pub fn acquire() -> Option<Self> {
        let path = std::ffi::CString::new("/dev/tty0").ok()?;
        // SAFETY: valid C string; the fd is closed on failure and in Drop.
        unsafe {
            let fd = libc::open(path.as_ptr(), libc::O_RDWR | libc::O_NOCTTY);
            if fd < 0 {
                return None;
            }
            if libc::ioctl(fd, KDSETMODE, KD_GRAPHICS) < 0 {
                libc::close(fd);
                return None;
            }
            Some(Self { fd })
        }
    }

    pub fn restore(&self) {
        // SAFETY: `fd` is a valid tty descriptor owned by this struct.
        unsafe {
            libc::ioctl(self.fd, KDSETMODE, KD_TEXT);
        }
    }
}

impl Drop for Console {
    fn drop(&mut self) {
        self.restore();
        // SAFETY: `fd` is owned by this struct and closed exactly once.
        unsafe {
            libc::close(self.fd);
        }
    }
}

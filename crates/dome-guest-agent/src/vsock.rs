//! The Linux virtio-vsock transport for the sentinel.
//!
//! A guest reaches its host on CID 2 (`VMADDR_CID_HOST`); the host listens on one port. Once
//! connected the socket is an ordinary byte stream, so the protocol frames are the only thing
//! written to it and nothing in the encoding knows it is vsock.

use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

/// The host's context ID on every virtio-vsock transport (`VMADDR_CID_HOST`).
pub const HOST_CID: u32 = 2;

/// Connect to the host's sentinel listener and return the connected stream.
///
/// # Errors
///
/// Returns the kernel's error when the guest has no vsock device, when the host is not listening
/// on `port`, or when the connection is refused.
#[allow(unsafe_code)]
pub fn connect(cid: u32, port: u32) -> io::Result<File> {
    // SAFETY: socket(2) with a valid family, type and protocol takes no pointers and returns
    // either a fresh descriptor or -1.
    let fd = unsafe { libc::socket(libc::AF_VSOCK, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }

    // SAFETY: `fd` is the fresh descriptor returned by socket above and no other owner exists,
    // so wrapping it in `OwnedFd` gives it exactly one owner that closes it on every path.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };

    let address = libc::sockaddr_vm {
        svm_family: libc::AF_VSOCK as libc::sa_family_t,
        svm_reserved1: 0,
        svm_port: port,
        svm_cid: cid,
        svm_zero: [0; 4],
    };

    // SAFETY: `address` is a fully initialised sockaddr_vm; the pointer and length describe
    // exactly that value, and connect(2) only reads it for the duration of the call.
    let result = unsafe {
        libc::connect(
            fd.as_raw_fd(),
            std::ptr::from_ref(&address).cast::<libc::sockaddr>(),
            std::mem::size_of::<libc::sockaddr_vm>() as libc::socklen_t,
        )
    };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }

    Ok(File::from(fd))
}

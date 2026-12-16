//! Flushing and freezing the chamber's data mount.
//!
//! The sentinel owns one writable place: the disk a foundation mounts at `/data`. A freeze request
//! flushes every filesystem with `sync(2)`, then asks the filesystem holding `/data` to freeze with
//! the `FIFREEZE` ioctl so the host can take a snapshot that does not change under it. A chamber
//! that was given no data disk has nothing to freeze, so the request succeeds after the flush and
//! says so in its detail.

use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

/// Where a foundation mounts the chamber's writable disk.
pub const DATA_MOUNT: &str = "/data";

/// `_IOWR('X', 119, int)` from `<linux/fs.h>`: freeze the filesystem an fd belongs to.
const FIFREEZE: u32 = 0xC004_5877;

/// The filesystem work a sentinel performs when its host asks.
pub trait Filesystems {
    /// Flush every cached write to disk (`sync(2)`).
    fn sync(&mut self);

    /// Freeze the data mount so a snapshot sees one moment.
    ///
    /// The caller has already called [`Filesystems::sync`]. `Ok` is the detail reported to the
    /// host; `Err` says why the mount could not be frozen.
    fn freeze_mount(&mut self) -> Result<String, String>;
}

/// The real `/data` mount of a chamber.
#[derive(Debug, Default)]
pub struct DataFilesystems;

impl Filesystems for DataFilesystems {
    #[allow(unsafe_code)]
    fn sync(&mut self) {
        // SAFETY: sync(2) takes no arguments, cannot fail, and only asks the kernel to write back
        // dirty pages; no pointer, ownership or concurrency invariant is involved.
        unsafe { libc::sync() };
    }

    fn freeze_mount(&mut self) -> Result<String, String> {
        freeze_mount_at(Path::new(DATA_MOUNT))
    }
}

fn freeze_mount_at(mount: &Path) -> Result<String, String> {
    let mount_name = mount.display();

    let data = match File::open(mount) {
        Ok(data) => data,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(format!("{mount_name} is not mounted"));
        }
        Err(error) => return Err(format!("cannot open {mount_name}: {error}")),
    };

    let data_device = data
        .metadata()
        .map_err(|error| format!("cannot stat {mount_name}: {error}"))?
        .dev();
    let root_device = std::fs::metadata("/")
        .map_err(|error| format!("cannot stat /: {error}"))?
        .dev();

    if data_device == root_device {
        // Freezing this fd would freeze the root filesystem, not a data disk.
        return Ok(format!("{mount_name} is not a separate mount"));
    }

    freeze_file(&data)
}

#[allow(unsafe_code)]
fn freeze_file(data: &File) -> Result<String, String> {
    // SAFETY: `data` owns an open descriptor to /data that stays open for this call. The ioctl
    // reads no pointer argument (0 is the unused variadic slot) and only acts on the filesystem
    // that descriptor belongs to.
    let result = unsafe { libc::ioctl(data.as_raw_fd(), FIFREEZE as _, 0) };

    if result == 0 {
        Ok(format!("froze {DATA_MOUNT}"))
    } else {
        Err(format!(
            "could not freeze {DATA_MOUNT}: {}",
            io::Error::last_os_error()
        ))
    }
}

//! A block device the guest can format, mount and write to.
//!
//! The chamber's root filesystem is an initramfs, which lives in RAM and disappears when the
//! chamber does. This is the other kind of storage: sectors behind virtio, backed by a file on the
//! host, so what the guest writes is still there afterwards.
//!
//! The protocol is deliberately dull. Each request is a chain: a sixteen-byte header saying read or
//! write and which sector, the data buffers, then a one-byte status the device writes back. There is
//! no flush, no discard and no multi-queue, because a sandbox does not need them and a protocol that
//! is not implemented cannot be wrong.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use vm_memory::{Bytes, GuestAddress};

use crate::devices::virtio_mmio::{Descriptor, QueueState, VirtioBackend, descriptor_flags};
use crate::devices::virtqueue::{available_entries, descriptor, push_used};
use crate::memory::GuestMemory;

/// A virtio block device.
pub const DEVICE_ID: u32 = 2;

/// The sector size the protocol is defined in terms of.
pub const SECTOR: u64 = 512;

/// Bytes of header in front of the data of every request.
const HEADER: usize = 16;

const QUEUE: u16 = 0;

mod request {
    pub const IN: u32 = 0;
    pub const OUT: u32 = 1;
}

mod status {
    pub const OK: u8 = 0;
    pub const IOERR: u8 = 1;
    pub const UNSUPP: u8 = 2;
}

/// The storage behind the device.
pub trait BlockBackend {
    /// The size in bytes, which the driver reads from the configuration space.
    fn capacity(&self) -> u64;

    /// Read a run of bytes at an offset.
    fn read_at(&mut self, offset: u64, buffer: &mut [u8]) -> bool;

    /// Write a run of bytes at an offset.
    fn write_at(&mut self, offset: u64, buffer: &[u8]) -> bool;
}

/// A file on the host, addressed in sectors.
pub struct FileBackend {
    file: File,
    path: PathBuf,
    bytes: u64,
}

impl FileBackend {
    /// Open an image, which must already exist at its full size.
    pub fn open(path: &Path) -> std::io::Result<Self> {
        let file = File::options().read(true).write(true).open(path)?;
        let bytes = file.metadata()?.len();

        Ok(Self {
            file,
            path: path.to_path_buf(),
            bytes,
        })
    }

    /// Where the image is, for a report.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl BlockBackend for FileBackend {
    fn capacity(&self) -> u64 {
        self.bytes
    }

    fn read_at(&mut self, offset: u64, buffer: &mut [u8]) -> bool {
        offset
            .checked_add(buffer.len() as u64)
            .is_some_and(|end| end <= self.bytes)
            && self.file.seek(SeekFrom::Start(offset)).is_ok()
            && self.file.read_exact(buffer).is_ok()
    }

    fn write_at(&mut self, offset: u64, buffer: &[u8]) -> bool {
        offset
            .checked_add(buffer.len() as u64)
            .is_some_and(|end| end <= self.bytes)
            && self.file.seek(SeekFrom::Start(offset)).is_ok()
            && self.file.write_all(buffer).is_ok()
    }
}

/// An image held in memory, for tests and for a chamber that wants a disk with no file behind it.
pub struct MemoryBackend {
    bytes: Vec<u8>,
}

impl MemoryBackend {
    /// A disk of the given size, zeroed.
    pub fn new(size: u64) -> Self {
        Self {
            bytes: vec![0u8; size as usize],
        }
    }

    /// The contents, so a test can assert what the guest wrote.
    pub fn contents(&self) -> &[u8] {
        &self.bytes
    }
}

impl BlockBackend for MemoryBackend {
    fn capacity(&self) -> u64 {
        self.bytes.len() as u64
    }

    fn read_at(&mut self, offset: u64, buffer: &mut [u8]) -> bool {
        let Some(end) = offset.checked_add(buffer.len() as u64) else {
            return false;
        };

        match self.bytes.get(offset as usize..end as usize) {
            Some(slice) => {
                buffer.copy_from_slice(slice);
                true
            }
            None => false,
        }
    }

    fn write_at(&mut self, offset: u64, buffer: &[u8]) -> bool {
        let Some(end) = offset.checked_add(buffer.len() as u64) else {
            return false;
        };

        match self.bytes.get_mut(offset as usize..end as usize) {
            Some(slice) => {
                slice.copy_from_slice(buffer);
                true
            }
            None => false,
        }
    }
}

/// The device, driving a backend.
pub struct VirtioBlk<B: BlockBackend> {
    backend: B,
    last_available: u16,
    used: u16,
    /// Requests served, so a test can tell a working device from a silent one.
    served: u64,
}

impl<B: BlockBackend> VirtioBlk<B> {
    /// A device over a backend.
    pub fn new(backend: B) -> Self {
        Self {
            backend,
            last_available: 0,
            used: 0,
            served: 0,
        }
    }

    /// How many requests the guest has had answered.
    pub fn served(&self) -> u64 {
        self.served
    }

    /// Serve every request the driver has made available.
    pub fn serve(&mut self, state: QueueState, memory: &GuestMemory) -> bool {
        let (index, entries) = available_entries(memory, state, self.last_available);
        let mut answered = false;

        for head in entries {
            let written = self.request(state, memory, head);
            self.used = push_used(memory, state, self.used, head, written);
            self.served += 1;
            answered = true;
        }

        self.last_available = index;
        answered
    }

    /// Answer one request, returning how many bytes were written into the guest's buffers.
    fn request(&mut self, state: QueueState, memory: &GuestMemory, head: u16) -> u32 {
        let Some(chain) = chain(state, memory, head) else {
            return 0;
        };

        // The chain has to have a header and a status byte, or there is nothing to answer.
        if chain.len() < 2 || chain[0].length < HEADER as u32 {
            return 0;
        }

        let header = &chain[0];
        let mut raw = [0u8; HEADER];
        if memory
            .map()
            .read_slice(&mut raw, GuestAddress(header.address))
            .is_err()
        {
            return 0;
        }

        let kind = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
        let sector = u64::from_le_bytes([
            raw[8], raw[9], raw[10], raw[11], raw[12], raw[13], raw[14], raw[15],
        ]);

        let status_index = chain.len() - 1;
        let status_descriptor = &chain[status_index];
        let mut written = 0u32;

        let outcome = match kind {
            request::IN => self.read_sectors(sector, &chain[1..status_index], memory, &mut written),
            request::OUT => {
                // A write is answered only after every byte is on the backend, because a status
                // of OK before the write is a promise the guest will believe.
                let mut data = Vec::new();

                for entry in &chain[1..status_index] {
                    let mut buffer = vec![0u8; entry.length as usize];

                    if memory
                        .map()
                        .read_slice(&mut buffer, GuestAddress(entry.address))
                        .is_err()
                    {
                        return 0;
                    }

                    data.extend_from_slice(&buffer);
                }

                let offset = sector * SECTOR;
                if self.backend.write_at(offset, &data) {
                    status::OK
                } else {
                    status::IOERR
                }
            }
            _ => status::UNSUPP,
        };

        let _ = memory
            .map()
            .write_slice(&[outcome], GuestAddress(status_descriptor.address));
        written + 1
    }

    fn read_sectors(
        &mut self,
        sector: u64,
        buffers: &[Descriptor],
        memory: &GuestMemory,
        written: &mut u32,
    ) -> u8 {
        let mut offset = sector * SECTOR;

        for entry in buffers {
            let mut buffer = vec![0u8; entry.length as usize];

            if !self.backend.read_at(offset, &mut buffer) {
                return status::IOERR;
            }

            if memory
                .map()
                .write_slice(&buffer, GuestAddress(entry.address))
                .is_err()
            {
                return status::IOERR;
            }

            offset += entry.length as u64;
            *written += entry.length;
        }

        status::OK
    }
}

fn chain(state: QueueState, memory: &GuestMemory, head: u16) -> Option<Vec<Descriptor>> {
    let mut chain = Vec::new();
    let mut index = head;

    for _ in 0..state.num {
        let entry = descriptor(memory, state, index)?;
        chain.push(entry);

        if entry.flags & descriptor_flags::NEXT == 0 {
            return Some(chain);
        }

        index = entry.next;
    }

    None
}

impl<B: BlockBackend> VirtioBackend for VirtioBlk<B> {
    fn device_id(&self) -> u32 {
        DEVICE_ID
    }

    fn device_features(&self) -> u64 {
        // Version 1 is mandatory for a modern transport, and nothing else is offered: a feature
        // the device does not implement is a feature the guest would use and be wrong.
        crate::devices::virtio_mmio::transport_features::VERSION_1
    }

    fn read_config(&self, offset: u64, data: &mut [u8]) {
        let mut space = Vec::with_capacity(8);
        space.extend_from_slice(&(self.backend.capacity() / SECTOR).to_le_bytes());

        for (index, byte) in data.iter_mut().enumerate() {
            *byte = space.get(offset as usize + index).copied().unwrap_or(0);
        }
    }

    fn write_config(&mut self, _offset: u64, _data: &[u8]) {}

    fn notify(&mut self, queue: u16, state: QueueState, memory: &GuestMemory) -> bool {
        queue == QUEUE && self.serve(state, memory)
    }
}

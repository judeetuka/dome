//! The virtio transport for the file aperture.
//!
//! 9P is a request/reply protocol with no idea what carries it. Here it is a virtqueue: the guest
//! puts a request in a descriptor chain, rings the doorbell, and this device hands the request to
//! the server, writes the reply back into the same chain, and retires it.

use std::sync::Mutex;

use vm_memory::{Bytes, GuestAddress};

use crate::devices::virtio_mmio::{QueueState, VirtioBackend, descriptor_flags};
use crate::devices::virtqueue::{available_entries, descriptor, push_used, read_chain};
use crate::memory::GuestMemory;
use crate::ninep::Server;

/// The virtio device id for 9P.
pub const DEVICE_ID: u32 = 9;

/// The queue the kernel uses.
const QUEUE: u16 = 0;

/// A 9P transport.
pub struct Virtio9p {
    /// The file server, behind a lock so the engine can inspect it while the guest runs.
    server: Mutex<Server>,
    last_available: u16,
    used: u16,
    served: u64,
}

impl Virtio9p {
    /// Serve a directory over 9P.
    pub fn new(root: impl Into<std::path::PathBuf>) -> Self {
        Self {
            server: Mutex::new(Server::new(root)),
            last_available: 0,
            used: 0,
            served: 0,
        }
    }

    /// Serve a directory that refuses every write from the chamber.
    pub fn read_only(root: impl Into<std::path::PathBuf>) -> Self {
        Self {
            server: Mutex::new(Server::read_only(root)),
            last_available: 0,
            used: 0,
            served: 0,
        }
    }

    /// How many requests have been answered, which is how a test knows the mount did anything.
    pub fn served(&self) -> u64 {
        self.served
    }

    /// Answer every request the guest has made available.
    fn serve(&mut self, state: QueueState, memory: &GuestMemory) -> bool {
        let (index, entries) = available_entries(memory, state, self.last_available);
        let mut answered = false;

        for head in entries {
            let Some(request) = read_chain(memory, state, head) else {
                continue;
            };

            let reply = {
                let mut server = self.server.lock().expect("the aperture is not poisoned");
                server.handle(&request)
            };

            if std::env::var("DOME_9P_DEBUG").is_ok() {
                let hex = |bytes: &[u8]| -> String {
                    bytes
                        .iter()
                        .take(40)
                        .map(|byte| format!("{byte:02x}"))
                        .collect()
                };

                eprintln!(
                    "9p-debug kind={} request=[{}] reply=[{}]",
                    request.get(4).copied().unwrap_or(0),
                    hex(&request),
                    hex(&reply)
                );
            }

            // A 9P chain is the request buffer followed by the buffer the answer goes in. Writing
            // the reply into the first buffer instead is silent and fatal: the kernel reads its own
            // untouched memory, decides the protocol is broken, and retries the whole mount.
            let mut written = 0u32;
            let mut at = head;

            if let Some(first) = descriptor(memory, state, head) {
                if first.flags & descriptor_flags::NEXT == 0 {
                    // No response buffer: there is nowhere to answer, so the request is retired with
                    // nothing rather than with an answer written over the question.
                    self.used = push_used(memory, state, self.used, head, 0);
                    self.served += 1;
                    continue;
                }

                at = first.next;
            }

            for _ in 0..state.num {
                let Some(buffer) = descriptor(memory, state, at) else {
                    break;
                };

                let space = buffer.length as usize;
                let remaining = reply.len().saturating_sub(written as usize);
                let take = space.min(remaining);

                if take > 0
                    && memory
                        .map()
                        .write_slice(
                            &reply[written as usize..written as usize + take],
                            GuestAddress(buffer.address),
                        )
                        .is_err()
                {
                    break;
                }

                written += take as u32;

                if buffer.flags & descriptor_flags::NEXT == 0 {
                    break;
                }

                at = buffer.next;
            }

            self.used = push_used(memory, state, self.used, head, written);
            self.served += 1;
            answered = true;
        }

        self.last_available = index;
        answered
    }
}

impl VirtioBackend for Virtio9p {
    fn device_id(&self) -> u32 {
        DEVICE_ID
    }

    fn device_features(&self) -> u64 {
        // VIRTIO_9P_MOUNT_TAG is bit 0, and a driver that has a tag in the configuration refuses to
        // probe a device that does not offer it.
        const MOUNT_TAG: u64 = 1;

        crate::devices::virtio_mmio::transport_features::VERSION_1 | MOUNT_TAG
    }

    fn read_config(&self, offset: u64, data: &mut [u8]) {
        // The configuration space starts with the tag's *length*, then the tag, then the queue count.
        // Getting that order wrong is legible in the dmesg: the driver read our tag bytes as a length
        // and reported "mount tag too long (28516 bytes)" - 28516 being 'd','o' from "domeaperture".
        // The kernel's struct is "__virtio16 tag_len; __u8 tag[]" - a two-byte length, then the tag.
        // Writing a u32 there put the tag two bytes late, and the driver registered a tag beginning
        // with two NULs: the mount then reported "no channels available for device dome", which is
        // the least obvious way a two-byte mistake can be described.
        let tag = b"dome";
        let mut space = [0u8; 40];
        space[..2].copy_from_slice(&(tag.len() as u16).to_le_bytes());
        space[2..2 + tag.len()].copy_from_slice(tag);
        space[32..36].copy_from_slice(&1u32.to_le_bytes());

        for (index, byte) in data.iter_mut().enumerate() {
            *byte = space.get(offset as usize + index).copied().unwrap_or(0);
        }

        if std::env::var("DOME_9P_DEBUG").is_ok() {
            eprintln!(
                "9p-debug read_config offset={offset} len={} data={:?}",
                data.len(),
                String::from_utf8_lossy(data)
            );
        }
    }

    fn write_config(&mut self, _offset: u64, _data: &[u8]) {}

    fn notify(&mut self, queue: u16, state: QueueState, memory: &GuestMemory) -> bool {
        let debug = std::env::var("DOME_9P_DEBUG").is_ok();

        if debug {
            eprintln!(
                "9p-debug notify queue={queue} num={} ready={}",
                state.num, state.ready
            );
        }

        let answered = queue == QUEUE && self.serve(state, memory);

        if debug {
            eprintln!("9p-debug served={} answered={answered}", self.served);
        }

        answered
    }
}

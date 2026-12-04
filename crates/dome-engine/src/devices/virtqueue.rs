//! The virtqueue, as both devices read it.
//!
//! A queue is the driver's memory, not the device's: the device borrows a view of the guest's RAM
//! for the duration of one notification, reads what the driver put there, and writes back into the
//! used ring. Nothing here owns memory, which is why every function takes it.

use vm_memory::{Bytes, GuestAddress};

use crate::devices::virtio_mmio::{Descriptor, QueueState, descriptor_flags};
use crate::memory::GuestMemory;

/// Read one descriptor.
pub fn descriptor(memory: &GuestMemory, state: QueueState, index: u16) -> Option<Descriptor> {
    crate::devices::read_descriptor(memory, state.descriptor_table, index).ok()
}

/// Walk a descriptor chain, concatenating the buffers it names.
pub fn read_chain(memory: &GuestMemory, state: QueueState, head: u16) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut index = head;

    // A chain longer than the table points in a circle, and a guest that builds one must not be
    // able to hang the device.
    for _ in 0..state.num {
        let entry = descriptor(memory, state, index)?;
        let mut buffer = vec![0u8; entry.length as usize];

        if !buffer.is_empty() {
            memory
                .map()
                .read_slice(&mut buffer, GuestAddress(entry.address))
                .ok()?;
            bytes.extend_from_slice(&buffer);
        }

        if entry.flags & descriptor_flags::NEXT == 0 {
            return Some(bytes);
        }

        index = entry.next;
    }

    None
}

/// Entries the driver added since the device last looked.
///
/// The index moves even when no entry could be read, because a driver that reused a slot expects
/// the device to have consumed it.
pub fn available_entries(memory: &GuestMemory, state: QueueState, last: u16) -> (u16, Vec<u16>) {
    let Ok(index) = read_u16(memory, state.available + 2) else {
        return (last, Vec::new());
    };

    let mut entries = Vec::new();
    let mut cursor = last;

    while cursor != index {
        let slot = cursor % state.num.max(1);
        let Ok(head) = read_u16(memory, state.available + 4 + u64::from(slot) * 2) else {
            break;
        };

        entries.push(head);
        cursor = cursor.wrapping_add(1);
    }

    (index, entries)
}

/// Add an entry to the used ring and return the new index.
pub fn push_used(
    memory: &GuestMemory,
    state: QueueState,
    last: u16,
    head: u16,
    length: u32,
) -> u16 {
    let slot = last % state.num.max(1);
    let entry = state.used + 4 + u64::from(slot) * 8;

    if write_u32(memory, entry, u32::from(head)).is_err()
        || write_u32(memory, entry + 4, length).is_err()
        || write_u16(memory, state.used + 2, last.wrapping_add(1)).is_err()
    {
        return last;
    }

    last.wrapping_add(1)
}

pub fn read_u16(memory: &GuestMemory, address: u64) -> Result<u16, ()> {
    let mut bytes = [0u8; 2];
    memory
        .map()
        .read_slice(&mut bytes, GuestAddress(address))
        .map_err(|_| ())?;
    Ok(u16::from_le_bytes(bytes))
}

pub fn write_u16(memory: &GuestMemory, address: u64, value: u16) -> Result<(), ()> {
    memory
        .map()
        .write_slice(&value.to_le_bytes(), GuestAddress(address))
        .map_err(|_| ())
}

pub fn write_u32(memory: &GuestMemory, address: u64, value: u32) -> Result<(), ()> {
    memory
        .map()
        .write_slice(&value.to_le_bytes(), GuestAddress(address))
        .map_err(|_| ())
}

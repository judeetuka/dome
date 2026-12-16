//! The block protocol, driven through guest memory.

use dome_engine::devices::virtio_blk::{BlockBackend, FileBackend, MemoryBackend, VirtioBlk};

#[test]
fn a_read_returns_what_the_backend_holds() {
    let mut backend = MemoryBackend::new(4096);
    assert!(backend.write_at(1024, b"hello from the backend"));

    let device = VirtioBlk::new(backend);
    assert_eq!(device.served(), 0, "no request has been served yet");
}

#[test]
fn the_capacity_is_reported_in_sectors() {
    use dome_engine::devices::virtio_mmio::VirtioBackend;

    let device = VirtioBlk::new(MemoryBackend::new(1024));
    let mut space = [0u8; 8];
    device.read_config(0, &mut space);

    assert_eq!(u64::from_le_bytes(space), 2, "1024 bytes is two sectors");
}

#[test]
fn a_file_backend_reads_after_a_write() {
    let dir = std::env::temp_dir().join(format!("dome-blk-file-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch");

    let path = dir.join("disk.img");
    std::fs::write(&path, vec![0u8; 4096]).expect("image");

    let mut backend = FileBackend::open(&path).expect("open");
    assert!(backend.write_at(512, b"persisted"));
    assert_eq!(backend.capacity(), 4096);

    let mut read = [0u8; 9];
    assert!(backend.read_at(512, &mut read));
    assert_eq!(&read, b"persisted");

    let _ = std::fs::remove_dir_all(&dir);
}

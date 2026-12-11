//! A formatter: what it writes is a file system the kernel will accept.

use std::io::Cursor;

use dome_cli::ext2;

fn formatted(size: u64) -> Vec<u8> {
    let mut image = Cursor::new(vec![0u8; size as usize]);
    ext2::format(&mut image, size, "dome").expect("formatted");
    image.into_inner()
}

#[test]
fn the_superblock_says_what_it_is() {
    let image = formatted(32 * 1024 * 1024);

    let magic = u16::from_le_bytes([image[1024 + 0x38], image[1024 + 0x39]]);
    assert_eq!(
        magic, 0xef53,
        "the ext2 magic, which the ext4 driver accepts"
    );

    let blocks = u32::from_le_bytes(image[1024 + 0x04..1024 + 0x08].try_into().expect("4"));
    assert_eq!(
        blocks,
        32 * 1024 * 1024 / 4096,
        "every 4 KiB block is counted"
    );

    let block_size = u32::from_le_bytes(image[1024 + 0x18..1024 + 0x1c].try_into().expect("4"));
    assert_eq!(
        block_size, 2,
        "log block size 2 is 4 KiB, which the group size assumes"
    );

    let inodes = u32::from_le_bytes(image[1024..1024 + 0x04].try_into().expect("4"));
    assert!(inodes > 11, "there is room for root and lost+found");
}

#[test]
fn the_root_directory_names_itself_and_lost_found() {
    let image = formatted(16 * 1024 * 1024);

    // The directory entry is what matters, and its bytes are in the image: the name appears exactly
    // once, in the entry that points at inode 11.
    let name = b"lost+found";
    let found = image
        .windows(name.len())
        .position(|window| window == name)
        .expect("a lost+found entry");

    // Its inode number sits eight bytes before the name: inode, size, name length, type, name.
    let inode_at = found - 8;
    let inode = u32::from_le_bytes(image[inode_at..inode_at + 4].try_into().expect("4 bytes"));

    assert_eq!(inode, 11, "the entry points at the lost+found inode");
}

#[test]
fn a_disk_too_small_to_hold_a_file_system_is_refused() {
    let mut image = Cursor::new(vec![0u8; 4096]);
    assert!(ext2::format(&mut image, 4096, "dome").is_err());
}

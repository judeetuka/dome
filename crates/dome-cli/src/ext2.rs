//! A formatter, so a build does not need one from the host.
//!
//! The layout is ext2's, which the kernel's ext4 driver mounts as it mounts anything older than
//! itself. That is a deliberate simplification: extents and checksums are what ext4 adds, and a
//! formatter that writes them is several times the size of one that does not, for a disk that will
//! hold a chamber's scratch files.
//!
//! What is written: the superblock, one group descriptor per group, the block and inode bitmaps, an
//! inode table, a root directory and a lost+found. Nothing else - no journal, no checksums, no
//! extended attributes, because a formatter that writes more than it understands produces a file
//! system that fails later, somewhere else.

use std::io::{Seek, SeekFrom, Write};

/// Where a superblock lives.
const SUPERBLOCK_AT: u64 = 1024;
const SUPERBLOCK_SIZE: usize = 1024;

/// The unit everything is counted in.
const BLOCK: u32 = 4096;
const BLOCK_BYTES: u64 = BLOCK as u64;

/// How many blocks fit in a block bitmap: one block of bits.
const BLOCKS_PER_GROUP: u32 = BLOCK * 8;

/// Inodes are fixed-size records.
const INODE_SIZE: u32 = 256;
const INODES_PER_BLOCK: u32 = BLOCK / INODE_SIZE;

/// Inodes reserved for the file system itself: root is 2, lost+found is 11.
const FIRST_INODE: u32 = 11;
const ROOT_MODE: u16 = 0o040755;
const DIRECTORY_MODE: u16 = 0o040700;

/// A moment that does not move, so two builds of the same image are the same bytes.
const EPOCH: u32 = 0;

/// The features this formatter claims: file types in directories, and nothing that needs a journal.
const FEATURE_INCOMPAT_FILETYPE: u32 = 0x0002;

/// Write a fresh file system over an image that is already the right size.
pub fn format<W: Write + Seek>(image: &mut W, size: u64, label: &str) -> Result<(), String> {
    if size < BLOCK_BYTES * 64 {
        return Err(format!("{size} bytes is too small to be a disk"));
    }

    let blocks = (size / BLOCK_BYTES) as u32;
    let groups = blocks.div_ceil(BLOCKS_PER_GROUP);
    let inodes_per_group = inodes_for(groups);

    // Group 0 holds: superblock, descriptors, bitmaps, inode table. Every other group holds its own.
    let descriptor_blocks = group_descriptor_blocks(groups);
    let inode_table_blocks = inodes_per_group.div_ceil(INODES_PER_BLOCK);

    let layout = Layout {
        blocks,
        groups,
        inodes_per_group,
        descriptor_blocks,
        inode_table_blocks,
    };

    write_superblock(image, &layout, label)?;
    write_group_descriptors(image, &layout)?;
    write_bitmaps_and_tables(image, &layout)?;
    write_root_directory(image, &layout)?;
    write_lost_and_found(image, &layout)?;

    image.flush().map_err(|error| error.to_string())?;
    Ok(())
}

struct Layout {
    blocks: u32,
    groups: u32,
    inodes_per_group: u32,
    descriptor_blocks: u32,
    inode_table_blocks: u32,
}

impl Layout {
    /// Where a group's metadata begins, in blocks.
    fn group_start(&self, group: u32) -> u32 {
        if group == 0 {
            // Superblock, descriptors, then the bitmaps and table.
            1 + self.descriptor_blocks
        } else {
            group * BLOCKS_PER_GROUP + 1 + self.descriptor_blocks
        }
    }

    fn block_bitmap(&self, group: u32) -> u32 {
        self.group_start(group)
    }

    fn inode_bitmap(&self, group: u32) -> u32 {
        self.block_bitmap(group) + 1
    }

    fn inode_table(&self, group: u32) -> u32 {
        self.inode_bitmap(group) + 1
    }

    /// Blocks taken by metadata, so they are marked used and never handed to a file.
    /// Metadata is the same size in every group; a group is named for symmetry.
    fn metadata_blocks(&self, _group: u32) -> u32 {
        1 + self.descriptor_blocks + 2 + self.inode_table_blocks
    }
}

fn inodes_for(groups: u32) -> u32 {
    // One inode per sixteen blocks is e2fsprogs' default for small volumes, rounded to a block.
    let wanted = (groups * BLOCKS_PER_GROUP / 16).max(FIRST_INODE + 1);
    wanted.div_ceil(INODES_PER_BLOCK) * INODES_PER_BLOCK
}

fn group_descriptor_blocks(groups: u32) -> u32 {
    // A descriptor is 32 bytes.
    (groups * 32).div_ceil(BLOCK).max(1)
}

fn write_superblock<W: Write + Seek>(
    image: &mut W,
    layout: &Layout,
    label: &str,
) -> Result<(), String> {
    let mut block = vec![0u8; SUPERBLOCK_SIZE];

    put_u32(&mut block, 0x00, layout.inodes_per_group * layout.groups); // s_inodes_count
    put_u32(&mut block, 0x04, layout.blocks); // s_blocks_count
    put_u32(&mut block, 0x08, 0); // s_r_blocks_count: none reserved, a chamber is not a server
    put_u32(&mut block, 0x0c, 0); // s_free_blocks_count, filled below
    put_u32(&mut block, 0x10, 0); // s_free_inodes_count
    // With 4 KiB blocks the first data block is zero, and the log block size is two.
    put_u32(&mut block, 0x14, 0); // s_first_data_block
    put_u32(&mut block, 0x18, 2); // s_log_block_size: 1024 << 2 is 4096
    put_u32(&mut block, 0x1c, 2); // s_log_frag_size: the same as the block size
    put_u32(&mut block, 0x20, BLOCKS_PER_GROUP);
    put_u32(&mut block, 0x24, BLOCKS_PER_GROUP);
    put_u32(&mut block, 0x28, layout.inodes_per_group);

    // s_mtime, s_wtime
    put_u32(&mut block, 0x2c, EPOCH);
    put_u32(&mut block, 0x30, EPOCH);
    put_u16(&mut block, 0x34, 1); // s_mnt_count
    put_u16(&mut block, 0x36, u16::MAX); // s_max_mnt_count: never check
    put_u16(&mut block, 0x38, 0xef53); // s_magic
    put_u16(&mut block, 0x3a, 1); // s_state: clean
    put_u16(&mut block, 0x3c, 1); // s_errors: continue
    put_u32(&mut block, 0x40, EPOCH); // s_lastcheck
    put_u32(&mut block, 0x44, 0); // s_checkinterval
    put_u32(&mut block, 0x48, 0); // s_creator_os: linux
    put_u32(&mut block, 0x4c, 1); // s_rev_level: dynamic
    put_u16(&mut block, 0x50, 0); // s_def_resuid
    put_u16(&mut block, 0x52, 0); // s_def_resgid
    put_u32(&mut block, 0x54, FIRST_INODE); // s_first_ino
    put_u16(&mut block, 0x58, INODE_SIZE as u16);
    put_u16(&mut block, 0x5a, 0); // s_block_group_nr
    put_u32(&mut block, 0x5c, 0); // s_feature_compat: nothing that needs a journal
    put_u32(&mut block, 0x60, FEATURE_INCOMPAT_FILETYPE);
    put_u32(&mut block, 0x64, 0); // s_feature_ro_compat
    put_u32(&mut block, 0x68, 0); // s_feature_incompat, second word
    put_u32(&mut block, 0x6c, 0); // s_feature_incompat, third word

    // The label, sixteen bytes, and where the last mount was.
    let mut name = [0u8; 16];
    for (index, byte) in label.as_bytes().iter().take(15).enumerate() {
        name[index] = *byte;
    }
    block[0x78..0x88].copy_from_slice(&name);

    // What is free, counted rather than promised: the kernel trusts these and a zero says the disk
    // is full.
    let mut free_blocks = 0;
    let mut free_inodes = 0;

    for group in 0..layout.groups {
        free_blocks += free_blocks_in(layout, group);
        free_inodes += free_inodes_in(layout, group);
    }

    put_u32(&mut block, 0x0c, free_blocks);
    put_u32(&mut block, 0x10, free_inodes);

    // s_log_groups_per_flex, then the reserved tail.
    put_u32(&mut block, 0x174, 0);

    image
        .seek(SeekFrom::Start(SUPERBLOCK_AT))
        .map_err(|error| error.to_string())?;
    image.write_all(&block).map_err(|error| error.to_string())
}

fn write_group_descriptors<W: Write + Seek>(image: &mut W, layout: &Layout) -> Result<(), String> {
    // The table starts in the block after the superblock: block 1, because with 4 KiB blocks the
    // superblock at byte 1024 lives inside block 0. This was block 2 for a while, and the kernel read
    // zeros where the descriptors should be - then reported a bitmap overlapping the superblock.
    let at = BLOCK_BYTES;

    for group in 0..layout.groups {
        let mut descriptor = vec![0u8; 32];

        put_u32(&mut descriptor, 0x00, layout.block_bitmap(group));
        put_u32(&mut descriptor, 0x04, layout.inode_bitmap(group));
        put_u32(&mut descriptor, 0x08, layout.inode_table(group));
        put_u16(&mut descriptor, 0x0c, free_blocks_in(layout, group) as u16);
        put_u16(&mut descriptor, 0x0e, free_inodes_in(layout, group) as u16);
        // The high half of the free block count, then the directory count: two directories exist,
        // and a descriptor that says one makes the checker disagree with the tree.
        put_u16(&mut descriptor, 0x10, if group == 0 { 2 } else { 0 });

        image
            .seek(SeekFrom::Start(at + u64::from(group) * 32))
            .map_err(|error| error.to_string())?;
        image
            .write_all(&descriptor)
            .map_err(|error| error.to_string())?;
    }

    Ok(())
}

fn free_blocks_in(layout: &Layout, group: u32) -> u32 {
    let first = group * BLOCKS_PER_GROUP;
    let end = (first + BLOCKS_PER_GROUP).min(layout.blocks);

    // Group zero also carries the root directory and lost+found, which are data blocks and are
    // counted against the group like metadata is.
    let data = if group == 0 { 2 } else { 0 };

    end.saturating_sub(first)
        .saturating_sub(layout.metadata_blocks(group))
        .saturating_sub(data)
}

fn free_inodes_in(layout: &Layout, group: u32) -> u32 {
    if group == 0 {
        layout.inodes_per_group - FIRST_INODE
    } else {
        layout.inodes_per_group
    }
}

fn write_bitmaps_and_tables<W: Write + Seek>(image: &mut W, layout: &Layout) -> Result<(), String> {
    for group in 0..layout.groups {
        // Blocks: metadata is used, everything else is free.
        let mut blocks = vec![0u8; BLOCK as usize];
        for block in 0..layout.metadata_blocks(group) {
            set_bit(&mut blocks, block);
        }

        // The first group also gives up the blocks before its data: block 0 is boot, block 1 is the
        // superblock, and the descriptor table follows it.
        if group == 0 {
            for block in 0..1 + layout.descriptor_blocks {
                set_bit(&mut blocks, block);
            }

            // The root directory and lost+found are data, and data is allocated: the checker found
            // them unmarked and called the difference a bitmap fault.
            set_bit(&mut blocks, layout.metadata_blocks(0));
            set_bit(&mut blocks, layout.metadata_blocks(0) + 1);
        }

        // Trailing blocks beyond the volume are marked used, so nothing is allocated past the end.
        let first = group * BLOCKS_PER_GROUP;
        for block in 0..BLOCKS_PER_GROUP {
            if first + block >= layout.blocks {
                set_bit(&mut blocks, block);
            }
        }

        image
            .seek(SeekFrom::Start(
                u64::from(layout.block_bitmap(group)) * BLOCK_BYTES,
            ))
            .map_err(|error| error.to_string())?;
        image
            .write_all(&blocks)
            .map_err(|error| error.to_string())?;

        // Inodes: the reserved ones, then root and lost+found.
        let mut inodes = vec![0u8; BLOCK as usize];
        for inode in 0..FIRST_INODE {
            set_bit(&mut inodes, inode);
        }

        // Bits past the last inode in this group belong to nobody. A bitmap that leaves them clear
        // says they are free, and the checker calls it padding.
        for inode in layout.inodes_per_group..BLOCK * 8 {
            set_bit(&mut inodes, inode);
        }

        image
            .seek(SeekFrom::Start(
                u64::from(layout.inode_bitmap(group)) * BLOCK_BYTES,
            ))
            .map_err(|error| error.to_string())?;
        image
            .write_all(&inodes)
            .map_err(|error| error.to_string())?;

        // The table itself: zeroed, and sized to what the superblock claims.
        let table = vec![0u8; (layout.inode_table_blocks * BLOCK) as usize];
        image
            .seek(SeekFrom::Start(
                u64::from(layout.inode_table(group)) * BLOCK_BYTES,
            ))
            .map_err(|error| error.to_string())?;
        image.write_all(&table).map_err(|error| error.to_string())?;
    }

    Ok(())
}

fn write_root_directory<W: Write + Seek>(image: &mut W, layout: &Layout) -> Result<(), String> {
    // The first data block after all metadata in group 0.
    let block = layout.metadata_blocks(0);
    let mut directory = vec![0u8; BLOCK as usize];

    // "." and ".." both name the root inode, which is two.
    write_entry(&mut directory, 0, 2, b".", 2, 12);
    write_entry(&mut directory, 12, 2, b"..", 2, 12);

    // lost+found, inode 11, and it takes the rest of the block.
    write_entry(
        &mut directory,
        24,
        FIRST_INODE,
        b"lost+found",
        2,
        BLOCK as u16 - 24,
    );

    // Root is linked from its own name, from its own "..", and from ".." inside lost+found.
    write_inode(
        image,
        layout,
        &Inode {
            number: 2,
            mode: ROOT_MODE,
            size: BLOCK,
            blocks: BLOCK,
            links: 3,
            pointers: &[block],
        },
    )?;

    image
        .seek(SeekFrom::Start(u64::from(block) * BLOCK_BYTES))
        .map_err(|error| error.to_string())?;
    image
        .write_all(&directory)
        .map_err(|error| error.to_string())
}

fn write_lost_and_found<W: Write + Seek>(image: &mut W, layout: &Layout) -> Result<(), String> {
    let block = layout.metadata_blocks(0) + 1;
    let mut directory = vec![0u8; BLOCK as usize];

    write_entry(&mut directory, 0, FIRST_INODE, b".", 2, 12);
    write_entry(&mut directory, 12, 2, b"..", 2, BLOCK as u16 - 12);

    write_inode(
        image,
        layout,
        &Inode {
            number: FIRST_INODE,
            mode: DIRECTORY_MODE,
            size: BLOCK,
            blocks: BLOCK,
            links: 2,
            pointers: &[block],
        },
    )?;

    image
        .seek(SeekFrom::Start(u64::from(block) * BLOCK_BYTES))
        .map_err(|error| error.to_string())?;
    image
        .write_all(&directory)
        .map_err(|error| error.to_string())
}

/// A directory entry: inode, record length, name length, file type, name.
///
/// The record length is how far the *next* entry is, so the last entry in a block has to reach its
/// end - an entry that only covers its own name leaves the rest of the block as garbage the checker
/// calls corruption.
fn write_entry(buffer: &mut [u8], at: usize, inode: u32, name: &[u8], kind: u8, record: u16) {
    put_u32(buffer, at, inode);
    put_u16(buffer, at + 4, record);
    buffer[at + 6] = name.len() as u8;
    buffer[at + 7] = kind;
    buffer[at + 8..at + 8 + name.len()].copy_from_slice(name);
}

/// One inode, with its block map.
struct Inode<'a> {
    number: u32,
    mode: u16,
    size: u32,
    blocks: u32,
    links: u16,
    pointers: &'a [u32],
}

fn write_inode<W: Write + Seek>(
    image: &mut W,
    layout: &Layout,
    entry: &Inode<'_>,
) -> Result<(), String> {
    let Inode {
        number,
        mode,
        size,
        blocks,
        links,
        pointers,
    } = *entry;
    let index = number - 1;
    let group = index / layout.inodes_per_group;
    let within = index % layout.inodes_per_group;

    let mut inode = vec![0u8; INODE_SIZE as usize];

    put_u16(&mut inode, 0x00, mode);
    put_u16(&mut inode, 0x02, 0); // uid
    put_u32(&mut inode, 0x04, size);
    put_u32(&mut inode, 0x08, 0); // atime
    put_u32(&mut inode, 0x0c, EPOCH); // ctime
    put_u32(&mut inode, 0x10, EPOCH); // mtime
    put_u32(&mut inode, 0x14, 0); // dtime
    put_u16(&mut inode, 0x18, 0); // gid
    put_u16(&mut inode, 0x1a, links);
    put_u32(&mut inode, 0x1c, blocks.div_ceil(512)); // sectors, as the kernel counts them

    // The block map: the first pointers are direct.
    for (slot, pointer) in pointers.iter().enumerate().take(12) {
        put_u32(&mut inode, 0x28 + slot * 4, *pointer);
    }

    let at = u64::from(layout.inode_table(group)) * BLOCK_BYTES
        + u64::from(within) * u64::from(INODE_SIZE);

    image
        .seek(SeekFrom::Start(at))
        .map_err(|error| error.to_string())?;
    image.write_all(&inode).map_err(|error| error.to_string())
}

fn set_bit(bits: &mut [u8], index: u32) {
    let byte = index as usize / 8;
    let bit = index as usize % 8;

    if let Some(cell) = bits.get_mut(byte) {
        *cell |= 1 << bit;
    }
}

fn put_u16(buffer: &mut [u8], at: usize, value: u16) {
    if let Some(cell) = buffer.get_mut(at..at + 2) {
        cell.copy_from_slice(&value.to_le_bytes());
    }
}

fn put_u32(buffer: &mut [u8], at: usize, value: u32) {
    if let Some(cell) = buffer.get_mut(at..at + 4) {
        cell.copy_from_slice(&value.to_le_bytes());
    }
}

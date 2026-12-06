//! The file aperture's file server, spoken to the way the kernel speaks to it.

use std::path::PathBuf;

use dome_engine::ninep::Server;

fn scratch() -> PathBuf {
    // A directory per test, not per process: tests share a process, and a shared directory means one
    // test's cleanup wipes another test's files while it runs.
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let unique = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);

    let dir = std::env::temp_dir().join(format!("dome-9p-{}-{unique}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch");
    dir
}

fn message(kind: u8, tag: u16, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&((7 + body.len()) as u32).to_le_bytes());
    out.push(kind);
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(body);
    out
}

fn text(value: &str) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&(value.len() as u16).to_le_bytes());
    out.extend_from_slice(value.as_bytes());
    out
}

#[test]
fn the_conversation_starts_by_agreeing_a_version() {
    let root = scratch();
    let mut server = Server::new(&root);

    let mut body = 8192u32.to_le_bytes().to_vec();
    body.extend(text("9P2000"));

    let reply = server.handle(&message(100, 1, &body));

    assert_eq!(reply[4], 101, "Rversion answers Tversion");
    let size = u32::from_le_bytes(reply[7..11].try_into().expect("size"));
    assert_eq!(size, 8192);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_walk_that_names_the_parent_is_refused() {
    let root = scratch();
    std::fs::write(root.join("inside.txt"), b"hello").expect("file");

    let mut server = Server::new(&root);

    // attach
    let mut attach = 1u32.to_le_bytes().to_vec();
    attach.extend(0u32.to_le_bytes());
    attach.extend(text("dome"));
    attach.extend(text(""));
    server.handle(&message(104, 1, &attach));

    // walk one level up, which is the whole aperture boundary in one message
    let mut walk = 1u32.to_le_bytes().to_vec();
    walk.extend(2u32.to_le_bytes());
    walk.extend(1u16.to_le_bytes());
    walk.extend(text(".."));

    let reply = server.handle(&message(110, 2, &walk));
    assert_eq!(reply[4], 7, "a refusal is an Rlerror");

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_file_can_be_walked_opened_and_read() {
    let root = scratch();
    std::fs::write(root.join("note.txt"), b"through the aperture").expect("file");

    let mut server = Server::new(&root);

    let mut attach = 1u32.to_le_bytes().to_vec();
    attach.extend(0u32.to_le_bytes());
    attach.extend(text("dome"));
    attach.extend(text(""));
    server.handle(&message(104, 1, &attach));

    let mut walk = 1u32.to_le_bytes().to_vec();
    walk.extend(2u32.to_le_bytes());
    walk.extend(1u16.to_le_bytes());
    walk.extend(text("note.txt"));
    let walked = server.handle(&message(110, 1, &walk));
    assert_eq!(walked[4], 111, "Rwalk");
    assert_eq!(
        u16::from_le_bytes([walked[7], walked[8]]),
        1,
        "one name walked"
    );

    // 9P2000.L opens with Tlopen(12) and host-style flags; Topen(112) is the base message.
    let mut open = 2u32.to_le_bytes().to_vec();
    open.extend(0u32.to_le_bytes());
    let opened = server.handle(&message(12, 1, &open));
    assert_eq!(opened[4], 13, "Rlopen answers Tlopen");

    let mut read = 2u32.to_le_bytes().to_vec();
    read.extend(0u64.to_le_bytes());
    read.extend(64u32.to_le_bytes());
    let reply = server.handle(&message(116, 1, &read));

    let count = u32::from_le_bytes(reply[7..11].try_into().expect("count")) as usize;
    assert_eq!(&reply[11..11 + count], b"through the aperture");

    let _ = std::fs::remove_dir_all(&root);
}

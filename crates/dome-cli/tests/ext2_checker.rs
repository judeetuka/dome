//! A formatter, judged by the tools that know the format.
//!
//! The unit tests check fields; this one writes a real image and asks e2fsck what it thinks. A
//! formatter that satisfies its own tests and not the checker is a formatter with a bug and a story.

use std::io::Cursor;

use dome_cli::ext2;

#[test]
fn the_hosts_own_checker_accepts_what_we_write() {
    let size = 32 * 1024 * 1024u64;
    let mut image = Cursor::new(vec![0u8; size as usize]);
    ext2::format(&mut image, size, "dome").expect("formatted");

    let dir = std::env::temp_dir().join(format!("dome-ext2-checker-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch");

    let path = dir.join("disk.img");
    std::fs::write(&path, image.into_inner()).expect("write");

    let checked = std::process::Command::new("e2fsck")
        .args(["-fn", path.to_str().expect("a path")])
        .output();

    match checked {
        Ok(output) => {
            let report = String::from_utf8_lossy(&output.stdout);
            let errors = String::from_utf8_lossy(&output.stderr);
            let combined = format!("{report}{errors}");

            // e2fsck -fn exits zero when the file system is clean, and non-zero when it would fix
            // something. A formatter that writes a *clean* file system passes; one that writes
            // something needing repair does not.
            assert!(
                output.status.success(),
                "the checker has complaints:\n{combined}"
            );
            assert!(
                !combined.contains("corrupted") && !combined.contains("should be"),
                "the checker found damage:\n{combined}"
            );
        }
        Err(error) => {
            // Without e2fsprogs there is nothing to ask; say so rather than pretending to pass.
            eprintln!("skipping the checker: e2fsck is not available ({error})");
        }
    }

    let _ = std::fs::remove_dir_all(&dir);
}

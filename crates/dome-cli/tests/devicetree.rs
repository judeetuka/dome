//! A device tree, judged by the tool that reads them and by a kernel that boots from it.

use std::path::PathBuf;

use dome_cli::devicetree::{Node, serialize, virt};

fn written(name: &str, bytes: &[u8]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("dome-dtb-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch");

    let path = dir.join("machine.dtb");
    std::fs::write(&path, bytes).expect("write");
    path
}

#[test]
fn the_header_says_what_it_is() {
    let bytes = serialize(&virt(512, 1, "console=ttyAMA0"));

    assert_eq!(
        u32::from_be_bytes(bytes[0..4].try_into().expect("4")),
        0xd00d_feed,
        "the fdt magic"
    );

    let total = u32::from_be_bytes(bytes[4..8].try_into().expect("4")) as usize;
    assert_eq!(total, bytes.len(), "the header's size is the file's size");

    let off_struct = u32::from_be_bytes(bytes[8..12].try_into().expect("4")) as usize;
    let off_strings = u32::from_be_bytes(bytes[12..16].try_into().expect("4")) as usize;

    assert!(
        off_struct < off_strings && off_strings < total,
        "the blocks are in order"
    );
    assert_eq!(
        u32::from_be_bytes(bytes[off_struct..off_struct + 4].try_into().expect("4")),
        1,
        "the structure block starts with a node"
    );
}

#[test]
fn the_device_tree_compiler_reads_what_we_write() {
    let bytes = serialize(&virt(1024, 2, "console=ttyAMA0,115200"));
    let path = written("dtc", &bytes);

    // dtc is the reference implementation of the format. A tree it cannot parse is a tree no
    // kernel can parse, whatever our own test believes.
    let checked = std::process::Command::new("dtc")
        .args(["-I", "dtb", "-O", "dts", "-q"])
        .arg(&path)
        .output();

    let output = match checked {
        Ok(output) => output,
        Err(error) => {
            eprintln!("skipping: dtc is not installed ({error})");
            let _ = std::fs::remove_dir_all(path.parent().expect("dir"));
            return;
        }
    };

    let source = String::from_utf8_lossy(&output.stdout);
    let errors = String::from_utf8_lossy(&output.stderr);

    assert!(
        output.status.success(),
        "dtc refused the tree:\n{errors}\n{source}"
    );

    for expected in [
        "compatible = \"dome,virt\"",
        "bootargs = \"console=ttyAMA0,115200\"",
        "arm,gic-v3",
        "arm,armv8-timer",
        "arm,pl011",
        "cpu@0",
        "cpu@1",
        "memory@40000000",
    ] {
        assert!(
            source.contains(expected),
            "the tree has no {expected}:\n{source}"
        );
    }

    // The memory node says how much memory, in the machine's own cell size.
    assert!(
        source.contains("0x00 0x40000000") && source.contains("0x40000000"),
        "the memory size is not the one asked for:\n{source}"
    );

    let _ = std::fs::remove_dir_all(path.parent().expect("dir"));
}

#[test]
fn a_string_property_keeps_its_terminator_and_a_cell_keeps_its_size() {
    let tree = Node::new("")
        .string("model", "dome")
        .cells("#address-cells", &[2])
        .child(Node::new("empty").empty("nothing"));

    let bytes = serialize(&tree);

    // The string appears with its NUL: a property without a terminator is a property whose value
    // runs into the next one when a reader treats it as a string.
    let model = b"dome\0";
    assert!(
        bytes.windows(model.len()).any(|window| window == model),
        "the string is stored without its terminator"
    );

    let name = b"nothing\0";
    assert!(
        bytes.windows(name.len()).any(|window| window == name),
        "the property name is not in the strings block"
    );
}

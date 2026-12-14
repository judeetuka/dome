//! Device trees: the machine, written down as data.
//!
//! An arm64 kernel is not told what machine it is on by a firmware interface; it reads a flattened
//! device tree that the loader places in memory and hands to it in a register. A hypervisor that
//! boots arm64 therefore has to produce one, and it is a document rather than a program: nodes,
//! properties, byte arrays.
//!
//! This writes the format directly (the Devicetree Specification, and its Flattened Devicetree
//! layout, FDT). It is deliberately a writer and not a parser: the only reader that matters is a
//! kernel.

/// The magic at the start of every flattened device tree.
const FDT_MAGIC: u32 = 0xd00d_feed;

/// The version this writer produces, and the oldest it may claim compatibility with.
const FDT_VERSION: u32 = 17;
const FDT_LAST_COMPATIBLE: u32 = 16;

/// One node: a name, its properties, and its children.
#[derive(Debug, Default, Clone)]
pub struct Node {
    /// The node's name. The root's name is empty, as the format requires.
    pub name: String,
    props: Vec<Property>,
    children: Vec<Node>,
}

#[derive(Debug, Clone)]
struct Property {
    name: String,
    value: Vec<u8>,
}

impl Node {
    /// A node with a name.
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            ..Self::default()
        }
    }

    /// A property holding a string, which is stored with its terminator.
    pub fn string(mut self, name: &str, value: &str) -> Self {
        let mut bytes = value.as_bytes().to_vec();
        bytes.push(0);
        self.props.push(Property {
            name: name.to_owned(),
            value: bytes,
        });
        self
    }

    /// A property holding several strings, each with its own terminator.
    ///
    /// A compatible list is written this way, and so is a clock name list: one property, many
    /// values, and a reader that knows how many to expect.
    pub fn strings(mut self, name: &str, values: &[&str]) -> Self {
        let mut bytes = Vec::new();
        for value in values {
            bytes.extend_from_slice(value.as_bytes());
            bytes.push(0);
        }
        self.props.push(Property {
            name: name.to_owned(),
            value: bytes,
        });
        self
    }

    /// A property holding one or more big-endian cells.
    pub fn cells(mut self, name: &str, values: &[u32]) -> Self {
        let mut bytes = Vec::with_capacity(values.len() * 4);
        for value in values {
            bytes.extend_from_slice(&value.to_be_bytes());
        }
        self.props.push(Property {
            name: name.to_owned(),
            value: bytes,
        });
        self
    }

    /// A property holding one or more big-endian 64-bit addresses.
    pub fn addresses(mut self, name: &str, values: &[u64]) -> Self {
        let mut bytes = Vec::with_capacity(values.len() * 8);
        for value in values {
            bytes.extend_from_slice(&value.to_be_bytes());
        }
        self.props.push(Property {
            name: name.to_owned(),
            value: bytes,
        });
        self
    }

    /// A property with no value, which the format represents as a length of zero.
    pub fn empty(mut self, name: &str) -> Self {
        self.props.push(Property {
            name: name.to_owned(),
            value: Vec::new(),
        });
        self
    }

    /// A child node.
    pub fn child(mut self, node: Node) -> Self {
        self.children.push(node);
        self
    }
}

/// The interrupt controller a machine presents.
///
/// Not a detail to guess: a tree that announces GICv3 to a machine with GICv2 does not fail
/// politely, it reads registers that are not there and the kernel aborts inside gic_of_init.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum Gic {
    /// The older controller, whose cpu interface is a second region beside the distributor.
    V2,
    /// The newer one, with a redistributor per cpu.
    V3,
}

/// The device tree for a machine that looks like the one a chamber runs on.
///
/// The shape follows QEMU's virt machine, because that is the machine an arm64 chamber is tested
/// against, and a kernel that boots under it boots under ours.
pub fn virt(memory_mib: u64, cpus: u32, bootargs: &str) -> Node {
    virt_with(memory_mib, cpus, bootargs, Gic::V3)
}

/// The same machine, with the interrupt controller named.
pub fn virt_with(memory_mib: u64, cpus: u32, bootargs: &str, gic: Gic) -> Node {
    let memory_base: u64 = 0x4000_0000;
    let memory_size: u64 = memory_mib * 1024 * 1024;

    // The interrupt controller's regions: the distributor and the redistributor.
    let gic_dist: u64 = 0x0800_0000;
    let gic_redist: u64 = 0x080a_0000;
    let gic_redist_size: u64 = 0x00f6_0000;

    let console_base: u64 = 0x0900_0000;
    let pl031_base: u64 = 0x0901_0000;

    let cpus = (0..cpus).fold(
        Node::new("cpus")
            .cells("#address-cells", &[1])
            .cells("#size-cells", &[0]),
        |node, index| {
            node.child(
                Node::new(&format!("cpu@{index}"))
                    .string("device_type", "cpu")
                    .string("compatible", "arm,cortex-a72")
                    // A cpu on arm64 is brought up by the platform call interface. Without this the
                    // kernel brings up the one cpu it was started on and stops there.
                    .string("enable-method", "psci")
                    .cells("reg", &[index]),
            )
        },
    );

    Node::new("")
        .string("compatible", "dome,virt")
        .cells("#address-cells", &[2])
        .cells("#size-cells", &[2])
        // Anything with an interrupt but no parent of its own belongs to this controller.
        .cells("interrupt-parent", &[1])
        .child(
            Node::new("chosen")
                .string("bootargs", bootargs)
                // Where the console is, so a kernel that was not told on the command line still
                // finds it.
                .string("stdout-path", "/serial@9000000"),
        )
        .child(
            Node::new("memory@40000000")
                .string("device_type", "memory")
                .addresses("reg", &[memory_base, memory_size]),
        )
        .child(cpus)
        .child(match gic {
            Gic::V2 => Node::new("interrupt-controller@8000000")
                .string("compatible", "arm,cortex-a15-gic")
                .empty("interrupt-controller")
                .cells("phandle", &[1])
                .cells("#interrupt-cells", &[3])
                // The distributor and the cpu interface are two regions side by side, each 64 KiB.
                .addresses("reg", &[gic_dist, 0x10000, gic_dist + 0x10000, 0x10000]),
            Gic::V3 => Node::new("interrupt-controller@8000000")
                .string("compatible", "arm,gic-v3")
                .empty("interrupt-controller")
                .cells("phandle", &[1])
                .cells("#interrupt-cells", &[3])
                // The maintenance interrupt: the part of a GICv3 that tells the kernel about an
                // error in the controller itself.
                .cells("interrupts", &[1, 9, 4])
                .addresses("reg", &[gic_dist, 0x10000, gic_redist, gic_redist_size]),
        })
        .child(
            Node::new("timer")
                .string("compatible", "arm,armv8-timer")
                .cells("interrupt-parent", &[1])
                // The four timers every arm64 machine has, as level-triggered interrupts.
                .cells("interrupts", &[1, 13, 4, 1, 14, 4, 1, 11, 4, 1, 10, 4]),
        )
        .child(
            // A fixed clock. The PL011 is a primecell, which means its driver asks for a clock and
            // will not probe without one - the reason a tree without this boots only as far as
            // earlycon and then goes quiet.
            Node::new("apb-pclk")
                .string("compatible", "fixed-clock")
                .cells("#clock-cells", &[0])
                .cells("clock-frequency", &[24_000_000])
                .cells("phandle", &[2]),
        )
        .child(
            Node::new("serial@9000000")
                .strings("compatible", &["arm,pl011", "arm,primecell"])
                .addresses("reg", &[console_base, 0x1000])
                .cells("interrupt-parent", &[1])
                .cells("interrupts", &[0, 1, 4])
                .strings("clock-names", &["uartclk", "apb_pclk"])
                .cells("clocks", &[2, 2]),
        )
        .child(
            Node::new("rtc@9010000")
                .strings("compatible", &["arm,pl031", "arm,primecell"])
                .addresses("reg", &[pl031_base, 0x1000])
                .cells("interrupt-parent", &[1])
                .cells("interrupts", &[0, 2, 4])
                .strings("clock-names", &["apb_pclk"])
                .cells("clocks", &[2]),
        )
        .child(
            Node::new("psci")
                .string("compatible", "arm,psci-1.0")
                .string("method", "hvc"),
        )
}

/// Write the tree in the flattened form a kernel reads.
pub fn serialize(root: &Node) -> Vec<u8> {
    let mut strings = Strings::default();
    let mut structure = Vec::new();

    write_node(&mut structure, &mut strings, root);

    // The structure block ends with a terminator, as every well-formed tree does.
    push_u32(&mut structure, 9);

    // Layout: header, memory reservation map, structure block, strings block.
    let header_size = 40;
    let reservations = [0u64; 2]; // one terminator entry: address and size, both zero
    let reservation_bytes: Vec<u8> = reservations
        .iter()
        .flat_map(|value| value.to_be_bytes())
        .collect();

    let off_reserve = header_size as u32;
    let off_struct = off_reserve + reservation_bytes.len() as u32;
    let off_strings = off_struct + structure.len() as u32;
    let total = off_strings + strings.bytes.len() as u32;

    let mut out = Vec::with_capacity(total as usize);

    push_u32(&mut out, FDT_MAGIC);
    push_u32(&mut out, total);
    push_u32(&mut out, off_struct);
    push_u32(&mut out, off_strings);
    push_u32(&mut out, off_reserve);
    push_u32(&mut out, FDT_VERSION);
    push_u32(&mut out, FDT_LAST_COMPATIBLE);
    push_u32(&mut out, 0); // the cpu that booted us
    push_u32(&mut out, strings.bytes.len() as u32);
    push_u32(&mut out, structure.len() as u32);

    out.extend_from_slice(&reservation_bytes);
    out.extend_from_slice(&structure);
    out.extend_from_slice(&strings.bytes);

    out
}

#[derive(Default)]
struct Strings {
    bytes: Vec<u8>,
}

impl Strings {
    /// Where a property name lives in the strings block, adding it if it is new.
    fn offset(&mut self, name: &str) -> u32 {
        let needle = name.as_bytes();

        // The block is a sequence of NUL-terminated names; a name may be shared by many properties.
        let mut at = 0;
        while at < self.bytes.len() {
            let end = self.bytes[at..]
                .iter()
                .position(|byte| *byte == 0)
                .map(|offset| at + offset)
                .unwrap_or(self.bytes.len());

            if &self.bytes[at..end] == needle {
                return at as u32;
            }

            at = end + 1;
        }

        let offset = self.bytes.len() as u32;
        self.bytes.extend_from_slice(needle);
        self.bytes.push(0);
        offset
    }
}

fn write_node(out: &mut Vec<u8>, strings: &mut Strings, node: &Node) {
    push_u32(out, 1); // FDT_BEGIN_NODE
    out.extend_from_slice(node.name.as_bytes());
    out.push(0);
    align(out);

    for property in &node.props {
        push_u32(out, 3); // FDT_PROP
        push_u32(out, property.value.len() as u32);
        push_u32(out, strings.offset(&property.name));
        out.extend_from_slice(&property.value);
        align(out);
    }

    for child in &node.children {
        write_node(out, strings, child);
    }

    push_u32(out, 2); // FDT_END_NODE
}

fn push_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_be_bytes());
}

/// Every field in the format starts on a four-byte boundary.
fn align(out: &mut Vec<u8>) {
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
}

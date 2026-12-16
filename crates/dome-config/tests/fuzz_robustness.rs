//! Deterministic robustness tests for the TOML blueprint and recipe parsers.
//!
//! These feed malformed strings through `Blueprint::from_toml` and `Recipe::from_toml` without
//! adding a fuzzing dependency. A fixed-seed LCG supplies repeatable pseudo-random strings and
//! bit-flipped valid fixtures; every call is wrapped so a panic fails with the offending input.
//! Malformed inputs are asserted to return `Err`; arbitrary mutated strings only have to avoid
//! panicking because a mutation can legitimately leave a valid document.

use std::panic::{AssertUnwindSafe, catch_unwind};

use dome_config::foundation_recipe::Recipe;
use dome_config::{Blueprint, ConfigError};

const ITERATIONS: usize = 2_000;

const RANDOM_CHARS: &[char] = &[
    '[', ']', '=', ' ', '.', ',', '#', '-', '+', '_', '"', '\'', '\\', '\n', '\r', '\t', 'a', 'b',
    'c', 'x', '0', '1', '9', '{', '}', ':', 'é', '中', '💥', '\0',
];

struct Lcg(u64);

impl Lcg {
    const fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u32(&mut self) -> u32 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 32) as u32
    }

    fn below(&mut self, bound: usize) -> usize {
        if bound <= 1 {
            0
        } else {
            self.next_u32() as usize % bound
        }
    }
}

fn blueprint_without_panicking(input: &str) -> Result<Blueprint, ConfigError> {
    match catch_unwind(AssertUnwindSafe(|| Blueprint::from_toml(input))) {
        Ok(result) => result,
        Err(_) => panic!("Blueprint::from_toml panicked on {input:?}"),
    }
}

fn recipe_without_panicking(input: &str) -> Result<Recipe, ConfigError> {
    match catch_unwind(AssertUnwindSafe(|| Recipe::from_toml(input))) {
        Ok(result) => result,
        Err(_) => panic!("Recipe::from_toml panicked on {input:?}"),
    }
}

fn random_string(rng: &mut Lcg, len: usize) -> String {
    (0..len)
        .map(|_| RANDOM_CHARS[rng.below(RANDOM_CHARS.len())])
        .collect()
}

fn valid_blueprint() -> &'static str {
    r#"[cell]
foundation = "dome/alpine:edge"
display = "vnc"

[limits]
memory_mib = 1024
storage_mib = 8192
cpus = 2

[[perimeter.ports]]
host_addr = "127.0.0.1"
host_port = 8080
guest_port = 80
protocol = "tcp"

[[perimeter.ports]]
host_addr = "0.0.0.0"
host_port = 5353
guest_port = 53
protocol = "udp"

[perimeter]
egress = "restricted"

[[apertures.files]]
host = "/host/src"
guest = "/work"
mode = "read-write"

[[apertures.gpio]]
name = "status-led"
guest_chip = "gpiochip0"
guest_line = 17
host = "gpiochip1:22"
direction = "output"
rate_limit_hz = 50

[apertures]
device_access = "explicit_apertures"

[[apertures.pci]]
vendor_id = 4660
device_id = 22136
iommu_group = 1
vfio_path = "/dev/vfio/1"

[[apertures.usb]]
vendor_id = 4660
product_id = 22136
bus = 1
device = 2
"#
}

fn valid_recipe() -> &'static str {
    r#"[foundation]
name = "app"
storage_mib = 256
init = "sentinel"

[runtime]
packages = ["fish@3.7.1"]

[runtime.tools]
node = "lts"

[build]
packages = ["rust@1.80.0", "gcc"]
artifacts = ["/build/target/release/app"]

[build.tools]
go = "latest"

[shell]
default = "fish"
packages = ["fish@3.7.1"]

[user]
mode = "custom"
name = "dev"
uid = 1000
gid = 1000
home = "/home/dev"

[workspace]
path = "/work"
host = "~/work"
"#
}

fn blueprint_with_limits(memory_mib: &str, storage_mib: &str, cpus: &str) -> String {
    format!(
        r#"[cell]
foundation = "dome/buildroot:minimal"

[limits]
memory_mib = {memory_mib}
storage_mib = {storage_mib}
cpus = {cpus}
"#
    )
}

#[test]
fn truncated_blueprint_and_recipe_prefixes_never_panic() {
    let seeds = [valid_blueprint(), valid_recipe()];
    for seed in seeds {
        for end in seed
            .char_indices()
            .map(|(index, _)| index)
            .chain(std::iter::once(seed.len()))
        {
            let prefix = &seed[..end];
            let _ = blueprint_without_panicking(prefix);
            let _ = recipe_without_panicking(prefix);
        }
    }

    // Truncation inside a token is malformed and must be refused by both parsers.
    for broken in [
        r#"[cell]
foundation = "dome"#,
        r#"[foundation"#,
        "= = =",
    ] {
        assert!(blueprint_without_panicking(broken).is_err(), "{broken:?}");
        assert!(recipe_without_panicking(broken).is_err(), "{broken:?}");
    }
}

#[test]
fn bit_flipped_and_random_strings_never_panic() {
    let seeds = [valid_blueprint(), valid_recipe()];
    let mut rng = Lcg::new(0x5EED_0056_0000_0002);

    for _ in 0..ITERATIONS {
        let seed = seeds[rng.below(seeds.len())];
        let mut bytes = seed.as_bytes().to_vec();
        let flips = 1 + rng.below(4);
        for _ in 0..flips {
            let index = rng.below(bytes.len());
            let bit = rng.below(8);
            bytes[index] ^= 1u8 << bit;
        }
        let input = String::from_utf8_lossy(&bytes).into_owned();
        // A flip can leave valid TOML, so only the no-panic property is asserted.
        let _ = blueprint_without_panicking(&input);
        let _ = recipe_without_panicking(&input);
    }

    for index in 0..ITERATIONS {
        let len = if index % 16 == 0 {
            rng.below(512)
        } else {
            rng.below(128)
        };
        let input = random_string(&mut rng, len);
        let _ = blueprint_without_panicking(&input);
        let _ = recipe_without_panicking(&input);
    }
}

#[test]
fn malformed_toml_and_extreme_limits_are_rejected_without_panicking() {
    for broken in [
        r#"[cell]
foundation = "unterminated"#,
        r#"[cell
foundation = "x""#,
        "= = =",
        r#"[cell]
foundation = "x"
foundation = "y""#,
        r#"[cell]
foundation = "x"

[limits]
memory_mib = -1
storage_mib = 1
cpus = 1
"#,
        r#"[limits]
memory_mib = 1
storage_mib = 1
cpus = 70000
"#,
    ] {
        assert!(blueprint_without_panicking(broken).is_err(), "{broken:?}");
        assert!(recipe_without_panicking(broken).is_err(), "{broken:?}");
    }

    for (memory_mib, storage_mib, cpus) in [
        ("0", "2048", "1"),
        ("512", "0", "1"),
        ("512", "2048", "0"),
        ("512", "2048", "70000"),
        ("18446744073709551616", "2048", "1"),
        ("512", "18446744073709551616", "1"),
    ] {
        let input = blueprint_with_limits(memory_mib, storage_mib, cpus);
        let result = blueprint_without_panicking(&input);
        assert!(
            result.is_err(),
            "limits {memory_mib}/{storage_mib}/{cpus} were accepted: {result:?}"
        );
    }

    for broken in [
        r#"[foundation]
name = """#,
        r#"[foundation]
name = "app"
init = "none""#,
        r#"[foundation]
name = "app"
arch = "riscv64""#,
        r#"[foundation]
name = "app"

[runtime]
packages = ["fish@"]
"#,
        r#"[foundation]
name = "app"

[build]
artifacts = ["relative/path"]
"#,
        r#"[foundation]
name = "app"

[user]
mode = "wizard"
"#,
    ] {
        let result = recipe_without_panicking(broken);
        assert!(result.is_err(), "recipe input was accepted: {result:?}");
    }
}

#[test]
fn large_counts_do_not_panic() {
    let mut blueprint = String::from(
        r#"[cell]
foundation = "dome/buildroot:minimal"

[limits]
memory_mib = 512
storage_mib = 2048
cpus = 1
"#,
    );
    for port in 10_000u16..10_512 {
        blueprint.push_str(&format!(
            "\n[[perimeter.ports]]\nhost_addr = \"127.0.0.1\"\nhost_port = {port}\nguest_port = {port}\nprotocol = \"tcp\"\n"
        ));
    }
    let _ = blueprint_without_panicking(&blueprint);

    let mut packages = String::from(
        r#"[foundation]
name = "app"

[runtime]
packages = [
"#,
    );
    for index in 0..512 {
        packages.push_str(&format!("\"pkg{index}\",\n"));
    }
    packages.push_str("]\n");
    let _ = recipe_without_panicking(&packages);
}

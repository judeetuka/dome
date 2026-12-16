# Fuzzing Dome parsers

Dome ships libFuzzer targets for the parser surfaces that consume untrusted bytes or text.
The goal is simple: malformed input must return an error, never crash or panic.

## Targets

| Target | Public entry points | Input |
|---|---|---|
| `dome_parser` | `dome_image::header::DomeHeader::parse`, `dome_image::manifest::decode_manifest`, `dome_image::bundle::Bundle::decode` | arbitrary bytes |
| `blueprint_toml` | `dome_config::Blueprint::from_toml`, `dome_config::foundation_recipe::Recipe::from_toml` | arbitrary strings (`String::from_utf8_lossy` of bytes) |
| `sentinel_frame` | `dome_guest_agent::protocol::decode` | arbitrary bytes |

### API note for T56

PLAN.md T56 refers to `DomeReader::open()`, but no `DomeReader` type exists in this tree.
The actual `.dome` structural parsers are `DomeHeader::parse`, `decode_manifest` and
`Bundle::decode`. `dome_image::reader::read_container` / `read_container_with` sit above
them: they split off the signature footer, verify the container signature, and only then
trust declared lengths or offsets. T56 says not to fuzz cryptographic verification
(known-pass/fail, not crash-finding), so the fuzz target exercises the structural decoders
directly and leaves the signature check out. The deterministic robustness test also drives
`read_container` with malformed, truncated and unauthenticated framing so its early checks
are covered.

## Running

The fuzz crate lives in `fuzz/` and is deliberately detached from the workspace with its own
`[workspace]` table. Install cargo-fuzz and a nightly toolchain once, then fetch the
`libfuzzer-sys` dependency:

```sh
cargo install cargo-fuzz
cargo fuzz run dome_parser
cargo fuzz run blueprint_toml
cargo fuzz run sentinel_frame
```

If the repository's stable `rust-toolchain.toml` is the active toolchain, select nightly
explicitly (`cargo +nightly fuzz run dome_parser`) or use a nightly override for `fuzz/`.

Bound a run, pass a corpus or minimize a crash with the usual libFuzzer arguments:

```sh
cargo fuzz run dome_parser -- -max_total_time=60
cargo fuzz run sentinel_frame -- -max_total_time=60
cargo fuzz tmin dome_parser artifacts/dome_parser/crash-<hash>
```

Crashes are written under `fuzz/artifacts/<target>/`. Add a reproducer to the matching
`crates/*/tests/fuzz_robustness.rs` before fixing it.

## Status in this environment (honest limits)

- `cargo-fuzz` is **not installed** here (`cargo fuzz --version` reports `no such command: fuzz`).
- `libfuzzer-sys` is **not in `Cargo.lock` or the offline cargo cache**, and the environment is
  offline (`CARGO_NET_OFFLINE=true`). No dependency was added to any workspace crate.
- Therefore `fuzz/Cargo.toml` and the three targets in `fuzz/fuzz_targets/` were **not compiled
  or run** in this environment. The commands above describe how to run them once cargo-fuzz
  and `libfuzzer-sys` are available; they are not claimed as verified here.

## Deterministic robustness tests (run here, no new dependencies)

Because the fuzz crate cannot build offline, the same parser entry points have
dependency-free integration tests that run with the normal test toolchain:

```sh
cargo test -p dome-image --test fuzz_robustness -j2
cargo test -p dome-config --test fuzz_robustness -j2
cargo test -p dome-guest-agent --test fuzz_robustness -j2
```

They feed truncated prefixes, bit-flipped valid seeds, fixed-seed LCG pseudo-random bytes
and strings (thousands of iterations), bad lengths and extreme counts into the public
parsers. Panics are caught so a failure names the offending input. Only error/no-panic
properties are asserted; arbitrary bytes that happen to be valid are allowed to parse.

These tests are deterministic and fast, but they are not coverage-guided and do not replace
a real `cargo fuzz` campaign. They do not exercise cryptographic verification or run under
Miri/sanitizers.

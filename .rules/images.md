# Image and foundation rules

Dome uses native `.dome` files as its canonical artifact format.

Canonical extensions:

- `.foundation.dome`: bootable immutable base OS foundation
- `.seal.dome`: saved chamber state
- `.cell.toml`: TOML blueprint/configuration

Dome must not use tar, zip, qcow2, VHDX, or raw disks as the canonical user-facing format. Platform engines may prepare temporary engine-specific disk formats internally, but those are cache artifacts, not the portable format.

A `.dome` file should be a custom binary container with:

- magic header and format version
- encrypted manifest
- authenticated chunk table
- encrypted chunks
- integrity metadata
- signature metadata
- key-wrapping metadata

The format may be custom. The cryptography must not be custom. Use reviewed encryption and authentication primitives.

## Compression and encryption

Compress before encrypting, never the reverse. Ciphertext does not compress, and the
authentication tag overhead per chunk is negligible next to losing compressibility. Any
compression in the artifact pipeline happens before the `.dome` encryption envelope.

## Portability

Foundations are portable across host operating systems within one CPU architecture: an
x86_64 `.foundation.dome` is intended to boot on Linux/KVM, Windows/WHP and Intel macOS,
and never on arm64. A seal is portable to nothing: a `.seal.dome` captures vCPU registers
and assumes the engine, host implementation, device layout and architecture that produced
it, so it is local cache and must not be exchanged as a distributable artifact. `.cell.toml`
blueprints are portable text.

## Size budget

The budget from `PLAN.md` Revision 2 section 4:

| Artifact | Content | Budget |
| --- | --- | --- |
| `.foundation.dome` minimal | compact kernel + minimal init | 10-20 MiB, hard budget under 25 MiB |
| `.foundation.dome` developer | kernel + build toolchain | 250-400 MiB |
| `.cell.toml` | blueprint | under 4 KiB |
| `.seal.dome` | RAM + vCPU state | 10-40% of guest RAM once compressed |

A minimal foundation build over 25 MiB fails `crates/dome-cli/tests/size_budget.rs`. Seals
dominate disk usage, not foundations.

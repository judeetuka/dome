# Security model — `.dome` containers, seals and exports

This document states the security properties of the `.dome` container as implemented by
`dome-image`, the seal model at rest and at runtime, the portability limits of seals, and the
limits of the claims. Primitives and key custody are described in
`crates/dome-crypto/SECURITY.md`; this file assumes that document.

Claims here are bounded deliberately; `.rules/security.md` forbids words like `undetectable`,
`escape-proof` and unqualified `secure`. Read this with `docs/adr/0003-post-quantum-crypto.md`,
`docs/adr/0004-release-models-and-protection-tiers.md` and `PLAN.md` Revision 2 sections 4 and 5.

## The `.dome` container

A `.dome` file is fixed-width framing around ciphertext. The layout this build writes and reads
(version 1) is:

```text
Header prefix (25 bytes):
  [0..4]    magic             DOME
  [4..8]    version           u32 LE, currently 1
  [8..12]   manifest_length   u32 LE, length of the manifest ciphertext
  [12]      suite             u8: 1 classical, 2 hybrid
  [13..25]  manifest_nonce    [u8; 12]
Body (all of it signed):
  [25..]                manifest ciphertext (AES-256-GCM, tag included)
  chunk_count           u32 LE
  chunk table           chunk_count x 60 bytes:
                          offset u64 LE, length u64 LE,
                          nonce [u8; 12], SHA-256 [u8; 32]
  chunk ciphertexts     AES-256-GCM, each 64 KiB of plaintext plus a 16-byte tag
Footer (not signed; the signature is over everything before it):
  suite 1: Ed25519 signature                 64 bytes
  suite 2: Ed25519 + ML-DSA-65 signature     64 + 3309 bytes
```

An arbitrary payload is split into 64 KiB chunks (`CHUNK_SIZE`); the manifest carries the
foundation name, format, virtual size and base path. Seals and exports use the same container
with a named-section bundle as the payload.

## What the format protects

- **Confidentiality at rest, given the file key.** The manifest and every chunk are AES-256-GCM
  ciphertext under a 256-bit file key. Each manifest and each chunk has its own fresh random
  96-bit nonce; the manifest nonce travels in the header, each chunk nonce in its chunk-table
  record. No plaintext is returned before the authentication tag verifies.
- **Integrity and authenticity.** The entire signed region - header, manifest ciphertext,
  chunk count, chunk table and all chunk ciphertexts - is covered by the footer signature.
  Suite 1 uses Ed25519. Suite 2 uses Ed25519 **and** ML-DSA-65, and both must verify:
  `read_container_with` rejects the container if either half fails. The suite byte is inside
  the signed region, and a reader with a classical verifier refuses a suite-2 container (and
  vice versa) rather than mis-framing it.
- **Order and bounds are checked before they are believed.** The reader parses the fixed header,
  derives the footer length from the suite (`signature_len_for_suite`), verifies the signature,
  and only then trusts `manifest_length`, the chunk count, chunk offsets and lengths. A declared
  length past the signed region, a table overflow, a chunk range outside the file, a truncated
  file, a bad magic, an unknown version, an unknown suite, a too-short manifest or a malformed
  manifest are all typed errors (`FormatError` / `ImageError`), not panics or partial output.
- **Chunk binding.** Each chunk's plaintext is SHA-256-hashed and that digest is stored in the
  signed chunk table; after decryption the hash is recomputed and compared (`ChunkHashMismatch`
  on difference). A moved chunk therefore fails even though each chunk's AEAD independently
  authenticates it, because authentication alone does not bind a chunk to a position.
- **The manifest is inside the proof.** It is encrypted and covered by the signature; a reader
  never parses manifest bytes that were not signed and decrypted first. It is still
  bounds-checked after decryption (a validly signed but lying manifest is a typed error).

## What the format does not protect

- **Metadata is visible.** The header (magic, version, suite, manifest length, manifest nonce),
  the chunk count and the chunk table (offsets, lengths, nonces and SHA-256 hashes of plaintext
  chunks) are signed but **not encrypted**. File size and chunk count reveal the payload size
  and roughly its compressibility. The suite and version reveal the format.
- **Chunk hashes allow confirmation of guesses.** They are unkeyed SHA-256 of plaintext chunks
  and sit in the clear inside the signed region; someone with a container can test a guessed
  64 KiB block against its hash (all-zero blocks, known file content).
- **No position binding inside the AEAD.** Manifest and chunk encryption use empty associated
  data; position binding comes from the signed chunk table and its hashes, not from the AEAD.
- **Chunk hash is not a signature.** It detects a swapped chunk only because the table itself is
  signed; it does not authenticate the container on its own.
- **Key custody is outside the format.** The file key is not stored in the container. If it is
  leaked, read access follows; if a signing key is leaked, forgery follows. There is no
  revocation, rotation or revocation list. See `crates/dome-crypto/SECURITY.md`.
- **No runtime confidentiality.** A running chamber's memory is readable by host root unless
  the hardware provides confidentiality (see below). The container protects a file at rest.
- **Side channels, physical access, cold boot and coercion.** Not addressed.

### Post-quantum status, precisely

Suite 2 is what seals, releases and exports use: its **signatures** are hybrid Ed25519 +
ML-DSA-65, and both must verify. The format also has a suite-2 hybrid **key-wrap primitive**
(`dome_crypto::pq::suite2_wrap` / `suite2_unwrap`, X25519 + ML-KEM-768 per RFC 10024,
HKDF-SHA256, AES-256-GCM), which is tested in `crates/dome-crypto`.

However, the CLI release and export path (`dome release`, `dome export`) wraps the per-artifact
file key with `wrap_file_key`, which is the **age X25519 recipient, classical only**, and stores
it beside the artifact as `<artifact>.key.age`. Suite-2 hybrid wrapping is therefore not wired
into `dome release` today: a release's **confidentiality** still rests on X25519, while its
signatures are post-quantum hybrid. Do not claim post-quantum confidentiality for a `.dome`
release produced by the current CLI. (The sealed disk in `dome-engine` does use the hybrid
X25519 + ML-KEM-768 wrap; see `crates/dome-crypto/SECURITY.md`.)

The hybrid composition has round-trip and tamper tests but no published known-answer vectors
yet (open criterion in `PLAN.md` under T68).

## Compression: compress, then encrypt

The rule from `PLAN.md` Revision 2 section 4 is: **compress before encrypting, never the
reverse**. Encrypting first makes the bytes incompressible, and the GCM tag overhead per 64 KiB
chunk is negligible next to losing compression.

- Where compression is used in the current implementation, it happens before the encryption
  envelope: the foundation builder gzips the initramfs cpio archive (`initramfs::to_gzip`,
  `flate2`) and the compressed archive is what the build carries. The `.dome` container itself
  does **not** compress: it seals whatever bytes it is given.
- Seal payloads are currently written without compression (captured memory and registers as
  they are). The size expectation in `PLAN.md` that seals are compressed is not yet met by the
  capture path; do not rely on a seal being smaller than the guest's memory.
- Consequence of compress-then-encrypt: ciphertext length leaks something about the
  compressibility and size of the plaintext. Compression is not encryption, and a signed
  archive can still decompress to more data than the host expects - decompression output is
  untrusted input and must be bounded by the consumer. Decompression happens after
  authentication, never before.

## The seal model: at rest versus at runtime

A seal (`.seal.dome`) is a suite-2 `.dome` container whose payload is a named-section bundle.
Sections written by the current capture and release path:

| Section | Contents |
| --- | --- |
| `chamber` | chamber identifier |
| `created-unix` | capture time, seconds since the Unix epoch |
| `foundation` | foundation the chamber was built from |
| `cell` | the cell blueprint that was captured, as TOML text |
| `memory` | the guest's physical memory |
| `registers` | the vCPU's architectural state (`rip`, `rsp`, `rflags`, `cr0`, `cr3`, `cs`, `ss`) |
| `distribution` | `sealed` or `portable` - where the artifact may run |
| `protection` | the host tier that produced it: `unprotected`, `tdx`, `sev-snp` or `shielded-vm` |
| `degraded` | `true` when capture happened without hardware protection |

Metadata travels inside the same envelope as the memory and registers, so one signature
covers all of it. The file key is not inside the container: for a release it is wrapped to
the recipient and kept beside the artifact as `<artifact>.key.age`.

### At rest

- **Confidentiality with the key.** Guest memory and the metadata are AES-256-GCM ciphertext
  under the per-seal file key. Without the key (or the identity that unwraps it) the memory is
  not readable.
- **Integrity and authenticity.** Suite-2 signatures (Ed25519 + ML-DSA-65, both required)
  cover the container; a modified seal fails verification. The file key and signature lengths
  follow the suite byte.
- **Honest provenance.** `distribution`, `protection` and `degraded` are inside the signed
  payload. `check_resumable` refuses a **sealed** distribution on a host without confidential
  memory (`HostProtection::is_confidential` is false for unprotected, and macOS exposes none);
  a **portable** distribution runs anywhere and returns the tier the host actually provides.
  `degraded` is set when capture happened on an unprotected host, so an auditor can see the
  plaintext was exposed in that host's memory at capture time.
- **What the tier is not.** It records what the device/operator declared at capture
  (`dome release --captured-on`), not what attestation proved. There is no TDX quote, SEV-SNP
  report or HGS verification in this repository; a self-reported tier is only as trustworthy
  as the machine that wrote it (ADR 0004).
- **Creation is unrestricted; execution of a sealed release is not.** Both release models may
  be created on any device, because the plaintext already lived in that host's memory. A
  sealed release may only be resumed where guest memory stays confidential; there is no
  override.

### At runtime, and when capturing

- **No runtime confidentiality from the container.** A running chamber's RAM is visible to a
  host root on hardware without Intel TDX, AMD SEV-SNP or an equivalent. macOS exposes no
  guest-memory confidentiality; Windows shielded VM needs a guarded fabric. The seal protects
  a file, not a live guest. This is the boundary ADR 0002 draws.
- **Capture is post-mortem today.** `dome release` boots the cell with `capture_state` set; the
  engine stops the run loop and then snapshots memory and vCPU registers. A guest that halted
  cleanly is paused; one that triple-faulted is in its reset state. This is not a live CPU +
  memory snapshot, and the current release path does not ask the sentinel to freeze a running
  guest first. The sentinel's freeze (`sync` + `FIFREEZE` on `/data`) can make a data disk
  quiescent before a capture, but it is not a device-state snapshot and is not automatically
  part of `dome release`.
- **No device state.** The seal records memory and vCPU registers (the fields above), not
  device registers, queues, kernel command line, disk contents or the foundation image. A seal
  is not a replacement for the foundation or disk it was captured with, and resuming requires
  the same kernel, image and device layout.
- **Capture memory cost.** Capture allocates the whole guest size in host memory for the
  duration, and the resulting seal is about the size of guest memory plus framing; there is no
  streaming writer yet.

## Seals are not portable across engines, hosts or architectures

**Treat a seal as local cache, never as a distributable artifact.** A seal captures
architectural vCPU registers and assumes the device layout, kernel, image and engine that
produced it. It is engine-locked, host-locked and architecture-locked. Restoring it on another
engine, another host implementation or another CPU architecture is not a migration; it is
state corruption or a refusal. This repository makes **no seal migration promise**: there is no
device-state serialization, no converter, and no task in `PLAN.md` implements one. `dome import`
unpacks a package; it does not make the embedded seal resumable on the importing host.

The portability matrix (see `PLAN.md` Revision 2 section 5):

| Artifact | Portability |
| --- | --- |
| x86_64 foundation | Intended across host OS within x86_64 (virtio-only device set); verified only on Linux/KVM. macOS/Windows engines are capability-detection stubs and cannot launch. |
| aarch64 foundation | Recipes and an arm64 kernel exist; the kernel was booted under QEMU TCG. The Dome engine has no arm64 back end; Raspberry Pi OS foundation built, not booted. |
| `.cell.toml` blueprint | Text; portable across hosts. |
| `.seal.dome` | **Not portable**: same engine, same host, same architecture. Local cache. |

An **export** (`dome export`) is a transport package for a cell, foundation name, seal,
wrapped key and logs; it sanitises host-specific absolute paths and replaces the manifest base
path with `foundation.img`. That makes the package self-describing and safe to transport - it
does **not** make the seal inside it resumable on another engine or architecture.

## The export package

- Layout marker `format = dome-export/1`; unknown formats are refused. Sections: `format`,
  `protection`, optional `degraded`, `cell`, `foundation`, `created-unix`, `logs`, and
  optionally `seal` (a complete `.dome` container) and `wrapped-key` (the key that opens that
  seal, wrapped to the recipient).
- The cell blueprint and logs are scanned for absolute paths that identify a host (`/home/`,
  `/root/`, `/Users/`, `/var/lib/dome/`, `/run/user/`, `/tmp/`, `/mnt/`); a package that would
  carry one is refused. The container manifest's base path is rewritten to `foundation.img`.
- The export container has its own fresh file key, wrapped to the same recipient and written
  as `<export>.key.age`; it does not depend on the seal's key surviving.
- Packaging refuses a seal whose declared protection is higher than the host producing the
  package, and refuses a seal with no declared tier. The tier is declared by the caller because
  the embedded seal is encrypted and cannot be read back without a key.

## Primitives used here

| Purpose | Primitive | Source |
| --- | --- | --- |
| Manifest and chunk sealing | AES-256-GCM | `aws-lc-rs` 1.19.0 (via `dome-crypto`) |
| Chunk hashes | SHA-256 | `aws-lc-rs` 1.19.0 (via `dome-crypto`) |
| Signatures (suite 1) | Ed25519 | `aws-lc-rs` 1.19.0 (via `dome-crypto`) |
| Signatures (suite 2) | Ed25519 + ML-DSA-65, both required | `aws-lc-rs` 1.19.0 (via `dome-crypto`) |
| File-key wrapping in the CLI | age X25519 recipient (classical only) | `age` 0.11.5 (via `dome-crypto`) |
| Suite-2 hybrid key-wrap primitive (available, not wired into the CLI) | X25519 + ML-KEM-768 per RFC 10024, HKDF-SHA256, AES-256-GCM | `aws-lc-rs` 1.19.0 (via `dome-crypto::pq`) |
| Nonces | SystemRandom | `aws-lc-rs` 1.19.0 |

No cipher, mode, KDF or signature scheme is invented by the container. The composition is
recorded in `docs/adr/0003-post-quantum-crypto.md`; the full primitive list and key model are in
`crates/dome-crypto/SECURITY.md`.

## Known limits of the implementation

- Capture allocates the whole guest size in host memory, so sealing a large chamber costs that
  much RAM for the duration; streaming to the file is the next step.
- Seal payloads are not compressed (see above), and the reader assembles the whole payload in
  memory.
- The capture is post-mortem; it does not serialize device state, kernel command line, disk
  state or a live freeze.
- `dome foundation info` reads the header without a key; its fields are attacker-controlled
  until a signature is verified.
- The `.dome` container version is 1 and the only suites are 1 and 2. An unknown version or
  suite is refused, not guessed. There is no migration promise: a future version may not be
  readable by this build, and no conversion tool is provided.
- Hardware apertures (9p shares, GPIO, PCI/USB policy) are outside this document; see
  `docs/threat-model/hardware-apertures.md`.

## Tests and evidence

- `crates/dome-image/tests/container.rs`, `header_parse.rs`, `m2_integration.rs`,
  `suite2.rs`, `seal.rs`, `export.rs`, `store.rs`, `foundation_manifest.rs`.
- `crates/dome-cli/tests/release.rs`, `export_import.rs`, `m6_integration.rs`.
- Evidence: `evidence/task-14-m2-integration.txt`, `evidence/task-26-seal.txt`,
  `evidence/task-26-27-tiers.txt`, `evidence/task-27-export.txt`,
  `evidence/task-27-export-cli.txt`, `evidence/task-28-release.txt`,
  `evidence/task-68-pq-suite2.txt`.

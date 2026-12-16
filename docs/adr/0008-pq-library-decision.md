# ADR 0008 — Post-quantum library choice for the sealed disk

Status: **Accepted** (2026). Companion to ADR 0003; it records a library choice and does
not widen the security claims made there.

## Context

ADR 0003 sets the post-quantum posture and the `.dome` container's suite 2. The sealed disk
in `dome-engine` is a second at-rest format with its own key wrap (a hybrid X25519 +
ML-KEM-768 wrap, then ChaCha20-Poly1305 per 4 KiB unit). ADR 0003 names primitives and the
construction for containers, but it does not say which crates implement the sealed-disk
wrap, nor why those crates differ from the ones the container already uses. That gap is
this record.

## Decision

The sealed disk uses the RustCrypto crates already in the workspace's dependency graph,
pinned in `Cargo.lock` on 2026-12-16:

| Role | Crate | Version |
|---|---|---|
| ML-KEM-768 (FIPS 203) | `ml-kem` | 0.3.7 (`Apache-2.0 OR MIT`) |
| X25519 (RFC 7748) | `x25519-dalek` | 2.0.1 (`BSD-3-Clause`) |
| Key wrap and per-unit AEAD | `chacha20poly1305` | 0.10.1 |
| Key schedule | `hkdf` 0.12.4 + `sha2` 0.10.9 | HKDF-SHA256 |

`dome-engine` declares `ml-kem = { version = "0.3", features = ["getrandom"] }` and
`x25519-dalek = { version = "2", features = ["static_secrets"] }`.

The `.dome` container keeps a separate stack: `aws-lc-rs` 1.19.0 (`aws-lc-sys` 0.47.0)
provides X25519, ML-KEM-768, ML-DSA-65, Ed25519, HKDF-SHA256 and AES-256-GCM for ADR
0003's suite 2. The two paths share the construction rules, not one implementation.

### Chosen format and suite

- **Sealed disk**: magic `DOMEDISK`, version 2, wrapping suite 2. A 4 KiB header holds the
  ephemeral X25519 public key, the ML-KEM-768 ciphertext, salts, nonces and the wrapped
  data key; the media is 4 KiB units, each ChaCha20-Poly1305 with the unit index as both
  nonce and associated data. The wrap derives its key through HKDF-SHA256 over the X25519
  shared secret, the ML-KEM secret, a per-image salt and the suite byte (X25519 first).
  A chamber-bound disk encrypts the wrapped key once more under a key derived from the
  chamber measurement. Only suite 2 is accepted; an unknown suite is refused.
- **`.dome` container**: suite byte 2 is the hybrid suite (X25519 + ML-KEM-768 combined per
  RFC 10024 with the ML-KEM secret first, HKDF-SHA256, AES-256-GCM, Ed25519 + ML-DSA-65);
  suite 1 remains classical, as ADR 0003 specifies. Do not interchange the two KDF
  transcript orders: they belong to different formats and suite bytes.

### Alternatives considered

- **`ml-kem` (RustCrypto) — chosen.** Pure Rust, FIPS 203 parameter set `MlKem768`, a
  small crate (about 53 KiB in the local cargo cache), already in the same RustCrypto
  family as the disk path's other crates, and present in `Cargo.lock` without a new
  toolchain or C dependency.
- **`libcrux` — considered, not adopted.** It is not in `Cargo.lock`; adding it would
  bring a second post-quantum implementation and its build tooling into the offline build
  for no requirement the chosen crate fails. Revisit only if a formally verified
  implementation becomes a requirement; the suite byte is the migration point.
- **`pqcrypto` — considered, not adopted.** Its bindings wrap C implementations through
  FFI, widening the build and unsafe surface of the disk path for the same primitive.
  `dome-engine` keeps `unsafe_code = "warn"` and the disk path has no unsafe code.
- **X25519: `x25519-dalek` vs `aws-lc-rs`.** `aws-lc-rs` is already used by the container
  and is available to `dome-engine`; the disk path chose `x25519-dalek` because it was
  already in the dependency graph through `age`, pairs with the Chacha20Poly1305/HKDF/SHA-2
  crates the disk already uses, and avoids a second C-backed stack next to the hybrid
  wrap. The cost is two implementations of X25519 and ML-KEM in the workspace; the benefit
  is that each format's stack is internally consistent and a bug in one implementation
  does not automatically affect both. This split is recorded in the crate security
  notes.

## Evidence already in the tree

- `evidence/task-81-post-quantum.txt`: the sealed disk's hybrid suite-2 checks — a disk
  opens only with its own key; the media holds no plaintext; a corrupted wrap or a
  corrupted post-quantum half is refused; header and key-file round trips. It records the
  fault found by running the code: the launcher read 512 bytes of header while a hybrid
  header carries a 1088-byte ML-KEM ciphertext, so the header was truncated; the launcher
  now reads the whole first block. It names the crate and version (`ml-kem` 0.3.7).
- `evidence/task-81-sealed-disk.txt`: 8 sealed-disk tests, the 4 KiB header/unit shape, and
  the finding that every unit must be formatted (a partial write cannot re-encrypt a unit
  that was never written).
- `evidence/task-81-sealed-in-chamber.txt`: a 32 MiB sealed disk is written by a chamber
  and the sentence it wrote is absent from the host file.
- `evidence/task-81-chamber-binding.txt`: the right key in the right chamber opens; the
  right key in another chamber is refused before decryption; a chamber with no measurement
  is refused.
- `evidence/task-68-pq-suite2.txt`: 9 `pq_suite` tests in `dome-crypto` and 6 `suite2`
  tests in `dome-image` covering hybrid wrapping, dual signatures, tampering of each half
  and suite-mismatch refusal.
- `evidence/task-63-devices.txt`: `a_wrapped_key_round_trips_through_the_hybrid ... ok`.
- `evidence/task-37-m6-tests.txt`: a sentinel freeze reaches a sealed artifact (seal
  pipeline integration).
- `evidence/task-54-docs.txt` and `evidence/task-58-changelog.txt`: the crate security
  notes record that `dome release`/`dome export` still wrap file keys with `age` X25519
  and that `suite2_wrap`/`suite2_unwrap` have no non-test caller in the tree.

These are correctness and integration results, measured by running the listed tests;
the tree contains no timing measurement of the hybrid wrap or sealed-disk I/O. The T55
benchmark (`docs/benchmarks.md`) measures `.dome` container I/O and seal time, not the
sealed-disk hybrid path.

## Limits

- **Hybrid, not purely post-quantum.** Confidentiality holds if either X25519 or ML-KEM-768
  holds; a break of both opens the wrap. ML-KEM-1024 is not offered, and the sealed disk
  uses no post-quantum signature (ML-DSA is only in the container suite 2).
- **No FIPS validation claim.** `aws-lc-rs` is FIPS-capable upstream and ADR 0003 cites it
  for the primitives, but Dome does not claim a validated module or certificate.
- **Key file is not encrypted.** It stores two seeds in plaintext hex; a copied key file
  plus a copied disk is enough to open it (subject to chamber binding when set). There is
  no key rotation or rekeying path.
- **Chamber binding is a measurement-derived key, not a signature.** It binds a disk to
  one kernel+initramfs measurement (SHA-256) and does not add post-quantum authenticity.
- **Two library stacks.** `dome-crypto` uses `aws-lc-rs`; `dome-engine` uses the RustCrypto
  crates. Updates, audits and version pins must cover both. `ml-kem` is a 0.x crate, so a
  minor bump is a breaking change and is reviewed as one.
- **Container suite-2 hybrid confidentiality is not wired into releases yet.**
  `dome-crypto::pq::suite2_wrap`/`suite2_unwrap` have no non-test caller; `dome release`
  and `dome export` wrap file keys with `age` X25519 (`wrap_file_key`). Those artifacts
  use the suite-2 container for dual signatures, but their file-key wrap is classical.
  The sealed disk is the path where the hybrid wrap runs in production.
- **No published known-answer vectors recorded.** The container's RFC 10024 combiner is
  covered by round-trip and tamper tests, not published vectors (the T68 criterion remains
  open in `PLAN.md`); the sealed-disk suite-2 wrap is likewise covered by tests and
  evidence, not published vectors.
- **Evidence is not an audit.** No independent review of the composition or the
  implementations is recorded here. Container suite 2 remains non-default per ADR 0003.

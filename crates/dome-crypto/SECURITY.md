# Security model — dome-crypto and the workspace's cryptography

This document states which cryptographic primitives Dome uses, where each one comes from, how
keys are managed, and what is and is not protected. It covers `dome-crypto` and the other
cryptographic code in the workspace (`dome-engine`'s sealed disks, `dome-image`'s container and
`dome-fetch`'s TLS), because primitives cross crate boundaries even though the container format
does not belong to this crate.

Claims here are bounded deliberately. `.rules/security.md` forbids words like `undetectable` and
`escape-proof`, and the same rule applies to `secure`. Read this with
`docs/adr/0003-post-quantum-crypto.md`, `docs/adr/0002-isolation-model.md` and
`crates/dome-image/SECURITY.md`.

## Primitives in dome-crypto

Versions are those resolved in `Cargo.lock`; a manifest constraint that differs is noted.

| Primitive | Construction | Source crate | Where in `dome-crypto` |
| --- | --- | --- | --- |
| AES-256-GCM | 256-bit key, 96-bit nonce, 128-bit tag | `aws-lc-rs` 1.19.0 (manifest `1.18`) | `seal_chunk`, `unseal_chunk`, `seal_with_nonce`, `unseal_with_nonce`; seals the suite-2 wrapped file key in `pq::suite2_wrap` |
| SHA-256 | FIPS 180-4 | `aws-lc-rs` 1.19.0 | `sha256`, streaming `Sha256`; chunk hashes through `dome-image` |
| Ed25519 | RFC 8032 | `aws-lc-rs` 1.19.0 | `generate_signing_keypair`, `signing_key_from_pkcs8`, `sign_manifest`, `verify_manifest`; first signature half in `pq` |
| X25519 | RFC 7748 | `aws-lc-rs` 1.19.0 | `pq::suite2_generate_identity`, `pq::suite2_wrap`, `pq::suite2_unwrap` |
| ML-KEM-768 | FIPS 203 | `aws-lc-rs` 1.19.0 (`kem::ML_KEM_768`) | `pq::suite2_generate_identity`, `pq::suite2_wrap`, `pq::suite2_unwrap` |
| ML-DSA-65 | FIPS 204 | `aws-lc-rs` 1.19.0 (`signature::ML_DSA_65*`, `PqdsaKeyPair`) | `pq::suite2_generate_mldsa_key`, `pq::suite2_sign`, `pq::suite2_verify`; second signature half |
| HKDF-SHA256 | RFC 5869 | `aws-lc-rs` 1.19.0 (`hkdf::HKDF_SHA256`) | `pq::suite2_kem_combine` |
| age format, X25519 recipient | age v1 file format, X25519 recipient stanza | `age` 0.11.5 | `wrap_file_key`, `unwrap_file_key`, `generate_identity`, `identity_from_string`, `recipient_from_string` |
| OS random | platform CSPRNG | `aws-lc-rs` `SystemRandom` | `generate_file_key`, `random_nonce`, key generation |

The age X25519 recipient is a reviewed, specified file format; this crate does not invent the
wrapping. age itself is built on `x25519-dalek`, `chacha20poly1305`, `hmac`, `hkdf`, `sha2` and,
for passphrase recipients which Dome does not use, `scrypt`. Those are age's internals, not
primitives this crate calls directly. Dome uses only X25519 recipients, with the `armor`
feature enabled.

`secrecy` 0.10.3 is a dependency for `ExposeSecret` when returning the age identity text in
`generate_identity`. It is a secret-wrapper, not a primitive.

Suite 2's hybrid composition follows RFC 10024's X25519MLKEM768 order (the ML-KEM shared secret
first), then HKDF-SHA256 with the context string `dome suite2 file key`. The combination order
and the primitive choices are the RFC's; what is ours is the wire framing (ML-KEM ciphertext,
X25519 ephemeral public key, nonce, sealed file key) and the HKDF context string.

That composition has round-trip and tamper tests (`crates/dome-crypto/tests/pq_suite.rs`) but
no published known-answer vectors are checked in yet; `PLAN.md` records this as an open criterion
under T68. A shared bug in the combiner order would pass a round-trip test on both sides.

## Primitives used elsewhere in the workspace

These are listed because key material and claims meet across crates; they are implemented
outside `dome-crypto`.

| Primitive | Construction | Source crate (resolved) | Where | Note |
| --- | --- | --- | --- | --- |
| X25519 | RFC 7748 | `x25519-dalek` 2.0.1 | `dome-engine` sealed disk (`key.rs`, `disk_crypto.rs`) | independent implementation from aws-lc-rs |
| ML-KEM-768 | FIPS 203 | `ml-kem` 0.3.7 | `dome-engine` sealed disk | independent implementation from aws-lc-rs |
| ChaCha20-Poly1305 | RFC 8439 | `chacha20poly1305` 0.10.1 | `dome-engine` sealed disk: key wrap and 4 KiB units | |
| HKDF-SHA256 | RFC 5869 | `hkdf` 0.12.4 + `sha2` 0.10.9 | `dome-engine` disk key wrap and chamber binding | |
| SHA-256 | FIPS 180-4 | `sha2` 0.10.9 | `dome-cli::measurement` (kernel + initramfs), `dome-engine` HKDF, `dome-fetch` download and install checks | two implementations (see also `aws-lc-rs` above) |
| TLS 1.2/1.3 | rustls protocol provider | `rustls` 0.23.46 with `ring` 0.17.14; trust anchors `webpki-roots` 1.0.12; client `ureq` 3.5.2 | `dome-fetch` HTTPS | Mozilla roots compiled in; no pinning; no host CA bundle |
| randomness | OS-seeded CSPRNG | `rand` 0.8.8 (`thread_rng`) | `dome-engine` key and disk generation | separate RNG from `SystemRandom` |

`sha2` 0.11.1 also appears in `Cargo.lock` through `rust-embed-utils` (age's i18n embedding); no
Dome code calls it.

## How the primitives are used

- **`.dome` container (`dome-image`)**: AES-256-GCM for the manifest and each 64 KiB chunk, with
  a random 96-bit nonce per object; SHA-256 per chunk stored in the signed chunk table; footer
  is Ed25519 (suite 1) or Ed25519 + ML-DSA-65 with both required (suite 2). The suite byte is
  inside the signed region and the reader refuses a suite that does not match its verifier in
  either direction.
- **Releases and exports (`dome-cli`)**: a fresh 256-bit file key per artifact; the file key is
  wrapped with `wrap_file_key` to an age X25519 recipient and written to `<artifact>.key.age`.
  The container is suite 2 (dual signatures).
- **Sealed disk (`dome-engine`)**: a fresh 256-bit data key per disk, wrapped in the header with
  X25519 + ML-KEM-768, HKDF-SHA256 over both shared secrets, the per-image salt and the suite
  byte, then ChaCha20-Poly1305. An optional outer binding encrypts the wrapped key again under a
  key derived with HKDF-SHA256 from the chamber measurement (SHA-256 over kernel + initramfs).
  Every 4 KiB disk unit is ChaCha20-Poly1305 with the unit index as nonce and as AAD.
- **Fetches (`dome-fetch`)**: HTTPS through `ureq`/`rustls`/`ring` against compiled-in Mozilla
  roots; `--install` verifies the publisher's SHA-256 of the mise release archive before
  unpacking it.

## Key management model

### File keys and key wrapping

- A **file key** is 32 random bytes from the OS CSPRNG (`generate_file_key`), generated per
  artifact and never stored inside the `.dome` file. It seals the manifest and every chunk of
  that one artifact and is then discarded.
- `dome keygen --out DIR` creates a key directory: `identity.txt` (age X25519 secret),
  `recipient.txt` (its public form), `signing.pk8` and `signing.pub` (Ed25519), `mldsa.pk8` and
  `mldsa.pub` (ML-DSA-65). It refuses to overwrite an existing identity; on Unix the three
  secret files are set to mode `0600`.
- `dome release --cell ... --keys DIR --output FILE` signs the suite-2 container with
  `signing.pk8` + `mldsa.pk8`, writes the artifact, wraps its file key to `recipient.txt` with
  age, and writes the wrapped key beside it as `FILE.key.age`. `dome export` does the same for
  the export container, and carries the embedded seal's wrapped key inside the package.
- `dome inspect`, `dome export` and `dome import` unwrap the key with `identity.txt`. The
  artifact and its wrapped key are separate objects with separate custody: neither opens the
  other without the key directory.
- The key directory is the trust root. There is no passphrase, no HSM or KMS integration, no key
  rotation, no revocation, and no encrypted at-rest format for the keys themselves. Losing the
  identity or signing keys loses access or the ability to produce artifacts; leaking them allows
  reading or forging everything made with them.
- **Suite 2's hybrid file-key wrap is implemented in `dome-crypto` but is not wired into the
  CLI.** `pq::suite2_wrap` and `pq::suite2_unwrap` (X25519 + ML-KEM-768 per RFC 10024,
  HKDF-SHA256, AES-256-GCM) have tests in `crates/dome-crypto/tests/pq_suite.rs`, but the
  release and export path calls `wrap_file_key`, which is age's **X25519-only** recipient. A
  `.dome` artifact produced by `dome release` today therefore has hybrid **signatures**
  (Ed25519 + ML-DSA-65) but a **classical X25519 file-key wrap**: breaking X25519 in the future
  would expose the file key and hence the AES-256-GCM content. Do not describe a current
  release as post-quantum confidential.

### Sealed-disk keys

- `dome-engine::key::Pair` holds an X25519 static secret and a 64-byte ML-KEM seed. A key file
  is plain text: `dome-key-v2`, then the X25519 secret in hex, then the ML-KEM seed in hex. It
  is not encrypted and the code does not set file permissions on it; protect it like any other
  private key.
- `dome build` seals a disk to a recipe's `sealed_to` recipient: a fresh data key is generated
  per disk, the disk is written through the encrypted view (every unit written, zeros included),
  and the plaintext image is created in `/dev/shm` and removed after sealing. Opening needs the
  recipient's key and, when bound, the same chamber measurement; the measurement is stored in
  the header in the clear.

### What the model does not do

- No derivation from passwords, no key escrow, no hardware-backed keys, no attestation.
- No automatic zeroization of secrets in process memory; the `secrecy` wrapper covers only the
  age identity's temporary exposure in `generate_identity`.
- No protection from a host root who can read process memory or the key directory.

## What is protected

- **At-rest confidentiality, given the key.** `.dome` manifests and chunks are AES-256-GCM
  ciphertext; the file key does not travel in the file. Sealed-disk units are ChaCha20-Poly1305
  ciphertext.
- **Integrity and authenticity.** Suite 2 requires both the Ed25519 and ML-DSA-65 signatures
  over the container; suite 1 requires Ed25519. A wrong key, modified ciphertext, modified
  manifest or moved chunk fails with a typed error before plaintext is returned
  (`AuthenticationFailed`, `ChunkHashMismatch`, `SignatureInvalid`). Chunk hashes (SHA-256) live
  in the signed chunk table and are checked against decrypted plaintext.
- **Post-quantum signatures.** For suite 2 a forger must break both Ed25519 and ML-DSA-65.
  AES-256-GCM and SHA-256 are not known to be broken by quantum computers at this usage.
- **Hybrid exchange where it is used.** The sealed disk's key wrap uses X25519 + ML-KEM-768 and
  fails if either half is wrong; the suite-2 wrap primitive in `dome-crypto` has the same
  property when a caller uses it. The CLI release path does not use it (see above).
- **Chamber binding for disks.** When a disk is bound, a copy of the disk plus its key in a
  different chamber (different kernel + initramfs measurement) is refused before the disk is
  decrypted.
- **TLS transport for fetches.** `dome-fetch` verifies the server chain against compiled-in
  Mozilla roots; the SHA-256 check in `--install` arrives over that same HTTPS channel from the
  publisher's checksum file.

## What is not protected

- **Running guest memory.** A running chamber's RAM is readable by host root unless the hardware
  provides Intel TDX, AMD SEV-SNP or an equivalent (macOS exposes none). No cryptography in
  this crate changes that; see `crates/dome-image/SECURITY.md` and ADR 0002 / ADR 0004.
- **A compromised key.** Anyone with the file key, the age identity, the disk key file or a
  signing key can read or forge the corresponding artifacts. There is no attestation binding a
  release's `protection` or `distribution` fields to the machine that wrote them; those fields
  are self-reported provenance.
- **Metadata.** `.dome` header fields (magic, version, suite, manifest length, manifest nonce),
  the chunk count, and the chunk table (offsets, lengths, nonces and SHA-256 hashes of the
  plaintext chunks) are signed but not encrypted. File size reveals payload size. The
  sealed-disk header and its chamber measurement are in the clear.
- **Confirmation of plaintext guesses.** Chunk hashes are unkeyed SHA-256 of plaintext chunks
  and travel in the signed but public chunk table; someone holding a container can test guesses
  about a chunk (an all-zero block, for example) against its hash.
- **Nonce misuse by a caller.** `seal_with_nonce` and `unseal_with_nonce` trust the caller's
  nonce; reusing a (key, nonce) pair under AES-256-GCM breaks confidentiality and integrity.
  `seal_chunk` draws a random nonce per call and the container writer does the same per chunk.
  Keep one file key to one artifact: a fresh key per artifact bounds the number of chunks
  encrypted under one key by the artifact's size.
- **Position binding in the AEAD itself.** `seal_with_nonce` uses empty AAD; in `.dome` a moved
  chunk is caught by its SHA-256 hash in the signed table, not by the AEAD. Disk units use the
  unit index as both nonce and AAD.
- **Side channels.** Timing, cache and power analysis are not addressed.
- **Physical access, cold boot and coercion.** No claim is made.
- **FIPS certification.** `aws-lc-rs` is FIPS-capable upstream; Dome does not claim a validated
  module or FIPS certification for this build or for its composition.
- **Known-answer vectors for our composition.** As noted above, the RFC 10024 combiner and HKDF
  schedule are covered by round-trip and tamper tests, not by published vectors; T68's vector
  criterion remains open in `PLAN.md`.
- **Obfuscation.** `dome-obfuscation` is anti-strings hygiene, not a security boundary.
- **Container layout and seal portability.** Those are documented in
  `crates/dome-image/SECURITY.md`.

## Dependencies and scope

- `dome-crypto` depends on `aws-lc-rs` (`1.18` in the manifest; 1.19.0 with `aws-lc-sys` 0.47.0
  resolved), `age` 0.11.5, `secrecy` 0.10.3 and `thiserror`. It does not depend on `ml-kem`,
  `x25519-dalek`, `chacha20poly1305` or `sha2`; those belong to `dome-engine`'s disk path.
- Every public function in `dome-crypto` names the primitive it wraps in its doc comment.
- The crate adds no secret-dependent branching beyond length and error checks; constant-time
  behaviour comes from the underlying libraries.

## Tests and evidence

- `crates/dome-crypto/tests/crypto_ops.rs`: key generation, seal/unseal, nonce framing, wrong
  key, Ed25519 signing, age wrap/unwrap, wrong identity, streaming SHA-256 equals one-shot.
- `crates/dome-crypto/tests/pq_suite.rs`: suite-2 hybrid wrap/unwrap, tampered halves, dual
  signature verification, one forged half rejected, length errors.
- `crates/dome-image/tests/{container,suite2,m2_integration,seal,export,store}.rs`;
  `crates/dome-engine/tests/{disk_crypto,key}.rs`;
  `crates/dome-cli/tests/{release,sealed_disk}.rs`.
- Evidence: `evidence/task-10-crypto.txt`, `evidence/task-68-pq-suite2.txt`,
  `evidence/task-81-sealed-disk.txt`, `evidence/task-81-post-quantum.txt`,
  `evidence/task-81-chamber-binding.txt`, `evidence/task-26-seal.txt`,
  `evidence/task-26-27-tiers.txt`, `evidence/task-28-release.txt`.

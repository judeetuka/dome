//! The `.dome` container and everything stored in it: foundations, seals and exports.
//!
//! A `.dome` file is fixed-width framing (`format`, `header`) around ciphertext produced by
//! `dome-crypto`: a header with magic, version, suite and manifest nonce; an AES-256-GCM
//! manifest (`manifest`); a chunk table of range, nonce and SHA-256 records; AES-256-GCM
//! chunks of 64 KiB plaintext; and a signature footer whose length depends on the suite.
//! `writer` writes suite 1 (Ed25519) and suite 2 (Ed25519 + ML-DSA-65); `reader` verifies the
//! signature before believing any declared length and refuses a suite mismatch in both
//! directions. See the crate's `SECURITY.md` for the security properties, the seal model at
//! rest versus runtime, and the portability limits.
//!
//! On top of the container:
//!
//! - `seal` captures chamber state as a suite-2 container whose payload is a `bundle`: chamber
//!   id, capture time, foundation, limits, memory, registers, distribution, protection tier and
//!   degradation mark. `write_seal` and `write_portable` are the two release models, checked by
//!   `check_resumable`;
//! - `export` packages a cell, foundation name, seal, wrapped key, logs and tier into one
//!   container and refuses host-specific absolute paths;
//! - `store` is a content-addressed foundation store keyed by SHA-256 of architecture and bytes,
//!   with per-chamber layers (reflink where the filesystem supports it, copy otherwise);
//! - `initramfs` writes the kernel's "newc" cpio archive and gzips it for boot;
//! - `tier` records the host protection tier (unprotected, TDX, SEV-SNP, shielded VM) so an
//!   artifact cannot later claim more than its capture host provided.
//!
//! `FoundationFormat`, `FoundationManifest` and `ImageError` are the entry types.
//!
//! # Example
//!
//! ```text
//! dome release --cell app.cell.toml --keys keys --output app.dome
//! dome inspect app.dome --keys keys
//! dome export app.dome --keys keys --output app.export.dome
//! ```

pub mod bundle;
pub mod export;
pub mod format;
pub mod header;
pub mod image_error;
pub mod initramfs;
pub mod manifest;
pub mod reader;
pub mod seal;
pub mod store;
pub mod tier;
pub mod writer;

pub use image_error::ImageError;

use std::path::{Path, PathBuf};

use dome_core::{FoundationName, StorageSize};

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum FoundationFormat {
    DomeFoundation,
    EnginePreparedRaw,
    EnginePreparedSparse,
    EnginePreparedVhdx,
}

impl FoundationFormat {
    pub fn extension(self) -> &'static str {
        match self {
            Self::DomeFoundation => ".foundation.dome",
            Self::EnginePreparedRaw => ".raw.cache",
            Self::EnginePreparedSparse => ".sparse.cache",
            Self::EnginePreparedVhdx => ".vhdx.cache",
        }
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum SealMode {
    Cold,
    SentinelAssisted,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundationManifest {
    name: FoundationName,
    format: FoundationFormat,
    virtual_size: StorageSize,
    base_path: PathBuf,
}

impl FoundationManifest {
    pub fn new(
        name: FoundationName,
        format: FoundationFormat,
        virtual_size: StorageSize,
        base_path: impl Into<PathBuf>,
    ) -> Self {
        Self {
            name,
            format,
            virtual_size,
            base_path: base_path.into(),
        }
    }

    pub fn name(&self) -> &FoundationName {
        &self.name
    }

    pub fn format(&self) -> FoundationFormat {
        self.format
    }

    pub fn virtual_size(&self) -> StorageSize {
        self.virtual_size
    }

    pub fn base_path(&self) -> &Path {
        &self.base_path
    }
}

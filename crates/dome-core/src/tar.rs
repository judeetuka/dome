//! Reading a tar archive, because an installer unpacks one and a base image arrives as one.
//!
//! The format is small enough to own: 512-byte headers, a name, a size, and the data. Only the
//! ustar fields that a release archive actually uses are read, and anything unexpected is refused
//! rather than guessed at - an archive is untrusted input.

use std::io::Read;

/// One entry in an archive.
pub struct Entry {
    /// The path, relative and already checked.
    pub path: String,
    /// File mode bits.
    pub mode: u32,
    /// Whether this is a directory.
    pub directory: bool,
    /// Whether this is a symbolic link, in which case the target is in `path` of the link entry.
    pub symlink: Option<String>,
    /// The file's bytes, empty for directories and links.
    pub data: Vec<u8>,
}

/// Read every entry of a tar archive.
pub fn read(bytes: &[u8]) -> Result<Vec<Entry>, String> {
    let mut entries = Vec::new();
    let mut offset = 0usize;

    while offset + 512 <= bytes.len() {
        let header = &bytes[offset..offset + 512];

        // Two zero blocks end an archive; one is enough to stop.
        if header.iter().all(|byte| *byte == 0) {
            break;
        }

        let name = text(&header[0..100]);
        let prefix = text(&header[345..500]);
        let path = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };

        let size = octal(&header[124..136])?;
        let mode = octal(&header[100..108])? as u32;
        let kind = header[156];

        let data_start = offset + 512;
        let data_end = data_start.checked_add(size).ok_or("entry size overflows")?;

        if data_end > bytes.len() {
            return Err(format!("entry {path} runs past the end of the archive"));
        }

        if !safe(&path) {
            return Err(format!("entry {path} is not a safe path"));
        }

        let mut entry = Entry {
            path: path.clone(),
            mode,
            directory: kind == b'5',
            symlink: None,
            data: Vec::new(),
        };

        match kind {
            b'5' => {}
            b'0' | 0 => entry.data = bytes[data_start..data_end].to_vec(),
            b'2' => {
                let target = text(&header[157..257]);

                // A link is safe when it resolves inside the root being built. Not "when it has no
                // ..": a rootfs is full of links like ../../bin that stay inside. An absolute
                // target is also inside: the kernel resolves it against that root, not the host.
                if escapes(&path, &target) {
                    return Err(format!("link {path} points outside the root"));
                }

                entry.symlink = Some(target);
            }
            other => return Err(format!("entry {path} has unsupported type {other:#04x}")),
        }

        entries.push(entry);

        // Data is padded to a 512-byte boundary.
        offset = data_end.div_ceil(512) * 512;
    }

    Ok(entries)
}

/// Decompress gzip and read the tar inside it.
pub fn read_gzip(bytes: &[u8]) -> Result<Vec<Entry>, String> {
    let mut decoder = flate2::read::GzDecoder::new(bytes);
    let mut plain = Vec::new();
    decoder
        .read_to_end(&mut plain)
        .map_err(|error| format!("cannot decompress the archive: {error}"))?;

    read(&plain)
}

fn text(bytes: &[u8]) -> String {
    let end = bytes
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).trim().to_owned()
}

fn octal(bytes: &[u8]) -> Result<usize, String> {
    let text = text(bytes);
    if text.is_empty() {
        return Ok(0);
    }

    usize::from_str_radix(text.trim_matches(['\u{0}', ' ']), 8)
        .map_err(|error| format!("bad octal field {text:?}: {error}"))
}

/// Whether a path stays inside the destination.
fn safe(path: &str) -> bool {
    !path.is_empty() && !path.starts_with('/') && !path.split('/').any(|part| part == "..")
}

/// Whether a link at `path` pointing at `target` would leave the root it is being unpacked into.
///
/// Counts depth rather than banning "..": a relative link that climbs and comes back is inside,
/// and a link that climbs past the top is not.
fn escapes(path: &str, target: &str) -> bool {
    let mut depth = if target.starts_with('/') {
        0i32
    } else {
        path.rsplit_once('/')
            .map(|(directory, _)| {
                directory
                    .split('/')
                    .filter(|part| !part.is_empty() && *part != ".")
                    .count() as i32
            })
            .unwrap_or(0)
    };

    for part in target.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                depth -= 1;
                if depth < 0 {
                    return true;
                }
            }
            _ => depth += 1,
        }
    }

    false
}

//! The 9P server behind the file aperture.
//!
//! An aperture is a host directory the chamber can mount. The protocol is 9P2000, which the Linux
//! kernel already speaks: this file is the other end of that conversation.
//!
//! The whole security model of an aperture is in one sentence: every path a message names is
//! resolved *inside the root* and refused if it escapes. No absolute paths, no `..` that walks out, no
//! symlink that points elsewhere. A server that got that wrong would be a hole in the perimeter, so
//! it is checked in one place and every operation goes through it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Message types this server answers. Others are refused, which is a supported answer in 9P.
pub mod kind {
    pub const RLERROR: u8 = 7;
    pub const TVERSION: u8 = 100;
    pub const RVERSION: u8 = 101;
    pub const TAUTH: u8 = 102;
    pub const RERROR: u8 = 107;
    pub const TATTACH: u8 = 104;
    pub const RATTACH: u8 = 105;
    pub const TFLUSH: u8 = 108;
    pub const RFLUSH: u8 = 109;
    pub const TWALK: u8 = 110;
    pub const RWALK: u8 = 111;
    pub const TOPEN: u8 = 112;
    pub const ROPEN: u8 = 113;
    pub const TCREATE: u8 = 114;
    pub const RCREATE: u8 = 115;
    pub const TREAD: u8 = 116;
    pub const RREAD: u8 = 117;
    pub const TWRITE: u8 = 118;
    pub const RWRITE: u8 = 119;
    pub const TCLUNK: u8 = 120;
    pub const RCLUNK: u8 = 121;
    pub const TREMOVE: u8 = 122;
    pub const RREMOVE: u8 = 123;
    pub const TLOPEN: u8 = 12;
    pub const TLCREATE: u8 = 14;
    pub const TGETATTR: u8 = 24;
    pub const TREADDIR: u8 = 40;
    pub const TFSYNC: u8 = 50;
    pub const TSTATFS: u8 = 8;
    pub const TSTAT: u8 = 124;
    pub const RSTAT: u8 = 125;
    pub const TWSTAT: u8 = 126;
}

/// The version string this server speaks.
const VERSION: &str = "9P2000.L";

/// One open file or directory on the host.
#[derive(Debug)]
struct Fid {
    /// Where it is, always inside the root.
    path: PathBuf,
    /// Was it opened for writing, and what has been read or written so far.
    open: Option<std::fs::File>,
    /// How far a directory listing has been consumed.
    offset: u64,
}

/// A file server for one host directory.
pub struct Server {
    root: PathBuf,
    fids: BTreeMap<u32, Fid>,
    /// A read-only share refuses every message that would change the directory or a file in it.
    read_only: bool,
}

impl Server {
    /// Serve a directory.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        let root = root.into();

        // Canonicalised once, because every boundary check compares against it and a relative or
        // symlinked root would make the comparison a lie.
        let root = root.canonicalize().unwrap_or(root);

        Self {
            root,
            fids: BTreeMap::new(),
            read_only: false,
        }
    }

    /// Serve a directory that refuses every write from the chamber.
    ///
    /// The refusal is server-side, so it holds whatever options the guest mounted with; the
    /// guest's mount flags are not the boundary.
    pub fn read_only(root: impl Into<PathBuf>) -> Self {
        let mut server = Self::new(root);
        server.read_only = true;
        server
    }

    /// Answer one message, returning the reply.
    ///
    /// A malformed message gets an error rather than a panic: the guest is on the other side of this
    /// boundary, and a guest that can crash its host has found the hole the aperture was meant to be.
    pub fn handle(&mut self, message: &[u8]) -> Vec<u8> {
        let Some((kind, tag, body)) = split(message) else {
            return Vec::new();
        };

        match self.dispatch(kind, body) {
            Ok(reply) => frame(kind + 1, tag, &reply),
            Err(error) => {
                if std::env::var("DOME_9P_DEBUG").is_ok() {
                    eprintln!("9p-debug refused kind={kind}: {error}");
                }

                let mut body = Vec::new();
                put_string(&mut body, &error);
                frame(kind::RLERROR, tag, &body)
            }
        }
    }

    fn dispatch(&mut self, kind: u8, body: &[u8]) -> Result<Vec<u8>, String> {
        let mut reader = Reader::new(body);
        let mut reply = Vec::new();

        if self.read_only {
            let mut probe = Reader::new(body);
            let refused = match kind {
                kind::TWRITE | kind::TCREATE | kind::TLCREATE | kind::TREMOVE | kind::TWSTAT => true,
                // Linux open(2) bits: O_WRONLY/RDWR, O_CREAT, O_TRUNC.
                kind::TLOPEN => {
                    let _fid = probe.u32();
                    let flags = probe.u32().unwrap_or(0);
                    flags & 0x3 != 0 || flags & 0x40 != 0 || flags & 0x200 != 0
                }
                // 9P2000 open modes: 0 read, 1 write, 2 read-write, plus the truncate bit.
                kind::TOPEN => {
                    let _fid = probe.u32();
                    let mode = probe.u8().unwrap_or(0);
                    mode & 0x3 != 0 || mode & 0x10 != 0
                }
                _ => false,
            };

            if refused {
                return Err("the share is read-only".to_owned());
            }
        }

        match kind {
            kind::TVERSION => {
                let msize = reader.u32()?;
                let requested = reader.string()?;

                // The kernel asks for 9P2000.L and refuses a server that answers in base 9P2000, so
                // the version is echoed in the dialect it asked for.
                let answer = if requested.contains("9P2000.L") {
                    VERSION
                } else {
                    "9P2000"
                };

                // The kernel asks for a version and a message size; agreeing is how the conversation
                // starts, and refusing an unknown version is how it ends politely.
                reply.extend_from_slice(&msize.min(64 * 1024).to_le_bytes());
                put_string(&mut reply, answer);
            }
            kind::TAUTH => return Err("authentication is not offered".to_owned()),
            kind::TATTACH => {
                let fid = reader.u32()?;
                let _afid = reader.u32()?;
                let _uname = reader.string()?;
                let _aname = reader.string()?;
                // 9P2000.L adds the numeric user; a base attach has no such field.
                let _n_uname = reader.u32().unwrap_or(0);

                self.fids.insert(
                    fid,
                    Fid {
                        path: self.root.clone(),
                        open: None,
                        offset: 0,
                    },
                );

                // A directory qid: the mount point is a directory or it is not a mount.
                let qid = qid_of(&self.root)?;
                put_qid(&mut reply, &qid);
            }
            kind::TWALK => {
                let fid = reader.u32()?;
                let new_fid = reader.u32()?;
                let count = reader.u16()?;

                let mut names = Vec::with_capacity(count as usize);
                for _ in 0..count {
                    names.push(reader.string()?);
                }

                let start = self.fids.get(&fid).ok_or("no such fid")?.path.clone();
                let mut path = start;
                let mut walked = Vec::new();

                for name in &names {
                    path = resolve_inside(&self.root, &path, name)?;

                    if path.exists() {
                        walked.push(qid_of(&path)?);
                    } else {
                        break;
                    }
                }

                // The kernel relies on this: a walk that cannot reach a name returns the names it did
                // reach rather than an error, and it is how a create-then-open happens atomically.
                if walked.len() == usize::from(count) || !names.is_empty() {
                    self.fids.insert(
                        new_fid,
                        Fid {
                            path: path.clone(),
                            open: None,
                            offset: 0,
                        },
                    );
                }

                reply.extend_from_slice(&(walked.len() as u16).to_le_bytes());
                for qid in &walked {
                    put_qid(&mut reply, qid);
                }
            }
            kind::TOPEN => {
                let fid = reader.u32()?;
                let mode = reader.u8()?;

                let entry = self.fids.get_mut(&fid).ok_or("no such fid")?;
                let qid = qid_of(&entry.path)?;

                entry.open = Some(open(&entry.path, mode)?);
                entry.offset = 0;

                put_qid(&mut reply, &qid);
                reply.extend_from_slice(&0u32.to_le_bytes());
            }
            kind::TREAD => {
                let fid = reader.u32()?;
                let _offset = reader.u64()?;
                let count = reader.u32()?;

                let entry = self.fids.get_mut(&fid).ok_or("no such fid")?;
                let mut buffer = vec![0u8; count.min(64 * 1024) as usize];

                let read = if entry.path.is_dir() {
                    directory_chunk(&entry.path, entry.offset, &mut buffer)?
                } else {
                    use std::io::Read;
                    let file = entry.open.as_mut().ok_or("the file is not open")?;
                    file.read(&mut buffer).map_err(|error| error.to_string())?
                };

                entry.offset += read as u64;

                reply.extend_from_slice(&(read as u32).to_le_bytes());
                reply.extend_from_slice(&buffer[..read]);
            }
            kind::TWRITE => {
                let fid = reader.u32()?;
                let _offset = reader.u64()?;
                let count = reader.u32()?;
                let data = reader.bytes(count as usize)?;

                let entry = self.fids.get_mut(&fid).ok_or("no such fid")?;

                use std::io::Write;
                let file = entry.open.as_mut().ok_or("the file is not open")?;
                file.write_all(data).map_err(|error| error.to_string())?;

                reply.extend_from_slice(&count.to_le_bytes());
            }
            kind::TLOPEN => {
                let fid = reader.u32()?;
                let flags = reader.u32()?;

                // .L flags are the host's own open(2) bits, which is one reason this dialect is
                // easier to be faithful in than base 9P.
                let entry = self.fids.get_mut(&fid).ok_or("no such fid")?;
                let qid = qid_of(&entry.path)?;
                entry.open = Some(open_with_flags(&entry.path, flags)?);
                entry.offset = 0;

                put_qid(&mut reply, &qid);
                reply.extend_from_slice(&(64 * 1024u32).to_le_bytes());
            }
            kind::TLCREATE => {
                let fid = reader.u32()?;
                let name = reader.string()?;
                let flags = reader.u32()?;
                let mode = reader.u32()?;
                let _gid = reader.u32()?;

                let entry = self.fids.get(&fid).ok_or("no such fid")?;
                let path = resolve_inside(&self.root, &entry.path, &name)?;

                let file = std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .create(true)
                    .truncate(flags & 0o100 != 0)
                    .open(&path)
                    .map_err(|error| format!("cannot create {}: {error}", path.display()))?;

                use std::os::unix::fs::PermissionsExt;
                let _ =
                    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode & 0o777));

                let qid = qid_of(&path)?;

                if let Some(entry) = self.fids.get_mut(&fid) {
                    entry.path = path;
                    entry.open = Some(file);
                    entry.offset = 0;
                }

                put_qid(&mut reply, &qid);
                reply.extend_from_slice(&(64 * 1024u32).to_le_bytes());
            }
            kind::TGETATTR => {
                let fid = reader.u32()?;
                let entry = self.fids.get(&fid).ok_or("no such fid")?;
                encode_attr(&mut reply, &entry.path)?;
            }
            kind::TREADDIR => {
                let fid = reader.u32()?;
                let _offset = reader.u64()?;
                let count = reader.u32()?;

                let entry = self.fids.get_mut(&fid).ok_or("no such fid")?;
                let mut buffer = vec![0u8; count.min(64 * 1024) as usize];
                let (written, consumed) =
                    directory_entries(&entry.path, entry.offset, &mut buffer)?;
                entry.offset += consumed;

                reply.extend_from_slice(&(written as u32).to_le_bytes());
                reply.extend_from_slice(&buffer[..written]);
            }
            kind::TFSYNC => {
                let fid = reader.u32()?;
                let _datasync = reader.u32()?;

                if let Some(entry) = self.fids.get_mut(&fid)
                    && let Some(file) = entry.open.as_mut()
                {
                    file.sync_all().map_err(|error| error.to_string())?;
                }
            }
            kind::TSTATFS => {
                // Plausible numbers rather than the host's real ones: a chamber that could read the
                // host's free space would learn about the host.
                let _fid = reader.u32()?;
                reply.extend_from_slice(&0x0102_1997u32.to_le_bytes());
                reply.extend_from_slice(&4096u32.to_le_bytes());
                reply.extend_from_slice(&1024u64.to_le_bytes());
                reply.extend_from_slice(&512u64.to_le_bytes());
                reply.extend_from_slice(&512u64.to_le_bytes());
                reply.extend_from_slice(&1024u64.to_le_bytes());
                reply.extend_from_slice(&512u64.to_le_bytes());
                reply.extend_from_slice(&0u64.to_le_bytes());
                reply.extend_from_slice(&255u32.to_le_bytes());
            }
            kind::TCLUNK => {
                let fid = reader.u32()?;
                self.fids.remove(&fid);
            }
            kind::TSTAT => {
                let fid = reader.u32()?;
                let entry = self.fids.get(&fid).ok_or("no such fid")?;
                let mut stat = Vec::new();
                encode_stat(&mut stat, &entry.path)?;

                reply.extend_from_slice(&(stat.len() as u16).to_le_bytes());
                reply.extend_from_slice(&stat);
            }
            kind::TREMOVE => {
                let fid = reader.u32()?;
                let entry = self.fids.remove(&fid).ok_or("no such fid")?;
                std::fs::remove_file(&entry.path).map_err(|error| error.to_string())?;
            }
            kind::TFLUSH => {}
            other => return Err(format!("message {other} is not supported")),
        }

        Ok(reply)
    }
}

/// Resolve a name inside the root, refusing anything that leaves it.
///
/// This is the aperture's whole security property: `..` is refused outright rather than resolved,
/// because a client that sends it is either confused or probing, and both deserve the same answer.
fn resolve_inside(root: &Path, base: &Path, name: &str) -> Result<PathBuf, String> {
    if name.is_empty() || name == "." {
        return Ok(base.to_path_buf());
    }

    if name == ".." || name.contains('/') {
        return Err(format!("the aperture does not resolve {name:?}"));
    }

    let candidate = base.join(name);
    let resolved = candidate.canonicalize().unwrap_or(candidate);

    if !resolved.starts_with(root) {
        return Err(format!("{name:?} would leave the aperture"));
    }

    Ok(resolved)
}

fn open(path: &Path, mode: u8) -> Result<std::fs::File, String> {
    // 9P open modes: 0 read, 1 write, 2 read/write, and the high bit means truncate.
    let truncate = mode & 0x10 != 0;
    let access = mode & 0x03;

    let options = match (access, truncate) {
        (1, _) => std::fs::File::options()
            .write(true)
            .truncate(truncate)
            .open(path),
        (2, _) => std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path),
        _ => std::fs::File::open(path),
    };

    options.map_err(|error| format!("cannot open {}: {error}", path.display()))
}

fn directory_chunk(dir: &Path, offset: u64, buffer: &mut [u8]) -> Result<usize, String> {
    // Entries are encoded as: size(2), qid(13), offset(8), type(1), name(s). The kernel re-reads from
    // the offset it asked for, so a listing is produced in order and the offset counts entries.
    let entries: Vec<_> = std::fs::read_dir(dir)
        .map_err(|error| format!("cannot read {}: {error}", dir.display()))?
        .flatten()
        .collect();

    let mut written = 0;
    for (index, entry) in entries.iter().enumerate().skip(offset as usize) {
        let qid = qid_of(&entry.path())?;
        let name = entry.file_name().to_string_lossy().into_owned();

        let mut encoded = Vec::new();
        encoded.extend_from_slice(&(0u16).to_le_bytes());
        put_qid(&mut encoded, &qid);
        encoded.extend_from_slice(&(index as u64).to_le_bytes());
        encoded.push(if qid.type_byte & 0x80 != 0 {
            b'D'
        } else {
            b'/'
        });
        put_string(&mut encoded, &name);

        let size = encoded.len() as u16;
        encoded[..2].copy_from_slice(&size.to_le_bytes());

        if written + encoded.len() > buffer.len() {
            break;
        }

        buffer[written..written + encoded.len()].copy_from_slice(&encoded);
        written += encoded.len();
    }

    Ok(written)
}

/// A 9P qid: type, version, path.
#[derive(Debug, Clone, Copy)]
pub struct Qid {
    /// Directory bit and type.
    pub type_byte: u8,
    /// Version, which only changes when the file does.
    pub version: u32,
    /// A stable identifier for the file.
    pub path: u64,
}

fn qid_of(path: &Path) -> Result<Qid, String> {
    let meta = std::fs::metadata(path).map_err(|error| format!("cannot stat: {error}"))?;

    use std::os::unix::fs::MetadataExt;

    Ok(Qid {
        type_byte: if meta.is_dir() { 0x80 } else { 0x00 },
        version: (meta.mtime() as u32) ^ (meta.size() as u32),
        path: meta.ino(),
    })
}

fn put_qid(out: &mut Vec<u8>, qid: &Qid) {
    out.push(qid.type_byte);
    out.extend_from_slice(&qid.version.to_le_bytes());
    out.extend_from_slice(&qid.path.to_le_bytes());
}

fn encode_stat(out: &mut Vec<u8>, path: &Path) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;

    let meta = std::fs::metadata(path).map_err(|error| format!("cannot stat: {error}"))?;
    let qid = qid_of(path)?;

    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "/".to_owned());

    let mut body = Vec::new();
    body.extend_from_slice(&0u16.to_le_bytes());
    body.extend_from_slice(&0u16.to_le_bytes());
    body.extend_from_slice(&0u32.to_le_bytes());
    put_qid(&mut body, &qid);
    body.extend_from_slice(&meta.mode().to_le_bytes());
    body.extend_from_slice(&(meta.atime() as u32).to_le_bytes());
    body.extend_from_slice(&(meta.mtime() as u32).to_le_bytes());
    body.extend_from_slice(&meta.size().to_le_bytes());
    put_string(&mut body, &name);
    put_string(&mut body, "dome");
    put_string(&mut body, "dome");
    put_string(&mut body, "dome");

    let size = body.len() as u16;
    body[..2].copy_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&body);

    Ok(())
}

fn open_with_flags(path: &Path, flags: u32) -> Result<std::fs::File, String> {
    let write = flags & 0o3 != 0;
    let truncate = flags & 0o100 != 0;

    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(write);

    if truncate {
        options.truncate(true);
    }

    options
        .open(path)
        .map_err(|error| format!("cannot open {}: {error}", path.display()))
}

/// Rgetattr: the message the kernel uses for every stat.
fn encode_attr(out: &mut Vec<u8>, path: &Path) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;

    const MODE: u64 = 0x001;
    const NLINK: u64 = 0x002;
    const UID: u64 = 0x004;
    const GID: u64 = 0x008;
    const RDEV: u64 = 0x010;
    const ATIME: u64 = 0x020;
    const MTIME: u64 = 0x040;
    const CTIME: u64 = 0x080;
    const INO: u64 = 0x100;
    const SIZE: u64 = 0x200;
    const BLOCKS: u64 = 0x400;
    const BASIC: u64 =
        MODE | NLINK | UID | GID | RDEV | ATIME | MTIME | CTIME | INO | SIZE | BLOCKS;

    let meta = std::fs::metadata(path).map_err(|error| format!("cannot stat: {error}"))?;
    let qid = qid_of(path)?;

    out.extend_from_slice(&BASIC.to_le_bytes());
    put_qid(out, &qid);
    out.extend_from_slice(&meta.mode().to_le_bytes());
    out.extend_from_slice(&meta.uid().to_le_bytes());
    out.extend_from_slice(&meta.gid().to_le_bytes());
    out.extend_from_slice(&meta.nlink().to_le_bytes());
    out.extend_from_slice(&meta.rdev().to_le_bytes());
    out.extend_from_slice(&meta.size().to_le_bytes());
    out.extend_from_slice(&4096u64.to_le_bytes());
    out.extend_from_slice(&meta.blocks().to_le_bytes());
    out.extend_from_slice(&meta.atime().to_le_bytes());
    out.extend_from_slice(&meta.atime_nsec().to_le_bytes());
    out.extend_from_slice(&meta.mtime().to_le_bytes());
    out.extend_from_slice(&meta.mtime_nsec().to_le_bytes());
    out.extend_from_slice(&meta.ctime().to_le_bytes());
    out.extend_from_slice(&meta.ctime_nsec().to_le_bytes());
    // No birth time, and saying zero is honest where repeating the mtime would not be.
    out.extend_from_slice(&0u64.to_le_bytes());
    out.extend_from_slice(&0u64.to_le_bytes());
    out.extend_from_slice(&0u64.to_le_bytes());
    out.extend_from_slice(&0u64.to_le_bytes());

    Ok(())
}

/// Directory entries as .L expects them: qid, offset, type, name.
fn directory_entries(dir: &Path, offset: u64, buffer: &mut [u8]) -> Result<(usize, u64), String> {
    let entries: Vec<_> = std::fs::read_dir(dir)
        .map_err(|error| format!("cannot read {}: {error}", dir.display()))?
        .flatten()
        .collect();

    let mut written = 0;
    let mut consumed = 0;

    for (index, entry) in entries.iter().enumerate().skip(offset as usize) {
        let qid = qid_of(&entry.path())?;
        let name = entry.file_name().to_string_lossy().into_owned();

        let mut encoded = Vec::new();
        put_qid(&mut encoded, &qid);
        encoded.extend_from_slice(&(index as u64).to_le_bytes());
        encoded.push(if qid.type_byte & 0x80 != 0 { 4 } else { 8 });
        put_string(&mut encoded, &name);

        if written + encoded.len() > buffer.len() {
            break;
        }

        buffer[written..written + encoded.len()].copy_from_slice(&encoded);
        written += encoded.len();
        consumed += 1;
    }

    Ok((written, consumed))
}

fn split(message: &[u8]) -> Option<(u8, u16, &[u8])> {
    if message.len() < 7 {
        return None;
    }

    let size = u32::from_le_bytes(message[..4].try_into().ok()?) as usize;
    let kind = message[4];
    let tag = u16::from_le_bytes(message[5..7].try_into().ok()?);

    if size < 7 || size > message.len() {
        return None;
    }

    Some((kind, tag, &message[7..size]))
}

fn frame(kind: u8, tag: u16, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(7 + body.len());
    out.extend_from_slice(&((7 + body.len()) as u32).to_le_bytes());
    out.push(kind);
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(body);
    out
}

fn put_string(out: &mut Vec<u8>, value: &str) {
    out.extend_from_slice(&(value.len() as u16).to_le_bytes());
    out.extend_from_slice(value.as_bytes());
}

/// A reader that refuses to read past the end of a message.
struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, at: 0 }
    }

    fn take(&mut self, count: usize) -> Result<&'a [u8], String> {
        let end = self.at.checked_add(count).ok_or("message too long")?;

        if end > self.bytes.len() {
            return Err("message is shorter than it claims".to_owned());
        }

        let slice = &self.bytes[self.at..end];
        self.at = end;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, String> {
        Ok(u16::from_le_bytes(
            self.take(2)?.try_into().map_err(|_| "short")?,
        ))
    }

    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(
            self.take(4)?.try_into().map_err(|_| "short")?,
        ))
    }

    fn u64(&mut self) -> Result<u64, String> {
        Ok(u64::from_le_bytes(
            self.take(8)?.try_into().map_err(|_| "short")?,
        ))
    }

    fn string(&mut self) -> Result<String, String> {
        let length = self.u16()? as usize;
        let bytes = self.take(length)?;

        String::from_utf8(bytes.to_vec()).map_err(|_| "a name is not text".to_owned())
    }

    fn bytes(&mut self, count: usize) -> Result<&'a [u8], String> {
        self.take(count)
    }
}

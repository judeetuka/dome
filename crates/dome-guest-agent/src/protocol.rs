//! What a chamber and its host say to each other.
//!
//! A frame is six bytes of header and a payload:
//!
//! ```text
//! +----------+----------------+-------------------+
//! | type u16 | length u32     | payload [length]  |
//! +----------+----------------+-------------------+
//! ```
//!
//! Both numbers are little-endian. The length covers the payload and nothing else, so a reader
//! never has to guess where a message ends.
//!
//! Nothing here mentions a transport. virtio-vsock is the obvious carrier and the one this project
//! uses first, but Windows' and Apple's hypervisors do not offer it, so the framing has to survive
//! being carried by a virtio-serial port instead: a frame reader is a byte stream and a length.
//!
//! # Trust
//!
//! Nothing a chamber says here is authoritative. A sentinel is a convenience that makes a
//! well-behaved guest pleasant to operate - it reports that it is alive, it says when it has
//! flushed its disks - and a compromised guest can lie about all of it. The host therefore treats
//! every message as a hint: it never frees a resource because a chamber said so, never grants a
//! capability because a chamber asked, and never skips a check because a chamber promised.

/// The most a payload may be, so a corrupt length cannot ask for gigabytes.
pub const MAX_PAYLOAD: u32 = 1024 * 1024;

/// The bytes a frame spends on its header.
pub const HEADER: usize = 6;

/// Which message a frame holds.
///
/// Numbers are assigned once and never reused: a host that reads an unknown number is talking to a
/// newer guest, and says so.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
#[repr(u16)]
pub enum Type {
    /// The chamber is alive and this is how many messages it has sent.
    Heartbeat = 1,
    /// The host asks the chamber to flush its file systems.
    FreezeRequest = 2,
    /// The chamber answers whether it managed to.
    FreezeComplete = 3,
    /// The display changed size; the chamber should tell its programs.
    ResizeRequest = 4,
    /// The host asks the chamber to shut down.
    ShutdownRequest = 5,
    /// What the chamber can do, sent when it starts.
    CapabilityAnnounce = 6,
}

impl Type {
    /// The number on the wire.
    pub fn number(self) -> u16 {
        self as u16
    }

    /// The message a number names, if it names one.
    pub fn from_number(number: u16) -> Option<Self> {
        Some(match number {
            1 => Self::Heartbeat,
            2 => Self::FreezeRequest,
            3 => Self::FreezeComplete,
            4 => Self::ResizeRequest,
            5 => Self::ShutdownRequest,
            6 => Self::CapabilityAnnounce,
            _ => return None,
        })
    }
}

/// A message, with its payload spelled out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    /// A counter that rises with every heartbeat, so a host can tell silence from a slow guest.
    Heartbeat { seq: u64 },
    /// A request to flush, named by an id the answer repeats.
    FreezeRequest { id: u32 },
    /// The answer: the id, whether it worked, and what the chamber said about it.
    FreezeComplete { id: u32, ok: bool, detail: String },
    /// A new window size in cells.
    ResizeRequest { columns: u16, rows: u16 },
    /// A request to shut down, with how many seconds the chamber may take.
    ShutdownRequest { grace_seconds: u16 },
    /// What the chamber can do, and what it is.
    CapabilityAnnounce {
        protocol_version: u16,
        capabilities: u32,
        name: String,
    },
}

impl Message {
    /// Which type this message is.
    pub fn type_of(&self) -> Type {
        match self {
            Self::Heartbeat { .. } => Type::Heartbeat,
            Self::FreezeRequest { .. } => Type::FreezeRequest,
            Self::FreezeComplete { .. } => Type::FreezeComplete,
            Self::ResizeRequest { .. } => Type::ResizeRequest,
            Self::ShutdownRequest { .. } => Type::ShutdownRequest,
            Self::CapabilityAnnounce { .. } => Type::CapabilityAnnounce,
        }
    }
}

/// Everything that can be wrong with a frame.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProtocolError {
    /// Fewer bytes than a header.
    #[error("a frame needs at least {HEADER} bytes, and these are {0}")]
    Truncated(usize),

    /// A length larger than this protocol allows.
    #[error("a payload of {0} bytes is larger than the {MAX_PAYLOAD} a frame may carry")]
    PayloadTooLarge(u32),

    /// The frame says it is longer than the bytes that arrived.
    #[error("the frame says {expected} bytes of payload and {actual} arrived")]
    ShortPayload { expected: u32, actual: usize },

    /// Bytes after a complete frame.
    #[error("{0} bytes follow a complete frame")]
    TrailingBytes(usize),

    /// A type number this protocol does not know.
    #[error("message type {0} is not one this protocol knows")]
    UnknownType(u16),

    /// A payload whose size is not the one its type requires.
    #[error("a {kind:?} payload is {expected} bytes and this one is {actual}")]
    WrongLength {
        kind: Type,
        expected: usize,
        actual: usize,
    },

    /// Bytes that are supposed to be a string are not one.
    #[error("{what} is not text")]
    NotText { what: &'static str },

    /// A flag byte outside the two values it may take.
    #[error("a flag may be 0 or 1, and this is {0}")]
    BadFlag(u8),
}

/// Write a message as the bytes that carry it.
pub fn encode(message: &Message) -> Vec<u8> {
    let payload = payload_of(message);

    let mut out = Vec::with_capacity(HEADER + payload.len());
    out.extend_from_slice(&message.type_of().number().to_le_bytes());
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(&payload);
    out
}

/// Read one message from bytes that hold exactly one.
///
/// One message and no more: a stream is read a frame at a time by whoever owns it, and a decoder
/// that silently accepted trailing bytes would let a desynchronised stream look healthy.
pub fn decode(bytes: &[u8]) -> Result<Message, ProtocolError> {
    if bytes.len() < HEADER {
        return Err(ProtocolError::Truncated(bytes.len()));
    }

    let number = u16::from_le_bytes([bytes[0], bytes[1]]);
    let length = u32::from_le_bytes([bytes[2], bytes[3], bytes[4], bytes[5]]);

    if length > MAX_PAYLOAD {
        return Err(ProtocolError::PayloadTooLarge(length));
    }

    let available = bytes.len() - HEADER;

    if (length as usize) > available {
        return Err(ProtocolError::ShortPayload {
            expected: length,
            actual: available,
        });
    }

    if (length as usize) < available {
        return Err(ProtocolError::TrailingBytes(available - length as usize));
    }

    let kind = Type::from_number(number).ok_or(ProtocolError::UnknownType(number))?;
    let payload = &bytes[HEADER..];

    message_of(kind, payload)
}

fn payload_of(message: &Message) -> Vec<u8> {
    match message {
        Message::Heartbeat { seq } => seq.to_le_bytes().to_vec(),
        Message::FreezeRequest { id } => id.to_le_bytes().to_vec(),
        Message::FreezeComplete { id, ok, detail } => {
            let mut out = Vec::with_capacity(4 + 1 + 2 + detail.len());
            out.extend_from_slice(&id.to_le_bytes());
            out.push(u8::from(*ok));
            out.extend_from_slice(&(detail.len() as u16).to_le_bytes());
            out.extend_from_slice(detail.as_bytes());
            out
        }
        Message::ResizeRequest { columns, rows } => {
            let mut out = Vec::with_capacity(4);
            out.extend_from_slice(&columns.to_le_bytes());
            out.extend_from_slice(&rows.to_le_bytes());
            out
        }
        Message::ShutdownRequest { grace_seconds } => grace_seconds.to_le_bytes().to_vec(),
        Message::CapabilityAnnounce {
            protocol_version,
            capabilities,
            name,
        } => {
            let mut out = Vec::with_capacity(2 + 4 + 2 + name.len());
            out.extend_from_slice(&protocol_version.to_le_bytes());
            out.extend_from_slice(&capabilities.to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(name.as_bytes());
            out
        }
    }
}

fn message_of(kind: Type, payload: &[u8]) -> Result<Message, ProtocolError> {
    match kind {
        Type::Heartbeat => {
            expect(kind, payload, 8)?;
            Ok(Message::Heartbeat {
                seq: u64::from_le_bytes(payload[..8].try_into().expect("8 bytes")),
            })
        }
        Type::FreezeRequest => {
            expect(kind, payload, 4)?;
            Ok(Message::FreezeRequest {
                id: u32::from_le_bytes(payload[..4].try_into().expect("4 bytes")),
            })
        }
        Type::FreezeComplete => {
            // The field sizes are fixed; the detail is whatever the length says.
            if payload.len() < 7 {
                return Err(ProtocolError::WrongLength {
                    kind,
                    expected: 7,
                    actual: payload.len(),
                });
            }

            let id = u32::from_le_bytes(payload[..4].try_into().expect("4 bytes"));
            let ok = match payload[4] {
                0 => false,
                1 => true,
                other => return Err(ProtocolError::BadFlag(other)),
            };
            let length = u16::from_le_bytes([payload[5], payload[6]]) as usize;

            let detail = payload
                .get(7..7 + length)
                .ok_or(ProtocolError::WrongLength {
                    kind,
                    expected: 7 + length,
                    actual: payload.len(),
                })?;

            if payload.len() != 7 + length {
                return Err(ProtocolError::WrongLength {
                    kind,
                    expected: 7 + length,
                    actual: payload.len(),
                });
            }

            Ok(Message::FreezeComplete {
                id,
                ok,
                detail: text(detail, "the freeze detail")?,
            })
        }
        Type::ResizeRequest => {
            expect(kind, payload, 4)?;
            Ok(Message::ResizeRequest {
                columns: u16::from_le_bytes(payload[..2].try_into().expect("2 bytes")),
                rows: u16::from_le_bytes(payload[2..4].try_into().expect("2 bytes")),
            })
        }
        Type::ShutdownRequest => {
            expect(kind, payload, 2)?;
            Ok(Message::ShutdownRequest {
                grace_seconds: u16::from_le_bytes(payload[..2].try_into().expect("2 bytes")),
            })
        }
        Type::CapabilityAnnounce => {
            if payload.len() < 8 {
                return Err(ProtocolError::WrongLength {
                    kind,
                    expected: 8,
                    actual: payload.len(),
                });
            }

            let protocol_version = u16::from_le_bytes(payload[..2].try_into().expect("2 bytes"));
            let capabilities = u32::from_le_bytes(payload[2..6].try_into().expect("4 bytes"));
            let length = u16::from_le_bytes([payload[6], payload[7]]) as usize;

            let name = payload
                .get(8..8 + length)
                .ok_or(ProtocolError::WrongLength {
                    kind,
                    expected: 8 + length,
                    actual: payload.len(),
                })?;

            if payload.len() != 8 + length {
                return Err(ProtocolError::WrongLength {
                    kind,
                    expected: 8 + length,
                    actual: payload.len(),
                });
            }

            Ok(Message::CapabilityAnnounce {
                protocol_version,
                capabilities,
                name: text(name, "the guest name")?,
            })
        }
    }
}

fn expect(kind: Type, payload: &[u8], size: usize) -> Result<(), ProtocolError> {
    if payload.len() == size {
        Ok(())
    } else {
        Err(ProtocolError::WrongLength {
            kind,
            expected: size,
            actual: payload.len(),
        })
    }
}

fn text(bytes: &[u8], what: &'static str) -> Result<String, ProtocolError> {
    String::from_utf8(bytes.to_vec()).map_err(|_| ProtocolError::NotText { what })
}

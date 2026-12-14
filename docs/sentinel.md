# The sentinel protocol

What a chamber and its host say to each other, and how it is written down. Implemented in
`crates/dome-guest-agent/src/protocol.rs`; the crate's `SentinelContract` is the capability
model the announcement carries.

## Trust model

**Sentinel telemetry is useful but not authoritative. A compromised chamber can lie.**

A sentinel makes a well-behaved guest pleasant to operate: it reports that it is alive, it says
when it has flushed its disks, it asks for a new window size. None of that is evidence. The host
therefore treats every message as a hint and never:

- frees a resource because a chamber said it was done,
- grants a capability because a chamber asked,
- skips a check because a chamber promised.

The host enforces with what it controls - memory, CPU, devices, time - not with what the chamber
reports. A guest that never sends a heartbeat is treated the same as one that sends garbage.

## Framing

Binary, little-endian, length-prefixed:

```text
+----------+----------------+-------------------+
| type u16 | length u32     | payload [length]  |
+----------+----------------+-------------------+
```

The length covers the payload and nothing else. A payload may be at most 1 MiB; a length beyond
that is refused from the header alone, so a corrupt number cannot become an allocation.

### Transport

The framing does not name a transport. virtio-vsock is the first carrier (guest CID 2, a port
the host listens on), but Windows' and Apple's hypervisors do not expose vsock, so the same
frames must be able to travel over a virtio-serial port. Nothing in the encoding mentions either:
a transport is a byte stream, and a reader is a length and a type.

## Messages

| number | message | payload |
|---|---|---|
| 1 | `Heartbeat` | `seq: u64` |
| 2 | `FreezeRequest` | `id: u32` |
| 3 | `FreezeComplete` | `id: u32`, `ok: u8` (0 or 1), `detail_len: u16`, `detail: utf8[detail_len]` |
| 4 | `ResizeRequest` | `columns: u16`, `rows: u16` |
| 5 | `ShutdownRequest` | `grace_seconds: u16` |
| 6 | `CapabilityAnnounce` | `protocol_version: u16`, `capabilities: u32`, `name_len: u16`, `name: utf8[name_len]` |

Capability bits: 0 filesystem freeze, 1 display resize, 2 clipboard sync, 3 seamless window
metadata. A bit the host does not know is ignored, not an error.

Numbers are assigned once and never reused: a host that reads an unknown number is talking to a
guest that is newer than it is, and it refuses the frame (`UnknownType`) rather than guessing.

## What is refused

Every frame with something wrong with it is refused whole, with a reason:

| condition | error |
|---|---|
| fewer than 6 bytes | `Truncated` |
| length > 1 MiB | `PayloadTooLarge` |
| fewer payload bytes than the length says | `ShortPayload` |
| bytes after a complete frame | `TrailingBytes` |
| unknown type number | `UnknownType` |
| payload size not the one its type requires | `WrongLength` |
| text that is not text | `NotText` |
| a flag byte other than 0 or 1 | `BadFlag` |

`decode` takes exactly one frame: a decoder that ignored trailing bytes would let a stream that
has lost its place look healthy.

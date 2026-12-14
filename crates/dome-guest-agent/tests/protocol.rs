//! Every message round-trips, and every way a frame can be wrong is refused.

use dome_guest_agent::protocol::{HEADER, Message, ProtocolError, decode, encode};

fn round_trip(message: Message) {
    let bytes = encode(&message);
    let read = decode(&bytes).expect("a frame we wrote reads back");
    assert_eq!(read, message, "round trip changed the message");
}

#[test]
fn every_message_round_trips() {
    round_trip(Message::Heartbeat { seq: 0 });
    round_trip(Message::Heartbeat { seq: u64::MAX });
    round_trip(Message::FreezeRequest { id: 7 });
    round_trip(Message::FreezeComplete {
        id: 7,
        ok: true,
        detail: "synced /data".to_owned(),
    });
    round_trip(Message::FreezeComplete {
        id: 8,
        ok: false,
        detail: String::new(),
    });
    round_trip(Message::ResizeRequest {
        columns: 80,
        rows: 24,
    });
    round_trip(Message::ShutdownRequest { grace_seconds: 30 });
    round_trip(Message::CapabilityAnnounce {
        protocol_version: 1,
        capabilities: 0b1011,
        name: "dome-sentinel".to_owned(),
    });
}

#[test]
fn a_frame_is_the_header_and_the_payload_and_nothing_else() {
    let bytes = encode(&Message::ResizeRequest {
        columns: 80,
        rows: 24,
    });

    assert_eq!(bytes.len(), HEADER + 4);
    assert_eq!(
        &bytes[0..2],
        &4u16.to_le_bytes(),
        "the type is a little-endian u16"
    );
    assert_eq!(
        &bytes[2..6],
        &4u32.to_le_bytes(),
        "the length is a little-endian u32"
    );
    assert_eq!(&bytes[6..8], &80u16.to_le_bytes(), "columns");
    assert_eq!(&bytes[8..10], &24u16.to_le_bytes(), "rows");
}

#[test]
fn a_heartbeat_is_eight_bytes_of_counter() {
    let bytes = encode(&Message::Heartbeat {
        seq: 0x0102_0304_0506_0708,
    });
    assert_eq!(
        &bytes[6..],
        &[8, 7, 6, 5, 4, 3, 2, 1],
        "little-endian, as documented"
    );
}

#[test]
fn a_short_frame_is_refused() {
    assert_eq!(
        decode(&[0, 1, 0, 0]),
        Err(ProtocolError::Truncated(4)),
        "fewer bytes than a header"
    );
}

#[test]
fn a_length_beyond_the_limit_is_refused_before_anything_else() {
    // A length of four gigabytes must not become an allocation. The header alone is enough to say
    // no: the decoder never looks at the length and trusts it.
    let mut bytes = encode(&Message::Heartbeat { seq: 1 });
    bytes[2..6].copy_from_slice(&u32::MAX.to_le_bytes());

    assert!(matches!(
        decode(&bytes),
        Err(ProtocolError::PayloadTooLarge(_))
    ));
}

#[test]
fn a_payload_shorter_than_its_length_is_refused() {
    let bytes = &encode(&Message::Heartbeat { seq: 1 })[..HEADER + 3];

    assert_eq!(
        decode(bytes),
        Err(ProtocolError::ShortPayload {
            expected: 8,
            actual: 3
        })
    );
}

#[test]
fn bytes_after_a_complete_frame_are_refused() {
    let mut bytes = encode(&Message::FreezeRequest { id: 1 });
    bytes.push(0);

    assert_eq!(decode(&bytes), Err(ProtocolError::TrailingBytes(1)));
}

#[test]
fn an_unknown_type_is_refused_with_its_number() {
    let mut bytes = encode(&Message::FreezeRequest { id: 1 });
    bytes[0..2].copy_from_slice(&999u16.to_le_bytes());

    assert_eq!(decode(&bytes), Err(ProtocolError::UnknownType(999)));
}

#[test]
fn a_payload_of_the_wrong_size_for_its_type_is_refused() {
    // A heartbeat with a resize's payload: the type and the length agree with each other, and the
    // message is still not a heartbeat.
    let mut bytes = encode(&Message::ResizeRequest {
        columns: 80,
        rows: 24,
    });
    bytes[0..2].copy_from_slice(&1u16.to_le_bytes());

    assert_eq!(
        decode(&bytes),
        Err(ProtocolError::WrongLength {
            kind: dome_guest_agent::protocol::Type::Heartbeat,
            expected: 8,
            actual: 4,
        })
    );
}

#[test]
fn a_flag_that_is_not_a_flag_is_refused() {
    let mut message = encode(&Message::FreezeComplete {
        id: 1,
        ok: true,
        detail: String::new(),
    });

    // The byte after the id is the ok flag.
    assert_eq!(message[HEADER + 4], 1);
    message[HEADER + 4] = 2;

    assert_eq!(decode(&message), Err(ProtocolError::BadFlag(2)));
}

#[test]
fn text_that_is_not_text_is_refused() {
    let mut bytes = encode(&Message::FreezeComplete {
        id: 1,
        ok: true,
        detail: "ok".to_owned(),
    });

    let last = bytes.len() - 1;
    bytes[last] = 0xff;

    assert_eq!(
        decode(&bytes),
        Err(ProtocolError::NotText {
            what: "the freeze detail"
        })
    );
}

#[test]
fn every_type_number_is_unique() {
    use dome_guest_agent::protocol::Type;

    let all = [
        Type::Heartbeat,
        Type::FreezeRequest,
        Type::FreezeComplete,
        Type::ResizeRequest,
        Type::ShutdownRequest,
        Type::CapabilityAnnounce,
    ];

    let mut numbers: Vec<u16> = all.iter().map(|kind| kind.number()).collect();
    numbers.sort_unstable();
    numbers.dedup();

    assert_eq!(numbers.len(), all.len(), "two messages share a number");

    // And the number on the wire names the same type back.
    for kind in all {
        assert_eq!(Type::from_number(kind.number()), Some(kind));
    }
}

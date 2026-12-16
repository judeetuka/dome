#![no_main]

use dome_image::bundle::Bundle;
use dome_image::header::DomeHeader;
use dome_image::manifest::decode_manifest;
use libfuzzer_sys::fuzz_target;

// PLAN.md T56 names DomeReader::open, which is not present in this tree. The public
// structural .dome parsers are the header, manifest and bundle decoders. The full
// read_container path verifies the signature before trusting lengths, and T56 says not
// to fuzz cryptographic verification, so that path is intentionally left out.
fuzz_target!(|data: &[u8]| {
    let _ = DomeHeader::parse(data);
    let _ = decode_manifest(data);
    let _ = Bundle::decode(data);
});

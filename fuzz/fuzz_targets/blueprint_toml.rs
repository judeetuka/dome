#![no_main]

use dome_config::Blueprint;
use dome_config::foundation_recipe::Recipe;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    // Both parsers take &str. Lossy conversion keeps every input a valid Rust string while
    // still letting the fuzzer reach replacement characters and malformed TOML syntax.
    let input = String::from_utf8_lossy(data);
    let _ = Blueprint::from_toml(&input);
    let _ = Recipe::from_toml(&input);
});

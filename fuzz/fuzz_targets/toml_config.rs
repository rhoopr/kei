#![no_main]

// Drives kei's TomlConfig deserializer over arbitrary input. Most of the
// surface is `serde::Deserialize` derive logic, but the date filters hit a
// custom deserializer (`skip_created_before`, `skip_created_after`) and
// `deny_unknown_fields` boundary checks. Users can hand kei a malformed config file at any time;
// a panic here would crash kei before tracing is even installed.

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(s) = std::str::from_utf8(data) else {
        return;
    };
    kei::__fuzz::parse_toml_config(s);
});

#![no_main]

// Merges kei's fields into arbitrary existing XMP sidecar bytes through the
// sidecar writer in `src/download/metadata/sidecar.rs`. The harness asserts
// that the merge refuses and stages nothing, keeps a sidecar that already
// holds kei's fields, or stages one that parses as kei reads sidecars, holds
// kei's fields and lists them as kei's, and keeps every property kei neither
// wrote nor listed as its own.

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    kei::__fuzz::sidecar_merge_keeps_other_fields(data);
});

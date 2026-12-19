#![no_main]

// Drives the JPEG XMP Toolkit rewrite in `src/download/metadata/xmp_writer.rs`
// over arbitrary JPEG bytes. The harness asserts that a refused rewrite leaves
// no prepared file, and that an accepted rewrite stays a JPEG, holds the rating
// and title it wrote, and records as kei's only values the file holds.

use libfuzzer_sys::fuzz_target;

#[path = "../xmp_files_leaks.rs"]
mod xmp_files_leaks;

fuzz_target!(|data: &[u8]| {
    kei::__fuzz::jpeg_rewrite_round_trips(data);
});

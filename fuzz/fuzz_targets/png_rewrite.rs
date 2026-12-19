#![no_main]

// Drives the PNG XMP Toolkit rewrite and the `png_layout` checks in
// `src/download/metadata/` over arbitrary PNG bytes. The harness asserts that
// a refused rewrite leaves no prepared file, and that an accepted rewrite stays
// a PNG with exactly one XMP chunk, keeps every other chunk's bytes in order,
// and holds the rating and title it wrote.

use libfuzzer_sys::fuzz_target;

#[path = "../xmp_files_leaks.rs"]
mod xmp_files_leaks;

fuzz_target!(|data: &[u8]| {
    kei::__fuzz::png_rewrite_preserves_chunks(data);
});

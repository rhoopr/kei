#![no_main]

// Drives the movie (MP4 / MOV) XMP Toolkit rewrite and the `movie_layout` checks
// in `src/download/metadata/` over arbitrary bytes. The harness asserts
// `MOVIE_EMBED_REWRITE_PRESERVES_MEDIA` with its own in-memory box walk: an
// accepted rewrite keeps every box outside the XMP packet, padding and the
// toolkit's `Cr8r` and `cprt` user data, and every top-level box its offset.
// A refused rewrite leaves no prepared file, and an accepted one holds the
// rating and title it wrote.

use libfuzzer_sys::fuzz_target;

#[path = "../xmp_files_leaks.rs"]
mod xmp_files_leaks;

fuzz_target!(|data: &[u8]| {
    kei::__fuzz::movie_rewrite_preserves_media(data);
});

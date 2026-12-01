#![no_main]

// Drives the production HEIF layout reader from `src/download/heif/stream.rs`
// (control boxes, the primary image's XMP and Exif items, and the native
// capture time), `is_heif_content`, and the fixed-buffer TIFF GPS reader over
// arbitrary bytes. Bug #274 (panic on `uri ` infe items in iOS-17 HEICs) and
// the upstream mp4-atom `parse_vorbis_comment` OOM (kixelated/mp4-atom#154)
// were found by earlier versions of this target; its seeds keep both inputs.

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = kei::__fuzz::heif_file_layout(data);
    let _ = kei::__fuzz::heif_is_heif_content(data);
    kei::__fuzz::tiff_source_gps(data);
});

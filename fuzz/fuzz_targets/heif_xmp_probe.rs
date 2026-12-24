#![no_main]

// Runs kei's metadata probe (`download/metadata/probe.rs::probe_exif`) on the
// input as a HEIC file, and asserts that it reports the capture date, UTC
// offset and location of an XMP packet it can read. Catches integration bugs
// that the per-stage targets (`heif_atoms`, `xmp_packet`) miss.

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    kei::__fuzz::heif_probe_reports_xmp(data);
});

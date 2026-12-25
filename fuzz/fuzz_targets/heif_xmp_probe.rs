#![no_main]

// Runs kei's metadata probe (`download/metadata/probe.rs::probe_exif`) on the
// input as a HEIC file, and asserts that it reports the capture date, UTC
// offset and location of an XMP packet it can read. The probe reads the file
// through the production HEIF layout reader. Then reads the input as a TIFF
// block through the GPS reader.

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    kei::__fuzz::heif_probe_reports_xmp(data);
    kei::__fuzz::tiff_source_gps(data);
});

// LeakSanitizer suppressions for targets that open media through the XMP
// Toolkit's file handlers. These leaks are in the xmp_toolkit crate's C++,
// in the release kei ships too, not in kei:
//
// - `xmpFileErrorCallback` (`src/ffi.cpp`) copies an error message into the
//   file handle's error record, which nothing frees when the handle is
//   dropped.
// - `CXmpFileGetXmp` (`src/ffi.cpp`) allocates the metadata object before it
//   asks for the file's XMP, and does not free it when the file has none.
// - `TIFF_FileWriter::UpdateMemByAppend` and `UpdateMemByRewrite` build a
//   new EXIF block, and `UpdateMemoryStream` does not free it when parsing
//   that block throws, as it can for a damaged JPEG's EXIF.
//
// The first two leak a few hundred bytes at most per file, the last the
// rebuilt EXIF block, at most 64 KiB in a JPEG. Only these are
// suppressed, so leak detection still covers kei and the rest of the toolkit.
// LeakSanitizer matches these names against symbolized stacks, so
// `scripts/ci/seeded-fuzz.sh` requires `llvm-symbolizer` on PATH.

#[unsafe(no_mangle)]
pub extern "C" fn __lsan_default_suppressions() -> *const std::ffi::c_char {
    c"leak:xmpFileErrorCallback\nleak:CXmpFileGetXmp\nleak:TIFF_FileWriter::UpdateMemByAppend\nleak:TIFF_FileWriter::UpdateMemByRewrite\n".as_ptr()
}

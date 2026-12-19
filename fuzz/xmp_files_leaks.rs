// LeakSanitizer suppressions for targets that open media through the XMP
// Toolkit's file handlers. Two leaks are in the xmp_toolkit crate's C++ glue
// (`src/ffi.cpp`), in the release kei ships too, not in kei:
//
// - `xmpFileErrorCallback` copies an error message into the file handle's
//   error record, which nothing frees when the handle is dropped.
// - `CXmpFileGetXmp` allocates the metadata object before it asks for the
//   file's XMP, and does not free it when the file has none.
//
// Each leaks a few hundred bytes at most per file. Only these two are
// suppressed, so leak detection still covers kei and the rest of the toolkit.

#[unsafe(no_mangle)]
pub extern "C" fn __lsan_default_suppressions() -> *const std::ffi::c_char {
    c"leak:xmpFileErrorCallback\nleak:CXmpFileGetXmp\n".as_ptr()
}

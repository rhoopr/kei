#![no_main]

// Drives the filename / path-component sanitizers in `src/download/paths.rs`
// (clean_filename, sanitize_path_component, strip_python_wrapper,
// remove_unicode_chars, and `{album}` expansion) through one
// `kei::__fuzz::paths_sanitization` call. Asserts that a cleaned name is one
// path component of at most 255 bytes, that a folder name holds no `..`, and
// that an album name adds no path separator to its template. Production callers pass UTF-8
// strings derived from CloudKit JSON, so non-UTF-8 bytes don't reach this
// code path.

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(s) = std::str::from_utf8(data) else {
        return;
    };
    kei::__fuzz::paths_sanitization(s);
});

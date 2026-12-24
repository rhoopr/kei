#![no_main]

// Parses arbitrary bytes as every iCloud auth response struct and classifies
// the result as sign-in does. Apple controls this payload. Asserts that a
// body with an error, or with an open two-factor challenge, never counts as a
// successful sign-in, and that a security-key challenge is recognized.

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    kei::__fuzz::auth_responses_try_all(data);
});

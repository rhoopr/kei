#![no_main]

// Drives every iCloud auth response struct through `serde_json::from_slice`.
// Apple controls this payload. `TwoFactorChallenge` carries an optional
// `fsa_challenge` value and `AccountLoginResponse` a `service_errors`
// array - exactly the shapes that benefit from fuzzing.
// A bug here would mean kei misclassifies a 2FA challenge as a successful
// login (or vice versa) on a hostile or malformed response.

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    kei::__fuzz::auth_responses_try_all(data);
});

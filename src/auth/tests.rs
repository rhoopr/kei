#![cfg(test)]
// The parent already gates this module; the inner attribute also marks the
// file as test-only for `tests/branch_static.rs`, which scans `src/` files.

use super::*;
use crate::auth::responses::{AccountLoginResponse, DsInfo, TwoFactorChallenge};
use secrecy::SecretString;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use wiremock::matchers::{method, path};
use wiremock::{Mock, ResponseTemplate};

mod errors;
mod saved_session;
mod sign_in;
mod two_factor;

fn make_response(
    hsa_version: i64,
    challenge: bool,
    trusted: bool,
    qualifying: bool,
) -> AccountLoginResponse {
    AccountLoginResponse {
        ds_info: Some(DsInfo {
            hsa_version,
            dsid: None,
            has_i_cloud_qualifying_device: qualifying,
        }),
        webservices: None,
        hsa_challenge_required: challenge,
        hsa_trusted_browser: trusted,
        domain_to_use: None,
        has_error: false,
        service_errors: Vec::new(),
        i_cdp_enabled: false,
    }
}

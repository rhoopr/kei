//! iCloud's `fileChecksum`, read as a hash of the file's bytes.
//!
//! The checksum is base64 of `0x01` and a SHA-1 over a fixed prefix and the
//! file. Apple does not document it: the formula was checked against 717
//! real files (#1452), but not against files over 4 GiB or GIFs. A checksum
//! of any other shape says nothing about the bytes.

use base64::Engine;
use sha1::{Digest, Sha1};

/// What iCloud hashes before the file's bytes.
const PREFIX: &[u8] = b"com.apple.XattrObjectSalt\0com.apple.DataObjectSalt\0";

/// The first byte of every checksum this formula covers.
const VERSION: u8 = 0x01;

/// The SHA-1 inside an iCloud checksum.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::download) struct IcloudChecksum([u8; 20]);

impl IcloudChecksum {
    /// The hash in `checksum`, iCloud's base64 `fileChecksum`, or `None`
    /// when it does not have the known format.
    pub(in crate::download) fn parse(checksum: &str) -> Option<Self> {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(checksum)
            .ok()?;
        let (version, hash) = bytes.split_first()?;
        if *version != VERSION {
            return None;
        }
        hash.try_into().ok().map(Self)
    }
}

/// Computes the [`IcloudChecksum`] of bytes as they are read.
pub(super) struct IcloudHasher(Sha1);

impl IcloudHasher {
    pub(super) fn new() -> Self {
        Self(Sha1::new_with_prefix(PREFIX))
    }

    pub(super) fn update(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }

    pub(super) fn finish(self) -> IcloudChecksum {
        IcloudChecksum(self.0.finalize().into())
    }
}

/// The `fileChecksum` iCloud gives a file holding `bytes`.
#[cfg(test)]
pub(crate) fn icloud_checksum_for_tests(bytes: &[u8]) -> String {
    let mut hasher = IcloudHasher::new();
    hasher.update(bytes);
    let mut checksum = vec![VERSION];
    checksum.extend_from_slice(&hasher.finish().0);
    base64::engine::general_purpose::STANDARD.encode(checksum)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Computed apart from kei, with Python's `hashlib`.
    #[test]
    fn the_formula_gives_known_checksums() {
        for (bytes, checksum) in [
            (&b""[..], "AW2cWT2PxzWixMKuuNMTHJ8CJ3sH"),
            (&b"kei"[..], "AZd+AQ9qvicP0+wLaq3gabOnrU55"),
        ] {
            assert_eq!(icloud_checksum_for_tests(bytes), checksum);
        }
    }

    #[test]
    fn only_the_known_format_is_read_as_a_hash() {
        let encode = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);
        let mut known = [7_u8; 21];
        known[0] = VERSION;
        assert!(IcloudChecksum::parse(&encode(&known)) == Some(IcloudChecksum([7; 20])));

        let mut other_version = known;
        other_version[0] = 0x02;
        for unknown in [
            encode(&other_version),
            encode(&known[..20]),
            encode(&[known.as_slice(), &[7]].concat()),
            String::new(),
            "not base64!".to_owned(),
        ] {
            assert!(IcloudChecksum::parse(&unknown).is_none(), "{unknown}");
        }
    }
}

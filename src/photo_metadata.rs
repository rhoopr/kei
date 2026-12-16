//! Photo metadata types: what iCloud reports about a photo's metadata
//! ([`AssetMetadata`]) and which embedded values kei wrote
//! ([`EmbeddedMetadataFields`]).

use std::sync::Arc;

use crate::dates::{LocalTime, Offset, Timestamp};

pub(crate) mod embedded_absence {
    pub(crate) const RATING: u8 = 1;
    pub(crate) const DESCRIPTION: u8 = 2;
    pub(crate) const TITLE: u8 = 4;
    pub(crate) const KEYWORDS: u8 = 8;
    pub(crate) const PEOPLE: u8 = 16;
    pub(crate) const GPS: u8 = 32;
}

/// Exact embedded values established by a measured field change. A missing
/// member grants no ownership, including when a recipe completed without writes.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EmbeddedMetadataFields {
    /// Latitude, longitude, altitude, latitude ref, longitude ref, altitude ref.
    /// Each property has independent write proof; existing companion tags are
    /// never adopted merely because another coordinate component changed.
    pub gps: [Option<String>; 6],
    /// Native companions reconciled by the XMP JPEG/TIFF/PNG handler.
    pub native_gps: [Option<String>; 6],
    /// Native TIFF description is independent of the XMP default-language text.
    pub native_description: Option<String>,
    pub rating: Option<String>,
    pub rating_percent: Option<String>,
    pub description: Option<String>,
    pub title: Option<String>,
    pub keywords: Option<Vec<String>>,
    pub people: Option<Vec<String>>,
}

impl EmbeddedMetadataFields {
    /// Retain previous ownership only while its value survives unchanged, and
    /// acquire ownership only when this writer actually changed the field.
    #[must_use]
    pub(crate) fn after_write(&self, before: &Self, after: &Self) -> Self {
        fn owned<T: Clone + PartialEq>(
            prior: &Option<T>,
            before: &Option<T>,
            after: &Option<T>,
        ) -> Option<T> {
            if before != after || (prior.is_some() && prior == before) {
                after.clone()
            } else {
                None
            }
        }
        let mut gps: [Option<String>; 6] = Default::default();
        let mut native_gps: [Option<String>; 6] = Default::default();
        for (((out, prior), before), after) in native_gps
            .iter_mut()
            .zip(&self.native_gps)
            .zip(&before.native_gps)
            .zip(&after.native_gps)
        {
            *out = owned(prior, before, after);
        }
        for (((out, prior), before), after) in gps
            .iter_mut()
            .zip(&self.gps)
            .zip(&before.gps)
            .zip(&after.gps)
        {
            *out = owned(prior, before, after);
        }
        Self {
            gps,
            native_gps,
            native_description: owned(
                &self.native_description,
                &before.native_description,
                &after.native_description,
            ),
            rating: owned(&self.rating, &before.rating, &after.rating),
            rating_percent: owned(
                &self.rating_percent,
                &before.rating_percent,
                &after.rating_percent,
            ),
            description: owned(&self.description, &before.description, &after.description),
            title: owned(&self.title, &before.title, &after.title),
            keywords: owned(&self.keywords, &before.keywords, &after.keywords),
            people: owned(&self.people, &before.people, &after.people),
        }
    }
}

/// Metadata captured for an asset.
///
/// Every field is optional or has a safe default: CloudKit parsing populates
/// what Apple returns, and consumers handle missing values.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct AssetMetadata {
    /// Source label for this record. Currently "icloud".
    /// Uses `Arc<str>` so cloned records can share string storage without
    /// carrying `String` capacity.
    pub source: Option<Arc<str>>,
    /// Favorite/heart flag from iCloud Photos.
    pub is_favorite: bool,
    /// 1-5 star rating. Boolean favorites set 5.
    pub rating: Option<u8>,
    /// Latitude in decimal degrees, WGS84.
    pub latitude: Option<f64>,
    /// Longitude in decimal degrees, WGS84.
    pub longitude: Option<f64>,
    /// Altitude in meters above sea level.
    pub altitude: Option<f64>,
    /// Timezone offset in seconds from UTC.
    pub timezone_offset: Option<i32>,
    /// Short title / caption.
    pub title: Option<String>,
    /// JSON array of keyword strings.
    pub keywords: Option<String>,
    /// Longer description / notes.
    pub description: Option<String>,
    /// When metadata was last edited at source.
    pub modified_at: Option<Timestamp>,
    /// Soft-deleted at source.
    pub is_deleted: bool,
    /// When the source removes the deleted asset for good. For iCloud this
    /// is `dateExpunged`, usually 30 days after the deletion.
    pub deleted_at: Option<Timestamp>,
    /// JSON object of facts kei derives from the provider record that do not
    /// fit the fields above (explicit field absence, original orientation
    /// evidence). Raw provider fields are not copied here.
    pub provider_data: Option<String>,
}

impl AssetMetadata {
    /// Return Apple's offset when it lies within a day of UTC.
    pub(crate) fn valid_timezone_offset(&self) -> Option<Offset> {
        self.timezone_offset.and_then(crate::dates::capture_offset)
    }

    /// Resolve an asset instant to its capture-local wall clock.
    ///
    /// Missing or invalid offsets retain the host-local rendering used when
    /// Apple supplies no capture timezone.
    pub(crate) fn capture_local(&self, created_at: Timestamp) -> LocalTime {
        self.valid_timezone_offset().map_or_else(
            || LocalTime::in_host_zone(created_at),
            |offset| LocalTime::new(created_at, offset),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_local_uses_asset_offset_or_host_local_fallback() {
        let created_at: Timestamp = "2025-02-01T02:00:00Z".parse().unwrap();
        let expected_host_local = LocalTime::in_host_zone(created_at);

        // No offset, an offset far outside a day, and the first offset past
        // a day (which jiff could hold but kei has never used) all fall back
        // to this computer's time zone.
        for timezone_offset in [
            None,
            Some(i32::MAX),
            Some(86_400),
            Some(-86_400),
            Some(93_599),
        ] {
            let metadata = AssetMetadata {
                timezone_offset,
                ..AssetMetadata::default()
            };
            let resolved = metadata.capture_local(created_at);
            assert_eq!(resolved.civil(), expected_host_local.civil());
            assert_eq!(resolved.offset(), expected_host_local.offset());
        }

        for seconds in [50_400, 86_399, -86_399] {
            let offset = Offset::from_seconds(seconds).unwrap();
            let metadata = AssetMetadata {
                timezone_offset: Some(seconds),
                ..AssetMetadata::default()
            };
            let resolved = metadata.capture_local(created_at);
            assert_eq!(resolved.civil(), offset.to_datetime(created_at));
            assert_eq!(resolved.offset(), offset);
        }
    }
}

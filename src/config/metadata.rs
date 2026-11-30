//! Metadata output settings: which fields go into the media file and which
//! into the `.xmp` sidecar.
//!
//! A config names them as two lists, `[metadata].embed` and
//! `[metadata].sidecar`. Configs from before v0.30 used nine switches;
//! [`MetadataConfig::from_switches`] translates them to the lists that write
//! the same output, so a refusal can print those lines and the settings
//! fingerprint of an upgraded config stays the same.

use serde::{Deserialize, Serialize};

bitflags::bitflags! {
    /// A set of metadata fields for one output.
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
    pub struct MetadataFields: u16 {
        /// Capture date and time zone offset.
        const CAPTURE_DATE = 1 << 0;
        /// Favourite, as a rating.
        const RATING = 1 << 1;
        /// GPS position, plus GPS time, speed and accuracy in sidecars.
        const LOCATION = 1 << 2;
        const DESCRIPTION = 1 << 3;
        const TITLE = 1 << 4;
        /// The photo's own keywords.
        const KEYWORDS = 1 << 5;
        /// Album names, added to the keywords.
        const ALBUMS = 1 << 6;
        const PEOPLE = 1 << 7;
        /// Missing orientation on untransformed JPEG/TIFF originals.
        /// Embedded output only.
        const ORIENTATION = 1 << 8;
    }
}

/// One field as written in `[metadata].embed` or `[metadata].sidecar`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MetadataField {
    CaptureDate,
    Orientation,
    Rating,
    Location,
    Description,
    Title,
    Keywords,
    Albums,
    People,
}

impl MetadataField {
    /// Every field, in the order lists are written.
    pub const ALL: [Self; 9] = [
        Self::CaptureDate,
        Self::Orientation,
        Self::Rating,
        Self::Location,
        Self::Description,
        Self::Title,
        Self::Keywords,
        Self::Albums,
        Self::People,
    ];

    pub const fn flag(self) -> MetadataFields {
        match self {
            Self::CaptureDate => MetadataFields::CAPTURE_DATE,
            Self::Orientation => MetadataFields::ORIENTATION,
            Self::Rating => MetadataFields::RATING,
            Self::Location => MetadataFields::LOCATION,
            Self::Description => MetadataFields::DESCRIPTION,
            Self::Title => MetadataFields::TITLE,
            Self::Keywords => MetadataFields::KEYWORDS,
            Self::Albums => MetadataFields::ALBUMS,
            Self::People => MetadataFields::PEOPLE,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CaptureDate => "capture-date",
            Self::Orientation => "orientation",
            Self::Rating => "rating",
            Self::Location => "location",
            Self::Description => "description",
            Self::Title => "title",
            Self::Keywords => "keywords",
            Self::Albums => "albums",
            Self::People => "people",
        }
    }
}

impl MetadataFields {
    /// What a sidecar carried with the pre-v0.30 switches: every field iCloud
    /// supplies except orientation and the optional groupings.
    pub const LEGACY_SIDECAR: Self = Self::CAPTURE_DATE
        .union(Self::RATING)
        .union(Self::LOCATION)
        .union(Self::DESCRIPTION)
        .union(Self::TITLE)
        .union(Self::KEYWORDS);

    pub fn from_list(fields: &[MetadataField]) -> Self {
        fields
            .iter()
            .fold(Self::empty(), |set, field| set | field.flag())
    }

    pub fn to_list(self) -> Vec<MetadataField> {
        MetadataField::ALL
            .into_iter()
            .filter(|field| self.contains(field.flag()))
            .collect()
    }

    /// The TOML array for this set, such as `["rating", "location"]`.
    pub fn to_toml_array(self) -> String {
        let items: Vec<String> = self
            .to_list()
            .into_iter()
            .map(|field| format!("\"{}\"", field.as_str()))
            .collect();
        format!("[{}]", items.join(", "))
    }
}

/// Which metadata fields kei writes into media files and sidecars. Empty
/// sets mean that output is off.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MetadataConfig {
    pub embed: MetadataFields,
    pub sidecar: MetadataFields,
}

/// The nine pre-v0.30 `[metadata]` switches, `false` when omitted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct MetadataSwitches {
    pub set_exif_datetime: bool,
    pub set_exif_orientation: bool,
    pub set_exif_rating: bool,
    pub set_exif_gps: bool,
    pub set_exif_description: bool,
    pub embed_xmp: bool,
    pub xmp_sidecar: bool,
    pub include_albums: bool,
    pub include_people: bool,
}

impl MetadataConfig {
    /// The output a pre-v0.30 config wrote with these switches.
    ///
    /// The `set_exif_*` switches and `embed_xmp` choose embedded fields;
    /// album names and people join embedded output only with `embed_xmp`.
    /// `xmp_sidecar` wrote every field iCloud supplies, whatever the other
    /// switches said, plus album names and people when those were enabled.
    pub(crate) fn from_switches(switches: MetadataSwitches) -> Self {
        let mut embed = MetadataFields::empty();
        embed.set(MetadataFields::CAPTURE_DATE, switches.set_exif_datetime);
        embed.set(MetadataFields::ORIENTATION, switches.set_exif_orientation);
        embed.set(MetadataFields::RATING, switches.set_exif_rating);
        embed.set(MetadataFields::LOCATION, switches.set_exif_gps);
        embed.set(MetadataFields::DESCRIPTION, switches.set_exif_description);
        if switches.embed_xmp {
            embed |= MetadataFields::TITLE | MetadataFields::KEYWORDS;
            embed.set(MetadataFields::ALBUMS, switches.include_albums);
            embed.set(MetadataFields::PEOPLE, switches.include_people);
        }
        let mut sidecar = MetadataFields::empty();
        if switches.xmp_sidecar {
            sidecar = MetadataFields::LEGACY_SIDECAR;
            sidecar.set(MetadataFields::ALBUMS, switches.include_albums);
            sidecar.set(MetadataFields::PEOPLE, switches.include_people);
        }
        Self { embed, sidecar }
    }

    /// Whether any output is on.
    pub fn writes_anything(self) -> bool {
        !self.embed.is_empty() || !self.sidecar.is_empty()
    }

    /// The `[metadata]` lines that write the same output.
    pub fn as_toml_lines(self) -> String {
        format!(
            "embed = {}\nsidecar = {}",
            self.embed.to_toml_array(),
            self.sidecar.to_toml_array()
        )
    }

    /// Reject lists this build cannot write.
    pub(crate) fn validate(self) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.sidecar.contains(MetadataFields::ORIENTATION),
            "[metadata].sidecar cannot include \"orientation\"; orientation is only filled in the media file. Remove it from sidecar, or list it in embed."
        );
        #[cfg(not(feature = "xmp"))]
        {
            anyhow::ensure!(
                self.sidecar.is_empty(),
                "[metadata].sidecar needs a kei build with XMP support. Remove the sidecar list, or use a default build."
            );
            // Native writers have no title, keyword or people fields.
            let xmp_only = self.embed
                & (MetadataFields::TITLE
                    | MetadataFields::KEYWORDS
                    | MetadataFields::ALBUMS
                    | MetadataFields::PEOPLE);
            anyhow::ensure!(
                xmp_only.is_empty(),
                "[metadata].embed lists {} which need a kei build with XMP support. Remove them, or use a default build.",
                xmp_only.to_toml_array()
            );
        }
        Ok(())
    }

    /// The pre-v0.30 switches that describe this output, for report and support
    /// fields that keep their existing names. Exact for output translated
    /// from switches.
    pub(crate) fn switches(self) -> MetadataSwitches {
        let all = self.embed | self.sidecar;
        MetadataSwitches {
            set_exif_datetime: self.embed.contains(MetadataFields::CAPTURE_DATE),
            set_exif_orientation: self.embed.contains(MetadataFields::ORIENTATION),
            set_exif_rating: self.embed.contains(MetadataFields::RATING),
            set_exif_gps: self.embed.contains(MetadataFields::LOCATION),
            set_exif_description: self.embed.contains(MetadataFields::DESCRIPTION),
            embed_xmp: self
                .embed
                .intersects(MetadataFields::TITLE | MetadataFields::KEYWORDS),
            xmp_sidecar: !self.sidecar.is_empty(),
            include_albums: all.contains(MetadataFields::ALBUMS),
            include_people: all.contains(MetadataFields::PEOPLE),
        }
    }

    /// Whether these lists are exactly what some set of pre-v0.30 switches
    /// wrote, so the settings fingerprint can stay the one those switches gave.
    pub(crate) fn has_switch_form(self) -> bool {
        Self::from_switches(self.switches()) == self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every one of the 512 switch combinations, against the rules the v1
    /// writers apply.
    #[test]
    fn switches_translate_to_the_output_they_write_today() {
        for bits in 0u16..512 {
            let on = |n: u16| bits & (1 << n) != 0;
            let switches = MetadataSwitches {
                set_exif_datetime: on(0),
                set_exif_orientation: on(1),
                set_exif_rating: on(2),
                set_exif_gps: on(3),
                set_exif_description: on(4),
                embed_xmp: on(5),
                xmp_sidecar: on(6),
                include_albums: on(7),
                include_people: on(8),
            };
            let config = MetadataConfig::from_switches(switches);
            let embedded = |field| config.embed.contains(field);
            assert_eq!(
                embedded(MetadataFields::CAPTURE_DATE),
                switches.set_exif_datetime
            );
            assert_eq!(
                embedded(MetadataFields::ORIENTATION),
                switches.set_exif_orientation
            );
            assert_eq!(embedded(MetadataFields::RATING), switches.set_exif_rating);
            assert_eq!(embedded(MetadataFields::LOCATION), switches.set_exif_gps);
            assert_eq!(
                embedded(MetadataFields::DESCRIPTION),
                switches.set_exif_description
            );
            assert_eq!(embedded(MetadataFields::TITLE), switches.embed_xmp);
            assert_eq!(embedded(MetadataFields::KEYWORDS), switches.embed_xmp);
            assert_eq!(
                embedded(MetadataFields::ALBUMS),
                switches.embed_xmp && switches.include_albums
            );
            assert_eq!(
                embedded(MetadataFields::PEOPLE),
                switches.embed_xmp && switches.include_people
            );
            let expected_sidecar = if switches.xmp_sidecar {
                let mut fields = MetadataFields::LEGACY_SIDECAR;
                fields.set(MetadataFields::ALBUMS, switches.include_albums);
                fields.set(MetadataFields::PEOPLE, switches.include_people);
                fields
            } else {
                MetadataFields::empty()
            };
            assert_eq!(config.sidecar, expected_sidecar, "{switches:?}");
            assert!(
                !config.sidecar.contains(MetadataFields::LOCATION) || switches.xmp_sidecar,
                "location reaches a sidecar only through xmp_sidecar"
            );
            assert!(config.has_switch_form(), "{switches:?}");
            assert_eq!(
                MetadataConfig::from_switches(config.switches()),
                config,
                "{switches:?}"
            );
        }
    }

    #[test]
    fn lists_round_trip_through_toml_arrays() {
        for bits in 0u16..512 {
            let fields = MetadataFields::from_bits_truncate(bits);
            let text = format!("v = {}", fields.to_toml_array());
            #[derive(Deserialize)]
            struct Wrapper {
                v: Vec<MetadataField>,
            }
            let parsed: Wrapper = toml::from_str(&text).unwrap();
            assert_eq!(MetadataFields::from_list(&parsed.v), fields, "{text}");
        }
    }

    #[test]
    fn a_list_without_its_switch_form_is_recognised() {
        let rating_only_embedded_with_a_full_sidecar = MetadataConfig {
            embed: MetadataFields::RATING,
            sidecar: MetadataFields::LEGACY_SIDECAR,
        };
        assert!(rating_only_embedded_with_a_full_sidecar.has_switch_form());
        let sidecar_without_location = MetadataConfig {
            embed: MetadataFields::empty(),
            sidecar: MetadataFields::RATING,
        };
        assert!(!sidecar_without_location.has_switch_form());
    }

    #[test]
    fn orientation_is_refused_in_sidecars() {
        let config = MetadataConfig {
            embed: MetadataFields::empty(),
            sidecar: MetadataFields::ORIENTATION,
        };
        assert!(
            config
                .validate()
                .unwrap_err()
                .to_string()
                .contains("orientation")
        );
    }
}

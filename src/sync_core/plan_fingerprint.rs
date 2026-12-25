//! The planning fingerprint: a hash of the settings that decide which copies
//! are wanted and where they go. When it changes, the next cycle plans every
//! asset again, which takes minutes on a large library (#1304).
//!
//! The text is written field by field rather than from kei's derived `Debug`,
//! so renaming, adding or removing a field or variant cannot change it by
//! accident. Strings, paths, optional names and name sets use the standard
//! library's `Debug`, which does not depend on kei's types. It
//! reproduces the `Debug` text v0.30 hashed, so libraries synced by v0.30
//! are not planned again. The destructuring below names every field, so a
//! new field does not compile until it is listed here, either as written or
//! as `_` when it does not affect placement.
//!
//! `the_planning_fingerprint_changes_only_on_purpose` pins the text and the
//! hash. To retire a field without a replan, write the text it produced as a
//! literal. To change placement on purpose, bump [`PLAN_RULES`] or change the
//! text, update the pins, and say in the changelog that the next sync plans
//! every photo again.

use std::collections::BTreeSet;
use std::fmt::{self, Write as _};

use sha2::{Digest, Sha256};

use super::CoreConfig;
use crate::config::{CreatedDateFilter, MediaSelection};
use crate::download::filter::PathDerivationConfig;
use crate::selection::{AlbumSelector, SmartFolderSelector};
use crate::types::{EditedNaming, FileMatchPolicy, LivePhotoMode, LivePhotoMovFilenamePolicy};

/// Bumped when the planner's placement rules change, so the next cycle
/// re-plans every asset under the new rules. 2: a photo in an unselected
/// album gets its unfiled copy (#1150). 3: GIF, TIFF and other images no
/// longer count as videos (#1406).
const PLAN_RULES: u32 = 3;

impl CoreConfig {
    /// Changes to any of these, or to [`PLAN_RULES`], re-plan every asset.
    /// Paths already chosen stay; only which copies are wanted, and where
    /// new ones go, changes.
    pub(super) fn plan_fingerprint(&self) -> String {
        format!(
            "{:x}",
            Sha256::digest(self.plan_fingerprint_text().as_bytes())
        )
    }

    /// The text [`Self::plan_fingerprint`] hashes.
    pub(super) fn plan_fingerprint_text(&self) -> String {
        let mut text = String::new();
        // Writing to a `String` cannot fail.
        let _ = self.write_plan_fingerprint_text(&mut text);
        text
    }

    fn write_plan_fingerprint_text(&self, text: &mut String) -> fmt::Result {
        let Self {
            directory,
            paths,
            albums,
            smart_folders,
            unfiled,
            temp_suffix: _,
            concurrency: _,
            retry: _,
            transfer: _,
            bandwidth: _,
            metadata: _,
            refresh_metadata: _,
            min_free_bytes: _,
            personality: _,
        } = self;
        write!(text, "{PLAN_RULES}|")?;
        write_paths(text, paths)?;
        text.push('|');
        write_albums(text, albums)?;
        text.push('|');
        write_smart_folders(text, smart_folders)?;
        write!(text, "|{unfiled}|{}", directory.display())
    }
}

fn write_paths(text: &mut String, paths: &PathDerivationConfig) -> fmt::Result {
    let PathDerivationConfig {
        directory,
        folder_structure,
        folder_structure_albums,
        folder_structure_smart_folders,
        media,
        skip_created_before,
        skip_created_after,
        live_photo_mode,
        live_photo_mov_filename_policy,
        edited_naming,
        file_match_policy,
        keep_unicode_in_filenames,
        album_name,
        library,
    } = paths;
    let MediaSelection {
        photos,
        videos,
        live_photos,
    } = media;
    let live_photo_mode = match live_photo_mode {
        LivePhotoMode::Both => "Both",
        LivePhotoMode::ImageOnly => "ImageOnly",
        LivePhotoMode::VideoOnly => "VideoOnly",
        LivePhotoMode::Skip => "Skip",
    };
    let live_photo_mov_filename_policy = match live_photo_mov_filename_policy {
        LivePhotoMovFilenamePolicy::Suffix => "Suffix",
        LivePhotoMovFilenamePolicy::Original => "Original",
    };
    let edited_naming = match edited_naming {
        EditedNaming::Suffix => "Suffix",
        EditedNaming::Primary => "Primary",
    };
    let file_match_policy = match file_match_policy {
        FileMatchPolicy::NameSizeDedupWithSuffix => "NameSizeDedupWithSuffix",
        FileMatchPolicy::NameId7 => "NameId7",
    };
    let skip_created_before = date_limit(*skip_created_before);
    let skip_created_after = date_limit(*skip_created_after);
    write!(
        text,
        "PathDerivationConfig {{ directory: {directory:?}, \
         folder_structure: {folder_structure:?}, \
         folder_structure_albums: {folder_structure_albums:?}, \
         folder_structure_smart_folders: {folder_structure_smart_folders:?}, \
         media: MediaSelection {{ photos: {photos}, videos: {videos}, live_photos: {live_photos} }}, \
         skip_created_before: {skip_created_before}, \
         skip_created_after: {skip_created_after}, \
         live_photo_mode: {live_photo_mode}, \
         live_photo_mov_filename_policy: {live_photo_mov_filename_policy}, \
         edited_naming: {edited_naming}, \
         file_match_policy: {file_match_policy}, \
         keep_unicode_in_filenames: {keep_unicode_in_filenames}, \
         album_name: {album_name:?}, \
         library: {library:?} }}",
    )
}

fn date_limit(limit: Option<CreatedDateFilter>) -> String {
    match limit {
        None => "None".to_owned(),
        Some(CreatedDateFilter::Instant(instant)) => format!("Some(Instant({instant}))"),
        Some(CreatedDateFilter::CaptureDate(date)) => format!("Some(CaptureDate({date}))"),
    }
}

fn write_albums(text: &mut String, albums: &AlbumSelector) -> fmt::Result {
    match albums {
        AlbumSelector::None => write!(text, "None"),
        AlbumSelector::All { excluded } => {
            let excluded = name_set(excluded);
            write!(text, "All {{ excluded: {excluded:?} }}")
        }
        AlbumSelector::Named { included, excluded } => write_named(text, included, excluded),
    }
}

fn write_smart_folders(text: &mut String, smart_folders: &SmartFolderSelector) -> fmt::Result {
    match smart_folders {
        SmartFolderSelector::None => write!(text, "None"),
        SmartFolderSelector::All {
            include_sensitive,
            excluded,
        } => {
            let excluded = name_set(excluded);
            write!(
                text,
                "All {{ include_sensitive: {include_sensitive}, excluded: {excluded:?} }}"
            )
        }
        SmartFolderSelector::Named { included, excluded } => write_named(text, included, excluded),
    }
}

/// Pins an excluded-name set to `BTreeSet<String>`, so a change to the
/// selectors' set type fails to compile instead of changing the text.
fn name_set(names: &BTreeSet<String>) -> &BTreeSet<String> {
    names
}

/// Name sets print as `{"a", "b"}`, in sorted order.
fn write_named(
    text: &mut String,
    included: &BTreeSet<String>,
    excluded: &BTreeSet<String>,
) -> fmt::Result {
    write!(
        text,
        "Named {{ included: {included:?}, excluded: {excluded:?} }}"
    )
}

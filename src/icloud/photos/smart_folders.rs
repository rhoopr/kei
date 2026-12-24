//! Apple's built-in smart albums (Favorites, Videos, etc.) — these exist
//! for every iCloud account and use server-side query filters rather than
//! explicit membership lists.

use std::sync::Arc;

use serde_json::{Value, json};

#[derive(Debug)]
pub(crate) struct FolderDef {
    pub(crate) list_type: &'static str,
    pub(crate) query_filter: Option<Arc<Value>>,
    /// True for folders that the iOS Photos app gates behind a separate UI
    /// (Hidden, Recently Deleted). The `all` smart-folder sentinel skips
    /// these unless the user explicitly asks for `all-with-sensitive`.
    pub(crate) is_sensitive: bool,
}

pub(crate) fn smart_folder_filter(field: &str, value: &str) -> Value {
    json!([{
        "fieldName": field,
        "comparator": "EQUALS",
        "fieldValue": {"type": "STRING", "value": value}
    }])
}

/// Names of every smart folder kei recognises (10 entries, in
/// declaration order). Used by the wizard's "specific smart folders"
/// hint and by the selection layer's user-vs-smart split.
pub(crate) fn smart_folder_names() -> impl Iterator<Item = &'static str> {
    smart_folders().into_iter().map(|(name, _)| name)
}

/// Names of the smart folders that the iOS Photos app gates behind a
/// separate UI. `smart_folders = ["all"]` skips these unless the user opts in
/// with `all-with-sensitive`.
pub(crate) fn sensitive_smart_folder_names() -> impl Iterator<Item = &'static str> {
    smart_folders()
        .into_iter()
        .filter(|(_, def)| def.is_sensitive)
        .map(|(name, _)| name)
}

pub(crate) fn smart_folders() -> Vec<(&'static str, FolderDef)> {
    vec![
        (
            "Time-lapse",
            FolderDef {
                list_type: "CPLAssetAndMasterInSmartAlbumByAssetDate",
                query_filter: Some(Arc::new(smart_folder_filter("smartAlbum", "TIMELAPSE"))),
                is_sensitive: false,
            },
        ),
        (
            "Videos",
            FolderDef {
                list_type: "CPLAssetAndMasterInSmartAlbumByAssetDate",
                query_filter: Some(Arc::new(smart_folder_filter("smartAlbum", "VIDEO"))),
                is_sensitive: false,
            },
        ),
        (
            "Slo-mo",
            FolderDef {
                list_type: "CPLAssetAndMasterInSmartAlbumByAssetDate",
                query_filter: Some(Arc::new(smart_folder_filter("smartAlbum", "SLOMO"))),
                is_sensitive: false,
            },
        ),
        (
            "Bursts",
            FolderDef {
                list_type: "CPLBurstStackAssetAndMasterByAssetDate",
                query_filter: None,
                is_sensitive: false,
            },
        ),
        (
            "Favorites",
            FolderDef {
                list_type: "CPLAssetAndMasterInSmartAlbumByAssetDate",
                query_filter: Some(Arc::new(smart_folder_filter("smartAlbum", "FAVORITE"))),
                is_sensitive: false,
            },
        ),
        (
            "Panoramas",
            FolderDef {
                list_type: "CPLAssetAndMasterInSmartAlbumByAssetDate",
                query_filter: Some(Arc::new(smart_folder_filter("smartAlbum", "PANORAMA"))),
                is_sensitive: false,
            },
        ),
        (
            "Screenshots",
            FolderDef {
                list_type: "CPLAssetAndMasterInSmartAlbumByAssetDate",
                query_filter: Some(Arc::new(smart_folder_filter("smartAlbum", "SCREENSHOT"))),
                is_sensitive: false,
            },
        ),
        (
            "Live",
            FolderDef {
                list_type: "CPLAssetAndMasterInSmartAlbumByAssetDate",
                query_filter: Some(Arc::new(smart_folder_filter("smartAlbum", "LIVE"))),
                is_sensitive: false,
            },
        ),
        (
            "Recently Deleted",
            FolderDef {
                list_type: "CPLAssetAndMasterDeletedByExpungedDate",
                query_filter: None,
                is_sensitive: true,
            },
        ),
        (
            "Hidden",
            FolderDef {
                list_type: "CPLAssetAndMasterHiddenByAssetDate",
                query_filter: None,
                is_sensitive: true,
            },
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every folder with the CloudKit index and `smartAlbum` value kei asks
    /// for. Folders with an index of their own have no filter.
    #[test]
    fn test_smart_folders_names() {
        const SMART_ALBUM: &str = "CPLAssetAndMasterInSmartAlbumByAssetDate";
        let expected = [
            ("Time-lapse", SMART_ALBUM, Some("TIMELAPSE"), false),
            ("Videos", SMART_ALBUM, Some("VIDEO"), false),
            ("Slo-mo", SMART_ALBUM, Some("SLOMO"), false),
            (
                "Bursts",
                "CPLBurstStackAssetAndMasterByAssetDate",
                None,
                false,
            ),
            ("Favorites", SMART_ALBUM, Some("FAVORITE"), false),
            ("Panoramas", SMART_ALBUM, Some("PANORAMA"), false),
            ("Screenshots", SMART_ALBUM, Some("SCREENSHOT"), false),
            ("Live", SMART_ALBUM, Some("LIVE"), false),
            (
                "Recently Deleted",
                "CPLAssetAndMasterDeletedByExpungedDate",
                None,
                true,
            ),
            ("Hidden", "CPLAssetAndMasterHiddenByAssetDate", None, true),
        ]
        .map(|(name, list_type, value, is_sensitive)| {
            let filter = value.map(|value| smart_folder_filter("smartAlbum", value));
            (name, list_type, filter, is_sensitive)
        });
        let folders: Vec<_> = smart_folders()
            .into_iter()
            .map(|(name, def)| {
                let filter = def.query_filter.map(|filter| (*filter).clone());
                (name, def.list_type, filter, def.is_sensitive)
            })
            .collect();
        assert_eq!(folders, expected);
    }

    #[test]
    fn test_favorites_has_filter() {
        let folders = smart_folders();
        let favorites = folders
            .iter()
            .find(|(name, _)| *name == "Favorites")
            .unwrap();
        assert!(favorites.1.query_filter.is_some());
    }

    #[test]
    fn test_all_smart_folders_have_unique_names() {
        let folders = smart_folders();
        let mut names: Vec<&str> = folders.iter().map(|(n, _)| *n).collect();
        let len_before = names.len();
        names.sort();
        names.dedup();
        assert_eq!(
            names.len(),
            len_before,
            "Duplicate smart folder names found"
        );
    }

    #[test]
    fn test_smart_folder_filter_field_structure() {
        let filter = smart_folder_filter("testField", "TEST_VALUE");
        let arr = filter.as_array().unwrap();
        assert_eq!(arr.len(), 1);
        let entry = &arr[0];
        assert_eq!(entry["fieldName"], "testField");
        assert_eq!(entry["comparator"], "EQUALS");
        assert_eq!(entry["fieldValue"]["type"], "STRING");
        assert_eq!(entry["fieldValue"]["value"], "TEST_VALUE");
    }
}

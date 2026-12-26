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

//! Borrowed rendition selection and historical resource identity recovery.

use crate::icloud::photos::VersionsMap;
use crate::icloud::photos::types::AssetVersion;
use crate::types::{AssetItemType, AssetVersionSize, LivePhotoMode};

use super::config::PathDerivationConfig;

/// Borrowed provider renditions with their original keys intact.
#[derive(Debug, Clone, Copy)]
pub(in crate::download) struct VersionsView<'a> {
    versions: &'a VersionsMap,
}

impl<'a> VersionsView<'a> {
    pub(super) fn borrowed(versions: &'a VersionsMap) -> Self {
        Self { versions }
    }

    pub(in crate::download) fn iter(
        &self,
    ) -> impl Iterator<Item = (AssetVersionSize, &'a AssetVersion)> + 'a + use<'a> {
        self.versions.iter().map(|(key, version)| (*key, version))
    }

    pub(in crate::download) fn get(&self, key: AssetVersionSize) -> Option<&'a AssetVersion> {
        self.iter().find(|(k, _)| *k == key).map(|(_, v)| v)
    }
}

pub(super) fn select_primary<'a>(
    asset: &crate::icloud::photos::PhotoAsset,
    config: &PathDerivationConfig,
    versions: &VersionsView<'a>,
) -> Option<(&'a AssetVersion, AssetVersionSize)> {
    if matches!(
        config.live_photo_mode,
        LivePhotoMode::Skip | LivePhotoMode::VideoOnly
    ) && asset.is_live_photo()
    {
        return None;
    }
    let key = AssetVersionSize::Original;
    versions.get(key).map(|version| (version, key))
}

pub(super) fn select_edited_extra<'a>(
    asset: &crate::icloud::photos::PhotoAsset,
    config: &PathDerivationConfig,
    versions: &VersionsView<'a>,
) -> Option<(&'a AssetVersion, AssetVersionSize)> {
    if asset.is_live_photo()
        && matches!(
            config.live_photo_mode,
            LivePhotoMode::Skip | LivePhotoMode::VideoOnly
        )
    {
        return None;
    }
    let key = AssetVersionSize::Adjusted;
    versions.get(key).map(|version| (version, key))
}

pub(super) fn select_live_edited_extra<'a>(
    asset: &crate::icloud::photos::PhotoAsset,
    config: &PathDerivationConfig,
    versions: &VersionsView<'a>,
) -> Option<(&'a AssetVersion, AssetVersionSize)> {
    if !matches!(
        config.live_photo_mode,
        LivePhotoMode::Both | LivePhotoMode::VideoOnly
    ) || !asset.is_live_photo()
        || asset.item_type() != Some(AssetItemType::Image)
    {
        return None;
    }
    let key = AssetVersionSize::LiveAdjusted;
    versions.get(key).map(|version| (version, key))
}

pub(super) fn select_alternative_extra<'a>(
    asset: &crate::icloud::photos::PhotoAsset,
    config: &PathDerivationConfig,
    versions: &VersionsView<'a>,
) -> Option<(&'a AssetVersion, AssetVersionSize)> {
    if asset.is_live_photo()
        && matches!(
            config.live_photo_mode,
            LivePhotoMode::Skip | LivePhotoMode::VideoOnly
        )
    {
        return None;
    }
    let key = AssetVersionSize::Alternative;
    versions.get(key).map(|version| (version, key))
}

pub(super) fn select_mov_companion<'a>(
    asset: &crate::icloud::photos::PhotoAsset,
    config: &PathDerivationConfig,
    versions: &VersionsView<'a>,
) -> Option<(&'a AssetVersion, AssetVersionSize)> {
    if !matches!(
        config.live_photo_mode,
        LivePhotoMode::Both | LivePhotoMode::VideoOnly
    ) {
        return None;
    }
    if !asset.is_live_photo() || asset.item_type() != Some(AssetItemType::Image) {
        return None;
    }
    let key = AssetVersionSize::LiveOriginal;
    versions.get(key).map(|version| (version, key))
}

//! Folder-template token validation.

/// Which folder-structure config key a template was supplied via. Drives the
/// per-template token rules: each kind allows exactly one category token
/// (`{album}` for albums, `{smart-folder}` for smart folders, none for the
/// unfiled base) and `{library}` is allowed in all three.
///
/// See also [`crate::commands::PassKind`], which classifies the same three
/// categories at *render* time. The two enums look identical but encode
/// different rules: `TemplateKind::Unfiled` forbids category tokens.
#[derive(Debug, Clone, Copy)]
pub(super) enum TemplateKind {
    /// `[download].folder_structure_albums`.
    Albums,
    /// `[download].folder_structure_smart_folders`.
    SmartFolders,
    /// `[download].folder_structure` (unfiled / library-wide).
    Unfiled,
}

impl TemplateKind {
    fn config_key(self) -> &'static str {
        match self {
            Self::Albums => "[download].folder_structure_albums",
            Self::SmartFolders => "[download].folder_structure_smart_folders",
            Self::Unfiled => "[download].folder_structure",
        }
    }

    /// The category token (if any) that this template scope owns. Used for
    /// placement rules and for rejecting category tokens in the unfiled
    /// template.
    fn category_token(self) -> Option<&'static str> {
        use crate::download::paths::{TOKEN_ALBUM, TOKEN_SMART_FOLDER};
        match self {
            Self::Albums => Some(TOKEN_ALBUM),
            Self::SmartFolders => Some(TOKEN_SMART_FOLDER),
            Self::Unfiled => None,
        }
    }
}

/// Check a `[download].folder_structure` template the way a sync does.
pub(crate) fn check_unfiled_template(template: &str) -> anyhow::Result<()> {
    validate_template_tokens(template, TemplateKind::Unfiled)
}

/// Cross-template token & placement validator. Enforces:
///
/// - `{album}` is only valid in `[download].folder_structure_albums`; same
///   for `{smart-folder}` and `[download].folder_structure_smart_folders`.
///   The opposite token in either category template, or *any* category token
///   in the unfiled template, bails with a pointer to the right key.
/// - Single occurrence of every token ({album}, {smart-folder}, {library}).
/// - `{library}`, when present, must be the leading path segment.
/// - When `{library}` and the category token coexist, the category token
///   must immediately follow `{library}` (i.e. the second segment).
///
/// Bails at startup so misconfiguration surfaces before the first download.
pub(super) fn validate_template_tokens(
    folder_structure: &str,
    kind: TemplateKind,
) -> anyhow::Result<()> {
    use crate::download::paths::{TOKEN_ALBUM, TOKEN_LIBRARY, TOKEN_SMART_FOLDER};

    let stripped = crate::download::paths::strip_python_wrapper(folder_structure);
    let key = kind.config_key();
    let category = kind.category_token();

    if let Err(unsupported) = crate::dates::template::check(stripped) {
        let code = &unsupported.code;
        match unsupported.replacement {
            Some(replacement) => anyhow::bail!(
                "{key} uses the date code `{code}`, which kei no longer supports. \
                 Write `{replacement}` instead; it gives the same folder names. \
                 Template: \"{folder_structure}\""
            ),
            None => anyhow::bail!(
                "{key} uses `{code}`, which is not a date code kei supports. \
                 See \"Date codes\" in the configuration docs for the codes you can use. \
                 Write `%%` for a literal percent sign. Template: \"{folder_structure}\""
            ),
        }
    }

    // Reject category tokens that don't belong here.
    for (token, owner) in [
        (TOKEN_ALBUM, TemplateKind::Albums.config_key()),
        (TOKEN_SMART_FOLDER, TemplateKind::SmartFolders.config_key()),
    ] {
        if Some(token) == category {
            continue;
        }
        if stripped.contains(token) {
            anyhow::bail!(
                "`{token}` cannot be used in {key}. Move it to {owner}. Template: \"{folder_structure}\""
            );
        }
    }

    // Single-occurrence checks for every token allowed in this kind.
    // `{library}` is always allowed; the category token is only allowed in
    // its owner kind.
    for token in [Some(TOKEN_LIBRARY), category].into_iter().flatten() {
        let count = stripped.matches(token).count();
        if count > 1 {
            anyhow::bail!(
                "`{token}` can appear only once in {key}. Found {count} in \"{folder_structure}\"."
            );
        }
    }

    let segments: Vec<&str> = stripped.split('/').filter(|s| !s.is_empty()).collect();
    let has_library = stripped.contains(TOKEN_LIBRARY);

    if has_library && segments.first() != Some(&TOKEN_LIBRARY) {
        anyhow::bail!(
            "`{TOKEN_LIBRARY}` must be the first path segment in {key}. Template: \"{folder_structure}\""
        );
    }
    if let Some(cat) = category.filter(|c| stripped.contains(*c)) {
        let expected_index = if has_library { 1 } else { 0 };
        if segments.get(expected_index) != Some(&cat) {
            let position = if has_library {
                "must immediately follow '{library}'"
            } else {
                "must be the first path segment"
            };
            anyhow::bail!("`{cat}` {position} in {key}. Template: \"{folder_structure}\"");
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{TemplateKind, validate_template_tokens};

    #[test]
    fn date_codes_that_change_folder_names_are_rejected_with_a_replacement() {
        let err = validate_template_tokens("{:%x}", TemplateKind::Unfiled).unwrap_err();
        let text = err.to_string();
        assert!(
            text.contains("[download].folder_structure uses the date code `%x`"),
            "{text}"
        );
        assert!(text.contains("Write `%m/%d/%y` instead"), "{text}");

        let err = validate_template_tokens("{album}/%s", TemplateKind::Albums).unwrap_err();
        let text = err.to_string();
        assert!(
            text.contains("[download].folder_structure_albums uses `%s`, which is not a date code kei supports"),
            "{text}"
        );

        let err = validate_template_tokens("{smart-folder}/%Y/%", TemplateKind::SmartFolders)
            .unwrap_err();
        assert!(err.to_string().contains("uses `%`,"), "{err}");

        validate_template_tokens("%Y/%-m/%B %e", TemplateKind::Unfiled).unwrap();
        validate_template_tokens("none", TemplateKind::Unfiled).unwrap();
    }

    #[test]
    fn validate_template_tokens_accepts_default_per_category_templates() {
        validate_template_tokens("%Y/%m/%d", TemplateKind::Unfiled).unwrap();
        validate_template_tokens("{album}", TemplateKind::Albums).unwrap();
        validate_template_tokens("{smart-folder}", TemplateKind::SmartFolders).unwrap();
    }
    #[test]
    fn validate_template_tokens_accepts_library_prefix_in_every_kind() {
        validate_template_tokens("{library}/%Y/%m/%d", TemplateKind::Unfiled).unwrap();
        validate_template_tokens("{library}/{album}/%Y", TemplateKind::Albums).unwrap();
        validate_template_tokens("{library}/{smart-folder}", TemplateKind::SmartFolders).unwrap();
        // `{library}` standalone is fine (single-segment template).
        validate_template_tokens("{library}", TemplateKind::Unfiled).unwrap();
    }
    #[test]
    fn validate_template_tokens_rejects_misplaced_library_token() {
        let err = validate_template_tokens("%Y/{library}/%m", TemplateKind::Unfiled).unwrap_err();
        assert!(
            err.to_string()
                .contains("`{library}` must be the first path segment"),
            "{err}"
        );
        let err =
            validate_template_tokens("{album}/{library}/%Y", TemplateKind::Albums).unwrap_err();
        assert!(
            err.to_string().contains("`{library}` must be the first"),
            "{err}"
        );
    }
    #[test]
    fn validate_template_tokens_rejects_album_token_outside_album_template() {
        let err = validate_template_tokens("{album}/%Y", TemplateKind::Unfiled).unwrap_err();
        assert_eq!(
            err.to_string(),
            "`{album}` cannot be used in [download].folder_structure. Move it to \
             [download].folder_structure_albums. Template: \"{album}/%Y\""
        );

        let err = validate_template_tokens("{album}", TemplateKind::SmartFolders).unwrap_err();
        assert_eq!(
            err.to_string(),
            "`{album}` cannot be used in [download].folder_structure_smart_folders. Move it to \
             [download].folder_structure_albums. Template: \"{album}\""
        );
    }
    #[test]
    fn validate_template_tokens_rejects_smart_folder_token_outside_smart_folders_template() {
        let err = validate_template_tokens("{smart-folder}", TemplateKind::Unfiled).unwrap_err();
        assert_eq!(
            err.to_string(),
            "`{smart-folder}` cannot be used in [download].folder_structure. Move it to \
             [download].folder_structure_smart_folders. Template: \"{smart-folder}\""
        );
        let err = validate_template_tokens("{smart-folder}", TemplateKind::Albums).unwrap_err();
        assert_eq!(
            err.to_string(),
            "`{smart-folder}` cannot be used in [download].folder_structure_albums. Move it to \
             [download].folder_structure_smart_folders. Template: \"{smart-folder}\""
        );
    }
    #[test]
    fn validate_template_tokens_names_config_keys_not_flags() {
        let cases = [
            ("%Y/{library}", TemplateKind::Unfiled),
            ("{album}/{album}", TemplateKind::Albums),
            ("%Y/{smart-folder}", TemplateKind::SmartFolders),
            ("{album}", TemplateKind::Unfiled),
        ];
        for (template, kind) in cases {
            let msg = validate_template_tokens(template, kind)
                .unwrap_err()
                .to_string();
            assert!(msg.contains(kind.config_key()), "{template}: {msg}");
            assert!(!msg.contains("--"), "{template}: {msg}");
        }
    }
    #[test]
    fn validate_template_tokens_rejects_duplicate_tokens() {
        let err = validate_template_tokens("{library}/{library}/{album}", TemplateKind::Albums)
            .unwrap_err();
        assert!(err.to_string().contains("can appear only once"), "{err}");

        let err = validate_template_tokens("{album}/{album}", TemplateKind::Albums).unwrap_err();
        assert!(err.to_string().contains("can appear only once"), "{err}");
    }
    #[test]
    fn validate_template_tokens_rejects_category_after_extra_segments() {
        // `{library}/%Y/{album}` puts `{album}` in segment 3, but the rule
        // is "immediately following `{library}`" — segment 2.
        let err =
            validate_template_tokens("{library}/%Y/{album}", TemplateKind::Albums).unwrap_err();
        assert!(
            err.to_string()
                .contains("must immediately follow '{library}'"),
            "{err}"
        );
    }
    #[test]
    fn validate_template_tokens_accepts_strftime_after_category_token() {
        // Date hierarchy *inside* the album folder is fine.
        validate_template_tokens("{album}/%Y/%m/%d", TemplateKind::Albums).unwrap();
        validate_template_tokens("{library}/{smart-folder}/%Y", TemplateKind::SmartFolders)
            .unwrap();
    }
    #[test]
    fn validate_template_tokens_handles_python_wrapper() {
        validate_template_tokens("{:%Y/%m/%d}", TemplateKind::Unfiled).unwrap();
        validate_template_tokens("{:{album}/%Y}", TemplateKind::Albums).unwrap();
    }
}

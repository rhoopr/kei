//! Date codes allowed in folder templates.
//!
//! Folder names on disk were rendered by chrono until kei moved to jiff. The
//! codes listed here render the same text in both, checked across years
//! 1000-9999 and every offset kei uses. Other codes either render differently
//! in jiff (`%x`, `%c`, `%v`, `%r`, `%+`, `%s`, `%z`, `%:z`, `%Z`, `%:::z`,
//! `%f`, `%.f`) or were never valid, which made kei stop mid-sync. Config
//! loading rejects them, so a template can no longer move photos into new
//! folders or stop a sync.

/// Codes that render one number. These accept a `-`, `_` or `0` padding flag.
const NUMBER_CODES: &[&str] = &[
    "Y", "C", "y", "G", "g", "q", "m", "d", "e", "w", "u", "U", "W", "V", "j", "H", "k", "I", "l",
    "M", "S",
];

/// Other codes, which take no flag.
const OTHER_CODES: &[&str] = &[
    "b", "B", "h", "a", "A", "D", "F", "P", "p", "R", "T", "X", "t", "n", "%", "::z", ".3f", ".6f",
    ".9f", "3f", "6f", "9f",
];

/// Codes kei no longer accepts, with what to write instead where the same
/// folder name can still be written.
const REPLACEMENTS: &[(&str, &str)] = &[
    ("x", "%m/%d/%y"),
    ("c", "%a %b %e %H:%M:%S %Y"),
    ("v", "%e-%b-%Y"),
    ("r", "%I:%M:%S %p"),
];

/// A date code a folder template cannot use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UnsupportedCode {
    /// The code as written, such as `%x`, or `%` alone at the end.
    pub(crate) code: String,
    /// Codes that give the same folder name, when there are any.
    pub(crate) replacement: Option<&'static str>,
}

/// Codes longer than one character that kei rejects, named whole in the
/// error so the user can find them.
const REJECTED_LONG: &[&str] = &[":::z", ":z", ".f"];

/// Check every date code in `template`. Text outside codes, including
/// `{album}` and the other tokens, is left alone.
pub(crate) fn check(template: &str) -> Result<(), UnsupportedCode> {
    let mut rest = template;
    while let Some(index) = rest.find('%') {
        let after = rest.get(index + 1..).unwrap_or_default();
        let (flag, spec_text) = match after.strip_prefix(['-', '_', '0']) {
            Some(spec) => (after.get(..1).unwrap_or_default(), spec),
            None => ("", after),
        };
        let spec = OTHER_CODES
            .iter()
            .chain(NUMBER_CODES)
            .filter(|code| spec_text.starts_with(**code))
            .max_by_key(|code| code.len())
            .copied();
        match spec {
            Some(spec) if flag.is_empty() || NUMBER_CODES.contains(&spec) => {
                let consumed = 1 + flag.len() + spec.len();
                rest = rest.get(index + consumed..).unwrap_or_default();
            }
            _ => return Err(unsupported(flag, spec_text, spec)),
        }
    }
    Ok(())
}

fn unsupported(flag: &str, spec_text: &str, spec: Option<&str>) -> UnsupportedCode {
    let spec = spec
        .or_else(|| {
            REJECTED_LONG
                .iter()
                .find(|code| spec_text.starts_with(**code))
                .copied()
        })
        .or_else(|| {
            spec_text
                .char_indices()
                .next()
                .and_then(|(_, c)| spec_text.get(..c.len_utf8()))
        })
        .unwrap_or_default();
    let replacement = if flag.is_empty() {
        REPLACEMENTS
            .iter()
            .find(|(code, _)| *code == spec)
            .map(|(_, replacement)| *replacement)
    } else {
        None
    };
    UnsupportedCode {
        code: format!("%{flag}{spec}"),
        replacement,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_codes_that_keep_folder_names() {
        for template in [
            "%Y/%m/%d",
            "{:%Y/%m/%d}",
            "{library}/{album}/%Y-%m",
            "%B %Y",
            "%-m/%_d/%0e",
            "%Y/Q%q",
            "100%%/%Y",
            "%Y%m%d-%H%M%S%.3f",
            "%a %A %b %h %j %U %W %V %G %g",
            "%::z",
            "%D/%F/%R/%T/%X",
            "",
            "none",
        ] {
            assert_eq!(check(template), Ok(()), "template {template:?}");
        }
    }

    #[test]
    fn rejects_codes_that_render_differently_or_never_rendered() {
        for (template, code, replacement) in [
            ("%x", "%x", Some("%m/%d/%y")),
            ("%Y/%c", "%c", Some("%a %b %e %H:%M:%S %Y")),
            ("%v", "%v", Some("%e-%b-%Y")),
            ("%r", "%r", Some("%I:%M:%S %p")),
            ("%+", "%+", None),
            ("%s", "%s", None),
            ("%z", "%z", None),
            ("%:z", "%:z", None),
            ("%:::z", "%:::z", None),
            ("%Z", "%Z", None),
            ("%f", "%f", None),
            ("%.f", "%.f", None),
            ("%Q/%Y", "%Q", None),
            ("%Y/%", "%", None),
            ("%-B", "%-B", None),
            ("%#z", "%#", None),
            ("%-", "%-", None),
        ] {
            assert_eq!(
                check(template),
                Err(UnsupportedCode {
                    code: code.to_owned(),
                    replacement
                }),
                "template {template:?}"
            );
        }
    }
}

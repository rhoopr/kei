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

/// Codes longer than one character that kei rejects, named whole in the
/// error so the user can find them.
const REJECTED_LONG: &[&str] = &[":::z", ":z", ".f"];

/// Check every date code in `template`. Text outside codes, including
/// `{album}` and the other tokens, is left alone. The error is the first code
/// a folder template cannot use as written, such as `%x`, or `%` alone at the
/// end.
pub(crate) fn check(template: &str) -> Result<(), String> {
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

fn unsupported(flag: &str, spec_text: &str, spec: Option<&str>) -> String {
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
    format!("%{flag}{spec}")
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
        for (template, code) in [
            ("%x", "%x"),
            ("%Y/%c", "%c"),
            ("%v", "%v"),
            ("%r", "%r"),
            ("%+", "%+"),
            ("%s", "%s"),
            ("%z", "%z"),
            ("%:z", "%:z"),
            ("%:::z", "%:::z"),
            ("%Z", "%Z"),
            ("%f", "%f"),
            ("%.f", "%.f"),
            ("%Q/%Y", "%Q"),
            ("%Y/%", "%"),
            ("%-B", "%-B"),
            ("%#z", "%#"),
            ("%-", "%-"),
        ] {
            assert_eq!(
                check(template),
                Err(code.to_owned()),
                "template {template:?}"
            );
        }
    }
}

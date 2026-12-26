//! Display for kei's typed error wrappers, matching `anyhow::Error`.
//!
//! The wrappers that retry and sign-in decisions match on convert into the
//! `anyhow::Error` the code returned before they existed. Formatting them the
//! same way keeps log lines and messages unchanged.

use std::fmt;

/// Write `contexts` (outermost first) and `error` the way `anyhow::Error`
/// shows the same chain: `{}` shows the outermost message only, `{:#}` the
/// whole chain joined with `": "`.
pub(crate) fn fmt_chain(
    f: &mut fmt::Formatter<'_>,
    contexts: &[&str],
    error: &(dyn std::error::Error + 'static),
) -> fmt::Result {
    if !f.alternate() {
        return match contexts.first() {
            Some(context) => f.write_str(context),
            None => write!(f, "{error}"),
        };
    }
    for context in contexts {
        write!(f, "{context}: ")?;
    }
    write!(f, "{error}")?;
    let mut source = error.source();
    while let Some(cause) = source {
        write!(f, ": {cause}")?;
        source = cause.source();
    }
    Ok(())
}

/// Write `error` with the formatter's own flags, as the wrapper would.
pub(crate) fn fmt_anyhow(f: &mut fmt::Formatter<'_>, error: &anyhow::Error) -> fmt::Result {
    if f.alternate() {
        write!(f, "{error:#}")
    } else {
        write!(f, "{error}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Shown<'a>(&'a [&'a str], &'a (dyn std::error::Error + 'static));

    impl fmt::Display for Shown<'_> {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            fmt_chain(f, self.0, self.1)
        }
    }

    #[derive(Debug, thiserror::Error)]
    #[error("outer")]
    struct Outer(#[source] std::io::Error);

    /// Both forms match what `anyhow::Error` prints for the same chain.
    #[test]
    fn chain_matches_anyhow() {
        let contexts = ["first", "second"];
        let error = Outer(std::io::Error::other("root"));
        let shown = Shown(&contexts, &error);
        let anyhow = anyhow::Error::new(Outer(std::io::Error::other("root")))
            .context("second")
            .context("first");
        assert_eq!(format!("{shown}"), format!("{anyhow}"));
        assert_eq!(format!("{shown:#}"), format!("{anyhow:#}"));

        let bare = Shown(&[], &error);
        let anyhow = anyhow::Error::new(Outer(std::io::Error::other("root")));
        assert_eq!(format!("{bare}"), format!("{anyhow}"));
        assert_eq!(format!("{bare:#}"), format!("{anyhow:#}"));
    }
}

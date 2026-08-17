//! The skip-or-fail policy for differentials whose reference is the system libxml2.

use std::env;

/// Report that libxml2 is missing: a skip by default, a failure when `EXEMEL_REQUIRE_LIBXML2` is set.
///
/// A differential that skips passes the same way before and after a regression, so a run that is
/// supposed to have libxml2 sets the variable and turns its absence into an error.
pub(crate) fn libxml2_unavailable(comparison: &str) {
    assert!(
        !required(),
        "{comparison}: libxml2 is unavailable, but EXEMEL_REQUIRE_LIBXML2 is set. Install the \
         libxml2 shared library (for example the `libxml2` package) or unset the variable."
    );
    eprintln!("skipping {comparison}: system libxml2 shared library not found");
}

fn required() -> bool {
    env::var_os("EXEMEL_REQUIRE_LIBXML2").is_some_and(|value| value != "0")
}

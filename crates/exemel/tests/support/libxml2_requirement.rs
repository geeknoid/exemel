//! The skip-or-fail policy for differentials whose reference is the system libxml2.

use std::env;

/// Skip the comparison if `EXEMEL_REQUIRE_LIBXML2` is unset or `0`. Otherwise, fail the test.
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

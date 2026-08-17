//! Reader type `RawAttr`.

use crate::Atom;

pub(super) enum RawAttr<'a> {
    Input {
        prefix: Option<&'a str>,
        full: &'a str,
        value: &'a str,
        needs_decode: bool,
        namespace_declaration: bool,
        /// Length and boundary bytes of `full`, which prefilter the duplicate-name scan.
        fingerprint: u32,
    },
    Default {
        declaration: usize,
        prefix: Option<Atom>,
        local: Atom,
    },
}

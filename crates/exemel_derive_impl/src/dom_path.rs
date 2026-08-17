//! The `exemel` crate paths used by generated code.
//!
//! Generated code names the crate `::exemel`. Inside `exemel`, `extern crate self as exemel`
//! makes that path work. A caller that renames the dependency sets `#[xml(crate = "path")]`.

use syn::{Path, parse_quote};

pub(super) fn resolve_paths(crate_path: Option<&Path>) -> (Path, Path, Path) {
    let root = crate_path
        .cloned()
        .unwrap_or_else(|| parse_quote!(::exemel));
    let mut dom = root.clone();
    dom.segments.push(parse_quote!(dom));
    let mut serialization = root.clone();
    serialization.segments.push(parse_quote!(serialization));
    (serialization, dom, root)
}

//! XSLT type `Template`.

use crate::dom::NodeHandle;
use crate::xslt::pattern_alt::CompiledPattern;
use alloc::boxed::Box;
use compact_str::CompactString;

#[derive(Debug)]
pub(super) struct Template {
    pub(super) body: NodeHandle,
    pub(super) pattern: Box<str>,
    /// The compiled form of `pattern`, a single alternative, built once with the stylesheet.
    /// Each `transform` call then avoids parsing the match pattern from source text again.
    pub(super) matcher: CompiledPattern,
    /// Whether this template's pattern starts with `key(...)` and requires evaluation through the key machinery.
    /// The compiler computes this once to avoid scanning the pattern text during each transform.
    pub(super) uses_key: bool,
    pub(super) priority: f64,
    pub(super) mode: Option<CompactString>,
    pub(super) import_precedence: i32,
    /// The lowest import precedence in the template's own stylesheet subtree, so `xsl:apply-imports`
    /// can restrict itself to `[import_low, import_precedence)` (the templates imported into that
    /// stylesheet).
    pub(super) import_low: i32,
}

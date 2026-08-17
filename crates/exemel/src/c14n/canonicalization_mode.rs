//! Select the canonicalization algorithm.

/// A standard canonicalization algorithm.
///
/// The default is [`InclusiveXml10`](Self::InclusiveXml10).
/// Comments are a separate setting, [`CanonicalizationEngineBuilder::comments`](super::CanonicalizationEngineBuilder::comments).
/// See [Choose a mode](crate::c14n#choose-a-mode) for how the modes differ.
///
/// # Examples
///
/// Exclusive mode declares only the namespaces that the output uses:
///
/// ```
/// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// # {
/// # #[cfg(feature = "readwrite-dom")]
/// use exemel::dom::Document;
/// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
/// # use exemel::dom::ReadOnlyDocument as Document;
/// use exemel::c14n::{CanonicalizationMode, CanonicalizationEngine};
///
/// let doc = Document::parse(exemel::stream::adapters::StringEventReader::from_str(r#"<r xmlns:unused="urn:u" xmlns:used="urn:v"><used:e/></r>"#))?;
/// let root = doc.document_element().map(|element| element.as_node()).ok_or("document has no root element")?;
/// let child = root.child_elements().next().ok_or("root has no child element")?;
/// let memory = bytesbuf::mem::GlobalPool::new();
/// let engine = CanonicalizationEngine::builder()
///     .mode(CanonicalizationMode::Exclusive).build();
/// let mut out = Vec::new();
/// for chunk in engine.canonicalize_subtree(child.as_node(), &memory) {
///     chunk?.consume_all_slices(|slice| out.extend_from_slice(slice));
/// }
///
/// assert_eq!(out, br#"<used:e xmlns:used="urn:v"></used:e>"#);
/// # }
/// # Ok(())
/// # }
/// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
/// # fn main() {}
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum CanonicalizationMode {
    /// Canonical XML 1.0 (inclusive). It inherits `xml:id` at the apex of a subtree or subset.
    #[default]
    InclusiveXml10,
    /// Canonical XML 1.1 (inclusive). It fixes up `xml:base` at the apex of a subtree or subset.
    ///
    /// An apex is a topmost included element. This mode does not inherit `xml:id`.
    InclusiveXml11,
    /// Exclusive XML Canonicalization 1.0. It does not inherit `xml:*` attributes.
    Exclusive,
}

impl CanonicalizationMode {
    pub(super) const fn is_exclusive(self) -> bool {
        matches!(self, Self::Exclusive)
    }
}

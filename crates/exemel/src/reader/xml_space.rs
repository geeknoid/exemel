//! Reader type `XmlSpace`.

/// The `xml:space` policy that applies to the current element.
///
/// The `xml:space` attribute tells applications whether the whitespace in an element is
/// significant. An element inherits the policy of its parent. A reader tracks the policy and
/// returns it from its `xml_space` method. Read the policy after an element event to decide
/// whether to keep the spacing of the element text.
///
/// ```
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use exemel::model::XmlSpace;
/// use exemel::stream::adapters::StringEventReader;
///
/// let mut reader = StringEventReader::from_str(r#"<note xml:space="preserve">  keep  </note>"#);
/// let _ = reader.next_event().ok_or("missing start document")??;
/// let _ = reader.next_event().ok_or("missing start tag")??;
/// assert_eq!(reader.xml_space(), XmlSpace::Preserve);
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum XmlSpace {
    /// The application can apply its normal whitespace handling. This is the default.
    #[default]
    Default,
    /// The document asks applications to keep all whitespace.
    Preserve,
}

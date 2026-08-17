//! Copy-on-write text values and XML text utilities.

mod entity;
mod normalization;
mod xml_text;

pub(crate) use entity::decode_predefined_entity;
pub(crate) use normalization::collapse_ascii_spaces;
#[cfg(any(
    feature = "xpath",
    feature = "xslt",
    feature = "xsd",
    feature = "internal-bench"
))]
pub(crate) use normalization::collapse_xml_whitespace;
#[doc(inline)]
pub use xml_text::XmlText;

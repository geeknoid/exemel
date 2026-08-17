//! Typed XML scalar lexical conversions shared by DOM and streaming mappings.

#[path = "xml_value/from_xml_value.rs"]
mod from_xml_value;
#[path = "xml_value/parse_value_error.rs"]
mod parse_value_error;
#[path = "xml_value/to_xml_value.rs"]
mod to_xml_value;

#[doc(inline)]
pub use from_xml_value::FromXmlValue;
#[doc(inline)]
pub use parse_value_error::ParseValueError;
#[doc(inline)]
pub use to_xml_value::ToXmlValue;

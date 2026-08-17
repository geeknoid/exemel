//! Derive macros that map Rust structs and enums to XML and back.
//!
//! This crate holds the derive macros of the [`exemel`](https://docs.rs/exemel) XML library.
//! Turn on the `derive` feature of `exemel`, and import each derive with its trait from `exemel::serialization`.
//! Each derive has the same name as the trait that it implements.
//! All six derives use the same `#[xml(...)]` keys:
//!
//! - Event derives: [`FromXmlEvents`] and [`ToXmlEvents`] read and write XML events, without a document tree. They need only the `derive` feature.
//! - Element derives: [`FromXmlElement`] reads from a document element, and needs the `dom` feature. [`ToXmlElement`] writes to a document, and needs `readwrite-dom`.
//! - Borrowed derives: [`FromXmlEventsBorrowed`] and [`FromXmlElementBorrowed`] read values that borrow text from the input. `FromXmlElementBorrowed` needs `dom`.
//!
//! # Supported types
//!
//! The owned derives support structs with named fields, unit structs, tuple structs, newtypes, and enums.
//! A newtype is a struct with one unnamed field.
//! The borrowed derives support structs with named fields and newtypes.
//! They do not support flattened fields, so write a borrowed flattened mapping by hand.
//!
//! # Reading and writing
//!
//! The element input derives read from either document store, or from a navigator that you supply.
//! The `from_xml(xml)` string helper of `FromXmlElement` also needs a document store, so it needs `readwrite-dom` or `readonly-dom`.
//! Call `to_xml_element_string(XmlName)` to write a value to a string, and `from_xml(xml)` to read it again.
//! To map events without a document tree, turn on only `derive`, and import `exemel::serialization::{FromXmlEvents, ToXmlEvents}`.
//!
//! # Field mapping
//!
//! By default, each field maps to a child element with the same name.
//! `#[xml(attribute)]` maps a field to an attribute, and `#[xml(text)]` maps it to the direct text of the element.
//! `#[xml(rename = "...")]` gives a field another XML name.
//! The `namespace` and `prefix` keys put a name in a namespace on output.
//! Input matches the namespace URI, not the prefix.
//! `#[xml(deny_unknown)]` rejects content that no field maps.
//! The [`FromXmlElement`] page describes every key.
//!
//! ```
//! use exemel::serialization::{FromXmlEvents, ToXmlEvents};
//!
//! #[derive(Debug, PartialEq, exemel_derive::FromXmlEvents, exemel_derive::ToXmlEvents)]
//! # #[xml(crate = "exemel")]
//! struct Item {
//!     #[xml(attribute)]
//!     id: u32,
//! }
//!
//! let item = Item { id: 7 };
//! let xml = item.to_xml_string(exemel::model::XmlName::new("item"))?;
//! assert_eq!(Item::from_xml_str(&xml)?, item);
//! # Ok::<(), exemel::serialization::Error>(())
//! ```
#![forbid(unsafe_code)]

use proc_macro::TokenStream;

/// Implements `ToXmlElement`, which writes a struct or an enum to a document element or to a string.
///
/// The derive needs the `derive` and `readwrite-dom` features of `exemel`.
///
/// ```
/// use exemel::serialization::ToXmlElement;
///
/// #[derive(exemel_derive::ToXmlElement)]
/// struct Item { #[xml(attribute)] id: u32 }
///
/// let xml = Item { id: 7 }.to_xml_element_string(exemel::model::XmlName::new("item"))?;
/// assert!(xml.contains(r#"id="7""#));
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
///
/// # Compile errors
///
/// The derive rejects a union.
/// It also rejects a field type or a field mapping that it does not support.
/// An unknown, incomplete, or contradictory `#[xml(...)]` key also causes a compile error.
///
#[doc = include_str!("xml_attributes.md")]
#[proc_macro_derive(ToXmlElement, attributes(xml))]
pub fn derive_to_xml_element(input: TokenStream) -> TokenStream {
    exemel_derive_impl::expand_derive_to_xml_element(input.into()).into()
}

/// Implements `FromXmlElement`, which reads a struct or an enum from a document element or from a string.
///
/// The derive needs the `derive` and `dom` features of `exemel`.
///
/// ```
/// use exemel::serialization::FromXmlElement;
///
/// #[derive(exemel_derive::FromXmlElement)]
/// struct Item { #[xml(attribute)] id: u32 }
///
/// assert_eq!(Item::from_xml(r#"<item id="7"/>"#)?.id, 7);
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
///
/// # Compile errors
///
/// The derive rejects a union.
/// It also rejects a field type or a field mapping that it does not support.
/// An unknown, incomplete, or contradictory `#[xml(...)]` key also causes a compile error.
///
#[doc = include_str!("xml_attributes.md")]
#[proc_macro_derive(FromXmlElement, attributes(xml))]
pub fn derive_from_xml_element(input: TokenStream) -> TokenStream {
    exemel_derive_impl::expand_derive_from_xml_element(input.into()).into()
}

/// Implements `FromXmlEvents`, which reads a struct or an enum from XML events without a document tree.
///
/// The trait has helpers that read a complete document, such as `from_xml_str`.
/// To read one event at a time, call `exemel::serialization::FromXmlEvents::decoder`.
/// Pass each borrowed `XmlEvent` to `push`, and after the last event, call `finish` to get the value.
/// The derive needs only the `derive` feature. It needs neither `dom` nor `std`.
/// The [`FromXmlElement`] page describes the `#[xml(...)]` keys.
///
/// ```
/// use exemel::serialization::FromXmlEvents;
///
/// #[derive(exemel_derive::FromXmlEvents)]
/// # #[xml(crate = "exemel")]
/// struct Item { #[xml(attribute)] id: u32 }
///
/// assert_eq!(Item::from_xml_str(r#"<item id="7"/>"#)?.id, 7);
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
///
/// # Compile errors
///
/// The derive rejects a field shape that it does not support.
/// It also rejects `#[xml(...)]` keys that contradict each other.
/// The rules are the same as the rules of the element derives.
#[proc_macro_derive(FromXmlEvents, attributes(xml))]
pub fn derive_from_xml_events(input: TokenStream) -> TokenStream {
    exemel_derive_impl::expand_derive_from_xml_events(input.into()).into()
}

/// Implements `ToXmlEvents`, which writes a struct or an enum as XML events when you ask for them.
///
/// The trait has helpers that write a complete document, such as `to_xml_string`.
/// To get one event at a time, call `exemel::serialization::ToXmlEvents::encoder`.
/// `EventEncoder::next_event` lends one event at a time.
/// Pass each event to its destination before you ask for the next event.
/// The derive needs only the `derive` feature. It needs neither `dom` nor `std`.
/// The [`ToXmlElement`] page describes the `#[xml(...)]` keys.
///
/// ```
/// use exemel::serialization::ToXmlEvents;
///
/// #[derive(exemel_derive::ToXmlEvents)]
/// # #[xml(crate = "exemel")]
/// struct Item { #[xml(attribute)] id: u32 }
///
/// let xml = Item { id: 7 }.to_xml_string(exemel::model::XmlName::new("item"))?;
/// assert!(xml.contains(r#"id="7""#));
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
///
/// # Compile errors
///
/// The derive rejects a field shape that it does not support.
/// It also rejects `#[xml(...)]` keys that contradict each other.
/// The rules are the same as the rules of the element derives.
#[proc_macro_derive(ToXmlEvents, attributes(xml))]
pub fn derive_to_xml_events(input: TokenStream) -> TokenStream {
    exemel_derive_impl::expand_derive_to_xml_events(input.into()).into()
}

/// Implements `FromXmlElementBorrowed`, which reads a value that can borrow text from a document.
///
/// The derive supports structs with named fields and newtypes.
/// It does not support flattened fields, so write a borrowed flattened mapping by hand.
/// Mark each borrowed field with `#[xml(borrow)]`.
/// The derive needs the `derive` and `dom` features of `exemel`.
///
/// Keep the document alive while you use the value.
/// A `Cow<str>` field borrows text that the document stores as one piece.
/// It owns the text when the text needs a change, or when it joins several pieces.
/// A required `&str` field returns an error when the document cannot give one piece of stored text.
///
/// ```
/// use exemel::serialization::FromXmlElementBorrowed;
/// use exemel::stream::adapters::StringEventReader;
///
/// #[derive(exemel_derive::FromXmlElementBorrowed)]
/// struct Item<'a> { #[xml(text, borrow)] text: &'a str }
///
/// let doc = exemel::dom::ReadOnlyDocument::parse(StringEventReader::from_str("<item>tea</item>"))?;
/// let item = Item::from_xml_element_borrowed(doc.document_element().ok_or("missing root")?)?;
/// assert_eq!(item.text, "tea");
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[proc_macro_derive(FromXmlElementBorrowed, attributes(xml))]
pub fn derive_from_xml_element_borrowed(input: TokenStream) -> TokenStream {
    exemel_derive_impl::expand_derive_from_xml_element_borrowed(input.into()).into()
}

/// Implements `FromXmlEventsBorrowed`, which reads a value that can borrow text from the input of XML events.
///
/// The value keeps only the text of the fields that you mark with `#[xml(borrow)]`.
/// The derive supports structs with named fields and newtypes.
/// It does not support flattened fields, so write a borrowed flattened mapping by hand.
/// The derive needs only the `derive` feature.
///
/// Keep the source text alive while you use the value.
/// A `Cow<str>` field owns its text when an expanded entity, or text in several pieces, prevents a borrow.
/// A required `&str` field returns an error in those cases.
/// After a decoder error, `finish` returns that error by value.
///
/// ```
/// use exemel::serialization::FromXmlEventsBorrowed;
///
/// #[derive(exemel_derive::FromXmlEventsBorrowed)]
/// # #[xml(crate = "exemel")]
/// struct Item<'a> { #[xml(text, borrow)] text: &'a str }
///
/// let item = Item::from_xml_str_borrowed("<item>tea</item>")?;
/// assert_eq!(item.text, "tea");
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
#[proc_macro_derive(FromXmlEventsBorrowed, attributes(xml))]
pub fn derive_from_xml_events_borrowed(input: TokenStream) -> TokenStream {
    exemel_derive_impl::expand_derive_from_xml_events_borrowed(input.into()).into()
}

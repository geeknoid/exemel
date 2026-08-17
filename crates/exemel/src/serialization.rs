//! Maps Rust values to XML and back, through traits, derive macros, and helper types.
//!
//! In this module, *mapping* means converting between a Rust value and XML.
//! A *scalar* is one text value, such as a number or a string, in an attribute or in the text of an element.
//! You implement or derive a mapping trait for your type, and then call its methods to read or write XML.
//! To process XML events without typed values, use [`crate::stream`].
//!
//! ```
//! use exemel::serialization::{FromXmlEvents, FromXmlEventsBorrowed};
//!
//! let value = u32::from_xml_str("<count>42</count>")?;
//! assert_eq!(value, 42);
//! let text = <&str>::from_utf8_borrowed(b"<name>Ada</name>")?;
//! assert_eq!(text, "Ada");
//! # Ok::<(), exemel::serialization::Error>(())
//! ```
//!
//! # Choosing a trait family
//!
//! The mapping traits come in two families, and each family has a form for borrowed values:
//!
//! - Event traits: [`FromXmlEvents`] and [`ToXmlEvents`] read and write a stream of XML events. They build no document tree.
//! - Element traits: [`FromXmlElement`] and [`ToXmlElement`] read from and write to the elements of a [document].
//! - Borrowed traits: [`FromXmlEventsBorrowed`] and [`FromXmlElementBorrowed`] give values that borrow text from the input, such as `&str`.
//!
//! Choose the event traits to read or write complete documents, large input, or streams, because they use little memory.
//! Choose the element traits when you already have a document, or when you want to change the result as a tree.
//! Both families use the same XML shape, so one type can implement both.
//!
//! The element input traits need the `dom` feature.
//! They read from either document store, or from a navigator that you supply.
//! The `from_xml` string helpers of [`FromXmlElement`] also need a document store, so they need `readwrite-dom` or `readonly-dom`.
//! [`ToXmlElement`] needs `readwrite-dom`.
//! The event traits need no feature, and neither family needs `std`.
//!
//! # Reading values
//!
//! [`FromXmlEvents`] has helpers that read a complete document and build no tree:
//!
//! - Memory: [`FromXmlEvents::from_xml_str`] reads a string, and [`FromXmlEvents::from_bytes`] reads encoded bytes.
//! - Blocking sources: `FromXmlEvents::from_reader` reads from a source such as a file. It needs `std`.
//! - Chunks: [`FromXmlEvents::from_byte_chunks`] reads chunks of encoded bytes. You supply the byte reader and a handler for external resources.
//! - Events: [`FromXmlEvents::from_events`] reads a complete document from an event reader. [`FromXmlEvents::read_element`] reads only the next element.
//!
//! An empty chunk does not end the input.
//! The chunk helper reads all the events from each chunk, and from the end of the input.
//!
//! The borrowed helpers return text that borrows from stable input.
//! They are [`FromXmlEventsBorrowed::from_xml_str_borrowed`], [`FromXmlEventsBorrowed::from_utf8_borrowed`], and [`FromXmlEventsBorrowed::from_events_borrowed`].
//! `from_utf8_borrowed` accepts only UTF-8 bytes.
//! The values keep references to the input text, but not to the events.
//! With `dom`, [`FromXmlElementBorrowed`] borrows from the storage of an existing document.
//!
//! A `Cow<str>` value allocates when an escape, or text in more than one part, prevents a borrow.
//! A required `&str` returns an error in that case.
//! A borrowed byte slice holds the UTF-8 bytes of the character data, not decoded binary data.
//!
//! # Writing values
//!
//! [`ToXmlEvents`] has helpers that write a complete document and build no tree:
//!
//! - Text: [`ToXmlEvents::to_xml_string`] returns a `String`, and [`ToXmlEvents::to_bytes`] returns encoded bytes.
//! - Chunks: [`ToXmlEvents::to_chunks`] passes each chunk of output to a callback. [`StreamWriteError`] keeps the error type of the callback.
//! - Blocking destinations: `ToXmlEvents::to_writer` writes to a destination such as a file, and flushes it on success. It needs `std`.
//!
//! The other helpers return [`Error`].
//! If a blocking write fails, part of the output can stay in the destination, and the helper keeps no state to try again.
//! To try again after an error, drive an [`EventEncoder`] and an `IoEventWriter` from [`crate::stream::adapters`] yourself.
//!
//! The output methods borrow the value and take the root name first, as an [`XmlName`](crate::model::XmlName).
//! `XmlName` borrows its local name, namespace URI, and prefix, so keep those strings alive until the write ends.
//! A type can fix parts of the root name with the `ROOT_*` constants of [`ToXmlEvents`].
//! Each constant that is not `None` replaces that part of the name that you supply, and the other parts come from your name.
//! [`ToXmlEvents::element_encoder`] and the other encoders for one element do not apply these constants.
//!
//! The complete-document helpers return an error for fragment mode, before they call the encoder or the destination.
//! For a fragment, use an element encoder with a writer in fragment mode.
//! `ToXmlEvents::to_xml_string_with_options` returns an error for an encoding other than UTF-8, and does not change the encoding.
//!
//! With `readwrite-dom`, [`ToXmlElement`] writes a value into a document.
//! Its `to_xml_document` method creates a new document, and `to_xml_element_string` writes the element to a `String`.
//! The [`IntoXmlEvents`] trait converts a value to events and takes ownership of it, for example the result of an `into` conversion.
//!
//! This example maps an attribute and a child element, and chooses the root name at run time:
//!
//! ```
//! # #[cfg(feature = "derive")] {
//! use exemel::model::XmlName;
//! use exemel::serialization::{FromXmlEvents, ToXmlEvents};
//!
//! #[derive(Debug, PartialEq, FromXmlEvents, ToXmlEvents)]
//! # #[xml(crate = "exemel")]
//! struct Message {
//!     #[xml(attribute)]
//!     id: u32,
//!     text: String,
//! }
//!
//! let value = Message { id: 7, text: "hello & goodbye".into() };
//! let local = String::from("message");
//! let root = XmlName {
//!     local: &local,
//!     namespace: Some("urn:messages"),
//!     prefix: Some("m"),
//! };
//! let xml = value.to_xml_string(root)?;
//! assert!(xml.contains("<m:message"));
//! assert!(xml.contains("hello &amp; goodbye"));
//! assert_eq!(Message::from_xml_str(&xml)?, value);
//! # }
//! # Ok::<(), exemel::serialization::Error>(())
//! ```
//!
//! # Derive macros
//!
//! With the `derive` feature, this module also exports a derive macro for each of the six mapping traits, with the same name.
//! Import the derive and its trait from this module, for example `use exemel::serialization::{FromXmlEvents, ToXmlEvents};`.
//! The element derives need the same features as their traits.
//! By default, each named field maps to a child element with the same name.
//! The `#[xml(...)]` attribute on the type, on a variant, or on a field changes the mapping.
//! These are the most common keys:
//!
//! - Attributes: `attribute` maps a field to an attribute instead of a child element.
//! - Text: `text` maps a field to the direct text of the element.
//! - Names: `rename = "name"` gives a field, a variant, or the root element another XML name.
//! - Namespaces: `namespace = "uri"` and `prefix = "p"` put a name in a namespace. Input matches the URI, not the prefix.
//! - Optional and repeated fields: An `Option<T>` field can be absent. A `Vec<T>` field maps to repeated child elements.
//! - Missing and unknown content: `default` fills in a missing field, `skip` ignores a field, and `deny_unknown` rejects unknown content.
//! - Hooks: `read_with`, `write_with`, and `with` parse or format a scalar field with your own functions.
//! - Conversions: `try_from`, `from`, and `into` read or write the type through another type.
//! - Enums: An enum uses a child element named for the variant. The keys `untagged`, `tag`, and `content` select other forms.
//! - Flattening: `flatten` puts the fields of another value in the same element, and `catch_all` keeps unknown content.
//!
//! The [`FromXmlElement`] documentation describes the element mapping.
//! With the `derive` feature, the [`#[xml(...)]` reference](derive@FromXmlElement) describes every key.
//! A hook error, or a conversion error from `try_from`, becomes [`Error::Custom`], which keeps the original error.
//!
//! This struct uses an attribute, a renamed child, an optional child, and a repeated child:
//!
//! ```
//! # #[cfg(feature = "derive")] {
//! use exemel::model::XmlName;
//! use exemel::serialization::{FromXmlEvents, ToXmlEvents};
//!
//! #[derive(Debug, PartialEq, FromXmlEvents, ToXmlEvents)]
//! # #[xml(crate = "exemel")]
//! #[xml(rename = "book")]
//! struct Book {
//!     #[xml(attribute)]
//!     id: u32,
//!     #[xml(rename = "title-text")]
//!     title: String,
//!     subtitle: Option<String>,
//!     author: Vec<String>,
//! }
//!
//! let book = Book {
//!     id: 7,
//!     title: "Good Omens".into(),
//!     subtitle: None,
//!     author: vec!["Terry Pratchett".into(), "Neil Gaiman".into()],
//! };
//! let xml = book.to_xml_string(XmlName::new("book"))?;
//! assert!(xml.ends_with(concat!(
//!     r#"<book id="7"><title-text>Good Omens</title-text>"#,
//!     "<author>Terry Pratchett</author><author>Neil Gaiman</author></book>",
//! )));
//! assert_eq!(Book::from_xml_str(&xml)?, book);
//! # }
//! # Ok::<(), exemel::serialization::Error>(())
//! ```
//!
//! This struct uses a namespace and the direct text of the element.
//! Input matches the namespace URI, so another prefix also works:
//!
//! ```
//! # #[cfg(feature = "derive")] {
//! use exemel::model::XmlName;
//! use exemel::serialization::{FromXmlEvents, ToXmlEvents};
//!
//! #[derive(Debug, PartialEq, FromXmlEvents, ToXmlEvents)]
//! # #[xml(crate = "exemel")]
//! #[xml(rename = "price", namespace = "urn:shop", prefix = "s")]
//! struct Price {
//!     #[xml(attribute)]
//!     currency: String,
//!     #[xml(text)]
//!     amount: u32,
//! }
//!
//! let price = Price { currency: "EUR".into(), amount: 12 };
//! let xml = price.to_xml_string(XmlName::new("price"))?;
//! assert!(xml.contains(r#"xmlns:s="urn:shop""#));
//! assert!(xml.ends_with(">12</s:price>"));
//! let input = r#"<p:price xmlns:p="urn:shop" currency="EUR">12</p:price>"#;
//! assert_eq!(Price::from_xml_str(input)?, price);
//! # }
//! # Ok::<(), exemel::serialization::Error>(())
//! ```
//!
//! An ordinary enum uses a child element for the variant.
//! An `untagged` enum tries each variant in order, and keeps the first one that reads without error:
//!
//! ```
//! # #[cfg(feature = "derive")] {
//! use exemel::model::XmlName;
//! use exemel::serialization::{FromXmlEvents, ToXmlEvents};
//!
//! #[derive(Debug, PartialEq, FromXmlEvents, ToXmlEvents)]
//! # #[xml(crate = "exemel")]
//! enum Shape {
//!     Circle { radius: u32 },
//!     Point,
//! }
//!
//! let xml = Shape::Circle { radius: 2 }.to_xml_string(XmlName::new("shape"))?;
//! assert!(xml.ends_with("<shape><Circle><radius>2</radius></Circle></shape>"));
//! assert_eq!(Shape::from_xml_str("<shape><Point/></shape>")?, Shape::Point);
//!
//! #[derive(Debug, PartialEq, FromXmlEvents)]
//! # #[xml(crate = "exemel")]
//! #[xml(untagged)]
//! enum Setting {
//!     Number(u32),
//!     Text(String),
//! }
//!
//! assert_eq!(Setting::from_xml_str("<setting>5</setting>")?, Setting::Number(5));
//! assert_eq!(Setting::from_xml_str("<setting>five</setting>")?, Setting::Text("five".into()));
//! # }
//! # Ok::<(), exemel::serialization::Error>(())
//! ```
//!
//! A `read_with` hook parses a scalar field, and `try_from` reads the type through another type.
//! To reach the error of a hook or a conversion, match [`Error::Custom`] on the cause and downcast it:
//!
//! ```
//! # #[cfg(feature = "derive")] {
//! use core::num::{ParseIntError, TryFromIntError};
//! use exemel::serialization::{Error, FromXmlEvents};
//!
//! fn read_hex(text: &str) -> Result<u32, ParseIntError> {
//!     u32::from_str_radix(text, 16)
//! }
//!
//! #[derive(Debug, PartialEq, FromXmlEvents)]
//! # #[xml(crate = "exemel")]
//! struct Color {
//!     #[xml(attribute, read_with = "read_hex")]
//!     rgb: u32,
//! }
//!
//! assert_eq!(Color::from_xml_str(r#"<color rgb="ff8000"/>"#)?, Color { rgb: 0xff8000 });
//! let error = Color::from_xml_str(r#"<color rgb="orange"/>"#).err().ok_or("expected an error")?;
//! let Error::Custom(source) = error.cause() else {
//!     return Err("expected a hook error".into());
//! };
//! assert!(source.is::<ParseIntError>());
//!
//! #[derive(Debug, PartialEq, FromXmlEvents)]
//! # #[xml(crate = "exemel")]
//! #[xml(try_from = "u32")]
//! struct Level(u8);
//!
//! impl TryFrom<u32> for Level {
//!     type Error = TryFromIntError;
//!
//!     fn try_from(value: u32) -> Result<Self, Self::Error> {
//!         u8::try_from(value).map(Level)
//!     }
//! }
//!
//! assert_eq!(Level::from_xml_str("<level>3</level>")?, Level(3));
//! let error = Level::from_xml_str("<level>300</level>").err().ok_or("expected an error")?;
//! assert!(matches!(error.cause(), Error::Custom(source) if source.is::<TryFromIntError>()));
//! # }
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Scalar values
//!
//! [`FromXmlValue`] parses a scalar from text, and [`ToXmlValue`] formats a scalar as text.
//! A parse error is a [`ParseValueError`].
//! `ToXmlValue` produces text without escapes, and the XML writer adds the escapes.
//! The library implements both traits for `String`, `bool`, `char`, and the primitive integer and float types.
//! It also implements `ToXmlValue` for `str` and for references.
//! Floats use the XML Schema text `INF`, `-INF`, and `NaN` for their special values.
//! Implement both traits for your own type to use it in attributes and text.
//! [`Scalar`] wraps such a type so that it maps to an element on its own.
//!
//! ```
//! use exemel::serialization::{FromXmlValue, ToXmlValue};
//!
//! assert_eq!(u16::parse_xml_value("8080")?, 8080);
//! assert_eq!(bool::parse_xml_value("1")?, true);
//! assert!(bool::parse_xml_value("yes").is_err());
//! assert_eq!(2.5_f64.xml_value().to_string(), "2.5");
//! assert_eq!(f64::NEG_INFINITY.xml_value().to_string(), "-INF");
//! # Ok::<(), exemel::serialization::ParseValueError>(())
//! ```
//!
//! # Standard types
//!
//! Scalars, `()`, `Option`, and collections work as root values and as nested values:
//!
//! - Options: An explicit null uses `xsi:nil`. Each extra `Option` layer uses a `some` child for its present value.
//! - Sequences: A root collection uses `item` children. A derived `Vec<T>` field maps to repeated elements, with no wrapper element.
//! - Arrays and tuples: They use `item` children in order, and input must have the exact number of items.
//! - Maps: They use `entry` children with `key` and `value` elements. Input rejects duplicate keys.
//! - Sets: They use `item` children, and input drops duplicate values.
//!
//! Use [`Sequence`] to keep a wrapper element around a collection in a named field, or to choose another item name.
//! Use [`AttributeMap`] to put scalar map keys in a `key` attribute instead.
//! Output keeps the iteration order of each collection.
//! The hash collections need `std`.
//!
//! ```
//! use std::collections::BTreeMap;
//! use exemel::model::XmlName;
//! use exemel::serialization::{FromXmlEvents, ToXmlEvents};
//!
//! let xml = vec![1_u8, 2].to_xml_string(XmlName::new("list"))?;
//! assert!(xml.ends_with("<list><item>1</item><item>2</item></list>"));
//!
//! let prices = BTreeMap::from([(String::from("tea"), 3_u32)]);
//! let xml = prices.to_xml_string(XmlName::new("prices"))?;
//! assert!(xml.ends_with("<prices><entry><key>tea</key><value>3</value></entry></prices>"));
//! assert_eq!(BTreeMap::<String, u32>::from_xml_str(&xml)?, prices);
//! # Ok::<(), exemel::serialization::Error>(())
//! ```
//!
//! # Wrapper types
//!
//! A wrapper type changes how a value looks in XML, or maps a value that has no mapping of its own:
//!
//! - Binary data: [`Binary`] and its other name [`Base64`] write bytes as one base64 text value. [`Hex`] writes them as hexadecimal text. A plain `Vec<u8>` writes one `item` child for each byte.
//! - Strings as base64: [`BinaryString`] writes the UTF-8 bytes of a string as base64, so the string can hold characters that XML forbids.
//! - Sorted output: [`SortedMap`] and [`SortedSet`] write their entries in sorted order. They sort references in a buffer, under a limit.
//! - Mixed content: [`MixedContent`] keeps text and mapped child elements in document order. With [`PreserveContent`], it also keeps CDATA, comments, processing instructions, and unknown children.
//! - Unknown content: [`UnknownAttributes`], [`UnknownChildren`], and [`UnknownText`] keep the content that no other field claims, through `catch_all`.
//! - Buffered elements: [`BufferedElement`] keeps a copy of one element and its content, under a limit. You can read the copy again later, or keep it as unknown content. Its name table holds only the names that the copy uses.
//! - Cells and locks: [`Snapshot`] maps cells, atomic values, and locks through a copy of the current value.
//! - Weak pointers: [`WeakRc`] and [`WeakArc`] map the value behind a weak pointer.
//! - Platform strings: [`PlatformBytes`] writes a platform string, such as an `OsString`, as base64 text. It keeps strings that are not UTF-8 without loss.
//! - Names: [`OwnedName`] is an XML name that owns its text, for captured content. [`XmlFieldKey`] converts the keys of a flattened map to element names.
//!
//! With `std`, `InstantOffset` maps an `Instant` as an offset from an origin instant that you choose.
//!
//! ```
//! use exemel::model::XmlName;
//! use exemel::serialization::{Base64, FromXmlEvents, ToXmlEvents};
//!
//! let data = Base64::<Vec<u8>>::new(vec![1, 2, 3]);
//! let xml = data.to_xml_string(XmlName::new("data"))?;
//! assert!(xml.ends_with("<data>AQID</data>"));
//! assert_eq!(Base64::<Vec<u8>>::from_xml_str(&xml)?.into_inner(), [1, 2, 3]);
//! # Ok::<(), exemel::serialization::Error>(())
//! ```
//!
//! # Streams, records, and seeds
//!
//! These types read or write XML one part at a time, so the whole input or output does not need to be in memory:
//!
//! - Records: [`Records`] is an iterator that reads each child of the root element as one value. It accepts any event reader that you configure.
//! - Decoders: [`FromXmlEvents::decoder`] returns a [`Decoder`]. You push each event into it, and call `finish` at the end.
//! - Other decoders: [`ElementDecoder`] reads exactly one element, without document boundary events. [`BorrowedDecoder`] returns a value that can borrow input text.
//! - Projections: The [`projection`] module reads the values at one exact path from the root. It gives each value as soon as its element ends.
//! - Encoders: [`ToXmlEvents::encoder`] returns an [`EventEncoder`], which creates the events of a value one at a time for your own writer.
//! - Seeds: [`FromXmlSeed`], [`SequenceSeed`], and [`MapSeed`] add input to a destination that you own. The entries that they add stay after a later error.
//!
//! [`FromXmlSeed::read_events`] and [`FromXmlSeed::read_byte_chunks`] read a complete document into the destination of a seed.
//! With `std`, `Records::from_reader` and `Records::from_reader_with_options` read records from a blocking source.
//! A projection path is not an `XPath` expression.
//! Read every iterator of a projection session to the end, and finish the session, to check the whole document.
//! The values that a session already gave you stay usable after a later error.
//!
//! ```
//! use exemel::serialization::Records;
//! use exemel::stream::adapters::StringEventReader;
//!
//! let reader = StringEventReader::from_str("<ports><port>80</port><port>443</port></ports>");
//! let mut total = 0;
//! for port in Records::<_, u16>::new(reader) {
//!     total += u32::from(port?);
//! }
//! assert_eq!(total, 523);
//! # Ok::<(), exemel::serialization::Error>(())
//! ```
//!
//! # Options and limits
//!
//! Each complete-document helper has a default form and a `_with_options` form:
//!
//! - Reading: [`ReadOptions`] holds the reader options and the mapping [`Limits`].
//! - Writing: [`WriteOptions`] holds the writer options and the mapping limits.
//! - Events and seeds: The helpers that take events have a `_with_limits` form. The seed and byte-chunk functions take the limits as an argument.
//!
//! [`Limits`] bounds the work of one mapping, such as the depth, the size of one scalar, and the number of collection entries.
//! When a mapping goes over a limit, the error is [`Error::LimitExceeded`] with the [`Limit`] that failed.
//! A [`Context`] carries the limits and the counters of one operation to every nested value.
//! Mapping limits do not replace the limits of the XML reader.
//!
//! A reader that you supply must resolve namespaces, expand entities, and disable recovery.
//! The helpers that create a reader return an error for options that break this rule.
//! The ordinary helpers process the declarations of an internal DTD, and they do not request external resources.
//! The projection helpers fail each request for an external resource, even for an external subset that the document does not use.
//!
//! ```
//! use exemel::serialization::{Error, FromXmlEvents, Limit, Limits, ReadOptions};
//!
//! let options = ReadOptions::new().with_limits(Limits::default().with_collection_entries(2));
//! let input = "<v><item>1</item><item>2</item><item>3</item></v>";
//! let error = Vec::<u8>::from_xml_str_with_options(input, &options).err().ok_or("expected an error")?;
//! assert!(matches!(
//!     error.cause(),
//!     Error::LimitExceeded { limit: Limit::CollectionEntries, maximum: 2 }
//! ));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Errors
//!
//! Every mapping function returns [`Error`], and you can inspect each error in three ways:
//!
//! - Path: [`Error::path`] returns the [`PathSegment`] values from the outer value to the value that failed. Each [`Error::Context`] layer adds one segment.
//! - Cause: [`Error::cause`] skips the path layers and returns the error that started the failure.
//! - Category: [`Error::category`] returns an [`ErrorCategory`](crate::ErrorCategory), so you can handle the error without reading its message.
//!
//! Some variants only wrap another error.
//! [`Error::Parse`], [`Error::Format`], [`Error::Custom`], and the `Node` variant print the wrapped error, and return its source as their own.
//! So `source()` does not return the error of your hook.
//! To get that error, match [`Error::Custom`] on the cause and downcast the boxed error.
//!
//! ```
//! use exemel::ErrorCategory;
//! use exemel::serialization::{FromXmlEvents, PathSegment};
//!
//! let error = Vec::<u32>::from_xml_str("<ports><item>80</item><item>http</item></ports>")
//!     .err()
//!     .ok_or("expected an error")?;
//! let path: Vec<_> = error.path().cloned().collect();
//! assert_eq!(path, [PathSegment::Index(1)]);
//! assert_eq!(error.category(), ErrorCategory::InvalidInput);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Custom mappings
//!
//! You can implement the event traits by hand, without the derives.
//! An input mapping returns an [`ElementState`], which builds the value from the events of one element in [`ElementState::push_event`].
//! [`PublicState::new`] turns a closure into an `ElementState`.
//! Each input event gives its names as strings through [`XmlEvent::kind`](crate::model::XmlEvent::kind).
//! An output mapping returns an [`EventSource`], which creates the next event in [`EventSource::next_event`].
//! [`PublicSource::new`] turns a closure into an `EventSource`.
//! [`EventContext`] creates the [`GeneratedEvent`] values, and it shares the limits of the operation.
//! [`FieldSlot`] and [`VariantSlot`] help a manual mapping find duplicate, missing, and extra values.
//! An [`EventEncoder`] lends each event. Pass the event to its destination before you ask the encoder for the next event.
//!
//! # Cargo features
//!
//! The mapping traits for events need no feature, and no part of this module needs `std`.
//! The `dom` feature adds the element input traits, and `readwrite-dom` adds [`ToXmlElement`].
//! The `derive` feature adds the derive macros.
//! The `std` feature adds the helpers for blocking I/O, the hash collections, and `InstantOffset`.
//!
// Links to items that a feature gates point to the feature section when the build leaves them out.
#![cfg_attr(feature = "dom", doc = "[`FromXmlElement`]: FromXmlElement")]
#![cfg_attr(not(feature = "dom"), doc = "[`FromXmlElement`]: #cargo-features")]
#![cfg_attr(
    feature = "dom",
    doc = "[`FromXmlElementBorrowed`]: FromXmlElementBorrowed"
)]
#![cfg_attr(
    not(feature = "dom"),
    doc = "[`FromXmlElementBorrowed`]: #cargo-features"
)]
#![cfg_attr(feature = "readwrite-dom", doc = "[`ToXmlElement`]: ToXmlElement")]
#![cfg_attr(
    not(feature = "readwrite-dom"),
    doc = "[`ToXmlElement`]: #cargo-features"
)]
#![cfg_attr(feature = "dom", doc = "[document]: crate::dom")]
#![cfg_attr(not(feature = "dom"), doc = "[document]: #cargo-features")]
#![cfg_attr(
    all(feature = "derive", feature = "readwrite-dom"),
    doc = include_str!("serialization/derive_examples.md")
)]

#[macro_use]
mod wrapper_traits;
mod array;
mod attribute_map;
mod binary;
mod borrowed;
mod boxed;
mod buffered_element;
mod compound_source;
mod context;
mod decoder;
#[doc(hidden)]
pub mod derive_support;
mod direct_writer;
mod element_state;
#[doc(hidden)]
mod enum_support;
#[doc(hidden)]
mod field_events;
#[doc(hidden)]
mod field_routing;
mod xml_field_key;
#[doc(inline)]
pub use xml_field_key::XmlFieldKey;
mod error;
mod event_encoder;
mod event_source;
mod field_slot;
mod from_xml_events;
mod hex;
#[cfg(feature = "std")]
mod instant_offset;
mod into_xml_events;
mod limit;
mod limits;
mod loading;
mod map;
mod mixed_content;
mod option;
#[doc(hidden)]
mod ordered;
mod owned_name;
mod ownership;
mod path_segment;
mod platform_bytes;
pub mod projection;
#[doc(hidden)]
pub mod public_events;
mod read_options;
mod records;
mod result;
mod scalar;
mod seed;
mod sequence;
mod set;
mod snapshot;
mod sorted;
mod standard;
mod stream_write_error;
#[doc(hidden)]
mod tagged;
mod to_xml_events;
mod tuple;
mod unit;
mod unknown_attributes;
mod unknown_children;
mod unknown_text;
mod value_adapter;
mod variant_slot;
mod weak;
mod write_options;
#[cfg(feature = "dom")]
mod xml_element;
mod xml_value;

#[doc(inline)]
pub use attribute_map::AttributeMap;
#[doc(inline)]
pub use binary::{Base64, Binary, BinaryString};
#[doc(inline)]
#[cfg(feature = "dom")]
pub use borrowed::FromXmlElementBorrowed;
#[doc(inline)]
pub use borrowed::PublicBorrowedState;
#[doc(inline)]
pub use borrowed::{BorrowedDecoder, BorrowedElementState, FromXmlEventsBorrowed};
#[doc(inline)]
pub use buffered_element::BufferedElement;
#[doc(inline)]
pub use context::Context;
pub(crate) use decoder::check_root;
#[doc(inline)]
pub use decoder::{Decoder, ElementDecoder};
#[doc(hidden)]
pub use direct_writer::DirectWriter;
#[doc(inline)]
pub use element_state::ElementState;
#[doc(inline)]
pub use element_state::PublicState;
#[doc(inline)]
pub use error::Error;
#[doc(inline)]
pub use event_encoder::EventEncoder;
#[doc(inline)]
pub use event_source::EventSource;
#[doc(inline)]
pub use event_source::{EventContext, GeneratedEvent, PublicSource};
#[doc(inline)]
#[cfg(all(feature = "derive", feature = "readwrite-dom"))]
pub use exemel_derive::ToXmlElement;
#[doc(inline)]
#[cfg(all(feature = "derive", feature = "dom"))]
pub use exemel_derive::{FromXmlElement, FromXmlElementBorrowed};
#[doc(inline)]
#[cfg(feature = "derive")]
pub use exemel_derive::{FromXmlEvents, FromXmlEventsBorrowed, ToXmlEvents};
#[doc(inline)]
pub use field_slot::FieldSlot;
#[doc(inline)]
pub use from_xml_events::FromXmlEvents;
#[doc(inline)]
pub use hex::Hex;
#[doc(inline)]
#[cfg(feature = "std")]
pub use instant_offset::InstantOffset;
#[doc(inline)]
pub use into_xml_events::IntoXmlEvents;
#[doc(inline)]
pub use limit::Limit;
#[doc(inline)]
pub use limits::Limits;
#[doc(inline)]
pub use mixed_content::{Content, ContentPolicy, MixedContent, PlainContent, PreserveContent};
#[doc(inline)]
pub use owned_name::OwnedName;
#[doc(inline)]
pub use ownership::Snapshot;
#[doc(inline)]
pub use path_segment::PathSegment;
#[doc(inline)]
pub use platform_bytes::PlatformBytes;
#[doc(inline)]
pub use read_options::ReadOptions;
#[doc(inline)]
pub use records::Records;
#[doc(inline)]
pub use scalar::Scalar;
#[doc(inline)]
#[cfg(feature = "dom")]
pub use seed::FromXmlElementSeed;
#[doc(inline)]
pub use seed::{FromXmlSeed, MapSeed, SequenceSeed};
#[doc(inline)]
pub use sequence::{DefaultItemName, ItemName, Sequence};
#[doc(inline)]
pub use sorted::{SortedMap, SortedSet};
#[doc(inline)]
pub use stream_write_error::StreamWriteError;
#[doc(inline)]
pub use to_xml_events::ToXmlEvents;
#[doc(inline)]
pub use unknown_attributes::UnknownAttributes;
#[doc(inline)]
pub use unknown_children::UnknownChildren;
#[doc(inline)]
pub use unknown_text::UnknownText;
#[doc(inline)]
pub use variant_slot::VariantSlot;
#[doc(inline)]
#[cfg(target_has_atomic = "ptr")]
pub use weak::WeakArc;
#[doc(inline)]
pub use weak::WeakRc;
#[doc(inline)]
pub use write_options::WriteOptions;
#[doc(inline)]
#[cfg(feature = "dom")]
pub use xml_element::FromXmlElement;
#[doc(inline)]
#[cfg(feature = "readwrite-dom")]
pub use xml_element::ToXmlElement;
#[doc(inline)]
pub use xml_value::{FromXmlValue, ParseValueError, ToXmlValue};

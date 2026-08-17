//! Read XML events one at a time from strings, byte slices, or streams.
//!
//! [`StringEventReader`] borrows a complete UTF-8 document. Its `from_utf8` constructor
//! validates UTF-8 bytes but does not detect other encodings.
//! [`ByteReader`] accepts encoded chunks without manual decoding or buffer rebasing.
//! Drain each push operation, then consume the session with `finish` and drain it.
//! With `std`, `IoEventReader` reads synchronously from `std::io::Read` and can block.
//! The private [`PushReader`] engine parses an accumulated, caller-managed string buffer.
//! All these readers use the same parser and preserve reader-specific DTD policy.
//! Reading does not require schema compilation.
//!
//! Parsing checks XML well-formedness and namespaces.
//! By default, the reader does not fetch external resources.
//! Configure limits and DTD handling with [`ReaderOptions`].
//! For external loading, enable resource requests and answer each [`ResourceRequest`]
//! synchronously or asynchronously. XML 1.0 and XML 1.1 parsing are always available.
//! The reader does not select locations or enforce the caller's resource-access policy.
//!
//! A pull reader returns a processing error once, then returns `None`.
//! With `std`, `IoEventReader::failure` retains that error for later inspection.
//! Its source chain preserves the original I/O error.
//! [`crate::Error::category`] classifies event-reader failures without inspecting message text.
//! [`crate::serialization::Records`] accepts caller-configured [`EventReader`](crate::stream::adapters::EventReader) sources.
//! Declaration metadata uses iterators and borrowed text. Collect explicitly when needed.
//! Each event lends its names and text until the reader advances.
//!
//! ```
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use exemel::model::EventKind;
//! use exemel::stream::adapters::StringEventReader;
//!
//! let mut reader = StringEventReader::from_str(r#"<greeting lang="en">hello <b>world</b></greeting>"#);
//! let mut starts = Vec::new();
//! let mut text = String::new();
//!
//! while let Some(event) = reader.next_event() {
//!     match event?.kind() {
//!         EventKind::StartElement { name, .. } => {
//!             starts.push(name.local.to_owned());
//!         }
//!         EventKind::Text(t) => text.push_str(t),
//!         _ => {}
//!     }
//! }
//!
//! assert_eq!(starts, ["greeting", "b"]);
//! assert_eq!(text, "hello world");
//! # Ok(())
//! # }
//! ```

extern crate alloc;

#[cfg(feature = "std")]
extern crate std;

mod att_decl;
mod attribute_default_decl;
mod attribute_shape;
mod attribute_shapes;
#[cfg(any(test, feature = "internal-bench"))]
#[path = "../../benches/support/internal/reader/mod.rs"]
mod benchmarks;
#[cfg(any(
    feature = "internal-bench",
    all(test, feature = "xsd", feature = "std")
))]
pub(crate) use benchmarks::corpus as bench_corpus;
#[cfg(feature = "internal-bench")]
pub(crate) use benchmarks::push as bench_push;
#[cfg(feature = "internal-bench")]
pub(crate) use benchmarks::raw as bench_raw;
mod byte_reader;
mod chars;
mod content_model;
mod content_particle;
mod declared_id_attribute;
#[cfg(any(test, feature = "readwrite-dom", feature = "catalog"))]
mod drive;
#[cfg(any(test, feature = "readwrite-dom", feature = "catalog"))]
mod drive_error;
#[cfg(any(test, feature = "readwrite-dom", feature = "catalog"))]
mod drive_error_cause;
pub(crate) mod encoding;
mod end_tag_key;
mod entity_event;
mod entity_stack;
#[cfg(all(feature = "std", feature = "xsd"))]
pub(crate) mod event_input;
mod event_origin;
mod helpers;
pub(crate) use helpers::event_into_owned;
pub(crate) mod decode_buffer;
#[cfg(feature = "std")]
mod io_event_reader;
#[expect(
    dead_code,
    reason = "namespace-aware raw parsing is used by internal-bench and unit tests, not reader-only builds"
)]
mod namespace_reader;
mod occurrence;
mod open_elem;
mod options;
mod parse_failure;
mod parser;
mod phase;
mod push_reader;
mod push_reader_step;
mod raw_attr;
#[expect(
    dead_code,
    reason = "raw tokenizer helpers are used by DOM and internal-bench, but not reader-only builds"
)]
mod raw_reader;
mod reader_item;
mod reader_items;
mod resource_request;
mod scan;
pub(crate) mod secure_collections;
mod snapshot;
mod step;
mod string_event_reader;
mod table_indexes;
mod validation_frame;
mod xml_decode;
mod xml_space;

#[cfg(test)]
#[path = "../../tests/reader/support/error_kind.rs"]
mod test_error_kind;

#[cfg(test)]
#[expect(
    dead_code,
    reason = "byte validation is used only by the reader integration tests"
)]
#[path = "../../tests/reader/support/resource_reader.rs"]
mod test_resource_reader;

pub(crate) use attribute_default_decl::AttributeDefaultDecl;
#[doc(inline)]
pub use byte_reader::ByteReader;
pub(crate) use declared_id_attribute::DeclaredIdAttribute;
#[cfg(test)]
pub(crate) use drive::drive;
#[cfg(any(test, feature = "readwrite-dom", feature = "catalog"))]
pub(crate) use drive_error::DriveError;
#[cfg(any(test, feature = "readwrite-dom", feature = "catalog"))]
pub(crate) use drive_error_cause::DriveErrorCause;
#[doc(inline)]
pub use event_origin::EventOrigin;
#[cfg(feature = "std")]
#[doc(inline)]
pub use io_event_reader::IoEventReader;
#[cfg(test)]
pub(crate) use namespace_reader::NamespaceReader;
#[cfg(test)]
pub(crate) use namespace_reader::XML_NAMESPACE;
#[doc(inline)]
pub use options::{DtdPolicy, ReaderOptions};
pub(crate) use push_reader::{PushReader, resource_requests_unsupported};
pub(crate) use push_reader_step::PushReaderStep;
#[cfg(feature = "readwrite-dom")]
pub(crate) use raw_reader::{RawAttr, RawAttrs};
#[cfg(any(feature = "readwrite-dom", test))]
pub(crate) use raw_reader::{RawEvent, RawReader};
#[doc(inline)]
pub use reader_item::ReaderItem;
#[doc(inline)]
pub use reader_items::ReaderItems;
#[doc(inline)]
pub use resource_request::ResourceRequest;
#[doc(inline)]
pub use string_event_reader::StringEventReader;
pub(crate) use xml_decode::{attribute, matches_name};
#[doc(inline)]
pub use xml_space::XmlSpace;

#[cfg(test)]
mod test_bench_checked_attribute_equivalence {
    //! Differential checks for the paired large checked-attribute benchmarks.

    #![expect(
        clippy::panic,
        clippy::unwrap_used,
        reason = "test assertions intentionally abort on parser failures"
    )]

    extern crate std;

    use crate::reader::{RawEvent, RawReader};
    use quick_xml::events::Event;
    use std::fmt::Write;
    use std::panic;
    use std::prelude::rust_2024::*;
    use std::str;

    fn tag_with_attributes(count: usize, duplicate: Option<usize>) -> String {
        let mut xml = String::with_capacity(count * 13 + 20);
        xml.push_str("<e");
        for index in 0..count {
            write!(xml, " a{index:08}=\"v{index}\"").unwrap();
        }
        if let Some(index) = duplicate {
            write!(xml, " a{index:08}=\"duplicate\"").unwrap();
        }
        xml.push_str("/>");
        xml
    }

    fn exemel_attributes(xml: &str) -> (Vec<(String, String)>, bool) {
        let Some(Ok(RawEvent::StartElement { attrs, .. })) = RawReader::new(xml).next() else {
            panic!("Exemel did not produce a start element");
        };
        let mut attributes = Vec::new();
        for result in attrs.checked() {
            match result {
                Ok(attribute) => {
                    attributes.push((attribute.name.to_owned(), attribute.value.to_owned()));
                }
                Err(error) => return (attributes, error.is_duplicate_attribute()),
            }
        }
        (attributes, false)
    }

    fn quick_xml_attributes(xml: &str) -> (Vec<(String, String)>, bool) {
        let mut reader = quick_xml::Reader::from_str(xml);
        let Ok(Event::Empty(event)) = reader.read_event() else {
            panic!("quick-xml did not produce an empty element");
        };
        let mut attributes = Vec::new();
        for result in event.attributes().with_checks(true) {
            match result {
                Ok(attribute) => {
                    attributes.push((attribute.key.0.to_owned(), attribute.value.into_owned()));
                }
                Err(error) => {
                    return (
                        attributes,
                        matches!(
                            error,
                            quick_xml::events::attributes::AttrError::Duplicated(_, _)
                        ),
                    );
                }
            }
        }
        (attributes, false)
    }

    #[test]
    fn large_distinct_attribute_sets_match_exactly() {
        for count in [16, 64, 256, 1024, 4096] {
            let xml = tag_with_attributes(count, None);
            assert_eq!(exemel_attributes(&xml), quick_xml_attributes(&xml));
        }
    }

    #[test]
    fn duplicate_rejection_matches_before_and_after_indexing() {
        for (count, duplicate) in [(16, 3), (64, 3), (64, 47), (4096, 2048)] {
            let xml = tag_with_attributes(count, Some(duplicate));
            assert_eq!(exemel_attributes(&xml), quick_xml_attributes(&xml));
        }
    }
}

#[cfg(test)]
mod test_drive {
    //! Tests for the private sink bridge.
    #![expect(
        clippy::unwrap_used,
        clippy::panic,
        clippy::format_push_string,
        clippy::renamed_function_params,
        reason = "test code"
    )]

    use super::{DriveError, DriveErrorCause, ReaderOptions, StringEventReader, drive};
    use crate::model::Declaration;
    use crate::sink::{Sink, SinkAttr, SinkNs, forward_event};
    use alloc::{format, string::String};
    use core::convert::Infallible;

    #[derive(Default)]
    struct Log(String);

    impl Sink for Log {
        type Error = Infallible;
        fn start_document(&mut self, d: Option<&Declaration>) -> Result<(), Self::Error> {
            self.0
                .push_str(if d.is_some() { "[decl]" } else { "[nodecl]" });
            Ok(())
        }
        fn doctype(
            &mut self,
            name: &str,
            p: Option<&str>,
            s: Option<&str>,
        ) -> Result<(), Self::Error> {
            self.0.push_str(&format!("[dt {name} {p:?} {s:?}]"));
            Ok(())
        }
        fn start_element(
            &mut self,
            prefix: Option<&str>,
            local: &str,
            a: &[SinkAttr<'_>],
            n: &[SinkNs<'_>],
        ) -> Result<(), Self::Error> {
            self.0
                .push_str(&format!("<{prefix:?}:{local} a={} n={}>", a.len(), n.len()));
            Ok(())
        }
        fn end_element(&mut self, _p: Option<&str>, local: &str) -> Result<(), Self::Error> {
            self.0.push_str(&format!("</{local}>"));
            Ok(())
        }
        fn text(&mut self, t: &str) -> Result<(), Self::Error> {
            self.0.push_str(&format!("t({t})"));
            Ok(())
        }
        fn cdata(&mut self, t: &str) -> Result<(), Self::Error> {
            self.0.push_str(&format!("cd({t})"));
            Ok(())
        }
        fn comment(&mut self, t: &str) -> Result<(), Self::Error> {
            self.0.push_str(&format!("c({t})"));
            Ok(())
        }
        fn processing_instruction(&mut self, target: &str, data: &str) -> Result<(), Self::Error> {
            self.0.push_str(&format!("pi({target},{data})"));
            Ok(())
        }
        fn end_document(&mut self) -> Result<(), Self::Error> {
            self.0.push_str("[end]");
            Ok(())
        }
    }

    #[test]
    fn drive_forwards_every_event_kind() {
        let xml = r#"<?xml version="1.0"?><!DOCTYPE a SYSTEM "a.dtd"><a p:z="1" xmlns:p="urn:p"><![CDATA[cd]]><!--cm--><?pi dd?>hi</a>"#;
        let mut reader = StringEventReader::from_str(xml);
        let mut log = Log::default();
        drive(&mut reader, &mut log).unwrap();
        let s = log.0;
        assert!(s.contains("[decl]"));
        assert!(s.contains("[dt a"));
        assert!(s.contains("a=1 n=1"));
        assert!(s.contains("cd(cd)"));
        assert!(s.contains("c(cm)"));
        assert!(s.contains("pi(pi,dd)"));
        assert!(s.contains("t(hi)"));
        assert!(s.contains("[end]"));
    }

    #[test]
    fn drive_handles_varying_reused_start_element_buffers() {
        let xml =
            r#"<root xmlns:p="urn:p" a="1" b="2"><p:child xmlns:q="urn:q" c="3"/><leaf/></root>"#;
        let mut reader = StringEventReader::from_str(xml);
        let mut log = Log::default();
        drive(&mut reader, &mut log).unwrap();

        assert!(log.0.contains("<None:root a=2 n=1>"), "log: {}", log.0);
        assert!(
            log.0.contains("<Some(\"p\"):child a=1 n=1>"),
            "log: {}",
            log.0
        );
        assert!(log.0.contains("<None:leaf a=0 n=0>"), "log: {}", log.0);
    }

    #[test]
    fn drive_forwards_entity_reference_events() {
        let opts = ReaderOptions::default().with_entity_references_as_events(true);
        let mut reader = StringEventReader::from_str_with_options("<a>&amp;</a>", &opts);
        let mut log = Log::default();
        drive(&mut reader, &mut log).unwrap();
        assert!(log.0.contains("t(&amp;)"), "log: {}", log.0);
    }

    struct Failing;
    impl Sink for Failing {
        type Error = &'static str;
        fn start_document(&mut self, _d: Option<&Declaration>) -> Result<(), Self::Error> {
            Ok(())
        }
        fn doctype(
            &mut self,
            _n: &str,
            _p: Option<&str>,
            _s: Option<&str>,
        ) -> Result<(), Self::Error> {
            Ok(())
        }
        fn start_element(
            &mut self,
            _p: Option<&str>,
            _l: &str,
            _a: &[SinkAttr<'_>],
            _n: &[SinkNs<'_>],
        ) -> Result<(), Self::Error> {
            Err("nope")
        }
        fn end_element(&mut self, _p: Option<&str>, _l: &str) -> Result<(), Self::Error> {
            Ok(())
        }
        fn text(&mut self, _t: &str) -> Result<(), Self::Error> {
            Ok(())
        }
        fn cdata(&mut self, _t: &str) -> Result<(), Self::Error> {
            Ok(())
        }
        fn comment(&mut self, _t: &str) -> Result<(), Self::Error> {
            Ok(())
        }
        fn processing_instruction(&mut self, _t: &str, _d: &str) -> Result<(), Self::Error> {
            Ok(())
        }
        fn end_document(&mut self) -> Result<(), Self::Error> {
            Ok(())
        }
    }

    #[test]
    fn drive_reports_sink_and_parse_errors() {
        let mut r = StringEventReader::from_str("<a/>");
        let mut sink = Failing;
        let err = drive(&mut r, &mut sink).unwrap_err();
        assert!(err.is_sink());
        assert!(matches!(err.into_cause(), DriveErrorCause::Sink("nope")));
        let mut r2 = StringEventReader::from_str("<a></b>");
        let mut log = Log::default();
        let err = drive(&mut r2, &mut log).unwrap_err();
        assert!(err.is_parse());
        assert!(format!("{err:?}").contains("Parse"));
    }

    #[test]
    fn driving_error_extraction_retains_both_typed_causes() {
        use crate::{Error, Position};

        struct ConsumerFailure(u32);
        let error = Error::resource_limit(Position::new(17, 2, 4));
        let wrapped = DriveError::<ConsumerFailure>::parse(error.clone());
        let DriveErrorCause::Parse(cause) = wrapped.into_cause() else {
            panic!("parser cause");
        };
        assert_eq!(*cause, error);
        let wrapped = DriveError::sink(ConsumerFailure(42));
        let DriveErrorCause::Sink(cause) = wrapped.into_cause() else {
            panic!("sink cause");
        };
        assert_eq!(cause.0, 42);
    }

    #[test]
    fn drive_error_display_and_source() {
        use crate::{Error, Position};
        use core::error::Error as _;

        let parse: DriveError<Error> = DriveError::parse(Error::malformed_tag(Position::START));
        assert!(format!("{parse}").starts_with("parse error:"));
        assert!(parse.is_parse());
        assert!(parse.parse_error().is_some());
        assert!(parse.sink_error().is_none());
        assert!(parse.source().is_some());
        let sink: DriveError<Error> =
            DriveError::sink(Error::well_formedness(Position::START).with_context("boom"));
        assert!(format!("{sink}").starts_with("sink error:"));
        assert!(sink.is_sink());
        assert!(sink.parse_error().is_none());
        assert!(sink.sink_error().is_some());
        assert!(sink.source().is_some());
    }

    #[test]
    fn forward_event_forwards_one_event() {
        let mut reader = StringEventReader::from_str("<r a='1'/>");
        let _ = reader.next_raw_event().unwrap().unwrap();
        let ev = reader.next_raw_event().unwrap().unwrap();
        let mut log = Log::default();
        forward_event(&ev, reader.interner(), &mut log).unwrap();
        assert_eq!(log.0, "<None:r a=1 n=0>");
    }

    #[cfg(feature = "std")]
    #[test]
    fn pull_reader_forwards_streamed_events() {
        use super::{DtdPolicy, IoEventReader};
        use std::io::{self, Read};

        struct ChunkyRead<'a>(&'a [u8]);
        impl Read for ChunkyRead<'_> {
            fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
                let count = buffer.len().min(2);
                self.0.read(&mut buffer[..count])
            }
        }

        let xml = r#"<r xmlns:p="u" a="1">t<![CDATA[c]]><!--m--><?pi d?></r>"#;
        let opts = ReaderOptions::default().with_dtd(DtdPolicy::Parse);
        let mut reader = IoEventReader::from_reader_with_options(ChunkyRead(xml.as_bytes()), &opts);
        let mut log = Log::default();
        while let Some(event) = reader.next_event() {
            let event = event.unwrap();
            let (event, interner) = event.lending_raw_parts().expect("native streamed events");
            forward_event(event, interner, &mut log).unwrap();
        }
        assert!(log.0.contains("cd(c)"));
        assert!(log.0.contains("pi(pi,d)"));
    }
}

#[cfg(all(test, feature = "std"))]
mod test_dual_reader {
    #![expect(clippy::panic, reason = "differential-test harness")]

    extern crate std;

    use crate::{
        reader::{RawEvent, RawReader},
        stream::adapters::{IoEventReader, StringEventReader},
    };
    use bolero::check;
    use core::fmt::Debug;
    use core::mem;
    use exemel::Interner;
    use exemel::Result;
    use exemel::{Attribute, NamespaceBinding, XmlEvent};
    use exemel::{ExpandedName, QName};
    use std::io::Cursor;
    use std::prelude::rust_2024::*;
    use std::{format, panic};

    #[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
    struct NameSig {
        lexical: String,
        namespace: Option<String>,
    }

    #[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
    struct AttrSig {
        name: String,
        namespace: Option<String>,
        value: String,
    }

    #[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
    struct NamespaceSig {
        prefix: Option<String>,
        uri: String,
    }

    #[derive(Debug, PartialEq, Eq)]
    enum EventSig {
        StartDocument {
            version: Option<String>,
            encoding: Option<String>,
            standalone: Option<bool>,
        },
        StartElement {
            name: NameSig,
            attrs: Vec<AttrSig>,
            namespaces: Vec<NamespaceSig>,
            empty: bool,
        },
        EndElement(NameSig),
        Text(String),
        EntityReference(String),
        CData(String),
        Comment(String),
        ProcessingInstruction {
            target: String,
            data: String,
        },
        Doctype {
            name: String,
            public_id: Option<String>,
            system_id: Option<String>,
        },
        EndDocument,
    }

    #[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
    struct SharedAttrSig {
        name: String,
        value: String,
    }

    #[derive(Debug, PartialEq, Eq)]
    enum SharedEventSig {
        Start {
            name: String,
            attrs: Vec<SharedAttrSig>,
        },
        End(String),
        Text(String),
    }

    fn name_sig(name: QName, expanded: ExpandedName, interner: &Interner) -> NameSig {
        NameSig {
            lexical: name.to_display_string(interner),
            namespace: expanded
                .namespace
                .map(|namespace| interner.resolve(namespace).to_owned()),
        }
    }

    fn event_sig(ev: &XmlEvent<'_>, interner: &Interner) -> EventSig {
        match ev {
            XmlEvent::StartDocument { declaration } => EventSig::StartDocument {
                version: declaration.as_ref().and_then(|d| d.version.clone()),
                encoding: declaration.as_ref().and_then(|d| d.encoding.clone()),
                standalone: declaration.as_ref().and_then(|d| d.standalone),
            },
            XmlEvent::StartElement {
                name,
                expanded,
                attributes,
                namespaces,
                empty,
            } => {
                let mut attrs: Vec<AttrSig> = attributes
                    .iter()
                    .map(|attr| AttrSig {
                        name: attr.name.to_display_string(interner),
                        namespace: attr
                            .expanded
                            .namespace
                            .map(|namespace| interner.resolve(namespace).to_owned()),
                        value: attr.value.as_str().to_owned(),
                    })
                    .collect();
                attrs.sort();
                let mut namespaces: Vec<NamespaceSig> = namespaces
                    .iter()
                    .map(|namespace| NamespaceSig {
                        prefix: namespace
                            .prefix
                            .map(|prefix| interner.resolve(prefix).to_owned()),
                        uri: interner.resolve(namespace.uri).to_owned(),
                    })
                    .collect();
                namespaces.sort();
                EventSig::StartElement {
                    name: name_sig(*name, *expanded, interner),
                    attrs,
                    namespaces,
                    empty: *empty,
                }
            }
            XmlEvent::EndElement { name, expanded } => {
                EventSig::EndElement(name_sig(*name, *expanded, interner))
            }
            XmlEvent::Text(text) => EventSig::Text(text.as_str().to_owned()),
            XmlEvent::EntityReference(text) => EventSig::EntityReference(text.as_str().to_owned()),
            XmlEvent::CData(text) => EventSig::CData(text.as_str().to_owned()),
            XmlEvent::Comment(text) => EventSig::Comment(text.as_str().to_owned()),
            XmlEvent::ProcessingInstruction { target, data } => EventSig::ProcessingInstruction {
                target: target.as_str().to_owned(),
                data: data.as_str().to_owned(),
            },
            XmlEvent::Doctype(doctype) => EventSig::Doctype {
                name: doctype.name.as_str().to_owned(),
                public_id: doctype.public_id.as_ref().map(|id| id.as_str().to_owned()),
                system_id: doctype.system_id.as_ref().map(|id| id.as_str().to_owned()),
            },
            XmlEvent::EndDocument => EventSig::EndDocument,
        }
    }

    fn collect_reader_events(xml: &str) -> Result<Vec<EventSig>> {
        let mut reader = StringEventReader::from_str(xml);
        let mut out = Vec::new();
        while let Some(ev) = reader.next_raw_event() {
            let ev = ev?;
            out.push(event_sig(&ev, reader.interner()));
        }
        Ok(out)
    }

    fn collect_read_reader_events(xml: &str) -> Result<Vec<EventSig>> {
        let mut reader = IoEventReader::from_reader(Cursor::new(xml.as_bytes()));
        let mut out = Vec::new();
        while let Some(ev) = reader.next_raw_event() {
            let ev = ev?;
            out.push(event_sig(&ev, reader.interner()));
        }
        Ok(out)
    }

    fn push_xml_reference(raw: &str, out: &mut String) -> bool {
        match raw {
            "amp" => out.push('&'),
            "lt" => out.push('<'),
            "gt" => out.push('>'),
            "quot" => out.push('"'),
            "apos" => out.push('\''),
            _ => {
                if let Some(hex) = raw.strip_prefix("#x") {
                    if let Ok(codepoint) = u32::from_str_radix(hex, 16)
                        && let Some(ch) = char::from_u32(codepoint)
                    {
                        out.push(ch);
                        return true;
                    }
                } else if let Some(decimal) = raw.strip_prefix('#')
                    && let Ok(codepoint) = decimal.parse::<u32>()
                    && let Some(ch) = char::from_u32(codepoint)
                {
                    out.push(ch);
                    return true;
                }
                return false;
            }
        }
        true
    }

    fn decode_xml_references(raw: &str) -> String {
        let mut out = String::with_capacity(raw.len());
        let mut rest = raw;
        loop {
            let Some(amp) = rest.find('&') else {
                out.push_str(rest);
                return out;
            };
            out.push_str(&rest[..amp]);
            let after_amp = &rest[amp + 1..];
            let Some(semi) = after_amp.find(';') else {
                out.push('&');
                out.push_str(after_amp);
                return out;
            };
            let reference = &after_amp[..semi];
            if !push_xml_reference(reference, &mut out) {
                out.push('&');
                out.push_str(reference);
                out.push(';');
            }
            rest = &after_amp[semi + 1..];
        }
    }

    fn flush_text(out: &mut Vec<SharedEventSig>, text: &mut String) {
        if !text.is_empty() {
            out.push(SharedEventSig::Text(mem::take(text)));
        }
    }

    fn reader_shared_attrs(
        attributes: &[Attribute<'_>],
        namespaces: &[NamespaceBinding],
        interner: &Interner,
    ) -> Vec<SharedAttrSig> {
        let mut attrs: Vec<SharedAttrSig> = attributes
            .iter()
            .map(|attr| SharedAttrSig {
                name: attr.name.to_display_string(interner),
                value: attr.value.as_str().to_owned(),
            })
            .collect();
        attrs.extend(namespaces.iter().map(|namespace| {
            let name = namespace.prefix.map_or_else(
                || "xmlns".to_owned(),
                |prefix| format!("xmlns:{}", interner.resolve(prefix)),
            );
            SharedAttrSig {
                name,
                value: interner.resolve(namespace.uri).to_owned(),
            }
        }));
        attrs.sort();
        attrs
    }

    fn reader_shared_skeleton(xml: &str) -> Result<Vec<SharedEventSig>> {
        let mut reader = StringEventReader::from_str(xml);
        let mut out = Vec::new();
        let mut text = String::new();
        let mut depth = 0usize;
        while let Some(ev) = reader.next_raw_event() {
            match ev? {
                XmlEvent::StartElement {
                    name,
                    attributes,
                    namespaces,
                    ..
                } => {
                    if depth > 0 {
                        flush_text(&mut out, &mut text);
                    }
                    out.push(SharedEventSig::Start {
                        name: name.to_display_string(reader.interner()),
                        attrs: reader_shared_attrs(&attributes, &namespaces, reader.interner()),
                    });
                    depth += 1;
                }
                XmlEvent::EndElement { name, .. } => {
                    if depth > 0 {
                        flush_text(&mut out, &mut text);
                    }
                    out.push(SharedEventSig::End(
                        name.to_display_string(reader.interner()),
                    ));
                    depth -= 1;
                }
                XmlEvent::Text(text_event)
                | XmlEvent::EntityReference(text_event)
                | XmlEvent::CData(text_event) => {
                    if depth > 0 {
                        text.push_str(text_event.as_str());
                    }
                }
                XmlEvent::StartDocument { .. }
                | XmlEvent::Comment(_)
                | XmlEvent::ProcessingInstruction { .. }
                | XmlEvent::Doctype(_)
                | XmlEvent::EndDocument => {}
            }
        }
        Ok(out)
    }

    fn raw_shared_skeleton(xml: &str) -> Result<Vec<SharedEventSig>> {
        let mut out = Vec::new();
        let mut text = String::new();
        let mut depth = 0usize;
        for ev in RawReader::new(xml) {
            match ev? {
                RawEvent::StartElement { name, attrs, empty } => {
                    if depth > 0 {
                        flush_text(&mut out, &mut text);
                    }
                    let mut attrs: Vec<SharedAttrSig> = attrs
                        .into_iter()
                        .map(|attr| SharedAttrSig {
                            name: attr.name.to_owned(),
                            value: decode_xml_references(attr.value),
                        })
                        .collect();
                    attrs.sort();
                    let name = name.to_owned();
                    out.push(SharedEventSig::Start {
                        name: name.clone(),
                        attrs,
                    });
                    depth += 1;
                    if empty {
                        out.push(SharedEventSig::End(name));
                        depth -= 1;
                    }
                }
                RawEvent::EndElement { name } => {
                    if depth > 0 {
                        flush_text(&mut out, &mut text);
                    }
                    out.push(SharedEventSig::End(name.to_owned()));
                    depth -= 1;
                }
                RawEvent::Text(raw_text) => {
                    if depth > 0 {
                        text.push_str(&decode_xml_references(raw_text));
                    }
                }
                RawEvent::CData(cdata) => {
                    if depth > 0 {
                        text.push_str(cdata);
                    }
                }
                RawEvent::Comment(_)
                | RawEvent::ProcessingInstruction { .. }
                | RawEvent::Declaration(_)
                | RawEvent::Doctype(_) => {}
            }
        }
        Ok(out)
    }

    fn generated_documents(seed: &[u8]) -> [String; 2] {
        [
            exemel_test_corpus::generate::xml_document(seed),
            exemel_test_corpus::generate::xml_document_with_prolog(seed),
        ]
    }

    fn assert_same_events<T: Debug + PartialEq>(
        context: &str,
        left_label: &str,
        left: &[T],
        right_label: &str,
        right: &[T],
        xml: &str,
    ) {
        if left == right {
            return;
        }
        let index = left
            .iter()
            .zip(right.iter())
            .position(|(left, right)| left != right)
            .unwrap_or_else(|| left.len().min(right.len()));
        panic!(
            "{context} at event {index}: {left_label}={:?}, {right_label}={:?}; lengths {} vs {}; XML:\n{xml}",
            left.get(index),
            right.get(index),
            left.len(),
            right.len()
        );
    }

    /// Merge adjacent [`EventSig::Text`] events into one. The in-memory [`StringEventReader`] coalesces a
    /// character-data run into a single `Text` event, while the bounded-memory [`IoEventReader`] may split
    /// the same run at internal read-chunk boundaries (coalescing across them would require
    /// buffering an unbounded run, defeating streaming). Their *logical* content is identical, so we
    /// compare coalesced streams.
    fn coalesce_text(events: Vec<EventSig>) -> Vec<EventSig> {
        let mut out: Vec<EventSig> = Vec::with_capacity(events.len());
        for ev in events {
            match (out.last_mut(), ev) {
                (Some(EventSig::Text(acc)), EventSig::Text(t)) => acc.push_str(&t),
                (_, ev) => out.push(ev),
            }
        }
        out
    }

    #[test]
    fn reader_and_read_reader_emit_identical_logical_events() {
        check!().with_type::<Vec<u8>>().for_each(|seed: &Vec<u8>| {
            for xml in generated_documents(seed) {
                let from_str = coalesce_text(collect_reader_events(&xml).unwrap_or_else(|err| {
                    panic!("StringEventReader rejected generated XML: {err:?}\n{xml}")
                }));
                let from_read =
                    coalesce_text(collect_read_reader_events(&xml).unwrap_or_else(|err| {
                        panic!("IoEventReader rejected generated XML: {err:?}\n{xml}")
                    }));
                // After coalescing adjacent Text events, the two front-ends must agree exactly: same
                // event kinds, names, attributes, and logical character data.
                assert_same_events(
                    "StringEventReader and IoEventReader diverged on logical events",
                    "IoEventReader",
                    &from_read,
                    "StringEventReader",
                    &from_str,
                    &xml,
                );
            }
        });
    }

    #[test]
    fn reader_and_raw_reader_agree_on_shared_skeleton() {
        check!().with_type::<Vec<u8>>().for_each(|seed: &Vec<u8>| {
            for xml in generated_documents(seed) {
                let reader = reader_shared_skeleton(&xml).unwrap_or_else(|err| {
                    panic!("StringEventReader rejected generated XML: {err:?}\n{xml}")
                });
                let raw = raw_shared_skeleton(&xml).unwrap_or_else(|err| {
                    panic!("RawReader rejected generated XML: {err:?}\n{xml}")
                });
                assert_same_events(
                    "StringEventReader and RawReader diverged on shared skeleton",
                    "RawReader",
                    &raw,
                    "StringEventReader",
                    &reader,
                    &xml,
                );
            }
        });
    }
}

#[cfg(test)]
mod test_encoding {
    //! Encoding-decoder unit tests.
    #![expect(
        clippy::unwrap_used,
        clippy::assertions_on_result_states,
        clippy::similar_names,
        reason = "test code"
    )]

    extern crate std;

    use std::borrow::Cow;
    use std::format;
    use std::prelude::rust_2024::*;
    use std::vec;

    use super::encoding::decode;

    fn utf16le(s: &str) -> Vec<u8> {
        let mut v = vec![0xFF, 0xFE];
        for u in s.encode_utf16() {
            v.extend_from_slice(&u.to_le_bytes());
        }
        v
    }

    #[test]
    fn utf16_bom_declaration_scanning_edges() {
        // A leading non-declaration PI and an unquoted encoding must not override the BOM.
        assert!(decode(&utf16le("<?pi x?><r/>")).is_ok());
        assert!(decode(&utf16le("<r>hi</r>")).is_ok());
        assert!(decode(&utf16le("<?xml version=\"1.0\" encoding=utf-16?><r/>")).is_ok());
    }

    #[test]
    fn encoding_sniffer_ignores_xml_prefixed_pi_targets() {
        let bytes = "<?xml-stylesheet encoding=\"iso-8859-1\"?><r>é</r>".as_bytes();
        assert_eq!(
            decode(bytes).unwrap().as_ref(),
            "<?xml-stylesheet encoding=\"iso-8859-1\"?><r>é</r>"
        );
    }

    #[test]
    fn utf8_borrowed() {
        assert!(matches!(decode(b"<a/>").unwrap(), Cow::Borrowed("<a/>")));
    }

    #[test]
    fn utf8_bom_stripped() {
        let mut v = vec![0xEF, 0xBB, 0xBF];
        v.extend_from_slice(b"<a/>");
        assert_eq!(decode(&v).unwrap(), "<a/>");
    }

    #[test]
    fn utf16le_decoded() {
        let mut v = vec![0xFF, 0xFE];
        for b in "<a/>".encode_utf16() {
            v.extend_from_slice(&b.to_le_bytes());
        }
        assert_eq!(decode(&v).unwrap(), "<a/>");
    }

    #[test]
    fn latin1_via_declaration() {
        let mut v = b"<?xml version='1.0' encoding='iso-8859-1'?><a>".to_vec();
        v.push(0xE9); // é in Latin-1
        v.extend_from_slice(b"</a>");
        let s = decode(&v).unwrap();
        assert!(s.contains('é'));
    }

    #[test]
    fn ascii_declaration_rejects_non_ascii_bytes() {
        // A declared us-ascii document must contain only bytes < 0x80.
        let mut v = b"<?xml version='1.0' encoding='us-ascii'?><a>".to_vec();
        v.push(0xE9); // non-ASCII byte
        v.extend_from_slice(b"</a>");
        assert!(decode(&v).is_err());
        // A pure-ASCII us-ascii document decodes fine.
        let ok = b"<?xml version='1.0' encoding='ascii'?><a>hi</a>";
        assert!(decode(ok).is_ok());
    }

    #[test]
    fn utf16be_and_bomless() {
        // BOM-less UTF-16BE (`\0<`).
        let mut be = vec![0xFE, 0xFF];
        for b in "<a/>".encode_utf16() {
            be.extend_from_slice(&b.to_be_bytes());
        }
        assert_eq!(decode(&be).unwrap(), "<a/>");

        // BOM-less detection from the first bytes.
        let mut bomless_le = Vec::new();
        for b in "<a/>".encode_utf16() {
            bomless_le.extend_from_slice(&b.to_le_bytes());
        }
        assert_eq!(decode(&bomless_le).unwrap(), "<a/>");
        let mut bomless_be = Vec::new();
        for b in "<a/>".encode_utf16() {
            bomless_be.extend_from_slice(&b.to_be_bytes());
        }
        assert_eq!(decode(&bomless_be).unwrap(), "<a/>");
    }

    #[test]
    fn windows1252_maps_all_high_bytes() {
        // Declare windows-1252 then include every 0x80..=0x9F byte in content.
        let mut v = b"<?xml version='1.0' encoding='windows-1252'?><a>".to_vec();
        v.extend(0x80u8..=0x9F);
        v.extend_from_slice(b"</a>");
        let s = decode(&v).unwrap();
        assert!(s.contains('\u{20AC}')); // 0x80 -> euro
        assert!(s.contains('\u{2122}')); // 0x99 -> trademark
    }

    #[test]
    fn encoding_error_paths() {
        // Odd-length UTF-16 is an error.
        let odd = vec![0xFF, 0xFE, 0x3C];
        assert!(decode(&odd).is_err());
        // Lone high surrogate is invalid UTF-16.
        let bad = vec![0xFF, 0xFE, 0x00, 0xD8];
        assert!(decode(&bad).is_err());
        // Invalid UTF-8 with no declaration/BOM.
        assert!(decode(&[0xFF, 0x28, 0x9C]).is_err());
    }

    #[test]
    fn declaration_detection_edge_cases() {
        // Leading PI that is not an XML declaration.
        assert!(decode(b"<?pi?><a/>").is_ok());
        // XML declaration without an encoding pseudo-attribute.
        assert!(decode(b"<?xml version='1.0'?><a/>").is_ok());
        // Unquoted encoding value is ignored.
        assert!(decode(b"<?xml encoding=utf-8?><a/>").is_ok());
        // Unknown encoding name is a fatal error (not a silent UTF-8 fallback).
        assert!(decode(b"<?xml encoding='mystery-enc'?><a/>").is_err());
        // Encoding value with no closing quote inside the declaration window.
        assert!(decode(b"<?xml encoding='utf?><a/>").is_ok());
        // utf-16 (generic) name detection.
        let mut v = b"".to_vec();
        for b in "<a/>".encode_utf16() {
            v.extend_from_slice(&b.to_le_bytes());
        }
        let mut with_bom = vec![0xFF, 0xFE];
        with_bom.extend_from_slice(&v);
        assert_eq!(decode(&with_bom).unwrap(), "<a/>");
    }

    #[test]
    fn declaration_encoding_no_close_quote_and_tiny_input() {
        // `encoding=` present with an unterminated quote.
        assert!(decode(b"<?xml encoding=\"oops?><a/>").is_ok());
        // Input shorter than the `?>` needle.
        assert!(decode(b"<").is_ok());
        assert!(decode(b"").is_ok());
    }

    #[test]
    fn invalid_utf16_and_declaration_edges() {
        // UTF-16LE BOM followed by a lone high surrogate is invalid.
        let bad = vec![0xFF, 0xFE, 0x00, 0xD8];
        assert!(decode(&bad).is_err());
        // A `<?xml` prefix with no closing `?>` in the sniff window yields no declared encoding
        // (falls back to UTF-8) rather than erroring.
        let no_close = b"<?xml version='1.0' encoding='utf-8'"; // truncated, no ?>
        assert!(decode(no_close).is_ok());
        // Content that does not start with an XML declaration decodes as UTF-8.
        assert_eq!(decode(b"<a/>").unwrap(), "<a/>");
    }

    #[test]
    fn windows1251_cyrillic_via_encoding_rs() {
        let mut v = br#"<?xml version="1.0" encoding="windows-1251"?><r>"#.to_vec();
        v.push(0xC0); // windows-1251 0xC0 -> U+0410 CYRILLIC CAPITAL LETTER A
        v.extend_from_slice(b"</r>");
        let s = decode(&v).unwrap();
        assert!(s.contains('\u{0410}'), "decoded: {s:?}");
    }

    #[test]
    fn shift_jis_japanese_via_encoding_rs() {
        let mut v = br#"<?xml version="1.0" encoding="shift_jis"?><r>"#.to_vec();
        v.extend_from_slice(&[0x82, 0xA0]); // Shift-JIS -> U+3042 HIRAGANA LETTER A
        v.extend_from_slice(b"</r>");
        let s = decode(&v).unwrap();
        assert!(s.contains('\u{3042}'), "decoded: {s:?}");
    }

    #[test]
    fn iso_8859_5_and_koi8r_resolve() {
        for label in ["iso-8859-5", "koi8-r", "gbk", "big5", "euc-jp"] {
            let xml = format!(r#"<?xml version="1.0" encoding="{label}"?><r/>"#);
            assert!(
                decode(xml.as_bytes()).is_ok(),
                "label {label} should resolve"
            );
        }
    }

    #[test]
    fn unknown_encoding_label_errors() {
        let v = br#"<?xml version="1.0" encoding="totally-not-real"?><r/>"#;
        assert!(decode(v).is_err());
    }

    #[test]
    fn malformed_legacy_bytes_rejected_strictly() {
        // A lone Shift-JIS lead byte followed by an invalid trail must be a fatal error, not U+FFFD.
        let mut v = br#"<?xml version="1.0" encoding="shift_jis"?><r>"#.to_vec();
        v.push(0x82); // incomplete: next byte '<' (0x3C) is not a valid trail
        v.extend_from_slice(b"</r>");
        assert!(decode(&v).is_err());
    }

    #[test]
    fn encoding_substring_in_other_pseudo_attr_is_not_matched() {
        // A pseudo-attribute whose *name* merely contains "encoding" (e.g. `data-encoding`) must not
        // be mistaken for the real `encoding` declaration; the document is decoded as UTF-8.
        let mut v = b"<?xml version='1.0' data-encoding='iso-8859-1'?><a>".to_vec();
        v.extend_from_slice("\u{e9}".as_bytes()); // é as UTF-8 (0xC3 0xA9)
        v.extend_from_slice(b"</a>");
        let s = decode(&v).unwrap();
        assert!(s.contains("<a>\u{e9}</a>"), "decoded: {s}");
    }

    #[test]
    fn real_encoding_attr_still_detected_after_version() {
        let mut v = b"<?xml version='1.0' encoding='iso-8859-1'?><a>".to_vec();
        v.push(0xE9); // é in Latin-1 (single byte)
        v.extend_from_slice(b"</a>");
        let s = decode(&v).unwrap();
        assert!(s.contains("<a>\u{e9}</a>"), "decoded: {s}");
    }

    #[test]
    fn decode_rejects_bomless_utf16_with_inconsistent_declaration() {
        let bytes: Vec<u8> = "<?xml version='1.0' encoding='utf-8'?><r/>"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();

        assert!(decode(&bytes).is_err());
    }

    #[test]
    fn decode_rejects_every_fixed_utf16_encoding_with_a_utf8_declaration() {
        let text = "<?xml version='1.0' encoding='utf-8'?><r/>";

        let mut little_endian_bom = vec![0xFF, 0xFE];
        little_endian_bom.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        assert!(decode(&little_endian_bom).is_err());

        let big_endian_bomless: Vec<u8> = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
        assert!(decode(&big_endian_bomless).is_err());
    }

    #[test]
    fn decode_does_not_treat_long_utf8_declaration_as_bom_implied() {
        let xml = format!("<?xml{} encoding='latin1'?><r/>", " ".repeat(401));

        assert!(decode(xml.as_bytes()).is_ok());
    }
}

#[cfg(test)]
mod test_mutation_regressions {
    #![expect(
        clippy::format_collect,
        clippy::panic,
        clippy::single_element_loop,
        clippy::too_many_lines,
        clippy::unwrap_used,
        reason = "test code"
    )]
    //! Regression tests for parser invariants that are easy to break at buffer boundaries.

    extern crate std;

    use super::test_resource_reader::ResourceReader;
    use crate as exemel;
    use crate::ErrorCategory;
    use crate::QName;
    use crate::model::XmlText;
    use crate::{
        reader::{PushReader, PushReaderStep},
        reader::{RawEvent, RawReader},
        stream::adapters::StringEventReader,
        stream::{DtdPolicy, ReaderOptions},
    };
    use exemel::Error;
    use exemel::XmlEvent;
    use std::prelude::rust_2024::*;
    use std::{format, panic, vec};

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum ErrorClass {
        UnexpectedEof,
        MalformedTag,
        MismatchedEndTag,
        UndeclaredPrefix,
        DuplicateAttribute,
        InvalidChar,
        InvalidEncoding,
        EntityLimitExceeded,
        InvalidEntityReference,
        InvalidXmlDeclaration,
        InvalidName,
        DepthLimitExceeded,
        NotSingleRoot,
        MalformedDoctype,
        DtdProhibited,
        WellFormedness,
        XInclude,
        CapacityExceeded,
        ResourceLimit,
    }

    fn classify(error: &Error) -> ErrorClass {
        use ErrorClass::*;
        type Predicate = (fn(&Error) -> bool, ErrorClass);
        let predicates: &[Predicate] = &[
            (Error::is_unexpected_eof, UnexpectedEof),
            (Error::is_malformed_tag, MalformedTag),
            (Error::is_mismatched_end_tag, MismatchedEndTag),
            (Error::is_undeclared_prefix, UndeclaredPrefix),
            (Error::is_duplicate_attribute, DuplicateAttribute),
            (Error::is_invalid_char, InvalidChar),
            (Error::is_invalid_encoding, InvalidEncoding),
            (Error::is_entity_limit_exceeded, EntityLimitExceeded),
            (Error::is_invalid_entity_reference, InvalidEntityReference),
            (Error::is_invalid_xml_declaration, InvalidXmlDeclaration),
            (Error::is_invalid_name, InvalidName),
            (Error::is_depth_limit_exceeded, DepthLimitExceeded),
            (Error::is_not_single_root, NotSingleRoot),
            (Error::is_malformed_doctype, MalformedDoctype),
            (Error::is_dtd_prohibited, DtdProhibited),
            (Error::is_well_formedness, WellFormedness),
            (Error::is_xinclude, XInclude),
            (Error::is_capacity_exceeded, CapacityExceeded),
            (
                |error| {
                    error.category() == ErrorCategory::ResourceLimit
                        && !error.is_entity_limit_exceeded()
                        && !error.is_depth_limit_exceeded()
                        && !error.is_capacity_exceeded()
                },
                ResourceLimit,
            ),
        ];
        let mut matches = predicates
            .iter()
            .filter_map(|&(predicate, class)| predicate(error).then_some(class));
        let class = matches
            .next()
            .unwrap_or_else(|| panic!("unclassified parser error: {error:?}"));
        assert!(
            matches.next().is_none(),
            "ambiguous parser error classification: {error:?}"
        );
        class
    }

    fn event_kind(event: &XmlEvent<'static>) -> String {
        match event {
            XmlEvent::StartDocument { declaration } => {
                format!("start-document:{}", declaration.is_some())
            }
            XmlEvent::EndDocument => "end-document".into(),
            XmlEvent::StartElement {
                name,
                attributes,
                namespaces,
                empty,
                ..
            } => format!(
                "start:{name:?}:attrs={}:ns={}:empty={empty}",
                attributes.len(),
                namespaces.len()
            ),
            XmlEvent::EndElement { name, .. } => format!("end:{name:?}"),
            XmlEvent::Text(text) => format!("text:{}", text.as_str()),
            XmlEvent::EntityReference(name) => format!("entity:{}", name.as_str()),
            XmlEvent::CData(text) => format!("cdata:{}", text.as_str()),
            XmlEvent::Comment(text) => format!("comment:{}", text.as_str()),
            XmlEvent::ProcessingInstruction { target, data } => {
                format!("pi:{}:{}", target.as_str(), data.as_str())
            }
            XmlEvent::Doctype(info) => format!("doctype:{}", info.name.as_str()),
        }
    }

    fn events_in_chunks(xml: &str, chunk_size: usize) -> Result<Vec<String>, ErrorClass> {
        let mut reader = PushReader::with_options(&ReaderOptions::default());
        let mut buffer = String::new();
        let mut remaining = xml;
        let mut events = Vec::new();

        loop {
            let complete = remaining.is_empty();
            loop {
                match reader.next_owned_event(&buffer, complete) {
                    PushReaderStep::Event(event) => events.push(event_kind(&event)),
                    PushReaderStep::NeedMore => break,
                    PushReaderStep::Eof => return Ok(events),
                    PushReaderStep::Error(error) => return Err(classify(&error)),
                    PushReaderStep::NeedResource(_) => panic!("unexpected resource request"),
                }
            }

            assert!(!complete, "complete input must produce EOF or an error");
            let mut end = chunk_size.min(remaining.len());
            while end < remaining.len() && !remaining.is_char_boundary(end) {
                end += 1;
            }
            let (next, rest) = remaining.split_at(end);
            buffer.push_str(next);
            remaining = rest;
        }
    }

    fn first_error_detail(xml: &str, options: ReaderOptions) -> (ErrorClass, Option<String>) {
        let mut reader = StringEventReader::from_str_with_options(xml, &options);
        loop {
            match reader.next_raw_event() {
                Some(Ok(_)) => {}
                Some(Err(error)) => {
                    return (
                        classify(&error),
                        error.context().map(std::borrow::ToOwned::to_owned),
                    );
                }
                None => panic!("{xml:?} unexpectedly parsed without error"),
            }
        }
    }

    fn first_resolved_error_detail(
        xml: &str,
        options: ReaderOptions,
        resource: &'static str,
    ) -> (ErrorClass, Option<String>) {
        let mut reader = ResourceReader::new(xml, &options, |_, _| Some(resource.into()));
        loop {
            match reader.next_event() {
                Some(Ok(_)) => {}
                Some(Err(error)) => {
                    return (
                        classify(&error),
                        error.context().map(std::borrow::ToOwned::to_owned),
                    );
                }
                None => panic!("{xml:?} unexpectedly parsed without error"),
            }
        }
    }

    #[test]
    fn every_utf8_safe_split_preserves_a_rich_event_stream() {
        let xml = concat!(
            "<?xml version='1.0'?>",
            "<!DOCTYPE r [<!ENTITY e 'expanded'>]>",
            "<r xmlns='urn:default' xmlns:p='urn:pref' a='1 &amp; 2'>",
            "pré&e;<![CDATA[<raw>]]><!--comment--><?pi payload?><p:c/>",
            "</r>"
        );
        let whole = events_in_chunks(xml, xml.len()).unwrap();

        for split in 1..=xml.len() {
            if xml.is_char_boundary(split) {
                assert_eq!(
                    events_in_chunks(xml, split).unwrap(),
                    whole,
                    "chunk size {split} changed the event stream"
                );
            }
        }
    }

    #[test]
    fn every_utf8_safe_split_preserves_the_same_failure_kind() {
        let cases = [
            "<r a='unterminated>",
            "<r><!-- unterminated",
            "<r><![CDATA[unterminated",
            "<r>&#x110000;</r>",
            "<r><a></r>",
            "<!DOCTYPE r [<!ENTITY e 'x'>]<r>&missing;</r>",
        ];

        for xml in cases {
            let expected = events_in_chunks(xml, xml.len());
            assert!(expected.is_err(), "{xml} must be rejected");
            for split in 1..=xml.len() {
                if xml.is_char_boundary(split) {
                    assert_eq!(
                        events_in_chunks(xml, split),
                        expected,
                        "{xml:?} changed failure kind at chunk size {split}"
                    );
                }
            }
        }
    }

    #[test]
    fn raw_reader_keeps_quoted_delimiters_and_declaration_nesting_structural() {
        let xml = concat!(
            "<?xml version='1.0'?>",
            "<!DOCTYPE root [<!ENTITY e 'a > b'>]>",
            "<root a='> /' b=\"&amp;\"><child/></root>"
        );
        let events: Vec<_> = RawReader::new(xml)
            .map(|step| step.expect("well-formed raw token"))
            .collect();

        assert!(matches!(events[0], RawEvent::Declaration(decl) if decl.contains("version='1.0'")));
        assert!(matches!(events[1], RawEvent::Doctype(decl) if decl.contains("a > b")));
        let RawEvent::StartElement {
            name, attrs, empty, ..
        } = events[2]
        else {
            panic!("expected root start");
        };
        assert_eq!(name, "root");
        assert!(!empty);
        assert_eq!(attrs.get("a"), Some("> /"));
        assert_eq!(attrs.get("b"), Some("&amp;"));
        assert!(matches!(
            events[3],
            RawEvent::StartElement {
                name: "child",
                empty: true,
                ..
            }
        ));
        assert_eq!(events[4], RawEvent::EndElement { name: "root" });

        let mut semantic = StringEventReader::from_str(xml);
        let mut text = String::new();
        while let Some(event) = semantic.next_raw_event() {
            if let XmlEvent::Text(value) = event.unwrap() {
                text.push_str(value.as_str());
            }
        }
        assert_eq!((text).len(), 0);
    }

    #[test]
    fn strict_mode_rejects_a_stray_end_tag_that_recovery_drops() {
        let input = "<root></root></stray>";

        let mut strict = StringEventReader::from_str(input);
        let strict_error = loop {
            match strict.next_raw_event() {
                Some(Ok(_)) => {}
                Some(Err(error)) => break classify(&error),
                None => panic!("strict parsing accepted a stray end tag"),
            }
        };
        assert_eq!(strict_error, ErrorClass::MismatchedEndTag);

        let mut recovering = StringEventReader::from_str_with_options(
            input,
            &ReaderOptions::default().with_recover(true),
        );
        let mut events = Vec::new();
        while let Some(event) = recovering.next_raw_event() {
            match event {
                Ok(event) => events.push(event_kind(&event)),
                Err(error) => panic!("recovery rejected a stray end tag: {error}"),
            }
        }
        assert_eq!(events.len(), 4);
        assert_eq!(events[0], "start-document:false");
        assert_eq!(events[3], "end-document");

        let mut junk = StringEventReader::from_str_with_options(
            "<root></root ignored>",
            &ReaderOptions::default().with_recover(true),
        );
        let mut recovered = Vec::new();
        while let Some(event) = junk.next_raw_event() {
            recovered.push(event_kind(&event.unwrap()));
        }
        assert_eq!(recovered.len(), 4);
        assert_eq!(
            recovered.first().map(String::as_str),
            Some("start-document:false")
        );
        assert!(recovered[1].starts_with("start:"));
        assert!(recovered[2].starts_with("end:"));
        assert_eq!(recovered.last().map(String::as_str), Some("end-document"));
    }

    #[test]
    fn simple_start_tag_forms_preserve_empty_and_attribute_structure() {
        for (xml, empty, attribute_count) in [
            ("<plain></plain>", false, 0),
            ("<plain \t></plain>", false, 0),
            ("<plain                    ></plain>", false, 0),
            ("<plain/>", true, 0),
            ("<plain a='one' b = \"two\"/>", true, 2),
        ] {
            let mut reader = StringEventReader::from_str(xml);
            assert!(matches!(
                reader.next_raw_event(),
                Some(Ok(XmlEvent::StartDocument { .. }))
            ));
            let start = match reader.next_raw_event() {
                Some(Ok(XmlEvent::StartElement {
                    empty, attributes, ..
                })) => (empty, attributes.len()),
                Some(Ok(_)) => panic!("expected an element start for {xml:?}"),
                Some(Err(error)) => panic!("failed to parse {xml:?}: {error}"),
                None => panic!("missing element start for {xml:?}"),
            };
            assert_eq!(start, (empty, attribute_count), "{xml:?}");
            assert!(matches!(
                reader.next_raw_event(),
                Some(Ok(XmlEvent::EndElement { .. }))
            ));
            assert!(matches!(
                reader.next_raw_event(),
                Some(Ok(XmlEvent::EndDocument))
            ));
            assert!(reader.next_raw_event().is_none());
        }
    }

    #[test]
    fn simple_attribute_fast_path_keeps_limits_and_duplicate_checks_exact() {
        let attributes = (0..17)
            .map(|index| format!(" a{index}='{index}'"))
            .collect::<String>();
        let xml = format!("<r{attributes}/>");
        let mut reader = StringEventReader::from_str(&xml);
        assert!(matches!(
            reader.next_raw_event(),
            Some(Ok(XmlEvent::StartDocument { .. }))
        ));
        match reader.next_raw_event() {
            Some(Ok(XmlEvent::StartElement {
                attributes, empty, ..
            })) => {
                assert!(empty);
                assert_eq!(attributes.len(), 17);
                assert_eq!(attributes[0].value.as_str(), "0");
                assert_eq!(attributes[16].value.as_str(), "16");
            }
            Some(Ok(_)) => panic!("expected start element"),
            Some(Err(error)) => panic!("17 simple attributes were rejected: {error}"),
            None => panic!("missing start element"),
        }

        for xml in [
            "<r a='1' a='2'/>",
            "<r a='1' b='2' c='3' d='4' e='5' f='6' g='7' h='8' i='9' j='10' k='11' l='12' m='13' n='14' o='15' p='16' q='17' a='again'/>",
        ] {
            assert_eq!(
                events_in_chunks(xml, xml.len()),
                Err(ErrorClass::DuplicateAttribute),
                "{xml:?}"
            );
        }

        for xml in ["<r a='\u{1f}'/>"] {
            assert!(
                events_in_chunks(xml, xml.len()).is_err(),
                "{xml:?} must be rejected"
            );
        }
    }

    #[test]
    fn generic_start_tag_path_preserves_namespace_and_indexed_duplicate_invariants() {
        let mut reader = StringEventReader::from_str(
            "<r xmlns='urn:default' xmlns:p='urn:pref' xml:space='preserve' p:a='v'> x </r>",
        );
        assert!(matches!(
            reader.next_raw_event(),
            Some(Ok(XmlEvent::StartDocument { .. }))
        ));
        match reader.next_raw_event() {
            Some(Ok(XmlEvent::StartElement {
                attributes,
                namespaces,
                empty,
                ..
            })) => {
                assert!(!empty);
                assert_eq!(namespaces.len(), 2);
                assert_eq!(attributes.len(), 2);
                assert_eq!(attributes[0].value.as_str(), "preserve");
                assert_eq!(attributes[1].value.as_str(), "v");
            }

            Some(Ok(_)) => panic!("expected namespaced start element"),
            Some(Err(error)) => panic!("namespaced start was rejected: {error}"),
            None => panic!("missing namespaced start element"),
        }
        assert!(matches!(
            reader.next_raw_event(),
            Some(Ok(XmlEvent::Text(text))) if text.as_str() == " x "
        ));

        let attributes = (0..17)
            .map(|index| format!(" a{index}='{index}'"))
            .collect::<String>();
        let duplicate = format!("<r xmlns:p='urn:pref'{attributes} a0='again'/>");
        assert_eq!(
            events_in_chunks(&duplicate, duplicate.len()),
            Err(ErrorClass::DuplicateAttribute)
        );

        let duplicate_namespace = format!("<r xmlns:p='urn:pref'{attributes} xmlns:p='other'/>");
        assert_eq!(
            events_in_chunks(&duplicate_namespace, duplicate_namespace.len()),
            Err(ErrorClass::DuplicateAttribute)
        );
    }

    #[test]
    fn generic_start_tag_recovery_namespace_and_depth_boundaries_are_exact() {
        let options = ReaderOptions::default().with_recover(true);
        for xml in ["<r /x='one'/>", "<r ~x='one'/>"] {
            let mut reader = StringEventReader::from_str_with_options(xml, &options);
            assert!(matches!(
                reader.next_raw_event(),
                Some(Ok(XmlEvent::StartDocument { .. }))
            ));
            match reader.next_raw_event() {
                Some(Ok(XmlEvent::StartElement { attributes, .. })) => {
                    assert_eq!(attributes.len(), 1, "{xml:?}");
                    assert_eq!(attributes[0].value.as_str(), "one", "{xml:?}");
                }
                Some(Ok(_)) => panic!("expected recovered start element for {xml:?}"),
                Some(Err(error)) => panic!("recovery rejected {xml:?}: {error}"),
                None => panic!("missing recovered start element for {xml:?}"),
            }
        }

        let mut namespaces = StringEventReader::from_str("<r xmlns:a='u' xmlns:b='v'/>");
        assert!(matches!(
            namespaces.next_raw_event(),
            Some(Ok(XmlEvent::StartDocument { .. }))
        ));
        assert!(matches!(
            namespaces.next_raw_event(),
            Some(Ok(XmlEvent::StartElement {
                namespaces,
                attributes,
                empty: true,
                ..
            })) if namespaces.len() == 2 && attributes.is_empty()
        ));

        let mut limited = StringEventReader::from_str_with_options(
            "<r xmlns:p='u'><p:c/></r>",
            &ReaderOptions::default().with_max_depth(1),
        );
        let depth_error = loop {
            match limited.next_raw_event() {
                Some(Ok(_)) => {}
                Some(Err(error)) => break classify(&error),
                None => panic!("expected depth-limit error"),
            }
        };
        assert_eq!(depth_error, ErrorClass::DepthLimitExceeded);

        let mut namespace_disabled = StringEventReader::from_str_with_options(
            "<r xmlns='urn:still-an-attribute'/>",
            &ReaderOptions::default().with_namespaces(false),
        );
        assert!(matches!(
            namespace_disabled.next_raw_event(),
            Some(Ok(XmlEvent::StartDocument { .. }))
        ));
        assert!(matches!(
            namespace_disabled.next_raw_event(),
            Some(Ok(XmlEvent::StartElement {
                attributes,
                namespaces,
                empty: true,
                ..
            })) if attributes.len() == 1 && namespaces.is_empty()
        ));

        let mut spaced = StringEventReader::from_str("<r xmlns:p = 'urn:p' p:a = 'v'/>");
        assert!(matches!(
            spaced.next_raw_event(),
            Some(Ok(XmlEvent::StartDocument { .. }))
        ));
        assert!(matches!(
            spaced.next_raw_event(),
            Some(Ok(XmlEvent::StartElement {
                attributes,
                namespaces,
                empty: true,
                ..
            })) if namespaces.len() == 1
                && attributes.len() == 1
                && attributes[0].value.as_str() == "v"
        ));

        let dtd =
            "<!DOCTYPE r [<!ELEMENT r ANY><!ELEMENT p:a EMPTY><!ATTLIST r xmlns:p CDATA 'urn:p'>]>";
        let disabled_document = format!("{dtd}<r/>");
        let mut defaults_disabled = StringEventReader::from_str_with_options(
            &disabled_document,
            &ReaderOptions::default()
                .with_dtd(DtdPolicy::Validate)
                .with_namespaces(false),
        );
        assert!(matches!(
            defaults_disabled.next_raw_event(),
            Some(Ok(XmlEvent::StartDocument { .. }))
        ));
        assert!(matches!(
            defaults_disabled.next_raw_event(),
            Some(Ok(XmlEvent::Doctype(_)))
        ));
        assert!(matches!(
            defaults_disabled.next_raw_event(),
            Some(Ok(XmlEvent::StartElement {
                attributes,
                namespaces,
                empty: true,
                ..
            })) if attributes.len() == 1 && namespaces.is_empty()
        ));

        let enabled_document = format!("{dtd}<r><p:a/></r>");
        let mut defaults_enabled = StringEventReader::from_str_with_options(
            &enabled_document,
            &ReaderOptions::default().with_dtd(DtdPolicy::Validate),
        );
        let mut starts = 0;
        while let Some(event) = defaults_enabled.next_raw_event() {
            match event {
                Ok(XmlEvent::StartElement { namespaces, .. }) => {
                    starts += 1;
                    if starts == 1 {
                        assert_eq!(namespaces.len(), 1);
                    }
                }
                Ok(_) => {}
                Err(error) => panic!("default namespace declaration was not applied: {error}"),
            }
        }
        assert_eq!(starts, 2);
    }

    #[test]
    fn parser_diagnostic_contexts_are_exact() {
        let validate = ReaderOptions::default().with_dtd(DtdPolicy::Validate);
        let process = ReaderOptions::default().with_dtd(DtdPolicy::Parse);
        let prohibit = ReaderOptions::default().with_dtd(DtdPolicy::Prohibit);
        let cases = [
            (
                "missing root",
                "",
                process,
                ErrorClass::NotSingleRoot,
                "no root element",
            ),
            (
                "CDATA before root",
                "<![CDATA[x]]><r/>",
                process,
                ErrorClass::WellFormedness,
                "CDATA outside root",
            ),
            (
                "text before root",
                "x<r/>",
                process,
                ErrorClass::WellFormedness,
                "character data outside the root element",
            ),
            (
                "reserved PI target",
                "<r><?xml data?></r>",
                process,
                ErrorClass::MalformedTag,
                "reserved PI target 'xml'",
            ),
            (
                "colon in PI target",
                "<r><?p:q data?></r>",
                process,
                ErrorClass::WellFormedness,
                "colon in PI target",
            ),
            (
                "missing PI whitespace",
                "<r><?pi=data?></r>",
                process,
                ErrorClass::MalformedTag,
                "missing space after PI target",
            ),
            (
                "double hyphen in comment",
                "<r><!--a--b--></r>",
                process,
                ErrorClass::MalformedTag,
                "'--' in comment",
            ),
            (
                "DOCTYPE mismatch",
                "<!DOCTYPE expected><actual/>",
                validate,
                ErrorClass::WellFormedness,
                "root element does not match the DOCTYPE name",
            ),
            (
                "validation without DTD",
                "<r/>",
                validate,
                ErrorClass::WellFormedness,
                "document is not valid: no DTD",
            ),
            (
                "undeclared element",
                "<!DOCTYPE r [<!ELEMENT r ANY>]><r><child/></r>",
                validate,
                ErrorClass::WellFormedness,
                "element type is not declared",
            ),
            (
                "wrong element content",
                "<!DOCTYPE r [<!ELEMENT r (a)><!ELEMENT a EMPTY>]><r/>",
                validate,
                ErrorClass::WellFormedness,
                "element content does not match its declared content model",
            ),
            (
                "text in EMPTY",
                "<!DOCTYPE r [<!ELEMENT r EMPTY>]><r>x</r>",
                validate,
                ErrorClass::WellFormedness,
                "character data in an EMPTY element",
            ),
            (
                "text in element content",
                "<!DOCTYPE r [<!ELEMENT r (a)><!ELEMENT a EMPTY>]><r>x<a/></r>",
                validate,
                ErrorClass::WellFormedness,
                "character data not allowed in element content",
            ),
            (
                "required attribute",
                "<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r a CDATA #REQUIRED>]><r/>",
                validate,
                ErrorClass::WellFormedness,
                "required attribute is missing",
            ),
            (
                "fixed attribute",
                "<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r a CDATA #FIXED 'x'>]><r a='y'/>",
                validate,
                ErrorClass::WellFormedness,
                "attribute does not match its #FIXED value",
            ),
            (
                "undeclared attribute",
                "<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r a CDATA #IMPLIED>]><r b='x'/>",
                validate,
                ErrorClass::WellFormedness,
                "attribute is not declared",
            ),
            (
                "invalid ID",
                "<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r id ID #REQUIRED>]><r id='a b'/>",
                validate,
                ErrorClass::WellFormedness,
                "ID value is not a valid name",
            ),
            (
                "duplicate ID",
                "<!DOCTYPE r [<!ELEMENT r (c,c)><!ELEMENT c EMPTY><!ATTLIST c id ID #REQUIRED>]><r><c id='x'/><c id='x'/></r>",
                validate,
                ErrorClass::WellFormedness,
                "duplicate ID value",
            ),
            (
                "invalid IDREF",
                "<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r ref IDREF #REQUIRED>]><r ref='a b'/>",
                validate,
                ErrorClass::WellFormedness,
                "IDREF value is not a valid name",
            ),
            (
                "empty IDREFS",
                "<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r refs IDREFS #REQUIRED>]><r refs=''/>",
                validate,
                ErrorClass::WellFormedness,
                "IDREFS value is empty",
            ),
            (
                "invalid IDREFS",
                "<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r refs IDREFS #REQUIRED>]><r refs='valid 1bad'/>",
                validate,
                ErrorClass::WellFormedness,
                "IDREFS value is not a valid name",
            ),
            (
                "unresolved IDREF",
                "<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r ref IDREF #REQUIRED>]><r ref='missing'/>",
                validate,
                ErrorClass::WellFormedness,
                "IDREF does not match any declared ID",
            ),
            (
                "undeclared ENTITY",
                "<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r e ENTITY #REQUIRED>]><r e='missing'/>",
                validate,
                ErrorClass::WellFormedness,
                "ENTITY attribute references an undeclared unparsed entity",
            ),
            (
                "undeclared ENTITIES",
                "<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r e ENTITIES #REQUIRED>]><r e='one two'/>",
                validate,
                ErrorClass::WellFormedness,
                "ENTITIES attribute references an undeclared unparsed entity",
            ),
            (
                "invalid NMTOKEN",
                "<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r n NMTOKEN #REQUIRED>]><r n=''/>",
                validate,
                ErrorClass::WellFormedness,
                "NMTOKEN attribute value is not a valid name token",
            ),
            (
                "empty NMTOKENS",
                "<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r n NMTOKENS #REQUIRED>]><r n=''/>",
                validate,
                ErrorClass::WellFormedness,
                "NMTOKENS attribute value is empty",
            ),
            (
                "bad enumeration",
                "<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r n (a|b) #REQUIRED>]><r n='c'/>",
                validate,
                ErrorClass::WellFormedness,
                "attribute value is not an allowed enumeration token",
            ),
            (
                "bad NOTATION value",
                "<!DOCTYPE r [<!ELEMENT r EMPTY><!NOTATION n SYSTEM 'n'><!ATTLIST r a NOTATION (n) #REQUIRED>]><r a='other'/>",
                validate,
                ErrorClass::WellFormedness,
                "attribute value is not an allowed enumeration token",
            ),
            (
                "second root",
                "<r/><s/>",
                process,
                ErrorClass::NotSingleRoot,
                "second root element",
            ),
            (
                "missing attribute whitespace",
                "<r a='1'b='2'/>",
                process,
                ErrorClass::MalformedTag,
                "missing whitespace before attribute",
            ),
            (
                "less-than in attribute",
                "<r a='<'/>",
                process,
                ErrorClass::MalformedTag,
                "'<' in attribute value",
            ),
            (
                "reserved xmlns prefix",
                "<r xmlns:xmlns='urn:x'/>",
                process,
                ErrorClass::WellFormedness,
                "the 'xmlns' prefix must not be declared",
            ),
            (
                "wrong xml prefix URI",
                "<r xmlns:xml='urn:x'/>",
                process,
                ErrorClass::WellFormedness,
                "the 'xml' prefix must bind to the XML namespace",
            ),
            (
                "XML URI on another prefix",
                "<r xmlns:p='http://www.w3.org/XML/1998/namespace'/>",
                process,
                ErrorClass::WellFormedness,
                "the XML namespace may only bind to the 'xml' prefix",
            ),
            (
                "xmlns URI bound",
                "<r xmlns:p='http://www.w3.org/2000/xmlns/'/>",
                process,
                ErrorClass::WellFormedness,
                "the xmlns namespace must not be bound to a prefix",
            ),
            (
                "empty prefixed namespace",
                "<r xmlns:p=''/>",
                process,
                ErrorClass::WellFormedness,
                "empty namespace name for prefix",
            ),
            (
                "reserved default namespace",
                "<r xmlns='http://www.w3.org/XML/1998/namespace'/>",
                process,
                ErrorClass::WellFormedness,
                "reserved namespace used as the default namespace",
            ),
            (
                "DTD prohibited",
                "<!DOCTYPE r><r/>",
                prohibit,
                ErrorClass::DtdProhibited,
                "DTD processing is prohibited",
            ),
            (
                "DOCTYPE after root",
                "<r/><!DOCTYPE r>",
                process,
                ErrorClass::MalformedDoctype,
                "DOCTYPE after root",
            ),
            (
                "duplicate DOCTYPE",
                "<!DOCTYPE r><!DOCTYPE r><r/>",
                process,
                ErrorClass::MalformedDoctype,
                "duplicate DOCTYPE",
            ),
            (
                "illegal public identifier",
                "<!DOCTYPE r PUBLIC '[' 'system'><r/>",
                process,
                ErrorClass::MalformedDoctype,
                "illegal character in public identifier",
            ),
            (
                "conditional section in internal subset",
                "<!DOCTYPE r [<![IGNORE[x]]>]><r/>",
                process,
                ErrorClass::MalformedDoctype,
                "conditional section in internal subset",
            ),
            (
                "unknown DTD declaration",
                "<!DOCTYPE r [<!BOGUS x>]><r/>",
                process,
                ErrorClass::MalformedDoctype,
                "unknown markup declaration",
            ),
            (
                "unexpected DTD character",
                "<!DOCTYPE r [x]><r/>",
                process,
                ErrorClass::MalformedDoctype,
                "unexpected character in DTD",
            ),
            (
                "parameter entity missing semicolon",
                "<!DOCTYPE r [%missing]><r/>",
                process,
                ErrorClass::MalformedDoctype,
                "PE reference missing ';'",
            ),
            (
                "colon in entity name",
                "<!DOCTYPE r [<!ENTITY a:b 'x'>]><r/>",
                validate,
                ErrorClass::WellFormedness,
                "colon in entity name",
            ),
            (
                "missing NDATA whitespace",
                "<!DOCTYPE r [<!NOTATION n SYSTEM 'n'><!ENTITY e SYSTEM 'e'NDATA n>]><r/>",
                process,
                ErrorClass::MalformedDoctype,
                "whitespace required before NDATA",
            ),
            (
                "malformed entity declaration",
                "<!DOCTYPE r [<!ENTITY e 'x' junk>]><r/>",
                process,
                ErrorClass::MalformedDoctype,
                "malformed entity declaration",
            ),
            (
                "colon in notation name",
                "<!DOCTYPE r [<!NOTATION a:b SYSTEM 'n'>]><r/>",
                validate,
                ErrorClass::WellFormedness,
                "colon in notation name",
            ),
            (
                "malformed notation declaration",
                "<!DOCTYPE r [<!NOTATION n SYSTEM 'n' junk>]><r/>",
                process,
                ErrorClass::MalformedDoctype,
                "malformed notation declaration",
            ),
            (
                "notation external id keyword",
                "<!DOCTYPE r [<!NOTATION n OTHER 'n'>]><r/>",
                process,
                ErrorClass::MalformedDoctype,
                "expected SYSTEM or PUBLIC",
            ),
            (
                "unterminated entity reference",
                "<!DOCTYPE r [<!ENTITY e '&amp'>]><r/>",
                process,
                ErrorClass::MalformedDoctype,
                "unterminated reference in entity value",
            ),
            (
                "invalid entity reference",
                "<!DOCTYPE r [<!ENTITY e '&#xZZ;'>]><r/>",
                process,
                ErrorClass::MalformedDoctype,
                "invalid reference in entity value",
            ),
            (
                "PE in internal entity value",
                "<!DOCTYPE r [<!ENTITY e '%p;'>]><r/>",
                process,
                ErrorClass::MalformedDoctype,
                "PE reference in internal-subset entity value",
            ),
            (
                "invalid attribute type",
                "<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r a BOGUS #IMPLIED>]><r/>",
                process,
                ErrorClass::MalformedDoctype,
                "invalid attribute type",
            ),
            (
                "illegal default for ID",
                "<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r id ID 'x'>]><r/>",
                validate,
                ErrorClass::WellFormedness,
                "an ID attribute must be declared #IMPLIED or #REQUIRED",
            ),
            (
                "two ID attributes",
                "<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r a ID #IMPLIED b ID #IMPLIED>]><r/>",
                validate,
                ErrorClass::WellFormedness,
                "an element type may have at most one ID attribute",
            ),
            (
                "illegal typed default",
                "<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r a (x|y) 'z'>]><r/>",
                validate,
                ErrorClass::WellFormedness,
                "default attribute value is not legal for its declared type",
            ),
            (
                "NDATA undeclared notation",
                "<!DOCTYPE r [<!ELEMENT r EMPTY><!ENTITY e SYSTEM 'e' NDATA missing>]><r/>",
                validate,
                ErrorClass::WellFormedness,
                "an NDATA entity references an undeclared notation",
            ),
            (
                "NOTATION attribute undeclared notation",
                "<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r a NOTATION (missing) #IMPLIED>]><r/>",
                validate,
                ErrorClass::WellFormedness,
                "NOTATION attribute references an undeclared notation",
            ),
            (
                "illegal NOTATION default",
                "<!DOCTYPE r [<!ELEMENT r EMPTY><!NOTATION n SYSTEM 'n'><!ATTLIST r a NOTATION (n) 'other'>]><r/>",
                validate,
                ErrorClass::WellFormedness,
                "default attribute value is not legal for its declared type",
            ),
            (
                "NOTATION without group",
                "<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r a NOTATION CDATA #IMPLIED>]><r/>",
                process,
                ErrorClass::MalformedDoctype,
                "NOTATION requires a name group",
            ),
            (
                "duplicate enumeration token",
                "<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r a (x|x) #IMPLIED>]><r/>",
                validate,
                ErrorClass::WellFormedness,
                "duplicate token in an enumerated/NOTATION attribute declaration",
            ),
            (
                "invalid enumeration separator",
                "<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r a (x y) #IMPLIED>]><r/>",
                process,
                ErrorClass::MalformedDoctype,
                "invalid token separator",
            ),
            (
                "duplicate element declaration",
                "<!DOCTYPE r [<!ELEMENT r EMPTY><!ELEMENT r ANY>]><r/>",
                validate,
                ErrorClass::WellFormedness,
                "element type is declared more than once",
            ),
            (
                "invalid mixed content",
                "<!DOCTYPE r [<!ELEMENT r (#PCDATA|a)>]><r/>",
                process,
                ErrorClass::MalformedDoctype,
                "mixed content must end with ')*'",
            ),
            (
                "duplicate mixed content name",
                "<!DOCTYPE r [<!ELEMENT r (#PCDATA|a|a)*>]><r/>",
                validate,
                ErrorClass::WellFormedness,
                "duplicate element type in a mixed content model",
            ),
            (
                "mixed separators",
                "<!DOCTYPE r [<!ELEMENT r (a|b,c)>]><r/>",
                process,
                ErrorClass::MalformedDoctype,
                "mixed sequence and choice separators",
            ),
            (
                "missing content separator",
                "<!DOCTYPE r [<!ELEMENT r (a b)>]><r/>",
                process,
                ErrorClass::MalformedDoctype,
                "expected a separator or ')'",
            ),
            (
                "missing content particle",
                "<!DOCTYPE r [<!ELEMENT r (,a)>]><r/>",
                process,
                ErrorClass::MalformedDoctype,
                "expected a content particle",
            ),
            (
                "CDATA in element content",
                "<!DOCTYPE r [<!ELEMENT r (a)><!ELEMENT a EMPTY>]><r><![CDATA[x]]><a/></r>",
                validate,
                ErrorClass::WellFormedness,
                "CDATA section not allowed in element content",
            ),
        ];

        for (label, xml, options, kind, context) in cases {
            let actual = first_error_detail(xml, options);
            assert_eq!(actual, (kind, Some(context.to_owned())), "{label}: {xml:?}");
        }
    }

    #[test]
    fn entity_and_external_subset_diagnostic_contexts_are_exact() {
        let parse = ReaderOptions::default().with_dtd(DtdPolicy::Parse);
        let validate = ReaderOptions::default().with_dtd(DtdPolicy::Validate);
        let cases = [
            (
                "unparsed entity reference",
                "<!DOCTYPE r [<!NOTATION n SYSTEM 'n'><!ENTITY e SYSTEM 'e' NDATA n>]><r>&e;</r>",
                parse,
                "",
                ErrorClass::InvalidEntityReference,
                "reference to unparsed entity",
            ),
            (
                "recursive entity",
                "<!DOCTYPE r [<!ENTITY e '&e;'>]><r>&e;</r>",
                parse,
                "",
                ErrorClass::InvalidEntityReference,
                "recursive entity reference",
            ),
            (
                "external entity in attribute",
                "<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r a CDATA #IMPLIED><!ENTITY e SYSTEM 'e'>]><r a='&e;'/>",
                parse,
                "text",
                ErrorClass::WellFormedness,
                "reference to external entity in attribute value",
            ),
            (
                "external entity in standalone document",
                "<?xml version='1.0' standalone='yes'?><!DOCTYPE r [<!ENTITY e SYSTEM 'e'>]><r>&e;</r>",
                parse,
                "text",
                ErrorClass::WellFormedness,
                "reference to external entity in standalone document",
            ),
            (
                "externally declared entity in standalone document",
                "<?xml version='1.0' standalone='yes'?><!DOCTYPE r SYSTEM 'd'><r>&e;</r>",
                parse,
                "<!ENTITY e 'text'>",
                ErrorClass::WellFormedness,
                "reference to externally-declared entity in a standalone document",
            ),
            (
                "illegal character in external entity",
                "<!DOCTYPE r [<!ENTITY e SYSTEM 'e'>]><r>&e;</r>",
                parse,
                "\0",
                ErrorClass::WellFormedness,
                "illegal character in external entity",
            ),
            (
                "unclosed element in replacement",
                "<!DOCTYPE r [<!ENTITY e '<a>'>]><r>&e;</r>",
                parse,
                "",
                ErrorClass::WellFormedness,
                "unclosed element in entity replacement text",
            ),
            (
                "unbalanced end tag in replacement",
                "<!DOCTYPE r [<!ENTITY e '</a>'>]><r>&e;</r>",
                parse,
                "",
                ErrorClass::WellFormedness,
                "unbalanced end tag in entity replacement text",
            ),
            (
                "markup delimiter in attribute replacement",
                "<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r a CDATA #IMPLIED><!ENTITY e '&#60;'>]><r a='&e;'/>",
                parse,
                "",
                ErrorClass::WellFormedness,
                "markup delimiter in attribute value from entity replacement",
            ),
            (
                "invalid external parameter entity name",
                "<!DOCTYPE r SYSTEM 'd'><r/>",
                validate,
                "<!ENTITY % a:b 'x'>",
                ErrorClass::WellFormedness,
                "colon in entity name",
            ),
            (
                "malformed external parameter entity",
                "<!DOCTYPE r SYSTEM 'd'><r/>",
                validate,
                "<!ENTITY % p 'x' junk>",
                ErrorClass::MalformedDoctype,
                "malformed entity declaration",
            ),
            (
                "illegal character in external subset",
                "<!DOCTYPE r SYSTEM 'd'><r/>",
                validate,
                "\0",
                ErrorClass::WellFormedness,
                "illegal character in external subset",
            ),
            (
                "later external XML version",
                "<?xml version='1.0'?><!DOCTYPE r SYSTEM 'd'><r/>",
                parse,
                "<?xml version='1.1'?><!ELEMENT r EMPTY>",
                ErrorClass::WellFormedness,
                "external entity has a later XML version than the document",
            ),
            (
                "standalone external default",
                "<?xml version='1.0' standalone='yes'?><!DOCTYPE r SYSTEM 'd'><r/>",
                validate,
                "<!ELEMENT r EMPTY><!ATTLIST r a CDATA 'default'>",
                ErrorClass::WellFormedness,
                "standalone document defaults an attribute declared externally",
            ),
            (
                "standalone external normalization",
                "<?xml version='1.0' standalone='yes'?><!DOCTYPE r SYSTEM 'd'><r a='x  y'/>",
                validate,
                "<!ELEMENT r EMPTY><!ATTLIST r a NMTOKENS #IMPLIED>",
                ErrorClass::WellFormedness,
                "standalone document requires normalizing an externally-declared attribute",
            ),
            (
                "standalone external element whitespace",
                "<?xml version='1.0' standalone='yes'?><!DOCTYPE r SYSTEM 'd'><r> <a/></r>",
                validate,
                "<!ELEMENT r (a)><!ELEMENT a EMPTY>",
                ErrorClass::WellFormedness,
                "white space in externally-declared element content in a standalone document",
            ),
        ];

        for (label, xml, options, resource, kind, context) in cases {
            assert_eq!(
                first_resolved_error_detail(xml, options, resource),
                (kind, Some(context.to_owned())),
                "{label}: {xml:?}"
            );
        }
    }

    #[test]
    fn rich_document_event_payloads_are_exact() {
        let xml = concat!(
            "<?xml version='1.0' encoding='UTF-8' standalone='no'?>",
            "<!DOCTYPE p:r PUBLIC 'pub' 'sys' [",
            "<!ENTITY e 'E'>",
            "<!ATTLIST p:r d CDATA 'default'>",
            "]>",
            "<p:r xmlns:p='urn:p' xmlns='urn:def' p:a=' pre &amp; post ' xml:space='preserve'>",
            "A\r\n&e;<![CDATA[C]]><!--M--><?pi D?><child/>",
            "</p:r>"
        );
        let mut reader = StringEventReader::from_str_with_options(
            xml,
            &ReaderOptions::default().with_dtd(DtdPolicy::Parse),
        );
        let mut actual = Vec::new();
        while let Some(event) = reader.next_raw_event() {
            let event = event.unwrap();
            let interner = reader.interner();
            let qname = |name: QName| {
                name.prefix.map_or_else(
                    || interner.resolve(name.local).to_owned(),
                    |prefix| {
                        format!(
                            "{}:{}",
                            interner.resolve(prefix),
                            interner.resolve(name.local)
                        )
                    },
                )
            };
            match event {
                XmlEvent::StartDocument { declaration } => {
                    let declaration = declaration.unwrap();
                    actual.push(format!(
                        "decl:{:?}:{:?}:{:?}",
                        declaration.version, declaration.encoding, declaration.standalone
                    ));
                }
                XmlEvent::Doctype(info) => actual.push(format!(
                    "doctype:{}:{:?}:{:?}",
                    info.name.as_str(),
                    info.public_id.as_ref().map(XmlText::as_str),
                    info.system_id.as_ref().map(XmlText::as_str)
                )),
                XmlEvent::StartElement {
                    name,
                    expanded,
                    attributes,
                    namespaces,
                    empty,
                } => {
                    let mut fields = vec![format!(
                        "start:{}:{}:{}:{empty}",
                        qname(name),
                        expanded
                            .namespace
                            .map_or("-", |namespace| interner.resolve(namespace)),
                        interner.resolve(expanded.local)
                    )];
                    fields.extend(attributes.into_iter().map(|attribute| {
                        format!(
                            "attr:{}={}",
                            qname(attribute.name),
                            attribute.value.as_str()
                        )
                    }));
                    fields.extend(namespaces.into_iter().map(|namespace| {
                        format!(
                            "ns:{}={}",
                            namespace
                                .prefix
                                .map_or("-", |prefix| interner.resolve(prefix)),
                            interner.resolve(namespace.uri)
                        )
                    }));
                    actual.push(fields.join("|"));
                }
                XmlEvent::EndElement { name, .. } => actual.push(format!("end:{}", qname(name))),
                XmlEvent::Text(text) => actual.push(format!("text:{:?}", text.as_str())),
                XmlEvent::EntityReference(name) => {
                    actual.push(format!("entity:{}", name.as_str()));
                }
                XmlEvent::CData(text) => actual.push(format!("cdata:{:?}", text.as_str())),
                XmlEvent::Comment(text) => actual.push(format!("comment:{:?}", text.as_str())),
                XmlEvent::ProcessingInstruction { target, data } => {
                    actual.push(format!("pi:{}:{:?}", target.as_str(), data.as_str()));
                }
                XmlEvent::EndDocument => actual.push("end-document".to_owned()),
            }
        }

        assert_eq!(
            actual,
            [
                "decl:Some(\"1.0\"):Some(\"UTF-8\"):Some(false)",
                "doctype:p:r:Some(\"pub\"):Some(\"sys\")",
                "start:p:r:urn:p:r:false|attr:p:a= pre & post |attr:xml:space=preserve|attr:d=default|ns:p=urn:p|ns:-=urn:def",
                "text:\"A\\n\"",
                "text:\"E\"",
                "cdata:\"C\"",
                "comment:\"M\"",
                "pi:pi:\"D\"",
                "start:child:urn:def:child:true",
                "end:child",
                "end:p:r",
                "end-document",
            ]
        );
    }

    #[test]
    fn configurable_limits_have_exact_inclusive_boundaries() {
        let cases = [
            (
                "document size",
                "<root/>",
                ReaderOptions::default().with_max_document_size("<root/>".len() - 1),
                ErrorClass::ResourceLimit,
                "document size limit exceeded",
            ),
            (
                "name length",
                "<root/>",
                ReaderOptions::default().with_max_name_len("root".len() - 1),
                ErrorClass::ResourceLimit,
                "name length limit exceeded",
            ),
            (
                "text length",
                "<r>abc</r>",
                ReaderOptions::default().with_max_text_len("abc".len() - 1),
                ErrorClass::ResourceLimit,
                "text length limit exceeded",
            ),
            (
                "simple attribute count",
                "<r a='1' b='2'/>",
                ReaderOptions::default().with_max_attributes_per_element(1),
                ErrorClass::ResourceLimit,
                "attribute count limit exceeded",
            ),
            (
                "generic attribute count",
                "<r xmlns:p='urn:p' p:a='1' b='2'/>",
                ReaderOptions::default().with_max_attributes_per_element(2),
                ErrorClass::ResourceLimit,
                "attribute count limit exceeded",
            ),
        ];
        for (label, xml, options, kind, context) in cases {
            assert_eq!(
                first_error_detail(xml, options),
                (kind, Some(context.to_owned())),
                "{label}"
            );
        }

        for (label, xml, options) in [
            (
                "document size",
                "<root/>",
                ReaderOptions::default().with_max_document_size("<root/>".len()),
            ),
            (
                "name length",
                "<root/>",
                ReaderOptions::default().with_max_name_len("root".len()),
            ),
            (
                "text length",
                "<r>abc</r>",
                ReaderOptions::default().with_max_text_len("abc".len()),
            ),
            (
                "attribute count",
                "<r a='1' b='2'/>",
                ReaderOptions::default().with_max_attributes_per_element(2),
            ),
        ] {
            let mut reader = StringEventReader::from_str_with_options(xml, &options);
            while let Some(event) = reader.next_raw_event() {
                event.unwrap_or_else(|error| panic!("{label} exact boundary failed: {error}"));
            }
        }
    }

    #[test]
    fn valid_dtd_models_and_attribute_types_have_exact_semantics() {
        let attributes_document = concat!(
            "<!DOCTYPE r [",
            "<!ELEMENT r EMPTY>",
            "<!NOTATION n SYSTEM 'notation'>",
            "<!ENTITY u SYSTEM 'entity' NDATA n>",
            "<!ATTLIST r ",
            "id ID #REQUIRED ",
            "ref IDREF #REQUIRED ",
            "refs IDREFS #REQUIRED ",
            "entity ENTITY #REQUIRED ",
            "entities ENTITIES #REQUIRED ",
            "notation NOTATION (n) #REQUIRED ",
            "notation_default NOTATION (n) 'n' ",
            "token NMTOKEN #REQUIRED ",
            "tokens NMTOKENS #REQUIRED ",
            "choice (x|y) #REQUIRED ",
            "fixed CDATA #FIXED 'f' ",
            "raw CDATA #REQUIRED ",
            "defaulted CDATA ' d  e '",
            ">",
            "]>",
            "<r id='target' ref='target' refs=' target   target ' ",
            "entity='u' entities=' u  u ' notation='n' token='a:b' ",
            "tokens=' a:b   c-d ' choice='y' fixed='f' raw=' x  y '/>"
        );
        let mut reader = StringEventReader::from_str_with_options(
            attributes_document,
            &ReaderOptions::default().with_dtd(DtdPolicy::Validate),
        );
        let mut observed = None;
        while let Some(event) = reader.next_raw_event() {
            if let XmlEvent::StartElement { attributes, .. } = event.unwrap() {
                observed = Some(
                    attributes
                        .into_iter()
                        .map(|attribute| {
                            (
                                reader.interner().resolve(attribute.name.local).to_owned(),
                                attribute.value.as_str().to_owned(),
                            )
                        })
                        .collect::<Vec<_>>(),
                );
            }
        }

        assert_eq!(
            observed.unwrap(),
            [
                ("id".to_owned(), "target".to_owned()),
                ("ref".to_owned(), "target".to_owned()),
                ("refs".to_owned(), "target target".to_owned()),
                ("entity".to_owned(), "u".to_owned()),
                ("entities".to_owned(), "u u".to_owned()),
                ("notation".to_owned(), "n".to_owned()),
                ("token".to_owned(), "a:b".to_owned()),
                ("tokens".to_owned(), "a:b c-d".to_owned()),
                ("choice".to_owned(), "y".to_owned()),
                ("fixed".to_owned(), "f".to_owned()),
                ("raw".to_owned(), " x  y ".to_owned()),
                ("notation_default".to_owned(), "n".to_owned()),
                ("defaulted".to_owned(), " d  e ".to_owned()),
            ]
        );

        for xml in [
            concat!(
                "<!DOCTYPE r [",
                "<!ELEMENT r (a?,b*,(c|d)+)>",
                "<!ELEMENT a EMPTY><!ELEMENT b EMPTY>",
                "<!ELEMENT c EMPTY><!ELEMENT d EMPTY>",
                "]><r><a/><b/><b/><c/><d/></r>"
            ),
            "<!DOCTYPE r [<!ELEMENT r (#PCDATA|a)*><!ELEMENT a EMPTY>]><r>x<a/>y</r>",
            concat!(
                "<!DOCTYPE r [",
                "<!ENTITY % declarations '<!ELEMENT r (a)><!ELEMENT a EMPTY>'>",
                "%declarations;",
                "]><r><a/></r>"
            ),
            concat!(
                "<!DOCTYPE r [",
                "<!--comment--><?pi?>",
                "<!ELEMENT r (child)><!ELEMENT child EMPTY>",
                "]><r><child/></r>"
            ),
        ] {
            let mut reader = StringEventReader::from_str_with_options(
                xml,
                &ReaderOptions::default().with_dtd(DtdPolicy::Validate),
            );
            let mut starts = 0;
            while let Some(event) = reader.next_raw_event() {
                if matches!(event.unwrap(), XmlEvent::StartElement { .. }) {
                    starts += 1;
                }
            }
            assert!(starts >= 2, "{xml:?}");
        }

        let xml = "<!DOCTYPE r SYSTEM 'external.dtd'><r/>";
        let external_subset = "<!ENTITY % declarations '<!ELEMENT r EMPTY>'>%declarations;";
        let mut reader = ResourceReader::new(
            xml,
            &ReaderOptions::default().with_dtd(DtdPolicy::Validate),
            |_, _| Some(external_subset.into()),
        );
        let mut starts = 0;
        while let Some(event) = reader.next_event() {
            if let crate::model::EventKind::StartElement { name, .. } = event
                .expect("marker sentinels must be removed before parsing the external subset")
                .kind()
            {
                assert_eq!(name.local, "r");
                starts += 1;
            }
        }
        assert_eq!(starts, 1);
    }

    #[test]
    fn ambiguous_markup_prefixes_defer_then_choose_the_exact_construct() {
        let cases = [
            ("<?x", "<?xml version='1.0'?><r/>", "start-document:true"),
            ("<!-", "<!--comment--><r/>", "comment:comment"),
            ("<![C", "<r><![CDATA[data]]></r>", "cdata:data"),
            ("<!D", "<!DOCTYPE r><r/>", "doctype:r"),
        ];

        for (prefix, full, expected) in cases {
            let mut reader = PushReader::with_options(&ReaderOptions::default());
            let mut before = Vec::new();
            loop {
                match reader.next_owned_event(prefix, false) {
                    PushReaderStep::Event(event) => before.push(event_kind(&event)),
                    PushReaderStep::NeedMore => break,
                    other => panic!("{prefix:?} produced {other:?} instead of NeedMore"),
                }
            }
            assert!(
                before.iter().all(|event| event == "start-document:false"),
                "{prefix:?}: {before:?}"
            );

            let mut after = before;
            loop {
                match reader.next_owned_event(full, true) {
                    PushReaderStep::Event(event) => after.push(event_kind(&event)),
                    PushReaderStep::Eof => break,
                    PushReaderStep::NeedMore => panic!("{full:?} still needed input when complete"),
                    PushReaderStep::Error(error) => panic!("{full:?} failed: {error}"),
                    PushReaderStep::NeedResource(_) => panic!("{full:?} requested a resource"),
                }
            }
            assert!(
                after.iter().any(|event| event == expected),
                "{prefix:?} -> {full:?}: {after:?}"
            );
            assert_eq!(after.last().map(String::as_str), Some("end-document"));
        }
    }
}

#[cfg(test)]
mod test_namespaces {
    #![expect(clippy::unwrap_used, clippy::panic, reason = "test code")]
    //! Tests for the lazy namespace-resolving raw reader ([`NamespaceReader`]).

    extern crate std;

    use crate::XML_NS_URI;
    use crate::reader::{NamespaceReader, RawEvent};
    use std::prelude::rust_2024::*;
    use std::{format, panic, vec};

    #[test]
    fn namespace_reader_example() {
        let mut reader = NamespaceReader::new(
            r#"<item xmlns="urn:catalog" xmlns:c="urn:codes" code="A" c:key="B"/>"#,
        );
        let RawEvent::StartElement { name, .. } = reader.next().unwrap().unwrap() else {
            panic!("expected start element");
        };
        assert_eq!(reader.resolve_element(name).uri, Some("urn:catalog"));
        assert_eq!(reader.resolve_attribute("code").uri, None);
        assert_eq!(reader.resolve_attribute("c:key").uri, Some("urn:codes"));
        assert_eq!(crate::reader::XML_NAMESPACE, XML_NS_URI);
        assert_eq!(reader.resolve_prefix("xml"), Some(XML_NS_URI));
    }

    /// Pull events, resolving the element name of every start tag against the scope current for it.
    fn element_uris(xml: &str) -> Vec<(String, Option<String>)> {
        let mut reader = NamespaceReader::new(xml);
        let mut out = Vec::new();
        while let Some(ev) = reader.next() {
            if let RawEvent::StartElement { name, .. } = ev.unwrap() {
                let r = reader.resolve_element(name);
                out.push((r.local.to_string(), r.uri.map(str::to_string)));
            }
        }
        out
    }

    #[test]
    fn resolves_default_namespace_for_unprefixed_elements() {
        let xml = r#"<root xmlns="urn:d"><child/></root>"#;
        assert_eq!(
            element_uris(xml),
            vec![
                ("root".into(), Some("urn:d".into())),
                ("child".into(), Some("urn:d".into())),
            ]
        );
    }

    #[test]
    fn resolves_prefixed_elements_and_inherits_into_children() {
        let xml = r#"<a:root xmlns:a="urn:a"><a:child/><plain/></a:root>"#;
        assert_eq!(
            element_uris(xml),
            vec![
                ("root".into(), Some("urn:a".into())),
                ("child".into(), Some("urn:a".into())),
                ("plain".into(), None),
            ]
        );
    }

    #[test]
    fn inner_declaration_shadows_and_is_popped_on_exit() {
        let xml = r#"<r xmlns="urn:outer"><m xmlns="urn:inner"><x/></m><y/></r>"#;
        assert_eq!(
            element_uris(xml),
            vec![
                ("r".into(), Some("urn:outer".into())),
                ("m".into(), Some("urn:inner".into())),
                ("x".into(), Some("urn:inner".into())),
                ("y".into(), Some("urn:outer".into())),
            ]
        );
    }

    #[test]
    fn default_namespace_undeclared_by_empty_value() {
        let xml = r#"<r xmlns="urn:d"><m xmlns=""><x/></m></r>"#;
        assert_eq!(
            element_uris(xml),
            vec![
                ("r".into(), Some("urn:d".into())),
                ("m".into(), None),
                ("x".into(), None),
            ]
        );
    }

    #[test]
    fn attributes_ignore_the_default_namespace_but_honor_prefixes() {
        let xml = r#"<r xmlns="urn:d" xmlns:a="urn:a" plain="1" a:qual="2"/>"#;
        let mut reader = NamespaceReader::new(xml);
        let RawEvent::StartElement { attrs, .. } = reader.next().unwrap().unwrap() else {
            panic!("expected start element");
        };
        for attr in attrs {
            if attr.name.starts_with("xmlns") {
                continue;
            }
            let r = reader.resolve_attribute(attr.name);
            match r.local {
                "plain" => assert_eq!(r.uri, None, "default ns must not apply to attributes"),
                "qual" => assert_eq!(r.uri, Some("urn:a")),
                other => panic!("unexpected attribute {other}"),
            }
        }
    }

    #[test]
    fn reserved_xml_prefix_always_resolves() {
        let xml = r#"<r><child xml:lang="en"/></r>"#;
        let mut reader = NamespaceReader::new(xml);
        reader.next(); // <r>
        let RawEvent::StartElement { attrs, .. } = reader.next().unwrap().unwrap() else {
            panic!("expected start element");
        };
        let lang = attrs.into_iter().find(|a| a.name == "xml:lang").unwrap();
        assert_eq!(reader.resolve_attribute(lang.name).uri, Some(XML_NS_URI));
        assert_eq!(reader.resolve_prefix("xml"), Some(XML_NS_URI));
    }

    #[test]
    fn unbound_prefix_resolves_to_none() {
        let xml = r#"<p:root xmlns:q="urn:q"/>"#;
        let mut reader = NamespaceReader::new(xml);
        let RawEvent::StartElement { name, .. } = reader.next().unwrap().unwrap() else {
            panic!("expected start element");
        };
        assert_eq!(reader.resolve_element(name).uri, None);
    }

    #[test]
    fn sibling_empty_elements_do_not_leak_scope() {
        let xml = r#"<r><a xmlns="urn:a"/><b/></r>"#;
        assert_eq!(
            element_uris(xml),
            vec![
                ("r".into(), None),
                ("a".into(), Some("urn:a".into())),
                ("b".into(), None),
            ]
        );
    }

    #[test]
    fn raw_accessor_and_non_element_events_are_exposed() {
        let mut reader = NamespaceReader::new("<r>text<!--c--></r>");
        assert_eq!(reader.raw().offset(), 0);
        assert!(matches!(
            reader.next().unwrap().unwrap(),
            RawEvent::StartElement { name: "r", .. }
        ));
        assert!(matches!(
            reader.next().unwrap().unwrap(),
            RawEvent::Text("text")
        ));
        assert!(matches!(
            reader.next().unwrap().unwrap(),
            RawEvent::Comment("c")
        ));
        assert!(matches!(
            reader.next().unwrap().unwrap(),
            RawEvent::EndElement { name: "r" }
        ));
    }

    #[test]
    fn resolves_prefixes_via_the_hash_index_once_the_linear_scan_limit_is_exceeded() {
        // More than 16 simultaneously in-scope bindings switch `NamespaceReader` from a reverse
        // linear scan to a hash-backed prefix index; drive that path and confirm the innermost
        // binding for each prefix is still the one resolved.
        use core::fmt::Write as _;

        let mut decls = String::new();
        for i in 0..20 {
            write!(decls, r#" xmlns:p{i}="urn:p{i}""#).unwrap();
        }
        let xml = format!("<root{decls}><child/></root>");
        let mut reader = NamespaceReader::new(&xml);
        reader.next().unwrap().unwrap();
        for i in 0..20 {
            let prefix = format!("p{i}");
            assert_eq!(
                reader.resolve_prefix(&prefix),
                Some(format!("urn:p{i}").as_str())
            );
        }
        assert_eq!(reader.resolve_prefix("unbound"), None);
    }

    #[test]
    fn indexed_shadowed_prefix_is_restored_after_its_scope_closes() {
        use core::fmt::Write as _;

        let mut declarations = String::new();
        for i in 0..20 {
            write!(declarations, r#" xmlns:p{i}="urn:outer:{i}""#).unwrap();
        }
        let xml = format!(
            "<root{declarations}><inner xmlns:p0=\"urn:inner\"><p0:child/></inner><p0:after/></root>"
        );
        let mut reader = NamespaceReader::new(&xml);

        reader.next().unwrap().unwrap(); // <root>
        assert_eq!(reader.resolve_prefix("p0"), Some("urn:outer:0"));

        reader.next().unwrap().unwrap(); // <inner>
        assert_eq!(reader.resolve_prefix("p0"), Some("urn:inner"));

        reader.next().unwrap().unwrap(); // <p0:child/>
        reader.next().unwrap().unwrap(); // </inner>
        reader.next().unwrap().unwrap(); // <p0:after/>
        assert_eq!(reader.resolve_prefix("p0"), Some("urn:outer:0"));
    }

    #[test]
    fn indexed_new_prefix_is_removed_after_its_scope_closes() {
        use core::fmt::Write as _;

        let mut declarations = String::new();
        for i in 0..17 {
            write!(declarations, r#" xmlns:p{i}="urn:{i}""#).unwrap();
        }
        let xml = format!(
            "<root{declarations}><inner xmlns:temporary=\"urn:temporary\"><temporary:child/></inner><after/></root>"
        );
        let mut reader = NamespaceReader::new(&xml);
        reader.next().unwrap().unwrap(); // root
        assert_eq!(reader.resolve_prefix("temporary"), None);
        reader.next().unwrap().unwrap(); // inner
        assert_eq!(reader.resolve_prefix("temporary"), Some("urn:temporary"));
        reader.next().unwrap().unwrap(); // child
        reader.next().unwrap().unwrap(); // inner end
        reader.next().unwrap().unwrap(); // after
        assert_eq!(reader.resolve_prefix("temporary"), None);
        assert_eq!(reader.resolve_prefix("p16"), Some("urn:16"));
    }
}

#[cfg(test)]
mod test_property {
    //! Property tests for the streaming reader, driven by `bolero`: arbitrary input must
    //! never panic and must terminate, and the entity-expansion budget bounds pathological input.
    #![expect(
        clippy::manual_str_repeat,
        clippy::manual_repeat_n,
        reason = "property-test harness"
    )]

    extern crate std;

    use bolero::check;
    use core::iter;
    use core::str;
    use exemel::XmlEvent;
    use exemel::{stream::ReaderOptions, stream::adapters::StringEventReader};
    use std::format;
    use std::prelude::rust_2024::*;

    /// Parsing arbitrary text never panics and always terminates.
    #[test]
    fn reader_never_panics_and_terminates() {
        check!().with_type::<Vec<u8>>().for_each(|data: &Vec<u8>| {
            let Ok(s) = str::from_utf8(data) else {
                return;
            };
            let mut r = StringEventReader::from_str(s);
            let mut guard = 0usize;
            while let Some(ev) = r.next_raw_event() {
                if ev.is_err() {
                    break;
                }
                guard += 1;
                assert!(guard < 10_000_000, "reader did not terminate");
            }
        });
    }

    /// Element depth never exceeds the configured limit — a randomly deep nest is rejected, never
    /// overflows the stack.
    #[test]
    fn reader_depth_is_bounded() {
        check!().with_type::<u16>().for_each(|&n: &u16| {
            let depth = usize::from(n % 2000);
            let xml: String = iter::repeat("<a>").take(depth).collect();
            let opts = ReaderOptions::default().with_max_depth(64);
            let mut r = StringEventReader::from_str_with_options(&xml, &opts);
            let mut open = 0usize;
            while let Some(ev) = r.next_raw_event() {
                match ev {
                    Ok(XmlEvent::StartElement { .. }) => open += 1,
                    Ok(_) => {}
                    Err(_) => break,
                }
                assert!(open <= 65, "depth limit (64) was exceeded: {open}");
            }
        });
    }

    /// Transcoding arbitrary bytes (UTF-16 / Latin-1 / Windows-1252 / … via `encoding::decode`) and
    /// parsing the result never panics and always terminates.
    #[test]
    fn reader_transcode_never_panics_and_terminates() {
        use super::encoding;
        check!().with_type::<Vec<u8>>().for_each(|data: &Vec<u8>| {
            let Ok(text) = encoding::decode(data) else {
                return;
            };
            let mut r = StringEventReader::from_str(&text);
            let mut guard = 0usize;
            while let Some(ev) = r.next_raw_event() {
                if ev.is_err() {
                    break;
                }
                guard += 1;
                assert!(
                    guard < 10_000_000,
                    "reader did not terminate after transcode"
                );
            }
        });
    }

    /// Raw byte decoding, the byte reader, and the unbudgeted scanner accept or reject arbitrary
    /// encodings without panicking.
    fn check_byte_entry_points(data: &[u8]) {
        if let Ok(mut reader) = StringEventReader::from_utf8(data) {
            while let Some(event) = reader.next_raw_event() {
                if event.is_err() {
                    break;
                }
            }
        }
        if let Ok(decoded) = super::encoding::decode(data) {
            let mut reader = StringEventReader::from_str(&decoded);
            while let Some(event) = reader.next_raw_event() {
                if event.is_err() {
                    break;
                }
            }
            for _ in crate::reader::RawReader::new(&decoded) {}
        }
    }

    #[test]
    fn reader_byte_entry_points_never_panic() {
        check_byte_entry_points(b"<r/>");
        check_byte_entry_points(b"\xff\xfe<\0r\0/\0>\0");
        check!()
            .with_type::<Vec<u8>>()
            .for_each(|data: &Vec<u8>| check_byte_entry_points(data));
    }

    /// Lenient recovery mode over arbitrary (typically malformed) input never panics and terminates.
    #[test]
    fn reader_recovery_never_panics_and_terminates() {
        check!().with_type::<Vec<u8>>().for_each(|data: &Vec<u8>| {
            let Ok(s) = str::from_utf8(data) else {
                return;
            };
            let opts = ReaderOptions::default().with_recover(true);
            let mut r = StringEventReader::from_str_with_options(s, &opts);
            let mut guard = 0usize;
            while let Some(ev) = r.next_raw_event() {
                if ev.is_err() {
                    break;
                }
                guard += 1;
                assert!(guard < 10_000_000, "recovery reader did not terminate");
            }
        });
    }

    /// A DTD internal subset with an internal general entity referenced arbitrarily many times: the
    /// entity-expansion path never panics and the budget bounds pathological reference counts.
    #[test]
    fn reader_entity_expansion_never_panics() {
        check!()
            .with_type::<(String, u16)>()
            .for_each(|(val, count): &(String, u16)| {
                let val: String = val
                    .chars()
                    .filter(|c| !matches!(c, '<' | '&' | '"' | '%' | '\''))
                    .take(20)
                    .collect();
                let refs = "&e;".repeat(usize::from(count % 5000));
                let xml = format!(r#"<!DOCTYPE r [<!ENTITY e "{val}">]><r>{refs}</r>"#);
                let mut r = StringEventReader::from_str(&xml);
                let mut guard = 0usize;
                while let Some(ev) = r.next_raw_event() {
                    if ev.is_err() {
                        break;
                    }
                    guard += 1;
                    assert!(guard < 10_000_000, "entity expansion did not terminate");
                }
            });
    }
}

#[cfg(all(test, feature = "std"))]
mod test_push_reader {
    #![expect(clippy::unwrap_used, clippy::panic, reason = "test code")]
    //! The sans-I/O parsing core.
    //!
    //! [`PushReader`] is the engine `StringEventReader` and `IoEventReader` are built from. These
    //! tests pin the properties that only matter once it is driven by hand: the buffer staying a
    //! parameter (which is what keeps zero-copy reading possible), events being independent of where
    //! the caller happened to split the input, and parsing in memory bounded by the drain interval.

    use crate::reader::test_error_kind as error_kind;
    use error_kind::ErrorKind;
    use exemel::Position;
    #[cfg(feature = "std")]
    use exemel::stream::adapters::IoEventReader;
    use exemel::{Interner, XmlEvent};
    use exemel::{
        reader::{PushReader, PushReaderStep},
        stream::ReaderOptions,
        stream::adapters::StringEventReader,
    };
    use std::fmt::Write as _;
    #[cfg(feature = "std")]
    use std::io::Cursor;
    use std::prelude::rust_2024::*;
    use std::{format, panic, vec};

    const DOC: &str = r#"<?xml version="1.0"?>
<!DOCTYPE catalog [<!ENTITY brand "Acme">]>
<catalog xmlns:p="urn:x" count="2">
  <!-- a comment -->
  <?process me?>
  <p:item id="1">&brand; &amp; co</p:item>
  <p:item id="2"><![CDATA[<raw & unescaped>]]></p:item>
</catalog>"#;

    /// A stable, comparable rendering of an event stream.
    fn summarize(events: &[String]) -> String {
        events.join("\n")
    }

    /// Parse with the core, feeding `input` in chunks of `chunk` bytes (respecting char boundaries).
    fn events_in_chunks(input: &str, chunk: usize) -> Vec<String> {
        events_in_chunks_with(input, chunk, ReaderOptions::default())
    }

    /// As [`events_in_chunks`], under caller-chosen options. Chunk-invariance only means something if
    /// it can be exercised under the limits that make the incremental and whole-buffer paths diverge.
    fn events_in_chunks_with(input: &str, chunk: usize, options: ReaderOptions) -> Vec<String> {
        let mut reader = PushReader::with_options(&options);
        let mut buf = String::new();
        let mut events = Vec::new();
        let mut rest = input;

        loop {
            let complete = rest.is_empty();
            loop {
                match reader.next_owned_event(&buf, complete) {
                    PushReaderStep::Event(event) => {
                        events.push(describe(&event, reader.interner()));
                    }
                    PushReaderStep::NeedResource(_) => panic!("reader suspended without opting in"),
                    PushReaderStep::NeedMore => break,
                    PushReaderStep::Eof => return events,
                    PushReaderStep::Error(e) => panic!("chunk size {chunk}: {e}"),
                }
            }
            assert!(!complete, "a complete input must end in Eof or Error");

            let mut take = chunk.min(rest.len());
            while take < rest.len() && !rest.is_char_boundary(take) {
                take += 1;
            }
            let (next, remainder) = rest.split_at(take);
            buf.push_str(next);
            rest = remainder;
        }
    }

    fn describe(event: &XmlEvent<'_>, interner: &Interner) -> String {
        match event {
            XmlEvent::StartDocument { .. } => "start-document".into(),
            XmlEvent::EndDocument => "end-document".into(),
            XmlEvent::StartElement {
                name,
                attributes,
                empty,
                ..
            } => {
                let mut s = format!("start {}", name.to_display_string(interner));
                for a in attributes {
                    let _ = write!(
                        s,
                        " {}={}",
                        a.name.to_display_string(interner),
                        a.value.as_str()
                    );
                }
                if *empty {
                    s.push_str(" (empty)");
                }
                s
            }
            XmlEvent::EndElement { name, .. } => {
                format!("end {}", name.to_display_string(interner))
            }
            XmlEvent::Text(t) => format!("text {:?}", t.as_str()),
            XmlEvent::CData(t) => format!("cdata {:?}", t.as_str()),
            XmlEvent::Comment(t) => format!("comment {:?}", t.as_str()),
            XmlEvent::ProcessingInstruction { target, data } => {
                format!("pi {target} {data:?}")
            }
            XmlEvent::Doctype(info) => format!("doctype {}", info.name),
            other @ XmlEvent::EntityReference(_) => format!("{other:?}"),
        }
    }

    /// Text runs are coalesced when the whole document is present but may arrive in pieces when it is
    /// not, so compare with adjacent text merged. That is the documented contract, and the only
    /// difference chunking is permitted to make.
    fn merge_adjacent_text(events: &[String]) -> Vec<String> {
        let mut merged: Vec<String> = Vec::new();
        for event in events {
            let is_text = event.starts_with("text ");
            match merged.last_mut() {
                Some(last) if is_text && last.starts_with("text ") => {
                    let a = last
                        .trim_start_matches("text ")
                        .trim_matches('"')
                        .to_string();
                    let b = event.trim_start_matches("text ").trim_matches('"');
                    *last = format!("text \"{a}{b}\"");
                }
                _ => merged.push(event.clone()),
            }
        }
        merged
    }

    // ---- Where the caller split the input must not change what it parses -------------------

    /// The whole point of a resumable core: an event stream must be a function of the document, not of
    /// the arbitrary boundaries at which bytes happened to arrive.
    #[test]
    fn chunk_boundaries_do_not_change_the_event_stream() {
        let whole = merge_adjacent_text(&events_in_chunks(DOC, DOC.len()));
        assert!(
            whole.len() > 10,
            "expected a rich event stream, got {whole:?}"
        );

        for chunk in [1, 2, 3, 5, 7, 13, 32, 64, 128] {
            let chunked = merge_adjacent_text(&events_in_chunks(DOC, chunk));
            assert_eq!(
                summarize(&chunked),
                summarize(&whole),
                "chunk size {chunk} produced a different event stream"
            );
        }
    }

    /// Byte-at-a-time is the worst case: every construct is split at every internal position.
    #[test]
    fn a_one_byte_at_a_time_feed_parses_correctly() {
        let events = merge_adjacent_text(&events_in_chunks(DOC, 1));
        assert!(
            events.iter().any(|e| e == r#"text "Acme & co""#),
            "{events:?}"
        );
        assert!(
            events.iter().any(|e| e == r#"cdata "<raw & unescaped>""#),
            "{events:?}"
        );
    }

    /// Constructs whose parser lookahead spans several bytes, each of which can therefore be cut in
    /// half by a refill. A lookahead that answers "no" when it should answer "not yet" turns a valid
    /// document into a parse error at exactly one chunk size, which is why these are pinned
    /// individually rather than folded into [`DOC`].
    const SPLIT_SENSITIVE: &[(&str, &str)] = &[
        (
            "NDATA unparsed entity",
            r#"<!DOCTYPE r [<!NOTATION gif SYSTEM "g"><!ENTITY logo SYSTEM "l.gif" NDATA gif>]><r/>"#,
        ),
        ("empty PI", "<?pi data?><r><?p2?></r>"),
        (
            "NOTATION attribute type",
            r#"<!DOCTYPE r [<!NOTATION n SYSTEM "s"><!ATTLIST r a NOTATION (n) #IMPLIED>]><r/>"#,
        ),
        (
            "external id",
            r#"<!DOCTYPE r [<!ENTITY e PUBLIC "p" "x">]><r/>"#,
        ),
        (
            "attribute defaults",
            r#"<!DOCTYPE r [<!ATTLIST r a CDATA #FIXED "v">]><r a="v"/>"#,
        ),
        (
            "element content models",
            r"<!DOCTYPE r [<!ELEMENT r (#PCDATA|a)*><!ELEMENT a EMPTY>]><r/>",
        ),
        ("CDATA section", "<r><![CDATA[a]]b]]></r>"),
        (
            "XML declaration",
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><r/>"#,
        ),
    ];

    /// The same invariant as above, over the constructs most likely to break it. Each of these is a
    /// multi-byte keyword or delimiter the parser must recognize without ever seeing it whole.
    #[test]
    fn multi_byte_lookaheads_survive_being_split() {
        for (label, doc) in SPLIT_SENSITIVE {
            let whole = merge_adjacent_text(&events_in_chunks(doc, doc.len()));
            for chunk in [1, 2, 3, 5, 7, 13, 32] {
                let chunked = merge_adjacent_text(&events_in_chunks(doc, chunk));
                assert_eq!(
                    summarize(&chunked),
                    summarize(&whole),
                    "{label}: chunk size {chunk} produced a different event stream"
                );
            }
        }
    }

    /// The same document in each supported encoding must yield one event stream. The decoders feed the
    /// same core, so this is what proves encoding handling sits strictly above the parser.
    #[cfg(feature = "std")]
    #[test]
    fn every_encoding_yields_the_same_events() {
        let doc = "<?xml version=\"1.0\"?><r a=\"caf\u{e9}\"><c>na\u{ef}ve &amp; bold</c></r>";

        let utf8 = doc.as_bytes().to_vec();

        let mut little_endian = vec![0xFF, 0xFE];
        for unit in doc.encode_utf16() {
            little_endian.extend_from_slice(&unit.to_le_bytes());
        }
        let mut big_endian = vec![0xFE, 0xFF];
        for unit in doc.encode_utf16() {
            big_endian.extend_from_slice(&unit.to_be_bytes());
        }

        let latin1_doc = doc.replace("version=\"1.0\"", "version=\"1.0\" encoding=\"iso-8859-1\"");
        // Every character in the document is below U+0100, so Latin-1 is a byte-per-character map.
        let latin1: Vec<u8> = latin1_doc
            .chars()
            .map(|c| u8::try_from(c as u32).expect("document is Latin-1 representable"))
            .collect();

        let baseline = read_all(&utf8);
        for (name, bytes) in [
            ("utf-16le", little_endian),
            ("utf-16be", big_endian),
            ("iso-8859-1", latin1),
        ] {
            let got = read_all(&bytes);
            assert_eq!(
                strip_declaration(&got),
                strip_declaration(&baseline),
                "{name} produced a different event stream"
            );
        }
    }

    /// The XML declaration legitimately differs between encodings, so compare the rest.
    #[cfg(feature = "std")]
    fn strip_declaration(events: &[String]) -> Vec<String> {
        events
            .iter()
            .filter(|e| !e.starts_with("start-document"))
            .cloned()
            .collect()
    }

    /// Read via `IoEventReader`, which decodes bytes and drives the core in chunks.
    #[cfg(feature = "std")]
    fn read_all(bytes: &[u8]) -> Vec<String> {
        let mut reader = IoEventReader::from_reader(Cursor::new(bytes.to_vec()));
        let mut owned = Vec::new();
        while let Some(event) = reader.next_raw_event() {
            owned.push(event.unwrap());
        }
        let interner = reader.interner();
        let events: Vec<String> = owned.iter().map(|e| describe(e, interner)).collect();
        merge_adjacent_text(&events)
    }

    // ---- The buffer is a parameter, and must stay one ---------------------------------------

    /// This is the property that makes zero-copy reading survive being a facade: events borrow the
    /// caller's buffer, so they outlive the call that produced them. If the core ever owned its buffer,
    /// events could not outlive `next_event` and this would not compile.
    #[test]
    fn events_outlive_the_call_that_produced_them() {
        let doc = String::from("<r><a>first</a><b>second</b></r>");

        let mut reader = PushReader::new();
        let mut held: Vec<XmlEvent<'_>> = Vec::new();

        // Every event is retained while parsing continues, so all of them are alive simultaneously.
        loop {
            match reader.next_event(&doc, true) {
                PushReaderStep::Event(event) => held.push(event),
                PushReaderStep::Eof => break,
                PushReaderStep::NeedResource(_) => panic!("reader suspended without opting in"),
                PushReaderStep::NeedMore => panic!("input was complete"),
                PushReaderStep::Error(e) => panic!("{e}"),
            }
        }

        let texts: Vec<&str> = held
            .iter()
            .filter_map(|e| match e {
                XmlEvent::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(texts, ["first", "second"]);
    }

    /// The borrow must reach into the caller's own buffer rather than a copy, or "zero-copy" would be
    /// a claim with no teeth. Compare addresses, not contents.
    #[test]
    fn text_events_borrow_the_callers_buffer_without_copying() {
        let doc = String::from("<r>borrowed text</r>");
        let doc_range = doc.as_ptr() as usize..doc.as_ptr() as usize + doc.len();

        let mut reader = PushReader::new();
        let mut found = false;
        loop {
            match reader.next_event(&doc, true) {
                PushReaderStep::Event(XmlEvent::Text(t)) => {
                    let addr = t.as_str().as_ptr() as usize;
                    assert!(
                        doc_range.contains(&addr),
                        "text event did not point into the caller's buffer"
                    );
                    found = true;
                }
                PushReaderStep::Event(_) => {}
                PushReaderStep::Eof => break,
                PushReaderStep::NeedResource(_) => panic!("reader suspended without opting in"),
                PushReaderStep::NeedMore => panic!("input was complete"),
                PushReaderStep::Error(e) => panic!("{e}"),
            }
        }
        assert!(found, "expected a text event");
    }

    /// `StringEventReader` is a facade, so its events must borrow the caller's input for as long as the caller
    /// holds it -- not just until the next call.
    #[test]
    fn the_borrowing_facade_keeps_events_beyond_a_single_next() {
        let doc = String::from("<r><a>x</a><b>y</b></r>");
        let mut reader = StringEventReader::from_str(&doc);

        let mut held = Vec::new();
        while let Some(event) = reader.next_raw_event() {
            held.push(event.unwrap());
        }

        assert!(held.len() > 4, "expected several retained events");
    }

    #[test]
    fn default_push_reader_parses_a_complete_document() {
        let mut reader = PushReader::default();
        let mut events = 0;
        loop {
            match reader.next_event("<r/>", true) {
                PushReaderStep::Event(_) => events += 1,
                PushReaderStep::Eof => break,
                PushReaderStep::NeedMore => panic!("complete input requested more data"),
                PushReaderStep::NeedResource(_) => panic!("default reader requested a resource"),
                PushReaderStep::Error(error) => panic!("{error}"),
            }
        }
        assert_eq!(events, 4);
    }

    #[test]
    fn owned_events_preserve_entity_reference_boundaries() {
        let options = ReaderOptions::default().with_entity_references_as_events(true);
        let mut reader = PushReader::with_options(&options);
        let mut references = Vec::new();

        loop {
            match reader.next_owned_event("<r>&amp;</r>", true) {
                PushReaderStep::Event(XmlEvent::EntityReference(name)) => {
                    references.push(name.as_str().to_owned());
                }
                PushReaderStep::Event(_) => {}
                PushReaderStep::Eof => break,
                PushReaderStep::NeedMore => panic!("complete input requested more data"),
                PushReaderStep::NeedResource(_) => panic!("reader requested a resource"),
                PushReaderStep::Error(error) => panic!("{error}"),
            }
        }

        assert_eq!(references, ["amp"]);
    }

    // ---- Bounded memory ---------------------------------------------------------------------

    /// Releasing the consumed prefix must keep peak memory tied to the largest single construct rather
    /// than to the document, which is what makes an unbounded stream parseable at all.
    #[test]
    fn releasing_consumed_input_keeps_memory_bounded() {
        let mut doc = String::from("<catalog>");
        for i in 0..20_000 {
            let _ = write!(doc, "<item id=\"{i}\">value {i}</item>");
        }
        doc.push_str("</catalog>");

        let mut reader = PushReader::new();
        let mut buf = String::new();
        let mut rest = doc.as_str();
        let mut high_water = 0;
        let mut events = 0_usize;

        loop {
            let complete = rest.is_empty();
            loop {
                match reader.next_owned_event(&buf, complete) {
                    PushReaderStep::Event(_) => {
                        events += 1;
                        let consumed = reader.consumed();
                        if consumed > 0 {
                            reader.release_consumed(&buf, consumed);
                            buf.drain(..consumed);
                        }
                    }
                    PushReaderStep::NeedResource(_) => panic!("reader suspended without opting in"),
                    PushReaderStep::NeedMore => break,
                    PushReaderStep::Eof => {
                        assert!(
                            events > 60_000,
                            "expected a large event stream, got {events}"
                        );
                        assert!(
                            high_water < 64 * 1024,
                            "peak buffered input ({high_water}) should track the chunk size, \
                         not the {} byte document",
                            doc.len()
                        );
                        return;
                    }
                    PushReaderStep::Error(e) => panic!("{e}"),
                }
            }
            assert!(!complete, "a complete input must end in Eof or Error");

            let take = 4096.min(rest.len());
            let (next, remainder) = rest.split_at(take);
            buf.push_str(next);
            rest = remainder;
            high_water = high_water.max(buf.len());
        }
    }

    // ---- The entity-expansion budget must not depend on chunking ---------------------------

    /// A DOCTYPE is parsed atomically, so every refill re-parses the span from the top and
    /// re-expands the parameter entities in it. If the budget is not rolled back with the rest of the
    /// snapshot the draw-down accumulates once per refill, and chunking alone decides whether a
    /// perfectly ordinary document parses.
    #[test]
    fn the_entity_budget_is_not_recharged_by_refills() {
        let big = "y".repeat(50_000);
        let tail: String = (0..200).fold(String::new(), |mut acc, i| {
            let _ = write!(acc, "<!ELEMENT e{i} EMPTY>");
            acc
        });
        let doc = format!(
            "<!DOCTYPE r [<!ENTITY % p \"<!-- {big} -->\">%p;{tail}<!ELEMENT r EMPTY>]><r/>"
        );

        // Isolate entity accounting from the independent retry-work allowances.
        let options = ReaderOptions::default()
            .with_max_dtd_work(512 * 1024 * 1024)
            .with_max_incremental_work(512 * 1024 * 1024);
        let whole = merge_adjacent_text(&events_in_chunks_with(&doc, doc.len(), options));
        for chunk in [16, 64, 256, 1024] {
            let chunked = merge_adjacent_text(&events_in_chunks_with(&doc, chunk, options));
            assert_eq!(
                summarize(&chunked),
                summarize(&whole),
                "chunk size {chunk} exhausted the entity budget that the whole-buffer parse had to spare"
            );
        }
    }

    /// The other half of the same claim: rolling the budget back must not let an expansion bomb
    /// through. The cap has to bind identically however the bytes arrive.
    #[test]
    fn an_expansion_bomb_is_rejected_at_every_chunk_size() {
        let mut doc = String::from("<!DOCTYPE r [<!ENTITY a0 \"aaaaaaaaaa\">");
        for i in 1..8 {
            let prev = i - 1;
            let refs = format!("&a{prev};").repeat(10);
            let _ = write!(doc, "<!ENTITY a{i} \"{refs}\">");
        }
        doc.push_str("]><r>&a7;</r>");

        for chunk in [16, 256, doc.len()] {
            let mut reader = PushReader::new();
            let mut buf = String::new();
            let mut rest = doc.as_str();
            let rejected = loop {
                let complete = rest.is_empty();
                match reader.next_owned_event(&buf, complete) {
                    PushReaderStep::Event(_) => {}
                    PushReaderStep::Eof => break false,
                    PushReaderStep::Error(e) => {
                        break ErrorKind::from(&e) == ErrorKind::EntityLimitExceeded;
                    }
                    PushReaderStep::NeedResource(_) => panic!("reader suspended without opting in"),
                    PushReaderStep::NeedMore => {
                        if complete {
                            break false;
                        }
                        let take = chunk.min(rest.len());
                        let (next, remainder) = rest.split_at(take);
                        buf.push_str(next);
                        rest = remainder;
                    }
                }
            };
            assert!(rejected, "chunk size {chunk} failed to reject the bomb");
        }
    }

    /// The verdict — not merely the event stream — must be identical whole and chunked, under a budget
    /// tight enough that the two could disagree.
    #[test]
    fn a_tight_entity_budget_reaches_the_same_verdict_whole_and_chunked() {
        let filler = "z".repeat(20_000);
        let doc =
            format!("<!DOCTYPE r [<!ENTITY % p \"<!-- {filler} -->\">%p;<!ELEMENT r EMPTY>]><r/>");

        // Just above the document's true single-pass expansion cost: it must parse, and must keep
        // parsing however the bytes are split.
        let generous = ReaderOptions::default()
            .with_max_dtd_work(512 * 1024 * 1024)
            .with_max_incremental_work(512 * 1024 * 1024)
            .with_entity_expansion_limit(30_000);
        let whole = merge_adjacent_text(&events_in_chunks_with(&doc, doc.len(), generous));
        for chunk in [1, 16, 256] {
            assert_eq!(
                summarize(&merge_adjacent_text(&events_in_chunks_with(
                    &doc, chunk, generous
                ))),
                summarize(&whole),
                "chunk size {chunk} disagreed with the whole-buffer parse under a tight budget"
            );
        }

        // Below the true cost: it must be rejected, and rejected at every chunk size too — the budget
        // rollback must not become a way to slip past the cap.
        let stingy = generous.with_entity_expansion_limit(5_000);
        for chunk in [16, 256, doc.len()] {
            let mut reader = PushReader::with_options(&stingy);
            let mut buf = String::new();
            let mut rest = doc.as_str();
            let rejected = loop {
                let complete = rest.is_empty();
                match reader.next_owned_event(&buf, complete) {
                    PushReaderStep::Event(_) => {}
                    PushReaderStep::Eof => break false,
                    PushReaderStep::Error(e) => {
                        break ErrorKind::from(&e) == ErrorKind::EntityLimitExceeded;
                    }
                    PushReaderStep::NeedResource(_) => panic!("reader suspended without opting in"),
                    PushReaderStep::NeedMore => {
                        if complete {
                            break false;
                        }
                        let take = chunk.min(rest.len());
                        let (next, remainder) = rest.split_at(take);
                        buf.push_str(next);
                        rest = remainder;
                    }
                }
            };
            assert!(
                rejected,
                "chunk size {chunk} let an over-budget document through"
            );
        }
    }

    /// Drive `doc` through a push reader in `chunk`-byte pieces, releasing the consumed prefix after
    /// every event, and return the position of the error it ends on.
    fn streamed_error_position(doc: &str, chunk: usize) -> Position {
        let mut reader = PushReader::new();
        let mut buf = String::new();
        let mut rest = doc;
        loop {
            let complete = rest.is_empty();
            match reader.next_owned_event(&buf, complete) {
                PushReaderStep::Event(_) => {
                    let consumed = reader.consumed();
                    if consumed > 0 {
                        reader.release_consumed(&buf, consumed);
                        buf.drain(..consumed);
                    }
                }
                PushReaderStep::Error(e) => return e.position(),
                PushReaderStep::NeedResource(_) => panic!("reader suspended without opting in"),
                PushReaderStep::Eof => panic!("expected an error, got a clean end of input"),
                PushReaderStep::NeedMore => {
                    assert!(!complete, "reader asked for more input past the end");
                    let take = chunk.min(rest.len());
                    let (head, tail) = rest.split_at(take);
                    buf.push_str(head);
                    rest = tail;
                }
            }
        }
    }

    /// The line and column of an error must not depend on how the document was fed in.
    ///
    /// The parser does not maintain line and column as it consumes bytes; it derives them from a
    /// base and the consumed prefix of the buffer when it has an error to place. A streaming reader
    /// may have thrown that prefix away, so it carries the base forward instead — including the byte
    /// before the buffer, without which a `\r\n` split across a compaction counts as two lines. This
    /// pins all of that against the whole-document reader, which never compacts and so takes the
    /// other path through the same code.
    #[test]
    fn error_positions_survive_compaction_of_the_consumed_prefix() {
        // Line terminators of every flavour, so the base crosses each of them, and enough of them
        // that the error is far past anything a single chunk holds.
        let mut doc = String::from("<catalog>\n");
        for i in 0..500 {
            let _ = write!(doc, "<item id=\"{i}\">value {i}</item>\r\n");
            let _ = write!(doc, "<item id=\"b{i}\">value {i}</item>\r");
            let _ = writeln!(doc, "<item id=\"c{i}\">value {i}</item>");
        }
        // A mismatched end tag, so the error lands at a known construct late in the document.
        doc.push_str("</wrong>");

        let mut whole = StringEventReader::from_str(&doc);
        let expected = loop {
            match whole.next_raw_event() {
                Some(Err(e)) => break e.position(),
                Some(Ok(_)) => {}
                None => panic!("the document ends with a mismatched end tag"),
            }
        };
        assert!(
            expected.line > 1000,
            "the error should be far into the document, not at {expected:?}"
        );

        // Chunk sizes that put a compaction boundary in different places relative to the `\r\n`
        // pairs, including one that is certain to split them.
        for chunk in [1, 2, 3, 7, 64, 997] {
            assert_eq!(
                streamed_error_position(&doc, chunk),
                expected,
                "streamed in {chunk}-byte chunks"
            );
        }
    }

    #[test]
    fn push_reader_constructors_copy_short_lived_options() {
        let readers = {
            let options = ReaderOptions::new().with_max_depth(1);
            [
                PushReader::with_options(&options),
                PushReader::with_resource_requests(&options),
            ]
        };
        for mut reader in readers {
            loop {
                match reader.next_event("<r><child/></r>", true) {
                    PushReaderStep::Event(_) => {}
                    PushReaderStep::Error(error) => {
                        assert!(error.is_depth_limit_exceeded(), "{error}");
                        break;
                    }
                    other => panic!("expected depth error, got {other:?}"),
                }
            }
        }
    }
}

#[cfg(test)]
mod test_raw {
    #![expect(
        clippy::unwrap_used,
        clippy::panic,
        clippy::assertions_on_result_states,
        reason = "test code"
    )]
    //! Tests for the raw, lazy tokenizer (`RawReader`).

    extern crate std;

    use crate::reader::raw_reader::RawStep;
    use crate::reader::{RawEvent, RawReader};
    use std::borrow::Cow;
    use std::fmt::Write as _;
    use std::prelude::rust_2024::*;
    use std::{format, panic};

    #[test]
    fn resumable_tokenizer_example() {
        let mut reader = RawReader::new("<item");
        assert!(matches!(reader.next_step(false), RawStep::NeedMore));
        assert_eq!(reader.offset(), 0);
        assert!(matches!(reader.next_step(true), RawStep::Error(_)));
    }

    #[test]
    fn raw_attribute_decode_example() {
        let mut reader = RawReader::new(r#"<item note="A &amp; B"/>"#);
        let RawEvent::StartElement { attrs, .. } = reader.next().unwrap().unwrap() else {
            panic!("expected start element");
        };
        let note = attrs.into_iter().next().unwrap();
        assert_eq!(note.value, "A &amp; B");
        assert_eq!(note.unescape_value().unwrap().as_ref(), "A & B");
    }

    #[test]
    fn checked_attribute_example() {
        let mut reader = RawReader::new(r#"<item id="first" id="second"/>"#);
        let RawEvent::StartElement { attrs, .. } = reader.next().unwrap().unwrap() else {
            panic!("expected start element");
        };
        assert!(attrs.checked().nth(1).unwrap().is_err());
    }

    #[test]
    fn raw_reader_example() {
        let mut reader = RawReader::new(r#"<book id="b1"><title>XML</title></book>"#);
        let RawEvent::StartElement { name, attrs, empty } = reader.next().unwrap().unwrap() else {
            panic!("expected book start");
        };
        assert_eq!(name, "book");
        assert_eq!(attrs.get("id"), Some("b1"));
        assert!(!empty);
    }

    fn events(xml: &str) -> Vec<RawEvent<'_>> {
        let mut out = Vec::new();
        for ev in RawReader::new(xml) {
            out.push(ev.unwrap());
        }
        out
    }

    #[test]
    fn tokenizes_structure() {
        let xml = "<r><a/><b>text</b><!--c--><![CDATA[<z>]]><?pi data?></r>";
        let evs = events(xml);
        assert!(matches!(
            evs[0],
            RawEvent::StartElement {
                name: "r",
                empty: false,
                ..
            }
        ));
        assert!(matches!(
            evs[1],
            RawEvent::StartElement {
                name: "a",
                empty: true,
                ..
            }
        ));
        assert!(matches!(
            evs[2],
            RawEvent::StartElement {
                name: "b",
                empty: false,
                ..
            }
        ));
        assert_eq!(evs[3], RawEvent::Text("text"));
        assert_eq!(evs[4], RawEvent::EndElement { name: "b" });
        assert_eq!(evs[5], RawEvent::Comment("c"));
        assert_eq!(evs[6], RawEvent::CData("<z>"));
        assert_eq!(
            evs[7],
            RawEvent::ProcessingInstruction {
                target: "pi",
                data: "data"
            }
        );
        assert_eq!(evs[8], RawEvent::EndElement { name: "r" });
    }

    #[test]
    fn lazy_attributes_are_borrowed_and_unprocessed() {
        let mut r = RawReader::new(r#"<e id="1" name='a &amp; b' flag="x">"#);
        let RawEvent::StartElement { name, attrs, empty } = r.next().unwrap().unwrap() else {
            panic!("expected start element");
        };
        assert_eq!(name, "e");
        assert!(!empty);
        // get() parses only up to the match.
        assert_eq!(attrs.get("id"), Some("1"));
        // The value is raw: the entity is NOT expanded at this layer.
        assert_eq!(attrs.get("name"), Some("a &amp; b"));
        assert_eq!(attrs.get("missing"), None);
        // Full iteration.
        let all: Vec<_> = attrs.into_iter().map(|a| (a.name, a.value)).collect();
        assert_eq!(all, [("id", "1"), ("name", "a &amp; b"), ("flag", "x")]);
    }

    #[test]
    fn gt_inside_attribute_value_does_not_end_the_tag() {
        let mut r = RawReader::new(r#"<e cmp="a > b" ok="1"/>"#);
        let RawEvent::StartElement { attrs, empty, .. } = r.next().unwrap().unwrap() else {
            panic!();
        };
        assert!(empty);
        assert_eq!(attrs.get("cmp"), Some("a > b"));
        assert_eq!(attrs.get("ok"), Some("1"));
    }

    #[test]
    fn slash_in_value_is_not_an_empty_tag() {
        let mut r = RawReader::new(r#"<a href="x/y">t</a>"#);
        let evs = events(r#"<a href="x/y">t</a>"#);
        let RawEvent::StartElement { attrs, empty, .. } = r.next().unwrap().unwrap() else {
            panic!();
        };
        assert!(!empty, "trailing quote, not a self-closing tag");
        assert_eq!(attrs.get("href"), Some("x/y"));
        assert_eq!(evs[1], RawEvent::Text("t"));
        assert_eq!(evs[2], RawEvent::EndElement { name: "a" });
    }

    #[test]
    fn empty_tag_requires_slash_immediately_before_gt() {
        // Valid empty tags: '/' directly before '>' (with optional space before '/').
        for xml in ["<a/>", "<a />", "<a b='1'/>"] {
            let mut r = RawReader::new(xml);
            let RawEvent::StartElement { empty, .. } = r.next().unwrap().unwrap() else {
                panic!("{xml}");
            };
            assert!(empty, "{xml} should be an empty-element tag");
        }
        // Whitespace between '/' and '>' is not a valid empty tag (per the XML grammar), so the raw
        // reader does not classify `<a / >` as empty.
        let mut r = RawReader::new("<a / >");
        let RawEvent::StartElement { empty, .. } = r.next().unwrap().unwrap() else {
            panic!();
        };
        assert!(!empty, "<a / > is not a self-closing tag");
    }

    #[test]
    fn declaration_and_doctype_with_internal_subset() {
        let xml = r#"<?xml version="1.0"?><!DOCTYPE r [<!ENTITY x "y">]><r/>"#;
        let evs = events(xml);
        assert!(matches!(evs[0], RawEvent::Declaration(d) if d.contains("version")));
        // The doctype's internal subset contains '>' which must not terminate it early.
        assert!(matches!(evs[1], RawEvent::Doctype(d) if d.contains("ENTITY")));
        assert!(matches!(
            evs[2],
            RawEvent::StartElement {
                name: "r",
                empty: true,
                ..
            }
        ));
    }

    #[test]
    fn unterminated_constructs_error() {
        assert!(RawReader::new("<a").next().unwrap().is_err());
        assert!(RawReader::new("<!--x").next().unwrap().is_err());
        assert!(RawReader::new("<![CDATA[x").next().unwrap().is_err());
        assert!(RawReader::new("</a").next().unwrap().is_err());
    }

    #[test]
    fn next_step_reports_complete_unterminated_markup_as_error() {
        let mut reader = RawReader::new("<foo");
        assert!(matches!(reader.next_step(true), RawStep::Error(_)));
    }

    #[test]
    fn skip_element_projects_only_wanted_children() {
        // A record with 4 children; project just `id` and `name`, skipping the rest cheaply.
        let xml = "<item><id>7</id><name>widget</name>\
               <notes><b>lots</b> of <i>nested</i> text</notes>\
               <extra a='1'><x/><y/></extra></item>";
        let mut r = RawReader::new(xml);
        // <item>
        assert!(matches!(
            r.next().unwrap().unwrap(),
            RawEvent::StartElement { name: "item", .. }
        ));

        let mut id = None;
        let mut name = None;
        loop {
            match r.next().unwrap().unwrap() {
                RawEvent::StartElement {
                    name: "id",
                    empty: false,
                    ..
                } => {
                    if let RawEvent::Text(t) = r.next().unwrap().unwrap() {
                        id = Some(t.to_owned());
                    }
                }
                RawEvent::StartElement {
                    name: "name",
                    empty: false,
                    ..
                } => {
                    if let RawEvent::Text(t) = r.next().unwrap().unwrap() {
                        name = Some(t.to_owned());
                    }
                }
                RawEvent::StartElement { empty: false, .. } => r.skip_element().unwrap(),
                RawEvent::EndElement { name: "item" } => break,
                _ => {}
            }
        }
        assert_eq!(id.as_deref(), Some("7"));
        assert_eq!(name.as_deref(), Some("widget"));
    }

    #[test]
    fn skip_element_handles_nested_same_name() {
        let xml = "<r><a><a><a/></a></a><b/></r>";
        let mut r = RawReader::new(xml);
        assert!(matches!(
            r.next().unwrap().unwrap(),
            RawEvent::StartElement { name: "r", .. }
        ));
        assert!(matches!(
            r.next().unwrap().unwrap(),
            RawEvent::StartElement { name: "a", .. }
        ));
        r.skip_element().unwrap();
        // After skipping the nested <a>…</a>, the next event is <b/>.
        assert!(matches!(
            r.next().unwrap().unwrap(),
            RawEvent::StartElement {
                name: "b",
                empty: true,
                ..
            }
        ));
    }

    #[test]
    fn doctype_with_bracket_inside_quoted_literal_is_not_terminated_early() {
        // A ']' (and '>') inside a quoted literal in the internal subset must not end the subset or
        // the DOCTYPE early.
        let xml = r#"<!DOCTYPE r [<!ENTITY x "a]b>c">]><r/>"#;
        let evs = events(xml);
        assert!(
            matches!(evs[0], RawEvent::Doctype(d) if d.contains("ENTITY") && d.contains("a]b>c")),
            "got: {:?}",
            evs[0]
        );
        assert!(matches!(
            evs[1],
            RawEvent::StartElement {
                name: "r",
                empty: true,
                ..
            }
        ));
    }

    #[test]
    fn doctype_with_bracket_inside_comment_is_not_terminated_early() {
        let xml = r"<!DOCTYPE r [<!-- ] -->]><r/>";
        let evs = events(xml);
        assert!(matches!(evs[0], RawEvent::Doctype(d) if d.contains("<!-- ] -->")));
        assert!(matches!(
            evs[1],
            RawEvent::StartElement {
                name: "r",
                empty: true,
                ..
            }
        ));
    }

    #[test]
    fn doctype_with_processing_instruction_is_not_terminated_early() {
        let xml = r"<!DOCTYPE r [<?pi ] ?>]><r/>";
        let evs = events(xml);
        assert!(matches!(evs[0], RawEvent::Doctype(d) if d.contains("<?pi ] ?>")));
        assert!(matches!(
            evs[1],
            RawEvent::StartElement {
                name: "r",
                empty: true,
                ..
            }
        ));
    }

    #[test]
    fn non_lowercase_xml_pi_target_is_a_processing_instruction_not_a_declaration() {
        // Only an exact lowercase `xml` target is a declaration; `XmL` is an ordinary PI here.
        let evs = events("<?XmL foo?><r/>");
        assert_eq!(
            evs[0],
            RawEvent::ProcessingInstruction {
                target: "XmL",
                data: "foo"
            }
        );
        // A real lowercase declaration is still a Declaration.
        let evs = events(r#"<?xml version="1.0"?><r/>"#);
        assert!(matches!(evs[0], RawEvent::Declaration(d) if d.contains("version")));
    }

    #[test]
    fn raw_token_trimming_preserves_unicode_whitespace() {
        let evs = events("<r \t\u{2003}a=\"1\"\u{2003} ><?pi \t\u{2003}data?></r\u{2003} >");
        assert!(matches!(
            evs[0],
            RawEvent::StartElement { attrs, .. } if attrs.as_raw() == "a=\"1\""
        ));
        assert!(matches!(
            evs[1],
            RawEvent::ProcessingInstruction { data, .. } if data == "data"
        ));
        assert!(matches!(
            evs[2],
            RawEvent::EndElement { name } if name == "r"
        ));
    }

    #[test]
    fn next_step_matches_iterator_on_complete_input() {
        // The resumable stepper with `complete = true` must produce exactly the same tokens as the
        // infallible `Iterator` impl (which is itself routed through `next_step`).
        let xml = "<r a=\"1\"><b>hi</b><!--c--><![CDATA[<z>]]><?pi d?></r>";
        let full = events(xml);
        let mut r = RawReader::new(xml);
        let mut got = Vec::new();
        loop {
            match r.next_step(true) {
                RawStep::Event(ev) => got.push(ev),
                RawStep::Eof => break,
                other => panic!("unexpected step: {other:?}"),
            }
        }
        assert_eq!(got, full);
    }

    #[test]
    fn truncated_token_yields_need_more_without_advancing() {
        // For every prefix that cuts a token in half, `next_step(false)` must defer and leave the
        // cursor unmoved so the same position can be retried once more input arrives.
        for xml in [
            "<a b=\"1\">",                      // start tag
            "</abc>",                           // end tag
            "<!-- comment -->",                 // comment
            "<![CDATA[data]]>",                 // cdata
            "<?pi data?>",                      // pi
            "<!DOCTYPE r [<!ENTITY e \"v\">]>", // doctype with internal subset
        ] {
            for cut in 1..xml.len() {
                let slice = &xml[..cut];
                let mut r = RawReader::new(slice);
                match r.next_step(false) {
                    RawStep::NeedMore => {
                        assert_eq!(r.offset(), 0, "{slice:?} advanced on NeedMore");
                    }
                    // A prefix may legitimately contain a complete leading token (e.g. text before
                    // the truncated markup) or end exactly at a boundary; either is fine here.
                    RawStep::Event(_) | RawStep::Eof => {}
                    RawStep::Error(e) => panic!("{slice:?} errored while incomplete: {e:?}"),
                }
            }
        }
    }

    #[test]
    fn resumable_streaming_reassembles_same_events() {
        // Drive the tokenizer as if input arrived in small chunks: re-scan from the last event
        // boundary over a growing prefix, deferring on NeedMore. The reassembled token stream must
        // equal a one-shot parse of the whole document.
        let xml = "<r a=\"1\" b='2'><b>hi</b><!--c--><![CDATA[<z>]]><?pi d?><!DOCTYPE ignored></r>";
        let full = events(xml);
        for chunk in [1usize, 2, 3, 5, 8, 13] {
            let mut got = Vec::new();
            let mut offset = 0usize;
            let mut avail = chunk.min(xml.len());
            loop {
                let complete = avail == xml.len();
                let slice = &xml[..avail];
                let mut r = RawReader::new(slice);
                r.rewind(offset);
                match r.next_step(complete) {
                    RawStep::Event(ev) => {
                        offset = r.offset();
                        got.push(ev);
                    }
                    RawStep::NeedMore => {
                        assert!(!complete, "NeedMore with complete input");
                        avail = (avail + chunk).min(xml.len());
                    }
                    RawStep::Eof => {
                        if complete {
                            break;
                        }
                        avail = (avail + chunk).min(xml.len());
                    }
                    RawStep::Error(e) => panic!("chunk={chunk}: {e:?}"),
                }
            }
            assert_eq!(got, full, "chunk={chunk}");
        }
    }

    #[test]
    fn raw_accessors_rewind_text_and_malformed_attrs_edges() {
        let mut r = RawReader::new("tail");
        assert_eq!(r.next_step(true), RawStep::Event(RawEvent::Text("tail")));
        assert_eq!(r.offset(), 4);
        r.rewind(0);
        assert_eq!(r.next().unwrap().unwrap(), RawEvent::Text("tail"));

        let mut r = RawReader::new(r#"<e a = "1" broken b= c="ok"/>"#);
        let RawEvent::StartElement { attrs, .. } = r.next().unwrap().unwrap() else {
            panic!("expected start tag");
        };
        assert_eq!(attrs.as_raw(), r#"a = "1" broken b= c="ok""#);
        let mut it = attrs.into_iter();
        assert_eq!(it.next().unwrap().value, "1");
        assert_eq!(it.next(), None);

        let mut r = RawReader::new(r#"<e b= c="ok"/>"#);
        let RawEvent::StartElement { attrs, .. } = r.next().unwrap().unwrap() else {
            panic!("expected start tag");
        };
        assert_eq!(attrs.into_iter().next(), None);

        let mut r = RawReader::new("<?solo?><r/>");
        assert_eq!(
            r.next().unwrap().unwrap(),
            RawEvent::ProcessingInstruction {
                target: "solo",
                data: ""
            }
        );
    }

    #[test]
    fn skip_element_surfaces_inner_errors_and_eof() {
        let mut r = RawReader::new("<a><b");
        assert!(matches!(
            r.next().unwrap().unwrap(),
            RawEvent::StartElement { name: "a", .. }
        ));
        assert!(r.skip_element().is_err());

        let mut r = RawReader::new("<a><b>");
        assert!(matches!(
            r.next().unwrap().unwrap(),
            RawEvent::StartElement { name: "a", .. }
        ));
        assert!(r.skip_element().is_err());
    }

    #[test]
    fn raw_single_lt_and_unterminated_doctype_edges() {
        assert!(RawReader::new("<").next().unwrap().is_err());
        assert!(RawReader::new("<!DOCTYPE r [").next().unwrap().is_err());
    }

    /// Errors terminate iteration even though `next_step` leaves the cursor unmoved for retry.
    /// Otherwise `Iterator::next` could yield the same error forever, violating `FusedIterator`.
    #[test]
    fn raw_errors_terminate_the_iterator() {
        for input in ["<", "<!DOCTYPE r [", "<a><b", "<!--", "<?pi", "<![CDATA["] {
            let mut r = RawReader::new(input);
            // Skip any well-formed prefix (e.g. the `<a>` in `"<a><b"`) to reach the failure.
            let first = loop {
                match r.next() {
                    Some(Ok(_)) => {}
                    other => break other.unwrap_or_else(|| panic!("{input:?} yielded no error")),
                }
            };
            assert!(first.is_err(), "{input:?} should fail");
            assert!(r.next().is_none(), "{input:?} kept yielding after an error");
            assert!(r.next().is_none(), "{input:?} is not fused after an error");
        }
    }

    #[test]
    fn raw_attribute_decoding_and_duplicate_boundaries_are_exact() {
        let mut reader = RawReader::new(
            r#"<r plain="borrowed" refs="pre&amp;mid&#65;&lt;&gt;&quot;&apos;post"/>"#,
        );
        let RawEvent::StartElement { attrs, .. } = reader.next().unwrap().unwrap() else {
            panic!("expected start element");
        };
        assert_eq!(
            attrs.into_iter().next().unwrap().unescape_value().unwrap(),
            Cow::Borrowed("borrowed")
        );
        assert_eq!(
            attrs.into_iter().nth(1).unwrap().unescape_value().unwrap(),
            Cow::<str>::Owned("pre&midA<>\"'post".to_owned())
        );

        for value in ["&unknown;", "unterminated&amp", "&#xZZ;", "&#0;", "&#x1;"] {
            let xml = format!("<r a='{value}'/>");
            let mut reader = RawReader::new(&xml);
            let RawEvent::StartElement { attrs, .. } = reader.next().unwrap().unwrap() else {
                panic!("expected start element");
            };
            assert!(attrs.into_iter().next().unwrap().unescape_value().is_err());
        }

        let mut attributes = String::new();
        for index in 0..18 {
            write!(attributes, " a{index}='{index}'").unwrap();
        }
        let xml = format!("<r{attributes} a3='duplicate'/>");
        let mut reader = RawReader::new(&xml);
        let RawEvent::StartElement { attrs, .. } = reader.next().unwrap().unwrap() else {
            panic!("expected start element");
        };
        let mut checked = attrs.checked();
        for index in 0..18 {
            let attribute = checked.next().unwrap().unwrap();
            assert_eq!(attribute.name, format!("a{index}"));
            assert_eq!(attribute.value, index.to_string());
        }
        let duplicate = checked.next().unwrap().unwrap_err();
        assert!(duplicate.is_duplicate_attribute(), "{duplicate:?}");
        assert_eq!(duplicate.context(), Some("a3"));
        assert!(checked.next().is_none());
    }

    #[test]
    fn raw_offsets_and_event_slices_are_byte_exact() {
        let tokens = [
            r#"<?xml version="1.0"?>"#,
            r#"<!DOCTYPE r [<!ENTITY e "x>y">]>"#,
            r#"<r a=">">"#,
            "text",
            "<![CDATA[<x>]]>",
            "<!--comment-->",
            "<?pi data?>",
            "<c/>",
            "</r>",
        ];
        let xml = tokens.concat();
        let mut expected_offset = 0;
        let mut reader = RawReader::new(&xml);

        for (index, token) in tokens.iter().enumerate() {
            let event = reader.next().unwrap().unwrap();
            expected_offset += token.len();
            assert_eq!(reader.offset(), expected_offset, "token {index}: {token:?}");
            match (index, event) {
                (0, RawEvent::Declaration(body)) => assert_eq!(body, r#"xml version="1.0""#),
                (1, RawEvent::Doctype(body)) => {
                    assert_eq!(body, r#"DOCTYPE r [<!ENTITY e "x>y">]"#);
                }
                (2, RawEvent::StartElement { name, attrs, empty }) => {
                    assert_eq!(name, "r");
                    assert_eq!(attrs.as_raw(), r#"a=">""#);
                    assert!(!empty);
                }
                (3, RawEvent::Text(text)) => assert_eq!(text, "text"),
                (4, RawEvent::CData(text)) => assert_eq!(text, "<x>"),
                (5, RawEvent::Comment(text)) => assert_eq!(text, "comment"),
                (6, RawEvent::ProcessingInstruction { target, data }) => {
                    assert_eq!((target, data), ("pi", "data"));
                }
                (
                    7,
                    RawEvent::StartElement {
                        name: "c",
                        empty: true,
                        ..
                    },
                )
                | (8, RawEvent::EndElement { name: "r" }) => {}
                (_, other) => panic!("unexpected token {index}: {other:?}"),
            }
        }
        assert!(reader.next().is_none());
        assert_eq!(reader.offset(), xml.len());
    }

    #[test]
    fn immediate_empty_subtree_skip_and_trailing_text_are_terminal() {
        let mut reader = RawReader::new("<a></a><b/>");
        assert!(matches!(
            reader.next().unwrap().unwrap(),
            RawEvent::StartElement {
                name: "a",
                empty: false,
                ..
            }
        ));
        reader.skip_element().unwrap();
        assert_eq!(reader.offset(), "<a></a>".len());
        assert!(matches!(
            reader.next().unwrap().unwrap(),
            RawEvent::StartElement {
                name: "b",
                empty: true,
                ..
            }
        ));
        assert!(reader.next().is_none());

        let mut text = RawReader::new("trailing");
        assert_eq!(text.next().unwrap().unwrap(), RawEvent::Text("trailing"));
        assert_eq!(text.offset(), "trailing".len());
        assert!(text.next().is_none());
        assert!(text.next().is_none());
    }
}

#[cfg(all(test, feature = "std"))]
mod test_resource_requests {
    #![expect(clippy::unwrap_used, clippy::panic, reason = "test code")]

    //! Suspending the push parser to fetch external resources.

    use core::str;
    use exemel::XmlEvent;
    use exemel::{
        reader::{PushReader, PushReaderStep},
        stream::ReaderOptions,
    };
    use std::collections::BTreeMap;
    use std::fmt::Write as _;
    use std::prelude::rust_2024::*;
    use std::{format, panic};

    /// Drive a push reader to completion, serving resource requests from `resources` and counting how
    /// many times each identifier is asked for.
    ///
    /// `chunk` controls how much of the document is revealed at a time, so the same document can be
    /// driven at every possible split point.
    fn drive(
        doc: &str,
        chunk: usize,
        resources: &BTreeMap<&str, &str>,
    ) -> (Vec<String>, BTreeMap<String, usize>) {
        let mut reader = PushReader::with_resource_requests(&ReaderOptions::default());
        let mut events = Vec::new();
        let mut requests: BTreeMap<String, usize> = BTreeMap::new();
        let mut fed = chunk.min(doc.len());
        let mut buf = String::from(&doc[..fed]);

        loop {
            let complete = fed == doc.len();
            match reader.next_event(&buf, complete) {
                PushReaderStep::Event(ev) => {
                    events.push(describe(&ev));
                    let n = reader.consumed();
                    reader.release_consumed(&buf, n);
                    buf.drain(..n);
                }
                PushReaderStep::Eof => break,
                PushReaderStep::NeedMore => {
                    assert!(!complete, "NeedMore on complete input for {doc:?}");
                    let next = (fed + chunk.max(1)).min(doc.len());
                    buf.push_str(&doc[fed..next]);
                    fed = next;
                }
                PushReaderStep::NeedResource(request) => {
                    let system_id = request.system_id();
                    let count = requests.entry(system_id.to_string()).or_default();
                    *count += 1;
                    assert!(
                        *count <= 8,
                        "{system_id} requested {count} times: answers are not being remembered"
                    );
                    if let Some(text) = resources.get(system_id) {
                        request.provide(text);
                    } else {
                        request.unavailable();
                    }
                }
                PushReaderStep::Error(e) => panic!("unexpected error for {doc:?}: {e}"),
            }
        }
        (events, requests)
    }

    fn describe(ev: &XmlEvent<'_>) -> String {
        match ev {
            XmlEvent::StartElement { name, .. } => format!("start {:?}", name.local),
            XmlEvent::EndElement { name, .. } => format!("end {:?}", name.local),
            XmlEvent::Text(t) => format!("text {}", t.trim()),
            other => format!("{other:?}"),
        }
    }

    /// A document whose external DTD subset declares the entity its body then references. Nothing can
    /// be resolved from the document alone, so the parse must suspend to make progress.
    const DOC: &str = concat!("<!DOCTYPE r SYSTEM \"ext.dtd\">", "<r>&greeting;</r>");

    const EXT_DTD: &str = "<!ENTITY greeting \"hello\">";

    fn resources() -> BTreeMap<&'static str, &'static str> {
        BTreeMap::from([("ext.dtd", EXT_DTD)])
    }

    #[test]
    fn a_suspended_parse_resumes_once_the_resource_is_supplied() {
        let (events, requests) = drive(DOC, DOC.len(), &resources());
        assert!(
            events.contains(&"text hello".to_string()),
            "external entity was not expanded: {events:?}"
        );
        assert_eq!(
            requests.get("ext.dtd"),
            Some(&1),
            "expected exactly one request for the external subset"
        );
    }

    /// An atomically-parsed DOCTYPE is re-parsed from the top on every refill, so memoization
    /// prevents the same URI from being re-requested once per chunk boundary.
    #[test]
    fn a_resource_is_requested_only_once_however_the_input_is_chunked() {
        for chunk in 1..=DOC.len() {
            let (events, requests) = drive(DOC, chunk, &resources());
            assert!(
                events.contains(&"text hello".to_string()),
                "chunk {chunk}: entity not expanded: {events:?}"
            );
            assert_eq!(
                requests.get("ext.dtd"),
                Some(&1),
                "chunk {chunk}: resource fetched more than once ({requests:?})"
            );
        }
    }

    /// Chunk-invariance: the event stream must not depend on how the input was split.
    #[test]
    fn the_event_stream_is_identical_at_every_chunk_size() {
        let (expected, _) = drive(DOC, DOC.len(), &resources());
        for chunk in 1..=DOC.len() {
            let (got, _) = drive(DOC, chunk, &resources());
            assert_eq!(got, expected, "chunk {chunk} diverged");
        }
    }

    /// Answering `None` must be remembered too, or the parser would ask forever.
    #[test]
    fn an_unavailable_resource_is_asked_for_once_and_then_skipped() {
        let empty = BTreeMap::new();
        for chunk in [1, 7, DOC.len()] {
            let (events, requests) = drive(DOC, chunk, &empty);
            assert_eq!(
                requests.get("ext.dtd"),
                Some(&1),
                "chunk {chunk}: unavailable resource re-requested ({requests:?})"
            );
            assert!(
                !events.contains(&"text hello".to_string()),
                "chunk {chunk}: entity expanded despite being unavailable"
            );
        }
    }

    #[test]
    fn owned_events_preserve_resource_request_identifiers() {
        let mut reader = PushReader::with_resource_requests(&ReaderOptions::default());

        assert!(matches!(
            reader.next_owned_event(DOC, true),
            PushReaderStep::Event(XmlEvent::StartDocument { .. })
        ));
        match reader.next_owned_event(DOC, true) {
            PushReaderStep::NeedResource(request) => {
                assert_eq!(request.public_id(), None);
                assert_eq!(request.system_id(), "ext.dtd");
                request.unavailable();
            }
            other => panic!("expected owned resource request, got {other:?}"),
        }
    }

    #[test]
    fn complete_truncated_input_errors_while_resource_requests_are_enabled() {
        let mut reader = PushReader::with_resource_requests(&ReaderOptions::default());
        let mut saw_root = false;

        loop {
            match reader.next_event("<r>", true) {
                PushReaderStep::Event(XmlEvent::StartElement { .. }) => saw_root = true,
                PushReaderStep::Event(_) => {}
                PushReaderStep::Error(error) => {
                    assert!(saw_root);
                    assert!(error.is_unexpected_eof());
                    break;
                }
                PushReaderStep::Eof => panic!("truncated document reached EOF"),
                PushReaderStep::NeedMore => panic!("complete input requested more data"),
                PushReaderStep::NeedResource(_) => panic!("document has no external resources"),
            }
        }
    }

    #[test]
    fn complete_partial_start_tag_errors_while_resource_requests_are_enabled() {
        let mut reader = PushReader::with_resource_requests(&ReaderOptions::default());
        assert!(matches!(
            reader.next_event("<r", true),
            PushReaderStep::Event(XmlEvent::StartDocument { .. })
        ));
        assert!(matches!(
            reader.next_event("<r", true),
            PushReaderStep::Error(error) if error.is_unexpected_eof()
        ));
    }

    /// Without opting in, an external reference is skipped and the parser never suspends — the
    /// XXE-safe default, and the behavior every pre-existing caller relies on.
    #[test]
    fn a_reader_without_resource_requests_never_suspends() {
        let mut reader = PushReader::new();
        let mut saw_text = false;
        let mut buf = String::from(DOC);
        loop {
            match reader.next_event(&buf, true) {
                PushReaderStep::Event(ev) => {
                    if let XmlEvent::Text(t) = &ev
                        && t.trim() == "hello"
                    {
                        saw_text = true;
                    }
                    let n = reader.consumed();
                    reader.release_consumed(&buf, n);
                    buf.drain(..n);
                }
                PushReaderStep::Eof => break,
                PushReaderStep::NeedResource(_) => panic!("suspended without opting in"),
                PushReaderStep::NeedMore => panic!("NeedMore on complete input"),
                PushReaderStep::Error(e) => panic!("unexpected error: {e}"),
            }
        }
        assert!(!saw_text, "external entity resolved without a resolver");
    }

    /// The case that makes the resource cache load-bearing.
    ///
    /// An external parameter entity referenced *early* in the internal subset, with a long tail of
    /// declarations after it, is the shape that makes answer retention essential: the DOCTYPE is
    /// parsed atomically, so every
    /// refill re-parses the span from the top and re-reaches the reference. Without answers surviving
    /// the rollback the same URI is requested once per refill boundary — 593 times for this document
    /// at a one-byte chunk, where a caller doing real network I/O would refetch every time.
    #[test]
    fn an_external_parameter_entity_is_fetched_once_despite_the_doctype_being_re_parsed() {
        let mut tail = String::new();
        for i in 0..30 {
            let _ = write!(tail, "<!ELEMENT e{i} EMPTY>");
        }
        let doc =
            format!("<!DOCTYPE r [<!ENTITY % pe SYSTEM \"pe.dtd\">%pe;{tail}]><r>&greeting;</r>");
        let resources = BTreeMap::from([("pe.dtd", "<!ENTITY greeting \"hi\">")]);

        for chunk in [1, 2, 3, 17, 64, doc.len()] {
            let (events, requests) = drive(&doc, chunk, &resources);
            assert_eq!(
                requests.get("pe.dtd"),
                Some(&1),
                "chunk {chunk}: external PE fetched {:?} times, not once",
                requests.get("pe.dtd")
            );
            assert!(
                events.contains(&"text hi".to_string()),
                "chunk {chunk}: entity from the external PE was not expanded: {events:?}"
            );
        }
    }

    #[test]
    fn low_level_requests_are_single_use_and_terminal_after_failure() {
        use crate::{Error, ErrorCategory, Position};
        let xml = b"<!DOCTYPE r SYSTEM 'main.dtd'><r>&external;&external;</r>";
        for fail in [false, true] {
            let mut reader = PushReader::with_resource_requests(&ReaderOptions::default());
            let expected = if fail {
                ErrorCategory::ResourceLimit
            } else {
                ErrorCategory::Cancelled
            };
            loop {
                match reader.next_event(str::from_utf8(xml).unwrap(), true) {
                    PushReaderStep::Event(_) => {}
                    PushReaderStep::NeedResource(request) => {
                        if fail {
                            assert_eq!(
                                request
                                    .fail(Error::resource_limit(Position::START))
                                    .unwrap_err()
                                    .category(),
                                expected
                            );
                        } else {
                            drop(request);
                        }
                        break;
                    }
                    other => panic!("{other:?}"),
                }
            }
            match reader.next_event("<new/>", true) {
                PushReaderStep::Error(error) => assert_eq!(error.category(), expected),
                other => panic!("{other:?}"),
            }
            assert!(matches!(
                reader.next_event("<new/>", true),
                PushReaderStep::Eof
            ));
        }
    }
}

#[cfg(test)]
mod test_robustness {
    #![expect(
        clippy::unwrap_used,
        clippy::panic,
        clippy::assertions_on_result_states,
        clippy::format_push_string,
        reason = "regression test harness pinning correctness and security invariants"
    )]
    //! Regression tests pinning correctness and security invariants of the reader.

    extern crate std;

    use super::test_resource_reader::ResourceReader;
    use crate as exemel;
    use crate::reader::test_error_kind as error_kind;
    use error_kind::ErrorKind;
    #[cfg(feature = "std")]
    use std::cell::Cell;
    #[cfg(feature = "std")]
    use std::io;
    use std::prelude::rust_2024::*;
    #[cfg(feature = "std")]
    use std::rc::Rc;
    use std::thread;
    #[cfg(feature = "std")]
    use std::vec;
    use std::{format, panic};

    use crate::{
        reader::{NamespaceReader, RawEvent},
        reader::{PushReader, PushReaderStep},
        stream::adapters::StringEventReader,
        stream::{DtdPolicy, ReaderOptions},
    };
    use exemel::Error;
    use exemel::XmlEvent;
    #[cfg(feature = "std")]
    use exemel::stream::adapters::IoEventReader;

    #[test]
    fn owned_string_inputs_work_with_push_and_namespace_readers() {
        let mut push = PushReader::new();
        let input = String::from("<root/>");
        loop {
            match push.next_owned_event(&input, true) {
                PushReaderStep::Event(XmlEvent::StartElement { .. }) => break,
                PushReaderStep::Event(_) => {}
                step => panic!("expected a start element, got {step:?}"),
            }
        }

        let namespaces = NamespaceReader::new("<root/>");
        assert_eq!(
            namespaces.resolve_prefix(String::from("xml")),
            Some(crate::XML_NS_URI)
        );
    }

    fn check_generated_input(
        n: usize,
        build: impl FnOnce(usize) -> String,
        check: impl FnOnce(&str),
    ) {
        check(&build(n));
    }

    /// Parse `xml` to completion with `options`, returning the first error (if any).
    fn parse_all_with(xml: &str, options: ReaderOptions) -> Result<usize, Error> {
        let mut reader = StringEventReader::from_str_with_options(xml, &options);
        let mut count = 0_usize;
        while let Some(ev) = reader.next_raw_event() {
            ev?;
            count += 1;
        }
        Ok(count)
    }

    /// Parse `xml` to completion with default options.
    fn parse_all(xml: &str) -> Result<usize, Error> {
        parse_all_with(xml, ReaderOptions::default())
    }

    // ---------------------------------------------------------------------------------------------
    // Numeric character references must not accept a leading `+`.
    // ---------------------------------------------------------------------------------------------

    #[test]
    fn plus_signed_char_refs_are_rejected_in_text_and_attributes() {
        // A sanitizer that decodes `&#60;` to spot a `<` must not be bypassed by `&#+60;`.
        assert!(parse_all("<a>&#+65;</a>").is_err());
        assert!(parse_all("<a>&#x+41;</a>").is_err());
        assert!(parse_all("<a>&#+60;</a>").is_err());
        assert!(parse_all(r#"<a v="&#+65;"/>"#).is_err());
        assert!(parse_all(r#"<a v="&#x+41;"/>"#).is_err());
        // The unsigned forms are still accepted and decode to the same characters.
        assert!(parse_all("<a>&#65;</a>").is_ok());
        assert!(parse_all("<a>&#x41;</a>").is_ok());
        assert!(parse_all(r#"<a v="&#65;"/>"#).is_ok());
    }

    // ---------------------------------------------------------------------------------------------
    // `NamespaceReader` depth tracking on unmatched end tags.
    // ---------------------------------------------------------------------------------------------

    #[test]
    fn namespace_reader_survives_an_unmatched_end_tag() {
        // `RawReader` is well-formedness-light and happily emits an `EndElement` with no matching
        // start tag. `NamespaceReader` must handle an unmatched end tag without underflowing its
        // depth counter, keeping namespace scope tracking sane for everything that follows.
        let mut reader = NamespaceReader::new("</a></b><c xmlns='urn:x'><d/></c>");
        let mut names = Vec::new();
        while let Some(ev) = reader.next() {
            match ev.unwrap() {
                RawEvent::StartElement { name, .. } => {
                    names.push(name);
                    // Scope tracking must still be sane after the underflow-triggering end tags.
                    if name == "d" {
                        assert_eq!(reader.resolve_element("d").uri, Some("urn:x"));
                    }
                }
                RawEvent::EndElement { name } => names.push(name),
                _ => {}
            }
        }
        assert_eq!(names, ["a", "b", "c", "d", "c"]);
    }

    // ---------------------------------------------------------------------------------------------
    // Streaming readers must not reject valid XML at a chunk boundary.
    // ---------------------------------------------------------------------------------------------

    /// A `std::io::Read` source that hands out at most `chunk` bytes per `read` call, so the
    /// streaming reader is forced to stop at every possible buffer boundary.
    #[cfg(feature = "std")]
    struct ChunkedSource {
        data: Vec<u8>,
        pos: usize,
        chunk: usize,
        /// Total bytes handed to the reader, observable after the source has been moved into it.
        consumed: Rc<Cell<usize>>,
    }

    #[cfg(feature = "std")]
    impl ChunkedSource {
        fn new(data: Vec<u8>, chunk: usize) -> Self {
            Self {
                data,
                pos: 0,
                chunk,
                consumed: Rc::new(Cell::new(0)),
            }
        }
    }

    #[cfg(feature = "std")]
    impl io::Read for ChunkedSource {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = self.chunk.min(buf.len()).min(self.data.len() - self.pos);
            buf[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
            self.pos += n;
            self.consumed.set(self.pos);
            Ok(n)
        }
    }

    #[cfg(feature = "std")]
    fn stream_text(xml: &str, chunk: usize, options: ReaderOptions) -> Result<String, ErrorKind> {
        let mut reader = IoEventReader::from_reader_with_options(
            ChunkedSource::new(xml.as_bytes().to_vec(), chunk),
            &options,
        );
        let mut text = String::new();
        while let Some(ev) = reader.next_raw_event() {
            match ev.map_err(|e| ErrorKind::from(&e))? {
                XmlEvent::Text(t) | XmlEvent::CData(t) => text.push_str(t.as_str()),
                _ => {}
            }
        }
        Ok(text)
    }

    #[cfg(feature = "std")]
    #[test]
    fn coalesced_streaming_is_chunk_size_independent() {
        let mut options = ReaderOptions::default();
        options = options.with_coalesce_character_data(true);

        for xml in [
            "<a><![CDATA[x]]>y</a>",
            "<a>y<![CDATA[x]]></a>",
            "<a><![CDATA[x]]><![CDATA[z]]>y</a>",
            "<a>p&amp;q<![CDATA[r]]>s</a>",
            "<!DOCTYPE a [<!ENTITY e \"E\">]><a>&e;<![CDATA[c]]>t</a>",
        ] {
            let expected = stream_text(xml, xml.len(), options).unwrap();
            for chunk in 1..=xml.len() {
                let got = stream_text(xml, chunk, options);
                assert_eq!(
                    got.as_deref(),
                    Ok(expected.as_str()),
                    "chunk size {chunk} changed the result for {xml}"
                );
            }
        }
    }

    // ---------------------------------------------------------------------------------------------
    // The entity-expansion budget is cumulative across attribute values.
    // ---------------------------------------------------------------------------------------------

    /// Build a document whose *attribute values* each expand to roughly `per_attr` characters,
    /// repeated `attrs` times across separate elements — so a per-value budget never fires.
    fn attribute_expansion_bomb(levels: usize, attrs: usize) -> String {
        let mut doc = String::from("<!DOCTYPE r [\n<!ENTITY a0 \"0123456789\">\n");
        for i in 1..levels {
            doc.push_str(&format!(
                "<!ENTITY a{i} \"&a{prev};&a{prev};&a{prev};&a{prev};\">\n",
                prev = i - 1
            ));
        }
        doc.push_str("]>\n<r>");
        for i in 0..attrs {
            doc.push_str(&format!("<e{i} v=\"&a{last};\"/>", last = levels - 1));
        }
        doc.push_str("</r>");
        doc
    }

    #[test]
    fn entity_budget_is_cumulative_across_attributes() {
        // Each attribute value expands to 10 * 4^7 = 163_840 characters. With a 1_000_000-character
        // total budget, at most six such attributes may be expanded before the budget is exhausted;
        // 64 of them must be rejected. `decode_impl` draws from the same cumulative budget across
        // attribute values instead of a fresh one per value.
        let doc = attribute_expansion_bomb(8, 64);
        let mut options = ReaderOptions::default();
        options = options.with_entity_expansion_limit(1_000_000);

        let err = parse_all_with(&doc, options).expect_err("cumulative budget must be exceeded");
        assert!(err.is_entity_limit_exceeded());
    }

    #[test]
    fn cumulative_budget_spans_attributes_and_text() {
        // A budget consumed by content expansion must also constrain later attribute expansion.
        let mut doc = String::from("<!DOCTYPE r [<!ENTITY big \"");
        doc.push_str(&"x".repeat(4096));
        doc.push_str("\">]>\n<r>");
        for _ in 0..20 {
            doc.push_str("&big;");
        }
        doc.push_str("<e v=\"&big;\"/></r>");

        let mut options = ReaderOptions::default();
        // 20 content expansions of 4096 chars = 81_920; the attribute expansion then overruns.
        options = options.with_entity_expansion_limit(82_000);
        let err = parse_all_with(&doc, options).expect_err("cumulative budget must be exceeded");
        assert!(err.is_entity_limit_exceeded());

        // With headroom for both, the same document parses.
        options = options.with_entity_expansion_limit(200_000);
        assert!(parse_all_with(&doc, options).is_ok());
    }

    // ---------------------------------------------------------------------------------------------
    // Parameter-entity expansion budget, and duplicated `att_decls`.
    // ---------------------------------------------------------------------------------------------

    #[test]
    fn parameter_entity_budget_is_cumulative() {
        // A parameter entity with a 5 KiB body, referenced from the internal subset at `DeclSep`
        // position 40 times. Each `%p;` expansion draws from the same cumulative
        // `entity_expansion_limit`, so enough references exhaust the budget.
        let body = "a".repeat(5_000);
        let mut doc = format!("<!DOCTYPE r [\n<!ENTITY % p \"<!--{body}-->\">\n");
        for _ in 0..40 {
            doc.push_str("%p;\n");
        }
        doc.push_str("]>\n<r/>");

        let mut options = ReaderOptions::default();
        // 40 x ~5 KiB = ~200 KiB cumulative; a single expansion costs ~5 KiB.
        options = options.with_entity_expansion_limit(60_000);
        let err = parse_all_with(&doc, options).expect_err("cumulative PE budget must be exceeded");
        assert!(err.is_entity_limit_exceeded());

        // A handful of references still fits comfortably within the same limit.
        let mut small = format!("<!DOCTYPE r [\n<!ENTITY % p \"<!--{body}-->\">\n");
        for _ in 0..5 {
            small.push_str("%p;\n");
        }
        small.push_str("]>\n<r/>");
        assert!(parse_all_with(&small, options).is_ok());
    }

    #[test]
    fn repeated_attlist_declarations_do_not_grow_the_table() {
        // XML §3.3: when the same attribute of the same element is declared more than once, the
        // first declaration binds and the rest are ignored, so `att_decls` holds exactly one entry
        // per attribute regardless of how many duplicate declarations the DTD contains.
        check_generated_input(
            40_000,
            |n| {
                let mut doc = String::from("<!DOCTYPE r [\n");
                for _ in 0..n {
                    doc.push_str("<!ATTLIST r a CDATA \"v\">\n");
                }
                doc.push_str("]>\n<r/>");
                doc
            },
            |doc| {
                let mut reader = StringEventReader::from_str(doc);
                while let Some(ev) = reader.next_raw_event() {
                    ev.unwrap();
                }
                // Only the first declaration is retained, so the table holds exactly one default.
                let defaults: Vec<_> = reader.attribute_defaults().collect();
                assert_eq!(
                    defaults.len(),
                    1,
                    "ignored duplicate ATTLIST declarations were still stored"
                );
                assert_eq!(defaults[0].value(), "v");
            },
        );
    }

    // ---------------------------------------------------------------------------------------------
    // `max_document_size` bounds raw source bytes, not just decoded text.
    // ---------------------------------------------------------------------------------------------

    #[cfg(feature = "std")]
    #[test]
    fn max_document_size_bounds_buffered_raw_bytes() {
        // UTF-16LE decodes incrementally, but the source-byte limit still must stop the reader before
        // it accepts a megabyte under a 1 KiB cap.
        let mut body = String::from("<r>");
        body.push_str(&"a".repeat(1024 * 1024));
        body.push_str("</r>");
        let mut bytes = vec![0xFF, 0xFE];
        bytes.extend(body.encode_utf16().flat_map(u16::to_le_bytes));

        let mut options = ReaderOptions::default();
        options = options.with_max_document_size(1024);

        let total = bytes.len();
        let source = ChunkedSource::new(bytes, 4096);
        let consumed = Rc::clone(&source.consumed);
        let mut reader = IoEventReader::from_reader_with_options(source, &options);
        let mut saw_error = false;
        while let Some(ev) = reader.next_raw_event() {
            if ev.is_err() {
                saw_error = true;
                break;
            }
        }
        assert!(saw_error, "raw byte buffer escaped max_document_size");
        // The point of the limit is to stop *buffering*, so the failure must happen long before the
        // whole document has been pulled in.
        let read = consumed.get();
        assert!(
            read < total / 8,
            "read {read} of {total} bytes before enforcing a 1 KiB max_document_size"
        );
    }

    /// The raw-byte limit at its boundary, with the error identified rather than merely counted.
    ///
    /// The test above proves the guard exists by feeding a megabyte under a 1 KiB cap, which leaves
    /// `>`→`>=` alive: a document of *exactly* the permitted size is the only input that distinguishes
    /// them, and a one-byte narrowing of a documented limit is a compatibility break nobody would see.
    /// UTF-16LE exercises the decoding path while `source_len` tracks the input-byte boundary.
    #[cfg(feature = "std")]
    #[test]
    fn max_document_size_admits_a_document_of_exactly_the_limit() {
        let mut bytes = vec![0xFF, 0xFE];
        bytes.extend("<r>hello</r>".encode_utf16().flat_map(u16::to_le_bytes));
        let size = bytes.len();

        let read_all = |limit: usize| -> Result<(), Error> {
            let options = ReaderOptions::default().with_max_document_size(limit);
            let mut reader = IoEventReader::from_reader_with_options(
                ChunkedSource::new(bytes.clone(), size),
                &options,
            );
            while let Some(ev) = reader.next_raw_event() {
                ev?;
            }
            Ok(())
        };

        read_all(size).expect("a document of exactly max_document_size bytes must be accepted");

        let err = read_all(size - 1).expect_err("one byte over the limit must be refused");
        assert_eq!(ErrorKind::from(&err), ErrorKind::ResourceLimit);
        assert!(
            format!("{err}").contains("document size limit exceeded"),
            "refused for the wrong reason: {err}"
        );
    }

    // ---------------------------------------------------------------------------------------------
    // Wide-element attribute handling.
    // ---------------------------------------------------------------------------------------------

    #[test]
    fn wide_elements_accept_distinct_attributes() {
        let elements = 80;
        check_generated_input(
            1_000,
            |attrs| {
                let mut doc = String::from("<r>");
                for _ in 0..elements {
                    doc.push_str("<e");
                    for a in 0..attrs {
                        doc.push_str(&format!(" a{a}=\"v\""));
                    }
                    doc.push_str("/>");
                }
                doc.push_str("</r>");
                doc
            },
            // Each `<e/>` is a start and an end event, framed by `<r>` and the document events.
            |doc| assert_eq!(parse_all(doc).unwrap(), elements * 2 + 4),
        );
    }

    #[test]
    fn duplicate_attributes_are_still_rejected() {
        // Above and below the linear-scan threshold, and for both the literal-name and the
        // expanded-name (namespace) forms.
        assert!(parse_all(r#"<a x="1" x="2"/>"#).is_err());
        let mut many = String::from("<a");
        for i in 0..200 {
            many.push_str(&format!(" a{i}=\"v\""));
        }
        many.push_str(" a7=\"dup\"/>");
        assert!(parse_all(&many).is_err());

        // Same expanded name reached through two different prefixes bound to the same URI.
        assert!(parse_all(r#"<a xmlns:p="urn:x" xmlns:q="urn:x" p:v="1" q:v="2"/>"#).is_err());
        let mut ns_many = String::from(r#"<a xmlns:p="urn:x" xmlns:q="urn:x""#);
        for i in 0..200 {
            ns_many.push_str(&format!(" a{i}=\"v\""));
        }
        ns_many.push_str(r#" p:v="1" q:v="2"/>"#);
        assert!(parse_all(&ns_many).is_err());

        // Duplicate namespace declarations are caught on the literal name.
        assert!(parse_all(r#"<a xmlns:p="urn:x" xmlns:p="urn:y"/>"#).is_err());
    }

    #[test]
    fn distinct_attributes_with_matching_name_fingerprints_are_accepted() {
        // Same length and boundary bytes, different middle bytes.
        assert!(parse_all(r#"<a abc="1" axc="2" abbc="3" axxc="4" abc5="5"/>"#).is_ok());
        assert!(parse_all(r#"<a abc="1" axc="2" abc="3"/>"#).is_err());

        // An unprefixed name and a prefixed name with the same local part are different expanded
        // names, in either order.
        assert!(parse_all(r#"<a xmlns:p="urn:x" v="1" p:v="2"/>"#).is_ok());
        assert!(parse_all(r#"<a xmlns:p="urn:x" p:v="1" v="2"/>"#).is_ok());
        assert!(parse_all(r#"<a xmlns:p="urn:x" p:v="1" p:v="2"/>"#).is_err());
        assert!(parse_all(r#"<a xml:lang="en" xml:lang="fr"/>"#).is_err());
    }

    // ---------------------------------------------------------------------------------------------
    // Large declaration tables and namespace scopes.
    // ---------------------------------------------------------------------------------------------

    #[test]
    fn many_distinct_entity_declarations_parse() {
        // Tens of thousands of distinct `<!ENTITY>` declarations; the "first declaration wins"
        // check must not scan the whole table per declaration.
        check_generated_input(
            20_000,
            |n| {
                let mut doc = String::from("<!DOCTYPE r [\n");
                for i in 0..n {
                    doc.push_str(&format!("<!ENTITY e{i} \"v\">\n"));
                }
                doc.push_str("]>\n<r/>");
                doc
            },
            |doc| {
                parse_all(doc).unwrap();
            },
        );
    }

    #[test]
    fn namespace_reader_resolves_missing_prefix_through_deep_scopes() {
        // Deeply-nested elements, each declaring a namespace: unwinding the scope on pop and
        // resolving a name must not walk the whole in-scope list.
        let build = |depth: usize| {
            let mut doc = String::new();
            for i in 0..depth {
                doc.push_str(&format!("<e xmlns:p{i}='urn:{i}'>"));
            }
            for _ in 0..depth {
                doc.push_str("</e>");
            }
            doc
        };
        let walk = |doc: &str| {
            let mut reader = NamespaceReader::new(doc);
            let mut count = 0_usize;
            while let Some(ev) = reader.next() {
                ev.unwrap();
                count += 1;
                // Resolving an unbound prefix is the worst case for the in-scope walk.
                assert!(reader.resolve_prefix("nope").is_none());
            }
            count
        };
        assert_eq!(walk(&build(5_000)), 10_000);
    }

    #[test]
    fn many_distinct_general_entities_resolve() {
        // Many declared entities, each referenced once: each reference must not perform a linear
        // scan of the declaration table.
        check_generated_input(
            10_000,
            |n| {
                let mut doc = String::from("<!DOCTYPE r [\n");
                for i in 0..n {
                    doc.push_str(&format!("<!ENTITY e{i} \"v\">\n"));
                }
                doc.push_str("]>\n<r>");
                for i in 0..n {
                    doc.push_str(&format!("&e{i};"));
                }
                doc.push_str("</r>");
                doc
            },
            |doc| {
                parse_all(doc).unwrap();
            },
        );
    }

    #[test]
    fn unprefixed_names_resolve_under_deep_namespace_bindings() {
        // Namespace processing must not walk the whole in-scope binding stack per name, including
        // the unprefixed arm looking for a default binding that never exists.
        let depth = 10_000;
        let options = ReaderOptions::default().with_max_depth(depth + 8);
        check_generated_input(
            depth,
            |depth| {
                let mut doc = String::new();
                for i in 0..depth {
                    doc.push_str(&format!("<e xmlns:p{i}='urn:{i}' a='v'>"));
                }
                for _ in 0..depth {
                    doc.push_str("</e>");
                }
                doc
            },
            |doc| assert_eq!(parse_all_with(doc, options).unwrap(), depth * 2 + 2),
        );
    }

    #[test]
    fn many_attribute_defaults_parse_alongside_explicit_attributes() {
        const ELEMENTS: usize = 200;
        fn doc(decls: usize, attrs: usize) -> String {
            let mut doc = String::from("<!DOCTYPE r [\n");
            for i in 0..decls {
                doc.push_str(&format!("<!ATTLIST e d{i} CDATA \"x\">\n"));
            }
            doc.push_str("]>\n<r>");
            for _ in 0..ELEMENTS {
                doc.push_str("<e");
                for i in 0..attrs {
                    doc.push_str(&format!(" a{i}=\"v\""));
                }
                doc.push_str("/>");
            }
            doc.push_str("</r>");
            doc
        }

        parse_all(&doc(1_000, 100)).unwrap();
    }

    #[test]
    fn default_attributes_are_still_injected_and_deduplicated() {
        let doc = r#"<!DOCTYPE r [<!ATTLIST r a CDATA "def" b CDATA "two">]><r b="given"/>"#;
        let mut reader = StringEventReader::from_str(doc);
        let mut seen = Vec::new();
        while let Some(ev) = reader.next_raw_event() {
            if let XmlEvent::StartElement { attributes, .. } = ev.unwrap() {
                for a in &attributes {
                    seen.push((
                        reader.interner().resolve(a.name.local).to_string(),
                        a.value.as_str().to_string(),
                    ));
                }
            }
        }
        seen.sort();
        assert_eq!(
            seen,
            [
                ("a".to_string(), "def".to_string()),
                ("b".to_string(), "given".to_string())
            ]
        );
    }

    #[test]
    fn many_element_and_notation_declarations_parse() {
        check_generated_input(
            20_000,
            |n| {
                let mut doc = String::from("<!DOCTYPE r [\n");
                for i in 0..n {
                    doc.push_str(&format!("<!ELEMENT z{i} ANY>\n"));
                    doc.push_str(&format!("<!NOTATION n{i} SYSTEM \"u\">\n"));
                }
                doc.push_str("]>\n<r/>");
                doc
            },
            |doc| {
                parse_all(doc).unwrap();
            },
        );
    }

    // ---------------------------------------------------------------------------------------------
    // DTD declarations and chunked streaming.
    // ---------------------------------------------------------------------------------------------

    #[test]
    fn many_external_entity_declarations_parse() {
        // `parse_entity_decl`/`parse_external_id` must probe for `NDATA` without taking a full
        // parser snapshot per declaration.
        check_generated_input(
            40_000,
            |n| {
                let mut doc = String::from("<!DOCTYPE r [\n");
                for i in 0..n {
                    doc.push_str(&format!("<!ENTITY x{i} SYSTEM \"u{i}\">\n"));
                }
                doc.push_str("]>\n<r/>");
                doc
            },
            |doc| {
                parse_all(doc).unwrap();
            },
        );
    }

    #[cfg(feature = "std")]
    #[test]
    fn streaming_accepts_many_id_attributes_in_chunks() {
        // `next_event` must not clone the whole parser before every event while the input is
        // incomplete.
        let depth = 400;
        let options = ReaderOptions::default().with_max_depth(depth + 8);
        check_generated_input(
            100,
            |repeats| {
                let mut doc = String::from("<!DOCTYPE r [<!ATTLIST i k ID #IMPLIED>]><r>");
                for r in 0..repeats {
                    for d in 0..depth {
                        doc.push_str(&format!("<i k=\"k{r}_{d}\">"));
                    }
                    for _ in 0..depth {
                        doc.push_str("</i>");
                    }
                }
                doc.push_str("</r>");
                doc
            },
            |doc| {
                let mut reader = IoEventReader::from_reader_with_options(
                    ChunkedSource::new(doc.as_bytes().to_vec(), 4096),
                    &options,
                );
                while let Some(ev) = reader.next_raw_event() {
                    ev.unwrap();
                }
            },
        );
    }

    // ---------------------------------------------------------------------------------------------
    // DTD-side recursion and validation scans.
    // ---------------------------------------------------------------------------------------------

    #[test]
    fn deeply_nested_content_models_are_rejected_not_fatal() {
        // `parse_cp` recurses once per `(` up to `max_depth`; a deeply-parenthesised content model
        // must fail with an ordinary error rather than overflow the native stack, whatever
        // `max_depth` says. Run on a small stack to make an overflow observable.
        let depth = 2_400;
        let handle = thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(move || {
                let mut doc = String::from("<!DOCTYPE r [<!ELEMENT r ");
                doc.push_str(&"(".repeat(depth));
                doc.push('a');
                doc.push_str(&")".repeat(depth));
                doc.push_str(">]><r/>");

                let mut options = ReaderOptions::default();
                options = options.with_max_depth(4096);
                parse_all_with(&doc, options)
                    .map(|_| ())
                    .map_err(|e| ErrorKind::from(&e))
            })
            .unwrap();
        let result = handle.join().expect("parsing must not abort the process");
        assert_eq!(result, Err(ErrorKind::MalformedDoctype));

        // Ordinary content models are unaffected.
        let mut options = ReaderOptions::default();
        options = options.with_dtd(DtdPolicy::Validate);
        let nested = "<!DOCTYPE r [<!ELEMENT r ((a|b),(c|(d,e))*)><!ELEMENT a EMPTY>\
<!ELEMENT b EMPTY><!ELEMENT c EMPTY><!ELEMENT d EMPTY><!ELEMENT e EMPTY>]>\
<r><a/><c/><d/><e/></r>";
        assert!(parse_all_with(nested, options).is_ok());
    }

    #[test]
    fn dtd_validation_accepts_many_consistent_declarations() {
        // Each declaration below feeds a different `DtdPolicy::Validate` scan that must stay
        // linear: the ID-attribute uniqueness check, the NOTATION-attribute name check, the NDATA
        // notation check, and the element/notation declaration tables.
        let options = ReaderOptions::default().with_dtd(DtdPolicy::Validate);
        check_generated_input(
            3_000,
            |n| {
                let mut doc = String::from("<!DOCTYPE r [\n<!ELEMENT r ANY>\n");
                for i in 0..n {
                    doc.push_str(&format!("<!ELEMENT z{i} ANY>\n"));
                    doc.push_str(&format!("<!NOTATION n{i} SYSTEM \"u\">\n"));
                    doc.push_str(&format!("<!ATTLIST z{i} k{i} ID #IMPLIED>\n"));
                    doc.push_str(&format!("<!ATTLIST z{i} t{i} NOTATION (n{i}) #IMPLIED>\n"));
                    doc.push_str(&format!("<!ENTITY u{i} SYSTEM \"u\" NDATA n{i}>\n"));
                }
                doc.push_str("]>\n<r/>");
                doc
            },
            |doc| {
                parse_all_with(doc, options).unwrap();
            },
        );
    }

    #[test]
    fn nested_conditional_sections_do_not_recurse() {
        // `process_conditional_sections` handles nested `<![INCLUDE[` sections iteratively, so
        // deep nesting in an external subset does not overflow the native stack, and the declaration
        // inside the innermost section still takes effect.
        let depth = 2_000;
        let mut dtd = String::new();
        for _ in 0..depth {
            dtd.push_str("<![INCLUDE[");
        }
        dtd.push_str("<!ENTITY deep \"reached\">");
        for _ in 0..depth {
            dtd.push_str("]]>");
        }

        let handle = thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(move || {
                let doc = "<!DOCTYPE r SYSTEM \"cond.dtd\"><r>&deep;</r>";
                let mut reader =
                    ResourceReader::new(doc, &ReaderOptions::default(), |_, system_id| {
                        (system_id == "cond.dtd").then(|| dtd.clone())
                    });
                let mut text = String::new();
                while let Some(ev) = reader.next_event() {
                    match ev.map_err(|e| ErrorKind::from(&e))?.kind() {
                        crate::model::EventKind::Text(t) | crate::model::EventKind::CData(t) => {
                            text.push_str(t);
                        }
                        _ => {}
                    }
                }
                Ok::<_, ErrorKind>(text)
            })
            .unwrap();
        let text = handle
            .join()
            .expect("nested conditional sections must not abort the process")
            .expect("the document is well-formed");
        assert_eq!(text, "reached");
    }

    // ---------------------------------------------------------------------------------------------
    // Limits applied to coalesced text and external-subset PE declarations.
    // ---------------------------------------------------------------------------------------------

    #[test]
    fn coalesced_text_respects_max_text_len() {
        let mut doc = String::from("<a>");
        for _ in 0..64 {
            doc.push_str(&"x".repeat(100));
            doc.push_str("<![CDATA[y]]>");
        }
        doc.push_str("</a>");

        let mut options = ReaderOptions::default();
        options = options.with_coalesce_character_data(true);
        options = options.with_max_text_len(1024);

        let err =
            parse_all_with(&doc, options).expect_err("coalesced text must respect max_text_len");
        assert_eq!(err.category(), crate::ErrorCategory::ResourceLimit);

        // A coalesced run that fits is unaffected.
        options = options.with_max_text_len(1024 * 1024);
        assert!(parse_all_with(&doc, options).is_ok());
    }

    #[test]
    fn external_subset_pe_names_respect_max_name_len() {
        // The parameter-entity name in an external-subset PE declaration must respect
        // `max_name_len` like any other name.
        let long = "p".repeat(4096);
        let dtd = format!("<!ENTITY % {long} \"<!ELEMENT r EMPTY>\">\n%{long};\n");
        let doc = "<!DOCTYPE r SYSTEM \"e.dtd\"><r/>";

        let mut options = ReaderOptions::default();
        options = options.with_max_name_len(64);
        let mut reader = ResourceReader::new(doc, &options, |_, system_id| {
            (system_id == "e.dtd").then(|| dtd.clone())
        });
        let mut err = None;
        while let Some(ev) = reader.next_event() {
            if let Err(e) = ev {
                err = Some(ErrorKind::from(&e));
                break;
            }
        }
        assert_eq!(err, Some(ErrorKind::ResourceLimit));

        // A name within the limit is still accepted.
        let dtd = "<!ENTITY % p \"<!ELEMENT r EMPTY>\">\n%p;\n";
        let mut reader = ResourceReader::new(doc, &options, |_, system_id| {
            (system_id == "e.dtd").then(|| dtd.into())
        });
        while let Some(ev) = reader.next_event() {
            ev.unwrap();
        }
    }

    #[test]
    fn truncated_content_reports_unexpected_eof() {
        // Running out of input inside a text run must be reported as `UnexpectedEof`.
        let mut options = ReaderOptions::default();
        options = options.with_coalesce_character_data(true);
        let err = parse_all_with("<a>text", options).expect_err("truncated content must fail");
        assert!(err.is_unexpected_eof());
    }
}

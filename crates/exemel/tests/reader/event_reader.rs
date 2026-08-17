//! The `EventReader` trait: forwarding, skipping, text reading, and record decoding.
#![expect(clippy::unwrap_used, clippy::panic, reason = "adapter regressions")]

use crate::support::events::display_name;
#[cfg(feature = "std")]
use core::error;
#[cfg(feature = "std")]
use exemel::stream::adapters::IoEventReader;
use exemel::{
    Error, ErrorCategory, Position,
    model::{EventKind, XmlEvent},
};
use exemel::{
    stream::ReaderOptions,
    stream::adapters::{EventReader, StringEventReader},
};
#[cfg(feature = "std")]
use std::io;
use std::vec;

struct Custom<'a> {
    reader: StringEventReader<'a>,
    calls: usize,
}

impl<'a> Custom<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            reader: StringEventReader::from_str(input),
            calls: 0,
        }
    }
}

impl<'a> EventReader<'a> for Custom<'a> {
    fn next_event(&mut self) -> Option<exemel::Result<XmlEvent<'_, 'a>>> {
        self.calls += 1;
        self.reader.next_event()
    }
}

#[test]
fn simple_attribute_fast_paths_preserve_required_separators_after_two_attributes() {
    for xml in ["<r a='1' b='2'c='3'/>", "<r a='1' b='2'c='3' d='4'/>"] {
        let mut reader = StringEventReader::from_str(xml);
        let error = loop {
            match reader.next_event().unwrap() {
                Ok(_) => {}
                Err(error) => break error,
            }
        };
        assert!(error.is_malformed_tag(), "{xml}: {error:?}");
        assert_eq!(error.context(), Some("missing whitespace before attribute"));
        assert!(reader.next_event().is_none());
    }
    let mut reader = StringEventReader::from_str("<r a='1' b='2' c='3'/>");
    let mut attributes = 0;
    while let Some(event) = reader.next_event() {
        if let EventKind::StartElement {
            attributes: found, ..
        } = event.unwrap().kind()
        {
            attributes = found.len();
        }
    }
    assert_eq!(attributes, 3);
}

#[test]
fn pull_iteration_accepts_strings_and_custom_sources_without_owning_text() {
    let input = String::from("<r>hello</r>");
    let expected = input[3..8].as_ptr();
    let mut native = StringEventReader::from_str(&input);
    let mut custom = Custom::new(&input);
    let mut text = String::new();
    for reader in [&mut native as &mut dyn EventReader<'_>, &mut custom] {
        while let Some(event) = reader.next_event() {
            if let EventKind::Text(value) = event.unwrap().kind() {
                assert_eq!(value.as_ptr(), expected);
                text.push_str(value);
            }
        }
    }
    assert_eq!(text, "hellohello");
}

#[test]
fn custom_pull_iteration_reports_parse_failures() {
    let mut reader = Custom::new("<r></wrong>");
    let error = loop {
        match reader.next_event() {
            Some(Ok(_)) => {}
            Some(Err(error)) => break error,
            None => panic!("a mismatched end tag must fail"),
        }
    };
    assert!(error.is_mismatched_end_tag());
    assert!(reader.next_event().is_none());
}

#[test]
fn skip_element_consumes_nested_and_empty_subtrees_but_not_siblings() {
    let mut events = StringEventReader::from_str(
        "<root><skip>text<child><leaf/></child><!--comment--><?pi data?><![CDATA[text]]></skip><keep/></root>",
    );
    assert!(matches!(
        events.next_event().unwrap().unwrap().kind(),
        EventKind::StartDocument { .. }
    ));
    for expected in ["root", "skip"] {
        let event = events.next_event().unwrap().unwrap();
        let EventKind::StartElement { name, .. } = event.kind() else {
            panic!("expected opening element");
        };
        assert_eq!(display_name(name), expected);
    }
    let reader: &mut dyn EventReader<'_> = &mut events;
    reader.skip_element().unwrap();
    let event = events.next_event().unwrap().unwrap();
    let EventKind::StartElement { name, empty, .. } = event.kind() else {
        panic!("expected the following sibling");
    };
    assert_eq!(display_name(name), "keep");
    assert!(empty);
    drop(event);
    events.skip_element().unwrap();
    let event = events.next_event().unwrap().unwrap();
    let EventKind::EndElement { name, .. } = event.kind() else {
        panic!("expected the outer closing element");
    };
    assert_eq!(display_name(name), "root");
    drop(event);
    assert!(matches!(
        events.next_event().unwrap().unwrap().kind(),
        EventKind::EndDocument
    ));
    assert!(events.next_event().is_none());
}

#[test]
fn skip_element_preserves_parser_failures() {
    let mut events = StringEventReader::from_str("<root><child/></wrong>");
    events.next_event().unwrap().unwrap();
    events.next_event().unwrap().unwrap();
    let error = events.skip_element().unwrap_err();
    assert!(error.is_mismatched_end_tag());

    let mut events = StringEventReader::from_str("<root><child/>");
    events.next_event().unwrap().unwrap();
    events.next_event().unwrap().unwrap();
    assert!(events.skip_element().unwrap_err().is_unexpected_eof());
}

#[test]
#[expect(
    clippy::mut_mut,
    reason = "exercise the EventReader implementation for mutable references"
)]
fn skip_element_defaults_work_for_custom_readers_and_preserve_exhaustion_and_errors() {
    struct Scripted {
        events: vec::IntoIter<exemel::Result<XmlEvent<'static, 'static>>>,
    }
    impl EventReader<'static> for Scripted {
        fn next_event(&mut self) -> Option<exemel::Result<XmlEvent<'_, 'static>>> {
            self.events.next()
        }
    }
    let error = Error::well_formedness(Position::default()).with_context("source failure");
    let mut reader = Scripted {
        events: vec![
            Err(error.clone()),
            Ok(XmlEvent::new(EventKind::EndDocument)),
        ]
        .into_iter(),
    };
    let mut reference = &mut reader;
    let actual = EventReader::skip_element(&mut reference).unwrap_err();
    assert_eq!(actual, error);
    assert!(matches!(
        reader
            .next_event()
            .as_ref()
            .map(|event| event.as_ref().unwrap().kind()),
        Some(EventKind::EndDocument)
    ));
    assert!(reader.skip_element().unwrap_err().is_unexpected_eof());
}

#[test]
fn text_reader_preserves_native_failures_and_element_boundaries() {
    struct Scripted {
        events: vec::IntoIter<exemel::Result<XmlEvent<'static, 'static>>>,
    }
    impl EventReader<'static> for Scripted {
        fn next_event(&mut self) -> Option<exemel::Result<XmlEvent<'_, 'static>>> {
            self.events.next()
        }
    }
    let mut empty = Scripted {
        events: Vec::new().into_iter(),
    };
    assert!(empty.read_element_text().unwrap_err().is_unexpected_eof());
    for kind in [
        EventKind::StartDocument { declaration: None },
        EventKind::EndDocument,
    ] {
        for skip in [false, true] {
            let mut reader = Scripted {
                events: vec![Ok(XmlEvent::new(kind.clone()))].into_iter(),
            };
            let error = if skip {
                reader.skip_element().unwrap_err()
            } else {
                reader.read_element_text().unwrap_err()
            };
            assert_eq!(error.category(), ErrorCategory::InvalidState);
        }
    }
    let original = Error::well_formedness(Position::START).with_context("original cause");
    #[cfg(feature = "std")]
    let original = original.with_source(io::Error::other("source details"));
    for skip in [false, true] {
        let mut reader = Scripted {
            events: vec![Err(original.clone())].into_iter(),
        };
        let error = if skip {
            reader.skip_element().unwrap_err()
        } else {
            reader.read_element_text().unwrap_err()
        };
        assert_eq!(error, original);
        #[cfg(feature = "std")]
        assert!(error::Error::source(&error).unwrap().is::<io::Error>());
    }
    let mut reader =
        StringEventReader::from_str("<r><v>a<b>nested</b><![CDATA[c]]></v><empty/><next/></r>");
    for _ in 0..3 {
        reader.next_event().unwrap().unwrap();
    }
    assert_eq!(reader.read_element_text().unwrap(), "anestedc");
    assert!(matches!(
        reader.next_event().unwrap().unwrap().kind(),
        EventKind::StartElement { .. }
    ));
    assert_eq!(reader.read_element_text().unwrap(), "");
    let event = reader.next_event().unwrap().unwrap();
    let EventKind::StartElement { name, .. } = event.kind() else {
        panic!("expected following sibling");
    };
    assert_eq!(name.local, "next");

    let mut reader = StringEventReader::from_str_with_options(
        "<r>&amp;</r>",
        &ReaderOptions::new().with_entity_references_as_events(true),
    );
    reader.next_event().unwrap().unwrap();
    reader.next_event().unwrap().unwrap();
    assert_eq!(
        reader.read_element_text().unwrap_err().category(),
        ErrorCategory::InvalidState
    );
}

#[test]
#[expect(
    clippy::mut_mut,
    reason = "exercise the EventReader implementation for mutable references"
)]
fn trait_and_mutable_reference_forward_the_same_next_event_operation() {
    let mut reader = StringEventReader::from_str("<r/>");
    assert!(matches!(
        EventReader::next_event(&mut &mut reader)
            .as_ref()
            .map(|event| event.as_ref().unwrap().kind()),
        Some(EventKind::StartDocument { .. })
    ));
    assert!(matches!(
        EventReader::next_event(&mut reader)
            .as_ref()
            .map(|event| event.as_ref().unwrap().kind()),
        Some(EventKind::StartElement { empty: true, .. })
    ));
    assert!(matches!(
        reader
            .next_event()
            .as_ref()
            .map(|event| event.as_ref().unwrap().kind()),
        Some(EventKind::EndElement { .. })
    ));
    assert!(matches!(
        reader
            .next_event()
            .as_ref()
            .map(|event| event.as_ref().unwrap().kind()),
        Some(EventKind::EndDocument)
    ));
    assert!(EventReader::next_event(&mut &mut reader).is_none());
}

fn check_recovery<'a>(mut reader: impl EventReader<'a>, expected: bool) {
    assert_eq!(reader.is_recovering(), expected);
    let borrowed = &mut reader;
    assert_eq!(EventReader::is_recovering(&borrowed), expected);
    let erased: &mut dyn EventReader<'a> = borrowed;
    assert_eq!(EventReader::is_recovering(&erased), expected);
}

#[test]
fn recovery_policy_is_forwarded_by_borrowed_and_erased_readers() {
    check_recovery(StringEventReader::from_str(""), false);
    check_recovery(StringEventReader::from_utf8(b"").unwrap(), false);
    let options = ReaderOptions::default().with_recover(true);
    for input in ["", "<a/><b/>"] {
        check_recovery(
            StringEventReader::from_str_with_options(input, &options),
            true,
        );
    }
}

#[cfg(feature = "std")]
#[test]
fn io_recovery_policy_is_forwarded_by_borrowed_and_erased_readers() {
    check_recovery(IoEventReader::from_reader(&b""[..]), false);
    check_recovery(
        IoEventReader::from_reader_with_options(&b""[..], &ReaderOptions::default()),
        false,
    );
    let options = ReaderOptions::default().with_recover(true);
    for input in ["", "<a/><b/>"] {
        check_recovery(
            IoEventReader::from_reader_with_options(input.as_bytes(), &options),
            true,
        );
    }
}

#[test]
fn element_helpers_explain_misuse_at_document_boundaries() {
    for read_text in [false, true] {
        let mut reader = StringEventReader::from_str("<r/>");
        let error = if read_text {
            reader
                .read_element_text()
                .expect_err("campaign fixture must be rejected")
        } else {
            reader
                .skip_element()
                .expect_err("campaign fixture must be rejected")
        };
        assert_eq!(error.category(), ErrorCategory::InvalidState);
        assert_eq!(
            error.context(),
            Some("expected content of an already-open XML element")
        );
    }
}

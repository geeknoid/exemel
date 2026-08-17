//! Lending event encoders: on-demand generation and fused failures.
#![cfg(feature = "derive")]
#![expect(clippy::unwrap_used, clippy::panic, reason = "contract assertions")]

use std::cell::Cell;
use std::fmt;
use std::num::NonZero;
use std::rc::Rc;

use bytesbuf::mem::testing::FixedBlockMemory;
use exemel::model::XmlName;
use exemel::serialization::{Error, FromXmlEvents, ToXmlEvents, ToXmlValue};
use exemel::stream::{ByteReader, EventWriter};

use crate::support::{Child, Namespaced, encode, feed};
use exemel::serialization::EventContext;
use exemel::serialization::EventSource;
use exemel::serialization::PublicSource;
use std::str;

#[test]
fn custom_attribute_iterators_preserve_order_and_accept_empty_inputs() {
    struct Attributes(usize);

    impl ToXmlEvents for Attributes {
        fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
            let mut phase = 0;
            PublicSource::new(move |context: &mut EventContext<'_>| {
                phase += 1;
                match phase {
                    1 => context
                        .start(
                            name,
                            [("first", "1"), ("second", "2")]
                                .into_iter()
                                .take(self.0)
                                .rev()
                                .map(|(local, value)| (XmlName::new(local), value.to_owned())),
                        )
                        .map(Some),
                    2 => context.end(name).map(Some),
                    _ => Ok(None),
                }
            })
        }
    }

    for (count, expected) in [(0, "<r></r>"), (2, r#"<r second="2" first="1"></r>"#)] {
        let xml = Attributes(count).to_xml_string(XmlName::new("r")).unwrap();
        assert!(xml.ends_with(expected), "{xml}");
    }
}

#[test]
fn default_namespace_is_reset_for_unnamespaced_nested_children() {
    let value = Namespaced {
        child: Child {
            text: "inside".into(),
        },
        id: 7,
        leaf: Some("leaf".into()),
    };
    let bytes = encode(&value, XmlName::new("ignored"));
    let text = str::from_utf8(&bytes).unwrap();
    assert!(text.contains("<child xmlns=\"\">inside</child>"), "{text}");
    assert!(text.contains("xmlns:i=\"urn:id\""), "{text}");
    let mut reader = ByteReader::new();
    let mut decoder = Namespaced::decoder();
    feed(&mut reader.push(bytes).unwrap(), &mut decoder);
    feed(&mut reader.finish().unwrap(), &mut decoder);
    assert_eq!(decoder.finish().unwrap(), value);
}

struct InvalidSource(u8);

impl ToXmlEvents for InvalidSource {
    fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
        let mut phase = 0;
        PublicSource::new(move |context: &mut EventContext<'_>| {
            let result = match (self.0, phase) {
                (0, 0) => context.text(&"outside").map(Some),
                (1, 0) => context.start(name, vec![]).map(Some),
                (1, 1) => context.end(name).map(Some),
                (1, 2) => context.text(&"after").map(Some),
                (2, 0) => context
                    .start(name, vec![(XmlName::new("xmlns"), "bad".into())])
                    .map(Some),
                (3, 0) => context
                    .start(
                        name,
                        vec![(
                            XmlName {
                                local: "attribute",
                                namespace: Some("urn:a"),
                                prefix: None,
                            },
                            "value".into(),
                        )],
                    )
                    .map(Some),
                (4, 0) => context
                    .start(
                        name,
                        vec![
                            (XmlName::new("a"), "first".into()),
                            (XmlName::new("a"), "second".into()),
                        ],
                    )
                    .map(Some),
                _ => Ok(None),
            };
            phase += 1;
            result
        })
    }
}

#[test]
fn custom_sources_cannot_emit_outside_subtrees_or_invalid_attributes() {
    for (case, expected) in [
        (0, "outside its subtree"),
        (1, "outside its subtree"),
        (2, "invalid XML attribute"),
        (3, "requires a prefix"),
        (4, "duplicate attribute"),
    ] {
        let value = InvalidSource(case);
        let mut encoder = value.encoder(XmlName::new("r"));
        let error = loop {
            match encoder.next_event() {
                Ok(Some(_)) => {}
                Ok(None) => panic!("custom invalid source completed"),
                Err(error) => break error,
            }
        };
        assert!(error.to_string().contains(expected), "{case}: {error}");
        assert!(encoder.next_event().unwrap().is_none());
    }
}

struct Counted {
    calls: Rc<Cell<usize>>,
    fail: bool,
}

impl fmt::Display for Counted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.calls.set(self.calls.get() + 1);
        f.write_str("partial")?;
        if self.fail { Err(fmt::Error) } else { Ok(()) }
    }
}

impl ToXmlValue for Counted {
    fn xml_value(&self) -> impl fmt::Display + '_ {
        self
    }
}

#[derive(ToXmlEvents)]
struct Lazy {
    first: String,
    #[xml(scalar)]
    later: Vec<Counted>,
}

#[test]
fn generation_is_on_demand_and_format_errors_are_fused() {
    let calls = Rc::new(Cell::new(0));
    let value = Lazy {
        first: "first".into(),
        later: (0..100_000)
            .map(|_| Counted {
                calls: Rc::clone(&calls),
                fail: true,
            })
            .collect(),
    };
    let mut encoder = value.encoder(XmlName::new("root"));
    assert_eq!(calls.get(), 0);
    // Document start, root start, first start/text/end, later start.
    for _ in 0..6 {
        assert!(encoder.next_event().unwrap().is_some());
        assert_eq!(calls.get(), 0);
    }
    let error = encoder.next_event().unwrap_err();
    assert!(matches!(error.cause(), Error::Format(_)));
    assert_eq!(error.to_string(), format!("later[0]: {}", fmt::Error));
    assert_eq!(calls.get(), 1);
    assert!(encoder.next_event().unwrap().is_none());
    assert_eq!(calls.get(), 1);
}

#[test]
fn encoder_failure_does_not_finish_the_destination_document() {
    let value = Lazy {
        first: "first".into(),
        later: vec![Counted {
            calls: Rc::new(Cell::new(0)),
            fail: true,
        }],
    };
    let memory = FixedBlockMemory::new(NonZero::new(7).unwrap());
    let mut writer = EventWriter::new(&memory);
    let mut encoder = value.encoder(XmlName::new("root"));
    loop {
        match encoder.next_event() {
            Ok(Some(frame)) => {
                for chunk in writer.push(&frame).unwrap() {
                    chunk.unwrap();
                }
            }
            Err(error) if matches!(error.cause(), Error::Format(_)) => break,
            other => panic!("unexpected completion: {other:?}"),
        }
    }
    writer.finish().unwrap_err();
    assert!(encoder.next_event().unwrap().is_none());
}

#[test]
fn attribute_and_direct_text_formatting_fail_without_panicking() {
    #[derive(ToXmlEvents)]
    struct AttributeValue<'a> {
        #[xml(attribute)]
        value: &'a Counted,
    }
    #[derive(ToXmlEvents)]
    struct TextValue<'a> {
        #[xml(text)]
        value: &'a Counted,
    }
    fn fails(value: &impl ToXmlEvents, preceding_events: usize) {
        let mut encoder = value.encoder(XmlName::new("root"));
        for _ in 0..preceding_events {
            assert!(encoder.next_event().unwrap().is_some());
        }
        assert!(matches!(
            encoder.next_event().unwrap_err().cause(),
            Error::Format(_)
        ));
        assert!(encoder.next_event().unwrap().is_none());
    }
    let value = Counted {
        calls: Rc::new(Cell::new(0)),
        fail: true,
    };
    fails(&AttributeValue { value: &value }, 1);
    assert_eq!(value.calls.get(), 1);
    fails(&TextValue { value: &value }, 2);
    assert_eq!(value.calls.get(), 2);
}

#[test]
fn handwritten_truncated_encoder_fails_once_in_both_modes() {
    struct Truncated;
    impl ToXmlEvents for Truncated {
        fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
            let mut started = false;
            PublicSource::new(move |context: &mut EventContext<'_>| {
                if started {
                    Ok(None)
                } else {
                    started = true;
                    context.start(name, Vec::new()).map(Some)
                }
            })
        }
    }
    let mut encoder = Truncated.encoder(XmlName::new("r"));
    assert!(encoder.next_event().unwrap().is_some());
    assert!(encoder.next_event().unwrap().is_some());
    encoder.next_event().unwrap_err();
    assert!(encoder.next_event().unwrap().is_none());
    let mut encoder = Truncated.element_encoder(XmlName::new("r"));
    assert!(encoder.next_event().unwrap().is_some());
    encoder.next_event().unwrap_err();
    assert!(encoder.next_event().unwrap().is_none());
}

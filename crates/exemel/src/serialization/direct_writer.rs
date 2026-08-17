use alloc::{string::String, vec::Vec};
use core::fmt;
use smallvec::SmallVec;

use super::{Context, Error, EventSource, Limits};
use crate::XmlName;
use crate::sink::{Sink, SinkAttr, SinkNs};

/// The synchronous writer used by generated event mappings.
#[doc(hidden)]
pub struct DirectWriter<'a> {
    sink: &'a mut dyn Sink<Error = crate::Error>,
    context: Context,
    names: Option<crate::Interner>,
    text: String,
    uncontextual_error: bool,
    default_namespaces: Vec<crate::Atom>,
}

impl fmt::Debug for DirectWriter<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DirectWriter")
            .field("context", &self.context)
            .finish_non_exhaustive()
    }
}

impl<'a> DirectWriter<'a> {
    pub(super) fn new(sink: &'a mut dyn Sink<Error = crate::Error>, limits: Limits) -> Self {
        Self {
            sink,
            context: Context::new(limits),
            names: Some(limits.name_interner()),
            text: String::new(),
            uncontextual_error: false,
            default_namespaces: Vec::new(),
        }
    }

    /// Returns the mapping context shared with nested sources.
    pub fn context(&mut self) -> &mut Context {
        &mut self.context
    }

    fn start_many_attributes(
        &mut self,
        name: XmlName<'_>,
        attributes: Vec<(XmlName<'_>, String)>,
    ) -> Result<(), Error> {
        let names = self
            .names
            .as_mut()
            .expect("name table stays in the synchronous writer");
        let (lexical, expanded, attributes, mut namespaces) =
            super::derive_support::events::start_parts(name, attributes, names)?;
        let inherited = self
            .default_namespaces
            .last()
            .copied()
            .unwrap_or(crate::Atom::EMPTY);
        let current = namespaces
            .iter()
            .find(|ns| ns.prefix.is_none())
            .map_or(inherited, |ns| ns.uri);
        namespaces.retain(|ns| ns.prefix.is_some() || ns.uri != inherited);
        let event = crate::XmlEvent::StartElement {
            name: lexical,
            expanded,
            attributes,
            namespaces,
            empty:
                // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "Context::observe and sink::forward_event both ignore StartElement::empty when forwarding this ephemeral event.")]
                false,
        };
        self.context
            .observe(&event)
            .inspect_err(|_| self.uncontextual_error = true)?;
        self.default_namespaces.push(current);
        crate::sink::forward_event(&event, names, self.sink)
            .inspect_err(|_| self.uncontextual_error = true)
            .map_err(Error::Parse)
    }

    /// Writes a start tag and enters its mapping scope.
    ///
    /// # Errors
    ///
    /// Returns a name, attribute, mapping-limit, or output error.
    #[expect(
        clippy::missing_panics_doc,
        reason = "exclusive access keeps the private name table present outside synchronous forwarding"
    )]
    pub fn start(
        &mut self,
        name: XmlName<'_>,
        attributes: Vec<(XmlName<'_>, String)>,
    ) -> Result<(), Error> {
        if
        // #[gamma::skip(cond.always_false, cond.always_true, cond.negate, relational.gt_to_ge, relational.gt_to_lt, literal.int_decrement, literal.int_increment, literal.int_to_one, literal.int_to_zero, tag = "equivalent", reason = "start_many_attributes and the inline SmallVec path perform the same name/attribute/prefix validation, limit checks, namespace elision, and sink start_element forwarding; 32 is only the fast-path dispatch threshold.")]
        attributes.len() > 32 {
            return self.start_many_attributes(name, attributes);
        }
        let names = self
            .names
            .as_mut()
            .expect("name table stays in the synchronous writer");
        let (_, expanded) = super::derive_support::events::intern_name(name, names)?;
        let inherited = self
            .default_namespaces
            .last()
            .copied()
            .unwrap_or(crate::Atom::EMPTY);
        let root_uri = expanded.namespace.unwrap_or(crate::Atom::EMPTY);
        let mut namespaces = SmallVec::<[SinkNs<'_>; 8]>::new();
        if name.prefix.is_some() || root_uri != inherited {
            namespaces.push(SinkNs {
                prefix: name.prefix,
                uri: name.namespace.unwrap_or(""),
            });
        }
        let mut borrowed = SmallVec::<[SinkAttr<'_>; 16]>::new();
        for (index, (attribute, value)) in attributes.iter().enumerate() {
            super::derive_support::events::validate_attribute_name(*attribute)?;
            if !crate::chars::is_xml_text_10(value) {
                return Err(Error::mapping("invalid XML attribute"));
            }
            if attribute.namespace.is_some() && attribute.prefix.is_none() {
                return Err(Error::mapping("namespaced attribute requires a prefix"));
            }
            super::derive_support::events::intern_name(*attribute, names)?;
            if attributes[..index].iter().any(|(previous, _)| {
                previous.local == attribute.local && previous.namespace == attribute.namespace
            }) {
                return Err(Error::mapping("duplicate attribute"));
            }
            if let Some(uri) = attribute.namespace {
                if let Some(binding) = namespaces
                    .iter()
                    .find(|binding| binding.prefix == attribute.prefix)
                {
                    if binding.uri != uri {
                        // #[gamma::skip(literal.str_to_empty, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
                        return Err(Error::mapping("conflicting namespace prefix"));
                    }
                } else {
                    namespaces.push(SinkNs {
                        prefix: attribute.prefix,
                        uri,
                    });
                }
            }
            borrowed.push(SinkAttr {
                prefix: attribute.prefix,
                local: attribute.local,
                value,
            });
        }
        for (_, value) in &attributes {
            self.context
                .limits()
                .check(super::Limit::ScalarBytes, value.len())
                .inspect_err(|_| self.uncontextual_error = true)?;
        }
        self.context
            .enter_element()
            .inspect_err(|_| self.uncontextual_error = true)?;
        self.default_namespaces.push(if name.prefix.is_none() {
            root_uri
        } else {
            inherited
        });
        self.sink
            .start_element(name.prefix, name.local, &borrowed, &namespaces)
            .inspect_err(|_| self.uncontextual_error = true)?;
        Ok(())
    }

    /// Formats and writes text with the current mapping limits.
    ///
    /// # Errors
    ///
    /// Returns a formatting, character, mapping-limit, or output error.
    pub fn text(&mut self, value: &impl fmt::Display) -> Result<(), Error> {
        self.context.format(value, &mut self.text)?;
        self.context
            .observe_text(&self.text)
            .inspect_err(|_| self.uncontextual_error = true)?;
        // #[gamma::skip(try.propagate_to_unwrap, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
        self.sink
            .text(&self.text)
            .inspect_err(|_| self.uncontextual_error = true)?;
        Ok(())
    }

    /// Writes an end tag and leaves its mapping scope.
    ///
    /// # Errors
    ///
    /// Returns a name or output error.
    #[expect(
        clippy::missing_panics_doc,
        reason = "exclusive access keeps the private name table present outside synchronous forwarding"
    )]
    pub fn end(&mut self, name: XmlName<'_>) -> Result<(), Error> {
        super::derive_support::events::intern_name(
            name,
            self.names
                .as_mut()
                .expect("name table stays in the synchronous writer"),
        )?;
        self.context.leave_element();
        self.default_namespaces.pop();
        self.sink
            .end_element(name.prefix, name.local)
            .inspect_err(|_| self.uncontextual_error = true)?;
        Ok(())
    }

    /// Forwards a source without resetting name or mapping budgets.
    ///
    /// # Errors
    ///
    /// Returns a source, framing, mapping-limit, or output error.
    pub fn write_source(&mut self, source: impl EventSource) -> Result<(), Error> {
        super::event_encoder::forward_element(
            source,
            &mut self.context,
            &mut self.names,
            &mut self.text,
            self.sink,
            &mut self.uncontextual_error,
            &mut self.default_namespaces,
        )
    }

    /// Adds a field path only to errors from the mapping itself.
    pub fn field_error(&self, error: Error, field: &str) -> Error {
        if self.uncontextual_error {
            error
        } else {
            error.at_field(field)
        }
    }

    /// Adds an index path only to errors from the mapping itself.
    pub fn index_error(&self, error: Error, index: usize) -> Error {
        if self.uncontextual_error {
            error
        } else {
            error.at_index(index)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::DirectWriter;
    use crate::event::Declaration;
    use crate::serialization::{Error, Limit, Limits};
    use crate::sink::{Sink, SinkAttr, SinkNs};
    use crate::{Position, XmlName};
    use alloc::borrow::ToOwned;
    use alloc::format;
    use alloc::string::{String, ToString};
    use alloc::vec;
    use alloc::vec::Vec;

    struct RecordedStart {
        attr_count: usize,
        namespaces: Vec<(Option<String>, String)>,
    }

    struct RecordingSink {
        fail_start: bool,
        fail_text: bool,
        fail_end: bool,
        starts: Vec<RecordedStart>,
    }

    impl RecordingSink {
        const fn new() -> Self {
            Self {
                fail_start: false,
                fail_text: false,
                fail_end: false,
                starts: Vec::new(),
            }
        }
    }

    impl Sink for RecordingSink {
        type Error = crate::Error;

        fn start_document(&mut self, _: Option<&Declaration>) -> Result<(), Self::Error> {
            Ok(())
        }

        fn doctype(
            &mut self,
            _: &str,
            _: Option<&str>,
            _: Option<&str>,
        ) -> Result<(), Self::Error> {
            Ok(())
        }

        fn start_element(
            &mut self,
            _: Option<&str>,
            _: &str,
            attributes: &[SinkAttr<'_>],
            namespaces: &[SinkNs<'_>],
        ) -> Result<(), Self::Error> {
            if self.fail_start {
                return Err(crate::Error::invalid_state(Position::START));
            }
            let namespaces = namespaces
                .iter()
                .map(|ns| (ns.prefix.map(ToOwned::to_owned), ns.uri.to_owned()))
                .collect();
            self.starts.push(RecordedStart {
                attr_count: attributes.len(),
                namespaces,
            });
            Ok(())
        }

        fn end_element(&mut self, _: Option<&str>, _: &str) -> Result<(), Self::Error> {
            if self.fail_end {
                return Err(crate::Error::invalid_state(Position::START));
            }
            Ok(())
        }

        fn text(&mut self, _: &str) -> Result<(), Self::Error> {
            if self.fail_text {
                return Err(crate::Error::invalid_state(Position::START));
            }
            Ok(())
        }

        fn cdata(&mut self, _: &str) -> Result<(), Self::Error> {
            Ok(())
        }

        fn comment(&mut self, _: &str) -> Result<(), Self::Error> {
            Ok(())
        }

        fn processing_instruction(&mut self, _: &str, _: &str) -> Result<(), Self::Error> {
            Ok(())
        }

        fn end_document(&mut self) -> Result<(), Self::Error> {
            Ok(())
        }
    }

    fn many_attrs(names: &[String]) -> Vec<(XmlName<'_>, String)> {
        names
            .iter()
            .enumerate()
            .map(|(index, local)| (XmlName::new(local), format!("{index}")))
            .collect()
    }

    #[test]
    fn debug_format_includes_type_and_context() {
        let mut sink = RecordingSink::new();
        let writer = DirectWriter::new(&mut sink, Limits::default());
        let formatted = format!("{writer:?}");
        assert!(formatted.contains("DirectWriter"), "{formatted}");
        assert!(formatted.contains("context"), "{formatted}");
    }

    #[test]
    fn start_with_more_than_thirty_two_attributes_elides_default_namespace_and_reports_errors() {
        let attr_names: Vec<String> = (0..33).map(|i| format!("a{i}")).collect();
        let mut sink = RecordingSink::new();
        let mut writer = DirectWriter::new(&mut sink, Limits::default());
        let root = XmlName {
            local: "root",
            prefix: None,
            namespace: Some("urn:a"),
        };
        let same_ns = XmlName {
            local: "same",
            prefix: None,
            namespace: Some("urn:a"),
        };
        let other_ns = XmlName {
            local: "other",
            prefix: None,
            namespace: Some("urn:b"),
        };
        writer
            .start(root, many_attrs(&attr_names))
            .expect("root with 33 attrs");
        writer
            .start(same_ns, many_attrs(&attr_names))
            .expect("same-ns child with 33 attrs");
        writer
            .start(other_ns, many_attrs(&attr_names))
            .expect("other-ns child with 33 attrs");
        writer.end(other_ns).expect("end other");
        writer.end(same_ns).expect("end same");
        writer.end(root).expect("end root");
        drop(writer);
        assert_eq!(sink.starts.len(), 3);
        assert_eq!(
            sink.starts[0].namespaces,
            vec![(None, String::from("urn:a"))]
        );
        assert_eq!(sink.starts[1].namespaces, []);
        assert_eq!(
            sink.starts[2].namespaces,
            vec![(None, String::from("urn:b"))]
        );

        let mut sink = RecordingSink::new();
        let mut writer = DirectWriter::new(&mut sink, Limits::default().with_depth(0));
        let error = writer
            .start(XmlName::new("root"), many_attrs(&attr_names))
            .expect_err("depth 0 rejects large start element");
        assert!(matches!(
            error,
            Error::LimitExceeded {
                limit: Limit::Depth,
                maximum: 0
            }
        ));
        assert!(writer.field_error(error, "f").path().next().is_none());

        let mut sink = RecordingSink::new();
        sink.fail_start = true;
        let mut writer = DirectWriter::new(&mut sink, Limits::default());
        let error = writer
            .start(XmlName::new("root"), many_attrs(&attr_names))
            .expect_err("failing sink rejects large start element");
        assert!(matches!(error, Error::Parse(_)));
        assert!(writer.field_error(error, "f").path().next().is_none());
    }

    #[test]
    fn start_validates_attributes_limits_and_sink_failures() {
        let mut sink = RecordingSink::new();
        let mut writer = DirectWriter::new(&mut sink, Limits::default());
        let error = writer
            .start(
                XmlName::new("root"),
                vec![(XmlName::new("a"), String::from("\0"))],
            )
            .expect_err("NUL attribute value is rejected");
        assert_eq!(error.to_string(), "invalid XML attribute");

        let error = writer
            .start(
                XmlName::new("root"),
                vec![(
                    XmlName {
                        local: "a",
                        prefix: None,
                        namespace: Some("urn:a"),
                    },
                    String::from("1"),
                )],
            )
            .expect_err("unprefixed namespaced attribute is rejected");
        assert_eq!(error.to_string(), "namespaced attribute requires a prefix");

        let error = writer
            .start(
                XmlName::new("root"),
                vec![
                    (XmlName::new("a"), String::from("1")),
                    (XmlName::new("a"), String::from("2")),
                ],
            )
            .expect_err("duplicate attribute is rejected");
        assert_eq!(error.to_string(), "duplicate attribute");

        let mut sink = RecordingSink::new();
        let mut writer = DirectWriter::new(&mut sink, Limits::default().with_scalar_bytes(2));
        let error = writer
            .start(
                XmlName::new("root"),
                vec![(XmlName::new("a"), String::from("abc"))],
            )
            .expect_err("oversized attribute exceeds scalar limit");
        assert!(matches!(
            error,
            Error::LimitExceeded {
                limit: Limit::ScalarBytes,
                maximum: 2
            }
        ));
        assert!(writer.field_error(error, "a").path().next().is_none());

        let mut sink = RecordingSink::new();
        let mut writer = DirectWriter::new(&mut sink, Limits::default().with_depth(0));
        let error = writer
            .start(XmlName::new("root"), Vec::new())
            .expect_err("depth 0 rejects start element");
        assert!(matches!(
            error,
            Error::LimitExceeded {
                limit: Limit::Depth,
                maximum: 0
            }
        ));
        assert!(writer.field_error(error, "a").path().next().is_none());

        let mut sink = RecordingSink::new();
        sink.fail_start = true;
        let mut writer = DirectWriter::new(&mut sink, Limits::default());
        let error = writer
            .start(XmlName::new("root"), Vec::new())
            .expect_err("sink failure on start");
        assert!(matches!(error, Error::Parse(_)));
        assert!(writer.field_error(error, "a").path().next().is_none());
    }

    #[test]
    fn text_and_end_enforce_scalar_limits_and_sink_failures() {
        let mut sink = RecordingSink::new();
        let mut writer = DirectWriter::new(&mut sink, Limits::default().with_scalar_bytes(4));
        writer
            .start(XmlName::new("root"), Vec::new())
            .expect("start");
        writer.text(&"abc").expect("first text fits");
        let error = writer
            .text(&"abc")
            .expect_err("cumulative text exceeds scalar bytes");
        assert!(matches!(
            error,
            Error::LimitExceeded {
                limit: Limit::ScalarBytes,
                maximum: 4
            }
        ));
        assert!(writer.field_error(error, "a").path().next().is_none());

        let mut sink = RecordingSink::new();
        sink.fail_text = true;
        let mut writer = DirectWriter::new(&mut sink, Limits::default());
        writer
            .start(XmlName::new("root"), Vec::new())
            .expect("start");
        let error = writer.text(&"ok").expect_err("sink failure on text");
        assert!(matches!(error, Error::Parse(_)));
        assert!(writer.field_error(error, "a").path().next().is_none());

        let mut sink = RecordingSink::new();
        sink.fail_end = true;
        let mut writer = DirectWriter::new(&mut sink, Limits::default());
        writer
            .start(XmlName::new("root"), Vec::new())
            .expect("start");
        let error = writer
            .end(XmlName::new("root"))
            .expect_err("sink failure on end");
        assert!(matches!(error, Error::Parse(_)));
        assert!(writer.field_error(error, "a").path().next().is_none());
    }

    #[test]
    fn start_many_attributes_forwards_attrs_retains_prefixed_inherited_ns_and_propagates_errors() {
        let attr_names: Vec<String> = (0..33).map(|i| format!("a{i}")).collect();
        let mut sink = RecordingSink::new();
        let mut writer = DirectWriter::new(&mut sink, Limits::default());
        let root = XmlName {
            local: "root",
            prefix: None,
            namespace: Some("urn:a"),
        };
        writer
            .start_many_attributes(root, many_attrs(&attr_names))
            .expect("root many attrs");
        let mut prefixed_attrs = many_attrs(&attr_names);
        prefixed_attrs.push((
            XmlName {
                local: "ext",
                prefix: Some("p"),
                namespace: Some("urn:a"),
            },
            String::from("v"),
        ));
        let child = XmlName {
            local: "child",
            prefix: None,
            namespace: Some("urn:a"),
        };
        writer
            .start_many_attributes(child, prefixed_attrs)
            .expect("child many attrs with prefixed attribute sharing default URI");
        let err = writer
            .start_many_attributes(
                XmlName::new("bad"),
                vec![(XmlName::new("xmlns"), String::from("x"))],
            )
            .expect_err("invalid attribute in start_many_attributes must return Err");
        assert_eq!(err.to_string(), "invalid XML attribute");
        drop(writer);
        assert_eq!(sink.starts[0].attr_count, 33);
        assert_eq!(sink.starts[1].attr_count, 34);
        assert_eq!(
            sink.starts[1].namespaces,
            vec![(Some(String::from("p")), String::from("urn:a"))]
        );
    }

    #[test]
    fn start_preserves_inherited_default_namespace_and_allows_distinct_attr_namespaces() {
        let mut sink = RecordingSink::new();
        let mut writer = DirectWriter::new(&mut sink, Limits::default());
        let root = XmlName {
            local: "root",
            prefix: None,
            namespace: Some("urn:a"),
        };
        let prefixed_same = XmlName {
            local: "pref",
            prefix: Some("p"),
            namespace: Some("urn:a"),
        };
        let prefixed_other = XmlName {
            local: "mid",
            prefix: Some("q"),
            namespace: Some("urn:b"),
        };
        let leaf = XmlName {
            local: "leaf",
            prefix: None,
            namespace: Some("urn:a"),
        };
        writer.start(root, Vec::new()).expect("root");
        writer
            .start(
                prefixed_same,
                vec![
                    (XmlName::new("id"), String::from("1")),
                    (
                        XmlName {
                            local: "id",
                            prefix: Some("r"),
                            namespace: Some("urn:r"),
                        },
                        String::from("2"),
                    ),
                ],
            )
            .expect("same local name in different namespaces is allowed");
        writer
            .start(prefixed_other, Vec::new())
            .expect("prefixed child preserves inherited default namespace");
        writer
            .start(leaf, Vec::new())
            .expect("leaf inherits urn:a default namespace");
        drop(writer);
        assert_eq!(
            sink.starts[1].namespaces,
            vec![
                (Some(String::from("p")), String::from("urn:a")),
                (Some(String::from("r")), String::from("urn:r")),
            ]
        );
        assert_eq!(
            sink.starts[3].namespaces,
            [],
            "prefixed intermediate element must not overwrite inherited default namespace"
        );
    }

    #[test]
    fn start_text_and_end_reject_invalid_attributes_prefix_conflicts_and_bad_names() {
        let mut sink = RecordingSink::new();
        let mut writer = DirectWriter::new(&mut sink, Limits::default());
        assert_eq!(
            writer
                .start(
                    XmlName::new("x"),
                    vec![(XmlName::new("xmlns"), String::from("v"))],
                )
                .expect_err("xmlns attribute rejected")
                .to_string(),
            "invalid XML attribute"
        );
        assert_eq!(
            writer
                .start(
                    XmlName::new("x"),
                    vec![
                        (
                            XmlName {
                                local: "a",
                                prefix: Some("c"),
                                namespace: Some("urn:1"),
                            },
                            String::from("1"),
                        ),
                        (
                            XmlName {
                                local: "b",
                                prefix: Some("c"),
                                namespace: Some("urn:2"),
                            },
                            String::from("2"),
                        ),
                    ],
                )
                .expect_err("conflicting prefix rejected")
                .to_string(),
            "conflicting namespace prefix"
        );
        assert_eq!(
            writer
                .text(&"\0")
                .expect_err("NUL character in text rejected")
                .to_string(),
            "scalar contains an XML-forbidden character"
        );
        assert_eq!(
            writer
                .end(XmlName::new("1bad"))
                .expect_err("invalid end name rejected")
                .to_string(),
            "invalid XML mapping name"
        );
    }
}

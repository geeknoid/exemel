use smallvec::SmallVec;

use super::emit::{EmissionMode, Emitter, Output};
#[cfg(feature = "std")]
use crate::model::{Attributes, Namespaces};
use crate::model::{EventKind, XmlName};
use crate::sink::{Sink, SinkAttr, SinkNs};
use crate::{Error, Position, Result, XmlText};

/// Write `kind` to `sink` once `admit` accepts it. An entity reference fails before `admit` runs,
/// because the writer needs expanded entity values.
pub(super) fn forward(
    kind: &EventKind<'_>,
    sink: &mut Emitter<impl Output, impl EmissionMode>,
    admit: impl FnOnce() -> Result<()>,
) -> Result<()> {
    match kind {
        EventKind::EntityReference(_) => Err(Error::unsupported_feature(Position::START)
            .with_context("event writing requires expanded entity values")),
        EventKind::StartDocument { declaration } => {
            admit()?;
            Sink::start_document(sink, *declaration)
        }
        EventKind::EndDocument => {
            admit()?;
            Sink::end_document(sink)
        }
        EventKind::StartElement {
            name,
            attributes,
            namespaces,
            ..
        } => {
            admit()?;
            if
            // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "The general binding path emits the same plain name with no attributes or declarations; the fast path only avoids temporary storage.")]
            name.prefix.is_none()
                && name.namespace.is_none()
                && attributes.is_empty()
                && namespaces.is_empty()
                && sink.namespace_uri(None).is_none_or(str::is_empty)
            {
                super::validate::validate_content_position(sink)?;
                super::validate::validate_qname(None, name.local)?;
                sink.start_plain(name.local);
                return Ok(());
            }
            let mut bindings = SmallVec::<[SinkNs<'_>; 8]>::new();
            bindings.extend(namespaces.iter().map(|binding| SinkNs {
                prefix: binding.prefix,
                uri: binding.uri,
            }));
            let mut resolved = None;
            bind_name(sink, *name, false, &mut bindings, &mut resolved)?;
            let mut values = SmallVec::<[SinkAttr<'_>; 16]>::new();
            for attribute in *attributes {
                bind_name(sink, attribute.name, true, &mut bindings, &mut resolved)?;
                values.push(SinkAttr {
                    prefix: attribute.name.prefix,
                    local: attribute.name.local,
                    value: attribute.value,
                });
            }
            sink.start_element_bound(name.prefix, name.local, &values, &bindings)
        }
        EventKind::EndElement { name } => {
            admit()?;
            // EventStructure matched this name to an opening tag that the emitter validated.
            sink.end_element(name.prefix, name.local);
            Ok(())
        }
        EventKind::Text(text) => {
            admit()?;
            Sink::text(sink, text)
        }
        EventKind::CData(text) => {
            admit()?;
            Sink::cdata(sink, text)
        }
        EventKind::Comment(text) => {
            admit()?;
            Sink::comment(sink, text)
        }
        EventKind::ProcessingInstruction { target, data } => {
            admit()?;
            Sink::processing_instruction(sink, target, data)
        }
        EventKind::Doctype(info) => {
            admit()?;
            Sink::doctype(
                sink,
                info.name.as_str(),
                info.public_id.as_ref().map(XmlText::as_str),
                info.system_id.as_ref().map(XmlText::as_str),
            )
        }
    }
}

/// Check `name` against its binding, adding to `bindings` the declaration it needs.
///
/// `resolved` remembers the last prefix looked up in scope and its URI, because the names of one
/// start tag usually share a prefix and the scope cannot change while they are bound.
fn bind_name<'a, 's>(
    sink: &'s Emitter<impl Output, impl EmissionMode>,
    name: XmlName<'a>,
    attribute: bool,
    bindings: &mut SmallVec<[SinkNs<'a>; 8]>,
    resolved: &mut Option<(Option<&'a str>, &'s str)>,
) -> Result<()> {
    let invalid = || {
        Error::well_formedness(Position::START)
            .with_context("XML name conflicts with its namespace binding")
    };
    if name.namespace == Some("") {
        return Err(invalid());
    }

    if attribute && name.prefix.is_none() {
        return if name.namespace.is_none() {
            Ok(())
        } else {
            Err(invalid())
        };
    }
    if name.prefix.is_some() && name.namespace.is_none_or(str::is_empty) {
        return Err(invalid());
    }
    let uri = name.namespace.unwrap_or("");
    if let Some(binding) = bindings
        .iter()
        .find(|binding| binding.prefix == name.prefix)
    {
        return if binding.uri == uri {
            Ok(())
        } else {
            Err(invalid())
        };
    }
    let in_scope = match *resolved {
        Some((prefix, in_scope)) if
            // #[gamma::skip(match_guard.always_false, tag = "equivalent", reason = "Disabling the last-prefix cache repeats the same immutable namespace lookup and updates the cache with its identical result.")]
            prefix == name.prefix => in_scope,
        _ => {
            let in_scope = sink.namespace_uri(name.prefix).unwrap_or("");
            // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "Omitting the last-prefix cache only repeats the immutable emitter namespace lookup.")]
            *resolved =
                // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "Clearing the last-prefix cache repeats the same immutable namespace lookup without changing bindings.")]
                // #[gamma::skip(option.some_to_none, tag = "equivalent", reason = "An empty last-prefix cache repeats the same immutable namespace lookup without changing bindings.")]
                Some((name.prefix, in_scope));
            in_scope
        }
    };
    if in_scope != uri {
        bindings.push(SinkNs {
            prefix: name.prefix,
            uri,
        });
    }
    Ok(())
}

#[cfg(feature = "std")]
pub(super) fn start_scoped(
    sink: &mut Emitter<impl Output, impl EmissionMode>,
    name: XmlName<'_>,
    attributes: Attributes<'_>,
    namespaces: Namespaces<'_>,
) -> Result<usize> {
    use super::validate::{
        validate_attribute_uniqueness, validate_content_position, validate_names,
        validate_namespace_uniqueness, validate_prefixes, validate_qname,
    };
    validate_content_position(sink)?;
    if
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "The general scoped-start path emits the same plain element and returns the same namespace watermark.")]
    name.prefix.is_none()
        && name.namespace.is_none()
        && attributes.is_empty()
        && namespaces.is_empty()
        && sink.namespace_uri(None).is_none_or(str::is_empty)
    {
        validate_qname(None, name.local)?;
        return Ok(sink.start_plain_scoped(name.local));
    }
    let mut bindings = SmallVec::<[SinkNs<'_>; 8]>::new();
    bindings.extend(namespaces.iter().map(|binding| SinkNs {
        prefix: binding.prefix,
        uri: binding.uri,
    }));
    let mut resolved = None;
    bind_name(sink, name, false, &mut bindings, &mut resolved)?;
    let mut values = SmallVec::<[SinkAttr<'_>; 16]>::new();
    for attribute in attributes {
        bind_name(sink, attribute.name, true, &mut bindings, &mut resolved)?;
        values.push(SinkAttr {
            prefix: attribute.name.prefix,
            local: attribute.name.local,
            value: attribute.value,
        });
    }
    validate_names(name.prefix, name.local, &values, &bindings)?;
    validate_namespace_uniqueness(sink, &bindings)?;
    validate_prefixes::<true>(sink, name.prefix, &values, &bindings)?;
    validate_attribute_uniqueness(sink, &values, &bindings)?;
    let xml11 = sink.xml11_declared();
    let mut checked = SmallVec::<[super::checked_text::CheckedText<'_>; 16]>::new();
    for attribute in &values {
        checked.push(super::checked_text::CheckedText::for_version::<true>(
            attribute.value,
            xml11,
        )?);
    }
    Ok(sink.start_scoped_checked(name.prefix, name.local, &values, &bindings, &checked))
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;

    #[test]
    fn rejected_admission_propagates_before_cdata_comment_or_pi_output() {
        for kind in [
            EventKind::CData("text"),
            EventKind::Comment("text"),
            EventKind::ProcessingInstruction {
                target: "p",
                data: "text",
            },
        ] {
            let mut sink = Emitter::new(crate::writer::WriterOptions::default());
            let error = forward(&kind, &mut sink, || {
                Err(Error::invalid_state(Position::START))
            })
            .expect_err("admission rejected");
            assert_eq!(error.category(), crate::ErrorCategory::InvalidState);
        }
        let mut sink = Emitter::new(crate::writer::WriterOptions::default());
        let admitted = Cell::new(false);
        let error = forward(&EventKind::EntityReference("e"), &mut sink, || {
            admitted.set(true);
            Ok(())
        })
        .expect_err("entity requires expansion");
        assert!(!admitted.get(), "entity references fail before admission");
        assert_eq!(
            error.context(),
            Some("event writing requires expanded entity values")
        );
    }

    #[test]
    #[cfg(feature = "std")]
    fn a_prefixed_name_without_a_namespace_cannot_use_the_plain_fast_path() {
        let mut sink = Emitter::new(crate::writer::WriterOptions::default());
        let kind = EventKind::StartElement {
            name: XmlName {
                local: "v",
                prefix: Some("p"),
                namespace: None,
            },
            attributes: Attributes::new(&[]),
            namespaces: Namespaces::new(&[]),
            empty: false,
        };
        assert_eq!(
            forward(&kind, &mut sink, || Ok(()))
                .expect_err("unbound prefix")
                .context(),
            Some("XML name conflicts with its namespace binding")
        );
    }

    #[test]
    #[cfg(feature = "std")]
    fn scoped_starts_propagate_content_attribute_and_undeclaration_errors() {
        let mut sink = Emitter::new(crate::writer::WriterOptions::default());
        let attributes = [crate::model::Attribute {
            name: XmlName {
                local: "a",
                prefix: None,
                namespace: Some("urn:a"),
            },
            value: "x",
        }];
        start_scoped(
            &mut sink,
            XmlName::new("v"),
            Attributes::new(&attributes),
            Namespaces::new(&[]),
        )
        .expect_err("attribute requires a prefix");
        let namespaces = [crate::model::NamespaceBinding {
            prefix: Some("p"),
            uri: "",
        }];
        start_scoped(
            &mut sink,
            XmlName::new("v"),
            Attributes::new(&[]),
            Namespaces::new(&namespaces),
        )
        .expect_err("prefixed namespace cannot be undeclared");
        sink.start_document(None);
        sink.start_element_prevalidated(None, "v", &[], &[]);
        sink.end_element(None, "v");
        start_scoped(
            &mut sink,
            XmlName::new("after"),
            Attributes::new(&[]),
            Namespaces::new(&[]),
        )
        .expect_err("second document root");
    }

    #[test]
    fn prefix_cache_is_reused_only_for_the_same_prefix() {
        let mut sink = Emitter::new(crate::writer::WriterOptions::default());
        sink.start_element_prevalidated(
            None,
            "v",
            &[],
            &[
                SinkNs {
                    prefix: Some("p"),
                    uri: "urn:p",
                },
                SinkNs {
                    prefix: Some("q"),
                    uri: "urn:q",
                },
            ],
        );
        let mut resolved = Some((Some("p"), "urn:p"));
        let mut bindings = SmallVec::new();
        bind_name(
            &sink,
            XmlName {
                local: "a",
                prefix: Some("q"),
                namespace: Some("urn:p"),
            },
            true,
            &mut bindings,
            &mut resolved,
        )
        .expect("q needs a new binding");
        assert_eq!(bindings.len(), 1);
        assert_eq!(bindings[0].prefix, Some("q"));
        assert_eq!(bindings[0].uri, "urn:p");
        bindings.clear();
        resolved = Some((Some("p"), "urn:p"));
        bind_name(
            &sink,
            XmlName {
                local: "a",
                prefix: Some("p"),
                namespace: Some("urn:p"),
            },
            true,
            &mut bindings,
            &mut resolved,
        )
        .expect("p is already bound");
        assert!(bindings.is_empty());
        let error = bind_name(
            &sink,
            XmlName {
                local: "a",
                prefix: None,
                namespace: Some("urn:p"),
            },
            true,
            &mut bindings,
            &mut resolved,
        )
        .expect_err("namespaced attribute needs a prefix");
        assert_eq!(
            error.context(),
            Some("XML name conflicts with its namespace binding")
        );
    }
}

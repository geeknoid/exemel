use alloc::collections::BTreeSet;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::dom::ro_store::RoBuilder;
use crate::dom::tree_builder::TreeBuilder;
use crate::dom::{Navigator, NodeHandle, ReadOnlyDocument};
use crate::stream::adapters::EventReader;
use crate::{
    Atom, Attribute, ExpandedName, Interner, NamespaceBinding, NodeKind, QName, Result, XML_NS_URI,
    XmlEvent, XmlText,
};

use super::event_tape::EventTape;
use super::{AttributeCopy, XINCLUDE_LOCAL_ATTRIBUTES_NS, XIncludeOptions, xi_error};

pub(super) fn attribute_copies(
    attributes: &[Attribute<'_>],
    names: &Interner,
) -> Vec<AttributeCopy> {
    attributes
        .iter()
        .filter_map(|attr| {
            let uri = names.resolve(attr.expanded.namespace?);
            if uri == XML_NS_URI {
                return None;
            }
            let local_attribute = uri == XINCLUDE_LOCAL_ATTRIBUTES_NS;
            Some(AttributeCopy {
                uri: (!local_attribute).then(|| uri.to_string()),
                prefix: if local_attribute {
                    None
                } else {
                    attr.name
                        .prefix
                        .map(|prefix| names.resolve(prefix).to_string())
                },
                local: names.resolve(attr.name.local).to_string(),
                value: attr.value.as_str().to_string(),
            })
        })
        .collect()
}

/// Declare on each top-level element of `tape` the `inherited` bindings that `enclosing`, the
/// scope the tape is spliced into, does not already provide.
pub(super) fn inherit_namespaces(
    tape: &mut EventTape,
    inherited: &[(Option<String>, String)],
    enclosing: &[(Option<String>, String)],
) -> Result<()> {
    let mut depth = 0usize;
    for record in &mut tape.events {
        match &mut record.event {
            XmlEvent::StartElement { namespaces, .. } => {
                if depth == 0 {
                    for binding @ (prefix, uri) in inherited {
                        if prefix.as_deref() == Some("xml") || enclosing.contains(binding) {
                            continue;
                        }
                        let prefix = prefix
                            .as_deref()
                            .map(|prefix| tape.names.try_intern(prefix))
                            .transpose()?;
                        if !namespaces.iter().any(|ns| ns.prefix == prefix) {
                            namespaces.push(NamespaceBinding {
                                prefix,
                                uri: tape.names.try_intern(uri)?,
                            });
                        }
                    }
                }
                depth += 1;
            }
            XmlEvent::EndElement { .. } => depth -= 1,
            _ => {}
        }
    }
    Ok(())
}

pub(super) fn apply(
    tape: &mut EventTape,
    uri: &str,
    options: XIncludeOptions,
    id: Option<&str>,
    copies: &[AttributeCopy],
    clear_default_namespace: bool,
) -> Result<()> {
    let mut depth = 0usize;
    for record in &mut tape.events {
        match &mut record.event {
            XmlEvent::StartElement {
                attributes,
                namespaces,
                ..
            } => {
                if depth == 0 {
                    if clear_default_namespace
                        && !namespaces
                            .iter()
                            .any(|namespace| namespace.prefix.is_none())
                    {
                        namespaces.push(NamespaceBinding {
                            prefix: None,
                            uri: Atom::EMPTY,
                        });
                    }
                    for copy in copies {
                        set_attribute(
                            &mut tape.names,
                            attributes,
                            namespaces,
                            copy.uri.as_deref(),
                            copy.prefix.as_deref(),
                            &copy.local,
                            &copy.value,
                        )?;
                    }
                    if let Some(id) = id {
                        if id.is_empty() {
                            attributes.retain(|attr| {
                                !((attr.expanded.namespace == Some(Atom::XML_NS_URI)
                                    && tape.names.resolve(attr.expanded.local) == "id")
                                    || (attr.expanded.namespace.is_none()
                                        && tape.names.resolve(attr.expanded.local) == "xml:id"))
                            });
                        } else {
                            set_attribute(
                                &mut tape.names,
                                attributes,
                                namespaces,
                                Some(XML_NS_URI),
                                Some("xml"),
                                "id",
                                id,
                            )?;
                        }
                    }
                    if options.base_fixup && !has_xml_attribute(attributes, &tape.names, "base") {
                        set_attribute(
                            &mut tape.names,
                            attributes,
                            namespaces,
                            Some(XML_NS_URI),
                            Some("xml"),
                            "base",
                            uri,
                        )?;
                    }
                }
                depth += 1;
            }
            XmlEvent::EndElement { .. } => depth -= 1,
            _ => {}
        }
    }
    Ok(())
}

fn has_xml_attribute(attrs: &[Attribute<'_>], names: &Interner, local: &str) -> bool {
    attrs.iter().any(|attr| {
        attr.expanded.namespace == Some(Atom::XML_NS_URI)
            && names.resolve(attr.expanded.local) == local
    })
}

fn set_attribute(
    names: &mut Interner,
    attributes: &mut Vec<Attribute<'static>>,
    namespaces: &mut Vec<NamespaceBinding>,
    uri: Option<&str>,
    prefix: Option<&str>,
    local: &str,
    value: &str,
) -> Result<()> {
    let local = names.try_intern(local)?;
    let namespace = uri.map(|uri| names.try_intern(uri)).transpose()?;
    let mut prefix = prefix.map(|prefix| names.try_intern(prefix)).transpose()?;
    if let Some(uri) = namespace
        && uri != Atom::XML_NS_URI
    {
        if prefix.is_none()
            || namespaces
                .iter()
                .any(|ns| ns.prefix == prefix && ns.uri != uri)
        {
            prefix = namespaces
                .iter()
                .find(|ns| ns.uri == uri && ns.prefix.is_some())
                .and_then(|ns| ns.prefix);
            if prefix.is_none() {
                for candidate in super::super::namespace_repair::GENERATED_NS_PREFIXES {
                    let candidate = names.try_intern(candidate)?;
                    if namespaces.iter().all(|ns| ns.prefix != Some(candidate)) {
                        prefix = Some(candidate);
                        break;
                    }
                }
            }
            if prefix.is_none() {
                return Err(xi_error(
                    "XInclude attribute namespace prefixes are exhausted",
                ));
            }
        }
        if !namespaces.iter().any(|ns|
            // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "Prefix repair above leaves this prefix either unused or already bound to this exact URI.")]
            ns.prefix == prefix && ns.uri == uri)
        {
            namespaces.push(NamespaceBinding { prefix, uri });
        }
    }
    let attribute = Attribute {
        name: QName { prefix, local },
        expanded: ExpandedName::new(namespace, local),
        value: XmlText::from(value.to_string()),
    };
    if let Some(existing) = attributes
        .iter_mut()
        .find(|attr| attr.expanded == attribute.expanded)
    {
        *existing = attribute;
    } else {
        attributes.push(attribute);
    }
    Ok(())
}

pub(super) fn selection_document(
    tape: &EventTape,
    uri: &str,
    metadata: &crate::dom::dtd_metadata::OwnedDtdMetadata,
) -> Result<ReadOnlyDocument> {
    build_selection_document(RoBuilder::new()?, tape, uri, metadata)
}

fn build_selection_document(
    mut builder: RoBuilder,
    tape: &EventTape,
    uri: &str,
    metadata: &crate::dom::dtd_metadata::OwnedDtdMetadata,
) -> Result<ReadOnlyDocument> {
    use crate::sink::Sink as _;
    builder.absorb_metadata(metadata.borrowed())?;
    builder.set_base_uri(Some(uri.to_string()));
    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "RoBuilder::start_document only stores the declaration and returns Ok.")]
    builder.start_document(None)?;
    builder.start_element(None, "__xinclude__", &[], &[])?;
    for record in &tape.events {
        builder.push_event(&record.event, &tape.names)?;
        if let Some(origin) = record.origin.as_deref() {
            let kind = match record.event {
                XmlEvent::StartElement { .. } => NodeKind::Element,
                XmlEvent::ProcessingInstruction { .. } => NodeKind::ProcessingInstruction,
                _ => continue,
            };
            builder.event_origin(crate::model::EventOrigin::new(origin), kind);
        }
    }
    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "RoBuilder::end_element only restores a stack frame and returns Ok.")]
    // #[gamma::skip(literal.str_to_empty, literal.str_to_xyzzy, tag = "equivalent", reason = "The concrete RoBuilder Sink::end_element implementation ignores both supplied names; it only pops the same frame and restores its namespace mark.")]
    builder.end_element(None, "__xinclude__")?;
    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "RoBuilder::end_document unconditionally returns Ok.")]
    builder.end_document()?;
    Ok(builder.finish())
}

/// Record the `selected` nodes under `holder` as events on `tape`, a fresh tape for every caller.
#[expect(
    clippy::blocks_in_conditions,
    reason = "blocks isolate exact mutation-directive AST scopes"
)]
pub(super) fn selected_events(
    mut tape: EventTape,
    document: &ReadOnlyDocument,
    holder: NodeHandle,
    selected: &[NodeHandle],
    lang_fixup: bool,
) -> Result<EventTape> {
    super::selection::check(Navigator::resolve(document, holder)?, selected)?;
    let mut unique = BTreeSet::new();
    let selected: Vec<_> = selected
        .iter()
        .rev()
        .copied()
        .filter(|node| unique.insert(*node))
        .collect();
    for &handle in selected.iter().rev() {
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "selection::check already resolves every selected handle against this same immutable document before the loop.")]
        let node = Navigator::resolve(document, handle)?;
        let inherited_lang = if lang_fixup {
            node.ancestors()
                .take_while(|ancestor| ancestor.handle() != holder)
                .find_map(|ancestor| {
                    ancestor.as_element().and_then(|element| {
                        element
                            .attribute_ns(Some(XML_NS_URI), "lang")
                            .map(String::from)
                    })
                })
        } else {
            None
        };
        let mut nodes = node.descendants_and_self();
        let mut reader = crate::dom::Events::new(node);
        let mut skipping = 0usize;
        let mut first = true;
        while let Some(public) = reader.next_event() {
            let public = public?;
            let (event, names) = public
                .lending_raw_parts()
                .expect("document events have native names");
            let opening = matches!(event, XmlEvent::StartElement { .. });
            let closing = matches!(event, XmlEvent::EndElement { .. });
            let current = if closing { None } else { nodes.next() };
            if opening && skipping != 0 {
                skipping += 1;
            } else if opening
                && current
                    .is_some_and(|node| node.handle() != handle && unique.contains(&node.handle()))
            {
                skipping = 1;
            }
            if skipping != 0 {
                if closing {
                    skipping -= 1;
                }
                continue;
            }
            if {
                // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "Selected descendant openings already continue through skipping, and closing events have current=None; the current predicate can only match scalar events.")]
                ({
                    // #[gamma::skip(logical.and_remove_left, logical.and_remove_right, logical.and_to_or, tag = "equivalent", reason = "Only scalar events can satisfy the following current predicate: selected openings already continue and closings have current=None.")]
                    !opening && !closing
                }) && current
                    .is_some_and(|node| node.handle() != handle && unique.contains(&node.handle()))
            } {
                continue;
            }
            tape.push(
                event,
                names,
                public.event_origin().map(|origin| origin.base_uri()),
            )?;
            if {
                // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "The body changes attributes only under a StartElement match, which independently requires opening; other event kinds have no effect.")]
                first && opening
            } && let Some(lang) = inherited_lang.as_deref()
            {
                let record = tape
                    .events
                    .back_mut()
                    .expect("the selected root was recorded");
                if let XmlEvent::StartElement {
                    attributes,
                    namespaces,
                    ..
                } = &mut record.event
                    && !has_xml_attribute(attributes, &tape.names, "lang")
                {
                    set_attribute(
                        &mut tape.names,
                        attributes,
                        namespaces,
                        Some(XML_NS_URI),
                        Some("xml"),
                        "lang",
                        lang,
                    )?;
                }
            }
            first =
            // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "This complete assignment block evaluates only false, which is the boolean default.")]
            {
                false
            };
        }
    }
    Ok(tape)
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test code")]

    use super::*;
    use crate::dom::NodeRef;
    use crate::dom::dtd_metadata::OwnedDtdMetadata;
    #[cfg(feature = "readwrite-dom")]
    use alloc::format;
    use alloc::vec;

    #[test]
    fn selection_container_preserves_resource_base_and_both_origin_kinds() {
        let mut tape = element_tape();
        tape.events.front_mut().unwrap().origin = Some("https://entity.test/element".to_string());
        let names = Interner::new();
        tape.push(
            &XmlEvent::ProcessingInstruction {
                target: "work".into(),
                data: "data".into(),
            },
            &names,
            Some("https://entity.test/pi"),
        )
        .unwrap();
        let document = selection_document(
            &tape,
            "https://resource.test/source.xml",
            &OwnedDtdMetadata::default(),
        )
        .unwrap();
        assert_eq!(
            document.base_uri(),
            Some("https://resource.test/source.xml")
        );
        let holder = document.document_element().unwrap().as_node();
        assert_eq!(holder.local_name(), Some("__xinclude__"));
        let mut children = holder.children();
        assert_eq!(
            children.next().unwrap().entity_origin(),
            Some("https://entity.test/element")
        );
        let instruction = children.next().unwrap();
        assert_eq!(instruction.kind(), NodeKind::ProcessingInstruction);
        assert_eq!(instruction.entity_origin(), Some("https://entity.test/pi"));
    }

    #[test]
    fn selection_builder_returns_metadata_container_and_resource_name_limits() {
        use crate::dom::dtd_metadata::{DtdMetadata, IdDeclarations, OwnedDtdMetadata};
        for phase in ["metadata", "container", "resource"] {
            let metadata = if phase == "metadata" {
                OwnedDtdMetadata::from_metadata(&DtdMetadata {
                    declared_ids: IdDeclarations::Borrowed(vec![
                        crate::model::DeclaredIdAttribute::new("source", "key"),
                    ]),
                    unparsed_entities: Vec::new(),
                })
            } else {
                OwnedDtdMetadata::default()
            };
            let mut builder = RoBuilder::new().unwrap();
            builder.limit_campaign_names(if phase == "resource" { 6 } else { 5 }, usize::MAX);
            assert!(
                build_selection_document(builder, &element_tape(), "source", &metadata)
                    .unwrap_err()
                    .is_capacity_exceeded(),
                "{phase}"
            );
        }
    }

    fn element_tape() -> EventTape {
        let mut names = Interner::new();
        let local = names.intern("r");
        let mut tape = EventTape::new();
        for event in [
            XmlEvent::StartElement {
                name: QName::local(local),
                expanded: ExpandedName::no_namespace(local),
                attributes: Vec::new(),
                namespaces: Vec::new(),
                empty: false,
            },
            XmlEvent::EndElement {
                name: QName::local(local),
                expanded: ExpandedName::no_namespace(local),
            },
        ] {
            tape.push(&event, &names, None).unwrap();
        }
        tape
    }

    #[test]
    fn copied_attribute_prefixes_keep_bindings_and_reuse_only_named_namespaces() {
        for (bindings, requested, expected) in [
            (
                vec![
                    (Some("q"), "urn:target"),
                    (Some("p"), "urn:target"),
                    (Some("r"), "urn:other"),
                ],
                Some("p"),
                "p",
            ),
            (
                vec![
                    (None, "urn:target"),
                    (Some("q"), "urn:target"),
                    (Some("p"), "urn:other"),
                ],
                Some("p"),
                "q",
            ),
            (vec![(Some("q"), "urn:target")], Some("p"), "p"),
            (vec![(None, "urn:target")], None, "ns0"),
        ] {
            let mut names = Interner::new();
            let mut namespaces: Vec<_> = bindings
                .into_iter()
                .map(|(prefix, uri)| NamespaceBinding {
                    prefix: prefix.map(|prefix| names.intern(prefix)),
                    uri: names.intern(uri),
                })
                .collect();
            let mut attributes = Vec::new();
            set_attribute(
                &mut names,
                &mut attributes,
                &mut namespaces,
                Some("urn:target"),
                requested,
                "copied",
                "value",
            )
            .unwrap();
            assert_eq!(attributes.len(), 1);
            let attribute = &attributes[0];
            assert_eq!(
                attribute.name.prefix.map(|atom| names.resolve(atom)),
                Some(expected)
            );
            assert_eq!(
                attribute.expanded.namespace.map(|atom| names.resolve(atom)),
                Some("urn:target")
            );
            assert!(namespaces.iter().any(|binding| {
                binding.prefix == attribute.name.prefix
                    && Some(binding.uri) == attribute.expanded.namespace
            }));
        }
    }

    #[test]
    fn copied_attributes_propagate_uri_prefix_and_generated_name_exhaustion() {
        for (prefix, admitted) in [(Some("new"), 1), (Some("new"), 2), (None, 2)] {
            let mut names = Interner::new();
            names.set_capacity_limits(names.len() + admitted, usize::MAX);
            let error = set_attribute(
                &mut names,
                &mut Vec::new(),
                &mut Vec::new(),
                Some("urn:new"),
                prefix,
                "copied",
                "value",
            )
            .unwrap_err();
            assert!(error.is_capacity_exceeded(), "{error}");
        }
    }

    #[test]
    fn inherited_uri_and_selected_language_fail_at_their_own_name_admission() {
        let mut implicit = element_tape();
        inherit_namespaces(
            &mut implicit,
            &[(Some(String::from("xml")), String::from(XML_NS_URI))],
            &[],
        )
        .unwrap();
        if let XmlEvent::StartElement { namespaces, .. } = &implicit.events.front().unwrap().event {
            assert_eq!(namespaces.as_slice(), []);
        } else {
            unreachable!();
        }
        let mut tape = element_tape();
        tape.names.intern("p");
        tape.names.set_capacity_limits(tape.names.len(), usize::MAX);
        let error = inherit_namespaces(
            &mut tape,
            &[(Some(String::from("p")), String::from("urn:new"))],
            &[],
        )
        .unwrap_err();
        assert!(error.is_capacity_exceeded(), "{error}");

        let document =
            ReadOnlyDocument::parse(crate::stream::adapters::StringEventReader::from_str(
                "<holder><container xml:lang='en'><a/></container></holder>",
            ))
            .unwrap();
        let holder = document.document_element().unwrap().as_node();
        let selected = holder.first_child().unwrap().first_child().unwrap();
        let mut tape = EventTape::new();
        tape.names.intern("a");
        tape.names.set_capacity_limits(tape.names.len(), usize::MAX);
        let error = selected_events(tape, &document, holder.handle(), &[selected.handle()], true)
            .unwrap_err();
        assert!(error.is_capacity_exceeded(), "{error}");
    }

    #[test]
    fn attribute_fixups_apply_to_each_top_level_sibling_not_nested_children() {
        let mut tape = EventTape::new();
        let mut reader = crate::stream::adapters::StringEventReader::from_str(
            "<holder><a><nested/></a><b/></holder>",
        );
        let mut depth = 0;
        while let Some(public) = reader.next_event() {
            let public = public.unwrap();
            let (event, names) = public.lending_raw_parts().unwrap();
            match event {
                XmlEvent::StartElement { .. } => {
                    if depth != 0 {
                        tape.push(event, names, None).unwrap();
                    }
                    depth += 1;
                }
                XmlEvent::EndElement { .. } => {
                    depth -= 1;
                    if depth != 0 {
                        tape.push(event, names, None).unwrap();
                    }
                }
                _ => {}
            }
        }
        apply(
            &mut tape,
            "urn:resource",
            XIncludeOptions::new(),
            Some("replacement"),
            &[],
            false,
        )
        .unwrap();
        let actual: Vec<_> = tape
            .events
            .iter()
            .filter_map(|record| {
                if let XmlEvent::StartElement {
                    name, attributes, ..
                } = &record.event
                {
                    Some((
                        tape.names.resolve(name.local),
                        attributes.iter().any(|attribute| {
                            tape.names.resolve(attribute.expanded.local) == "id"
                                && attribute.value.as_str() == "replacement"
                        }),
                    ))
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(actual, [("a", true), ("nested", false), ("b", true)]);
    }

    #[test]
    fn overlapping_scalar_selections_emit_each_text_and_comment_once() {
        let document =
            ReadOnlyDocument::parse(crate::stream::adapters::StringEventReader::from_str(
                "<holder><a>text<!--note--></a></holder>",
            ))
            .unwrap();
        let holder = document.document_element().unwrap().as_node();
        let a = holder.first_child().unwrap();
        let children: Vec<_> = a.children().map(NodeRef::handle).collect();
        let tape = selected_events(
            EventTape::new(),
            &document,
            holder.handle(),
            &[a.handle(), children[0], children[1]],
            false,
        )
        .unwrap();
        let text: Vec<_> = tape
            .events
            .iter()
            .filter_map(|record| {
                if let XmlEvent::Text(value) = &record.event {
                    Some(value.as_str())
                } else {
                    None
                }
            })
            .collect();
        let comments: Vec<_> = tape
            .events
            .iter()
            .filter_map(|record| {
                if let XmlEvent::Comment(value) = &record.event {
                    Some(value.as_str())
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(text, ["text"]);
        assert_eq!(comments, ["note"]);
    }

    #[test]
    fn clearing_xml_id_preserves_other_names_and_namespace_qualified_attributes() {
        let mut tape = element_tape();
        let attributes = [
            (Some(XML_NS_URI), "id"),
            (Some(XML_NS_URI), "lang"),
            (None, "id"),
            (None, "xml:id"),
            (Some("urn:other"), "xml:id"),
        ]
        .map(|(uri, local)| {
            let local = tape.names.intern(local);
            Attribute {
                name: QName::local(local),
                expanded: ExpandedName::new(uri.map(|uri| tape.names.intern(uri)), local),
                value: XmlText::from("retained"),
            }
        });
        if let XmlEvent::StartElement {
            attributes: target, ..
        } = &mut tape.events.front_mut().unwrap().event
        {
            *target = attributes.into();
        }
        apply(
            &mut tape,
            "urn:resource",
            XIncludeOptions::new(),
            Some(""),
            &[],
            false,
        )
        .unwrap();
        let retained: Vec<_> = tape
            .events
            .iter()
            .filter_map(|record| match &record.event {
                XmlEvent::StartElement { attributes, .. } => Some(attributes),
                _ => None,
            })
            .flatten()
            .map(|attribute| {
                (
                    attribute
                        .expanded
                        .namespace
                        .map(|uri| tape.names.resolve(uri)),
                    tape.names.resolve(attribute.expanded.local),
                    attribute.value.as_str(),
                )
            })
            .collect();
        assert_eq!(
            retained,
            [
                (Some(XML_NS_URI), "lang", "retained"),
                (None, "id", "retained"),
                (Some("urn:other"), "xml:id", "retained"),
            ]
        );
    }

    #[test]
    fn id_and_base_fixups_propagate_name_capacity_with_context() {
        for (options, id) in [
            (XIncludeOptions::new(), Some("replacement")),
            (XIncludeOptions::new().with_base_fixup(true), None),
        ] {
            let mut tape = element_tape();
            tape.names.set_capacity_limits(tape.names.len(), usize::MAX);
            let error = apply(&mut tape, "urn:resource", options, id, &[], false).unwrap_err();
            assert!(error.is_capacity_exceeded(), "{error}");
            assert!(
                error.to_string().contains("interner"),
                "the exhausted name storage must be identified: {error}"
            );
        }
    }

    #[test]
    fn unqualified_and_foreign_base_attributes_do_not_replace_the_xml_base_fixup() {
        let mut tape = element_tape();
        let local = tape.names.intern("base");
        let foreign = tape.names.intern("urn:foreign");
        if let XmlEvent::StartElement { attributes, .. } =
            &mut tape.events.front_mut().unwrap().event
        {
            for namespace in [None, Some(foreign)] {
                attributes.push(Attribute {
                    name: QName::local(local),
                    expanded: ExpandedName::new(namespace, local),
                    value: XmlText::from("original"),
                });
            }
        }
        apply(
            &mut tape,
            "https://example.test/source",
            XIncludeOptions::new().with_base_fixup(true),
            None,
            &[],
            false,
        )
        .unwrap();
        let XmlEvent::StartElement { attributes, .. } = &tape.events.front().unwrap().event else {
            unreachable!()
        };
        assert_eq!(attributes.len(), 3);
        assert!(
            attributes
                .iter()
                .any(|attr| attr.expanded.namespace == Some(Atom::XML_NS_URI)
                    && tape.names.resolve(attr.expanded.local) == "base"
                    && attr.value.as_str() == "https://example.test/source")
        );
    }

    #[test]
    fn selection_errors_identify_foreign_holders_and_outside_nodes() {
        let document = ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str("<r><a/><b/></r>"),
        )
        .unwrap();
        let other =
            ReadOnlyDocument::parse(crate::stream::adapters::StringEventReader::from_str("<s/>"))
                .unwrap();
        let foreign = other.document_element().unwrap().as_node().handle();
        let error = selected_events(EventTape::new(), &document, foreign, &[], false).unwrap_err();
        assert!(error.is_well_formedness(), "{error}");
        assert!(
            error
                .to_string()
                .contains("node handle does not belong to this document"),
            "{error}"
        );

        let root = document.document_element().unwrap().as_node();
        let mut children = root.children();
        let holder = children.next().unwrap().handle();
        let outside = children.next().unwrap().handle();
        let error =
            selected_events(EventTape::new(), &document, holder, &[outside], false).unwrap_err();
        assert!(error.is_xinclude(), "{error}");
        assert!(
            error
                .to_string()
                .contains("xpointer selection contains a node outside the included resource"),
            "{error}"
        );
    }

    #[test]
    fn selection_respects_disabled_language_fixup_and_does_not_duplicate_descendants() {
        let document =
            ReadOnlyDocument::parse(crate::stream::adapters::StringEventReader::from_str(
                "<holder><parent xml:lang='en'><a><b/><c>tail</c></a></parent></holder>",
            ))
            .unwrap();
        let holder = document.document_element().unwrap().as_node();
        let parent = holder.first_child().unwrap();
        let a = parent.first_child().unwrap();
        let c = a.children().nth(1).unwrap();
        for fixup in [false, true] {
            let tape = selected_events(
                EventTape::new(),
                &document,
                holder.handle(),
                &[a.handle(), c.handle()],
                fixup,
            )
            .unwrap();
            let mut starts = Vec::new();
            let mut text = String::new();
            let mut lang = Vec::new();
            for record in &tape.events {
                match &record.event {
                    XmlEvent::StartElement {
                        name, attributes, ..
                    } => {
                        starts.push(tape.names.resolve(name.local));
                        lang.push(
                            attributes
                                .iter()
                                .find(|attribute| {
                                    attribute.expanded.namespace == Some(Atom::XML_NS_URI)
                                        && tape.names.resolve(attribute.expanded.local) == "lang"
                                })
                                .map(|attribute| attribute.value.as_str()),
                        );
                    }
                    XmlEvent::Text(value) => text.push_str(value.as_str()),
                    _ => {}
                }
            }
            assert_eq!(starts, ["a", "b", "c"], "nested selection occurs once");
            assert_eq!(text, "tail", "selected text occurs once");
            assert_eq!(
                lang,
                if fixup {
                    [Some("en"), None, Some("en")]
                } else {
                    [None, None, None]
                }
            );
        }
    }

    #[cfg(feature = "readwrite-dom")]
    #[test]
    fn selected_events_propagate_namespace_repair_exhaustion() {
        let mut source = crate::dom::Document::parse(
            crate::stream::adapters::StringEventReader::from_str("<holder><r/></holder>"),
        )
        .unwrap();
        let root = source.document_element().unwrap().as_node();
        let selected = root.first_child().unwrap().handle();
        for index in 0..65 {
            source
                .set_attribute_ns(
                    selected,
                    Some(&format!("urn:{index}")),
                    None,
                    &format!("a{index}"),
                    "value",
                )
                .unwrap();
        }
        let document = ReadOnlyDocument::from_document(&source).unwrap();
        let holder = document.document_element().unwrap().as_node();
        let selected = holder.first_child().unwrap().handle();
        let error = selected_events(
            EventTape::new(),
            &document,
            holder.handle(),
            &[selected],
            false,
        )
        .unwrap_err();
        assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
        assert!(
            error.to_string().contains(
                "namespace repair needs a generated prefix, but ns0 to ns63 are all bound"
            ),
            "{error}"
        );
    }

    #[test]
    fn inherited_prefixes_respect_the_tape_name_capacity() {
        let mut source = Interner::new();
        let local = source.intern("a");
        let start = XmlEvent::StartElement {
            name: QName {
                prefix: None,
                local,
            },
            expanded: ExpandedName::new(None, local),
            attributes: Vec::new(),
            namespaces: Vec::new(),
            empty: true,
        };
        let mut tape = EventTape::new();
        tape.push(&start, &source, None).unwrap();
        tape.names.set_capacity_limits(tape.names.len(), usize::MAX);
        let inherited = [(Some(String::from("p")), String::from("urn:p"))];
        let error = inherit_namespaces(&mut tape, &inherited, &[]).unwrap_err();
        assert!(error.is_capacity_exceeded(), "{error}");
    }

    #[test]
    fn selected_events_respect_the_tape_name_capacity() {
        let document = ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str("<r><a/></r>"),
        )
        .unwrap();
        let root = document.document_element().unwrap().as_node();
        let selected = [root.first_child().unwrap().handle()];
        let mut tape = EventTape::new();
        tape.names.set_capacity_limits(tape.names.len(), usize::MAX);
        let error = selected_events(tape, &document, root.handle(), &selected, false).unwrap_err();
        assert!(error.is_capacity_exceeded(), "{error}");
        let tape =
            selected_events(EventTape::new(), &document, root.handle(), &selected, false).unwrap();
        assert_eq!(tape.events.len(), 2);
    }
}

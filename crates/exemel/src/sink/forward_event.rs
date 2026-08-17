use super::{Sink, SinkAttr, SinkNs};
use crate::{Interner, XmlEvent, XmlText};
use alloc::string::String;
use smallvec::SmallVec;

/// Forward one event using its original interner to resolve names.
///
/// # Errors
/// Returns the original sink error.
pub(crate) fn forward_event<S: Sink + ?Sized>(
    ev: &XmlEvent<'_>,
    i: &Interner,
    sink: &mut S,
) -> Result<(), S::Error> {
    match ev {
        XmlEvent::StartDocument { declaration } => sink.start_document(declaration.as_ref()),
        XmlEvent::EndDocument => sink.end_document(),
        XmlEvent::Doctype(d) => sink.doctype(
            d.name.as_str(),
            d.public_id.as_ref().map(XmlText::as_str),
            d.system_id.as_ref().map(XmlText::as_str),
        ),
        XmlEvent::StartElement {
            name,
            attributes,
            namespaces,
            ..
        } => {
            // Sink fields borrow from both this event and the mutable interner. Their lifetimes
            // deliberately end with this synchronous call, so a stack-backed scratch avoids a
            // fresh heap vector for the normal small start tag without extending either borrow.
            // Most start tags declare no namespaces and many carry no attributes, so the
            // empty cases skip the extend setup.
            let mut attrs = SmallVec::<[SinkAttr<'_>; 16]>::new();
            if
            // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Extending an empty iterator changes no attributes or namespaces. The entity-reference arithmetic only reserves String capacity; the same ampersand, full name, and semicolon are appended independently. Campaign: 69900b0e13ee.")]
            !attributes.is_empty() {
                attrs.extend(attributes.iter().map(|a| SinkAttr {
                    prefix: a.name.prefix.map(|p| i.resolve(p)),
                    local: i.resolve(a.name.local),
                    value: a.value.as_str(),
                }));
            }
            let mut ns = SmallVec::<[SinkNs<'_>; 8]>::new();
            if
            // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Extending an empty iterator changes no attributes or namespaces. The entity-reference arithmetic only reserves String capacity; the same ampersand, full name, and semicolon are appended independently. Campaign: 1ced71dc24f1.")]
            !namespaces.is_empty() {
                ns.extend(namespaces.iter().map(|n| SinkNs {
                    prefix: n.prefix.map(|p| i.resolve(p)),
                    uri: i.resolve(n.uri),
                }));
            }
            sink.start_element(
                name.prefix.map(|p| i.resolve(p)),
                i.resolve(name.local),
                &attrs,
                &ns,
            )
        }
        XmlEvent::EndElement { name, .. } => {
            sink.end_element(name.prefix.map(|p| i.resolve(p)), i.resolve(name.local))
        }
        XmlEvent::Text(t) => sink.text(t.as_str()),
        XmlEvent::EntityReference(name) => {
            // Reconstruct the reference for round-tripping through the sink.
            let mut raw = String::with_capacity(
                // #[gamma::skip(arith.add_to_mul, tag = "equivalent", reason = "Extending an empty iterator changes no attributes or namespaces. The entity-reference arithmetic only reserves String capacity; the same ampersand, full name, and semicolon are appended independently. Campaign: 4ca8d9ad3a4b.")]
                name.as_str().len() +
            // #[gamma::skip(literal.int_decrement, literal.int_increment, literal.int_to_zero, tag = "equivalent", reason = "Extending an empty iterator changes no attributes or namespaces. The entity-reference arithmetic only reserves String capacity; the same ampersand, full name, and semicolon are appended independently. Campaign: fa792c37eb8d 4a1f06b1cf49 3f2fdcdb3bc7.")]
            2,
            );
            raw.push('&');
            raw.push_str(name.as_str());
            raw.push(';');
            sink.text(&raw)
        }
        XmlEvent::CData(t) => sink.cdata(t.as_str()),
        XmlEvent::Comment(t) => sink.comment(t.as_str()),
        XmlEvent::ProcessingInstruction { target, data } => {
            sink.processing_instruction(target.as_str(), data.as_str())
        }
    }
}

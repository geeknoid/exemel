use crate::writer::event_structure::EventStructure;
use crate::{Error, Interner, Position, XmlEvent};

/// Structural validation shared by document and element sessions.
#[derive(Debug)]
pub(crate) struct Framing {
    structure: EventStructure,
    document: bool,
}

impl Framing {
    pub(crate) fn new(document: bool) -> Self {
        Self {
            structure: if document {
                EventStructure::document()
            } else {
                EventStructure::default()
            },
            document,
        }
    }

    pub(crate) fn has_root(&self) -> bool {
        self.structure.has_root()
    }

    fn depth(&self) -> usize {
        self.structure.depth()
    }

    pub(crate) fn element_complete(&self) -> bool {
        self.has_root() && self.depth() == 0
    }

    pub(crate) fn complete(&self) -> bool {
        if self.document {
            self.structure.is_ended()
        } else {
            self.element_complete()
        }
    }

    pub(crate) fn push(&mut self, event: &XmlEvent<'_>, names: &Interner) -> crate::Result<()> {
        let invalid =
            || Error::invalid_state(Position::START).with_context("invalid XML event sequence");
        if self.complete()
            || (!self.document
                && ((!self.has_root() && !matches!(event, XmlEvent::StartElement { .. }))
                    || matches!(
                        event,
                        XmlEvent::StartDocument { .. } | XmlEvent::EndDocument
                    )))
        {
            return Err(invalid());
        }
        match event {
            XmlEvent::StartElement { name, expanded, .. }
            | XmlEvent::EndElement { name, expanded }
                if name.local != expanded.local =>
            {
                return Err(invalid());
            }
            _ => {}
        }
        self.structure.push(event, names)
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test assertions")]

    use super::Framing;
    use crate::{ExpandedName, Interner, QName, XmlEvent};
    use alloc::vec::Vec;

    #[test]
    fn dec10_element_sessions_reject_document_boundaries_inside_the_root() {
        let mut names = Interner::new();
        let local = names.intern("root");
        for boundary in [
            XmlEvent::StartDocument { declaration: None },
            XmlEvent::EndDocument,
        ] {
            let mut framing = Framing::new(false);
            framing
                .push(
                    &XmlEvent::StartElement {
                        name: QName::local(local),
                        expanded: ExpandedName::no_namespace(local),
                        attributes: Vec::new(),
                        namespaces: Vec::new(),
                        empty: false,
                    },
                    &names,
                )
                .expect("valid element start");
            assert_eq!(
                framing
                    .push(&boundary, &names)
                    .expect_err("an element session cannot contain document boundaries")
                    .context(),
                Some("invalid XML event sequence")
            );
        }
    }

    #[test]
    fn interrupted_campaign_element_sessions_reject_prolog_and_any_event_after_completion() {
        let mut names = Interner::new();
        let local = names.intern("root");
        for event in [XmlEvent::Text("before".into()), XmlEvent::EndDocument] {
            let mut framing = Framing::new(false);
            assert_eq!(
                framing.push(&event, &names).unwrap_err().context(),
                Some("invalid XML event sequence")
            );
        }
        let mut framing = Framing::new(false);
        assert!(!framing.complete());
        framing
            .push(
                &XmlEvent::StartElement {
                    name: QName::local(local),
                    expanded: ExpandedName::new(None, local),
                    attributes: Vec::new(),
                    namespaces: Vec::new(),
                    empty: true,
                },
                &names,
            )
            .unwrap();
        assert!(!framing.complete());
        framing
            .push(
                &XmlEvent::EndElement {
                    name: QName::local(local),
                    expanded: ExpandedName::new(None, local),
                },
                &names,
            )
            .unwrap();
        assert!(framing.complete());
        assert_eq!(
            framing
                .push(&XmlEvent::Text("after".into()), &names)
                .unwrap_err()
                .context(),
            Some("invalid XML event sequence")
        );
    }

    #[test]
    fn element_events_need_matching_lexical_and_expanded_local_names() {
        let mut names = Interner::new();
        let a = names.intern("a");
        let b = names.intern("b");
        let start = |local| XmlEvent::StartElement {
            name: QName {
                prefix: None,
                local,
            },
            expanded: ExpandedName::new(None, a),
            attributes: Vec::new(),
            namespaces: Vec::new(),
            empty: false,
        };
        let mut framing = Framing::new(false);
        let error = framing.push(&start(b), &names).unwrap_err();
        assert_eq!(error.context(), Some("invalid XML event sequence"));
        assert!(!framing.has_root());
        framing.push(&start(a), &names).unwrap();
        let end = XmlEvent::EndElement {
            name: QName {
                prefix: None,
                local: b,
            },
            expanded: ExpandedName::new(None, a),
        };
        let error = framing.push(&end, &names).unwrap_err();
        assert_eq!(error.context(), Some("invalid XML event sequence"));
    }
}

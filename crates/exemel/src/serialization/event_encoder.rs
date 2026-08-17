use alloc::{string::String, vec::Vec};
use core::mem;

use super::{Context, Error, EventSource, Limits};
use crate::stream::Framing;
use crate::{Interner, XmlEvent, XmlText};

/// A producer that creates the XML events of a Rust value one at a time, on request.
///
/// Create one with [`ToXmlEvents::encoder`](super::ToXmlEvents::encoder) or [`ToXmlEvents::element_encoder`](super::ToXmlEvents::element_encoder).
/// Call [`Self::next_event`] until it returns `Ok(None)`.
/// The encoder creates each event only when you ask for it, so it does not build the full output in memory.
/// The names in the events are resolved, so you can pass the events to a writer or to a [`Decoder`](super::Decoder).
///
/// The encoder returns an error only once.
/// After an error or after the last event, [`Self::next_event`] returns `Ok(None)`.
///
/// # Examples
///
/// Copy a value through events, without XML text:
///
/// ```
/// use exemel::model::XmlName;
/// use exemel::serialization::{FromXmlEvents, ToXmlEvents};
///
/// let original = vec![10_u32, 20];
/// let mut encoder = original.encoder(XmlName::new("list"));
/// let mut decoder = Vec::<u32>::decoder();
/// while let Some(event) = encoder.next_event()? {
///     if decoder.push(&event).is_err() {
///         break;
///     }
/// }
/// assert_eq!(decoder.finish()?, original);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct EventEncoder<S> {
    source: S,
    names: Interner,
    current: XmlEvent<'static>,
    phase: u8,
    document: bool,
    namespace_root_is_document: bool,
    framing: Framing,
    default_namespaces: Vec<crate::Atom>,
    uncontextual_error: bool,
    text: String,
    context: Context,
}

impl<S: EventSource> EventEncoder<S> {
    pub(crate) fn new(source: S, document: bool, limits: Limits) -> Self {
        Self::from_parts(
            source,
            document,
            limits.name_interner(),
            String::new(),
            Context::new(limits),
        )
    }

    fn from_parts(
        source: S,
        document: bool,
        names: Interner,
        text: String,
        context: Context,
    ) -> Self {
        Self {
            source,
            names,
            current: XmlEvent::EndDocument,
            phase: u8::from(!document),
            document,
            namespace_root_is_document: document,
            framing: Framing::new(document),
            default_namespaces: Vec::new(),
            uncontextual_error: false,
            text,
            context,
        }
    }

    /// Returns the next event, or `Ok(None)` after the last event.
    ///
    /// The event borrows from the encoder. Finish using it before you call this method again.
    /// For example, write the event to the output first.
    ///
    /// # Errors
    ///
    /// Returns the first mapping, structure, or limit error. The method returns the error only once.
    pub fn next_event(&mut self) -> Result<Option<crate::model::XmlEvent<'_, 'static>>, Error> {
        Ok(self
            .next_raw()?
            .map(|(event, names)| crate::model::XmlEvent::borrow_raw(event, names)))
    }

    /// Returns the next native event and the interner of its names, or `Ok(None)` after the last event.
    pub(super) fn next_raw(&mut self) -> Result<Option<(&XmlEvent<'static>, &Interner)>, Error> {
        if self.phase == 3 {
            return Ok(None);
        }
        if let XmlEvent::Text(XmlText::Owned(text)) | XmlEvent::CData(XmlText::Owned(text)) =
            mem::replace(&mut self.current, XmlEvent::EndDocument)
        {
            // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "This assignment only recycles the previous owned-text allocation; the immediately following clear guarantees the same empty scratch string before every source call.")]
            self.text = String::from(text);
            self.text.clear();
        }
        let next = self.advance().and_then(|event| {
            if let Some(event) = &event {
                let result = self
                    .context
                    .observe(event)
                    .and_then(|()| self.framing.push(event, &self.names).map_err(Error::Parse));
                if result.is_err() {
                    self.uncontextual_error = true;
                }
                result?;
            }
            Ok(event)
        });
        match next {
            Ok(Some(mut event)) => {
                match &mut event {
                    XmlEvent::StartElement { namespaces, .. } => {
                        let empty =
                            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The empty string is a predefined built-in atom (Atom::EMPTY) in every Interner and never fails try_intern.")]
                            self.names.try_intern("")?;
                        let inherited = self.default_namespaces.last().copied().unwrap_or(empty);
                        let current = namespaces
                            .iter()
                            .find(|ns| ns.prefix.is_none())
                            .map_or(inherited, |ns| ns.uri);
                        if self.namespace_root_is_document || !self.default_namespaces.is_empty() {
                            namespaces.retain(|ns| ns.prefix.is_some() || ns.uri != inherited);
                        }
                        self.default_namespaces.push(current);
                    }
                    XmlEvent::EndElement { .. } => {
                        self.default_namespaces.pop();
                    }
                    _ => {}
                }
                self.current = event;
                Ok(Some((&self.current, &self.names)))
            }
            Ok(None) => {
                self.phase = 3;
                if self.framing.complete() {
                    Ok(None)
                } else {
                    self.uncontextual_error = true;
                    Err(Error::mapping("incomplete generated XML element"))
                }
            }
            Err(error) => {
                self.phase = 3;
                Err(self.context.limits().mapping_name_error(error))
            }
        }
    }

    fn advance(&mut self) -> Result<Option<XmlEvent<'static>>, Error> {
        match self.phase {
            0 => {
                self.phase = 1;
                Ok(Some(XmlEvent::StartDocument { declaration: None }))
            }
            1 => match self
                .source
                .next(&mut self.names, &mut self.text, &mut self.context)?
            {
                Some(event) => {
                    if (!self.framing.has_root() && !matches!(event, XmlEvent::StartElement { .. }))
                        || self.framing.element_complete()
                        || matches!(
                            event,
                            XmlEvent::StartDocument { .. } | XmlEvent::EndDocument
                        )
                    {
                        self.uncontextual_error = true;
                        return Err(Error::mapping(
                            "element source emitted content outside its subtree",
                        ));
                    }
                    Ok(Some(event))
                }
                None if self.document => {
                    self.phase =
                        // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "EndDocument is returned immediately after this assignment; phases two and three both produce no further events after that boundary.")]
                        2;
                    Ok(Some(XmlEvent::EndDocument))
                }
                None => Ok(None),
            },
            _ => Ok(None),
        }
    }
}

pub(super) fn forward_element(
    source: impl EventSource,
    context: &mut Context,
    names: &mut Option<Interner>,
    text: &mut String,
    sink: &mut dyn crate::sink::Sink<Error = crate::Error>,
    uncontextual_error: &mut bool,
    default_namespaces: &mut Vec<crate::Atom>,
) -> Result<(), Error> {
    let limits = *context.limits();
    let mut encoder = EventEncoder::from_parts(
        source,
        false,
        names
            .take()
            .expect("one synchronous source owns the name table"),
        mem::take(text),
        mem::replace(context, Context::new(limits)),
    );
    encoder.namespace_root_is_document = true;
    encoder.default_namespaces = mem::take(default_namespaces);
    let result = (|| {
        while let Some((event, names)) = encoder.next_raw()? {
            crate::sink::forward_event(event, names, sink)
                .inspect_err(|_| *uncontextual_error = true)?;
        }
        Ok(())
    })();
    *uncontextual_error |= encoder.uncontextual_error;
    *names = Some(encoder.names);
    *text = encoder.text;
    *context = encoder.context;
    *default_namespaces = encoder.default_namespaces;
    result
}

use super::event_source::NativeSource as _;

#[cfg(test)]
mod mutation_regressions {
    use super::*;
    use crate::{ExpandedName, NamespaceBinding, QName};
    use alloc::{string::ToString, vec};

    #[test]
    fn scratch_text_is_cleared_between_owned_events_and_trailing_content_is_rejected() {
        for trailing in [false, true] {
            let mut phase = 0;
            let source = move |names: &mut Interner, text: &mut String, _: &mut Context| {
                let local = names.intern("v");
                let event = match phase {
                    0 => XmlEvent::StartElement {
                        name: QName::local(local),
                        expanded: ExpandedName::no_namespace(local),
                        attributes: vec![],
                        namespaces: vec![],
                        empty: false,
                    },
                    1 | 2 => {
                        text.push_str(if phase == 1 { "first" } else { "second" });
                        XmlEvent::Text(mem::take(text).into())
                    }
                    3 => XmlEvent::EndElement {
                        name: QName::local(local),
                        expanded: ExpandedName::no_namespace(local),
                    },
                    4 if trailing => XmlEvent::Text("outside".into()),
                    _ => return Ok(None),
                };
                phase += 1;
                Ok(Some(event))
            };
            let mut encoder = EventEncoder::new(source, false, Limits::default());
            assert!(encoder.next_raw().expect("root").is_some());
            for expected in ["first", "second"] {
                assert!(
                    matches!(encoder.next_raw().expect("text"), Some((XmlEvent::Text(text), _))
                    if text.as_str() == expected)
                );
            }
            assert!(encoder.next_raw().expect("end").is_some());
            if trailing {
                assert_eq!(
                    encoder.next_raw().expect_err("outside subtree").to_string(),
                    "element source emitted content outside its subtree"
                );
            } else {
                assert!(encoder.next_raw().expect("finished").is_none());
            }
        }
    }

    #[test]
    fn namespace_elision_observes_fragment_roots_and_restores_parent_scope() {
        for document in [false, true] {
            let mut phase = 0;
            let source = move |names: &mut Interner, _: &mut String, _: &mut Context| {
                let local = names.intern("v");
                let outer = names.intern("urn:outer");
                let inner = names.intern("urn:inner");
                let prefix = names.intern("p");
                let uri = match phase {
                    0 | 3 => outer,
                    _ => inner,
                };
                let event = match phase {
                    0 | 1 | 3 => XmlEvent::StartElement {
                        name: QName::local(local),
                        expanded: ExpandedName::new(Some(uri), local),
                        attributes: vec![],
                        namespaces: vec![
                            NamespaceBinding { prefix: None, uri },
                            NamespaceBinding {
                                prefix: Some(prefix),
                                uri: outer,
                            },
                        ],
                        empty: false,
                    },
                    2 | 4 | 5 => XmlEvent::EndElement {
                        name: QName::local(local),
                        expanded: ExpandedName::new(
                            Some(if phase == 2 { inner } else { outer }),
                            local,
                        ),
                    },
                    _ => return Ok(None),
                };
                phase += 1;
                Ok(Some(event))
            };
            let mut encoder = EventEncoder::new(source, document, Limits::default());
            let mut counts = Vec::new();
            while let Some((event, names)) = encoder.next_raw().expect("well-framed source") {
                if let XmlEvent::StartElement { namespaces, .. } = event {
                    counts.push(
                        namespaces
                            .iter()
                            .filter(|binding| binding.prefix.is_none())
                            .count(),
                    );
                    assert!(namespaces.iter().any(|binding| binding.prefix.is_some()
                        && names.resolve(binding.uri) == "urn:outer"));
                }
            }
            assert_eq!(counts, [1, 1, 0]);
        }
        let mut phase = 0;
        let source = move |names: &mut Interner, _: &mut String, _: &mut Context| {
            let local = names.intern("v");
            let event = match phase {
                0 => XmlEvent::StartElement {
                    name: QName::local(local),
                    expanded: ExpandedName::no_namespace(local),
                    attributes: vec![],
                    namespaces: vec![NamespaceBinding {
                        prefix: None,
                        uri: names.intern(""),
                    }],
                    empty: false,
                },
                1 => XmlEvent::EndElement {
                    name: QName::local(local),
                    expanded: ExpandedName::no_namespace(local),
                },
                _ => return Ok(None),
            };
            phase += 1;
            Ok(Some(event))
        };
        let mut encoder = EventEncoder::new(source, false, Limits::default());
        assert!(
            matches!(encoder.next_raw().expect("fragment root"), Some((XmlEvent::StartElement { namespaces, .. }, _)) if namespaces.len() == 1)
        );
    }

    #[test]
    fn an_unfinished_generated_element_returns_one_mapping_error() {
        let mut phase = 0;
        let source = move |names: &mut Interner, _: &mut String, _: &mut Context| {
            if phase != 0 {
                return Ok(None);
            }
            phase += 1;
            let local = names.intern("v");
            Ok(Some(XmlEvent::StartElement {
                name: QName::local(local),
                expanded: ExpandedName::no_namespace(local),
                attributes: vec![],
                namespaces: vec![],
                empty: false,
            }))
        };
        let mut encoder = EventEncoder::new(source, false, Limits::default());
        assert!(encoder.next_raw().expect("root").is_some());
        assert_eq!(
            encoder.next_raw().expect_err("missing end").to_string(),
            "incomplete generated XML element"
        );
        assert!(
            encoder
                .next_raw()
                .expect("error is reported once")
                .is_none()
        );
    }

    #[test]
    fn forward_element_marks_sink_failures_as_uncontextual() {
        use crate::Position;
        use crate::event::Declaration;
        use crate::model::XmlName;
        use crate::serialization::ToXmlEvents;
        use crate::sink::{Sink, SinkAttr, SinkNs};

        struct FailingSink;

        impl Sink for FailingSink {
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
                _: &[SinkAttr<'_>],
                _: &[SinkNs<'_>],
            ) -> Result<(), Self::Error> {
                Err(crate::Error::invalid_state(Position::START))
            }
            fn end_element(&mut self, _: Option<&str>, _: &str) -> Result<(), Self::Error> {
                Ok(())
            }
            fn text(&mut self, _: &str) -> Result<(), Self::Error> {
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

        let mut context = Context::new(Limits::default());
        let mut names = Some(Interner::new());
        let mut text = String::new();
        let mut sink = FailingSink;
        let mut uncontextual_error = false;
        let mut default_namespaces = Vec::new();
        let error = super::forward_element(
            ().element_source(XmlName::new("v")),
            &mut context,
            &mut names,
            &mut text,
            &mut sink,
            &mut uncontextual_error,
            &mut default_namespaces,
        )
        .expect_err("sink failure must propagate");
        assert!(matches!(error, Error::Parse(_)));
        assert!(uncontextual_error);
    }

    struct NoopSink;

    impl crate::sink::Sink for NoopSink {
        type Error = crate::Error;
        fn start_document(
            &mut self,
            _: Option<&crate::event::Declaration>,
        ) -> Result<(), Self::Error> {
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
            _: &[crate::sink::SinkAttr<'_>],
            _: &[crate::sink::SinkNs<'_>],
        ) -> Result<(), Self::Error> {
            Ok(())
        }
        fn end_element(&mut self, _: Option<&str>, _: &str) -> Result<(), Self::Error> {
            Ok(())
        }
        fn text(&mut self, _: &str) -> Result<(), Self::Error> {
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

    #[test]
    fn forward_element_reuses_text_buffer_and_restores_context_depth() {
        use crate::model::XmlName;
        use crate::serialization::ToXmlEvents;

        let mut context = Context::new(Limits::default());
        context.enter_element().expect("outer depth");
        let mut names = Some(Interner::new());
        let mut text = String::with_capacity(64);
        let mut sink = NoopSink;
        let mut uncontextual_error = false;
        let mut default_namespaces = Vec::new();
        super::forward_element(
            ().element_source(XmlName::new("v")),
            &mut context,
            &mut names,
            &mut text,
            &mut sink,
            &mut uncontextual_error,
            &mut default_namespaces,
        )
        .expect("forwarding empty element succeeds");
        assert!(
            text.capacity() >= 64,
            "scratch text allocation must be reused"
        );
        assert_eq!(
            context.depth(),
            1,
            "enclosing context depth must be restored"
        );
        assert!(!uncontextual_error);
    }

    #[test]
    fn forward_element_marks_framing_errors_uncontextual() {
        let mut phase = 0;
        let incomplete = move |names: &mut Interner, _: &mut String, _: &mut Context| {
            if phase != 0 {
                return Ok(None);
            }
            phase += 1;
            let local = names.intern("v");
            Ok(Some(XmlEvent::StartElement {
                name: QName::local(local),
                expanded: ExpandedName::no_namespace(local),
                attributes: vec![],
                namespaces: vec![],
                empty: false,
            }))
        };
        let mut uncontextual_error = false;
        let err = super::forward_element(
            incomplete,
            &mut Context::new(Limits::default()),
            &mut Some(Interner::new()),
            &mut String::new(),
            &mut NoopSink,
            &mut uncontextual_error,
            &mut Vec::new(),
        )
        .expect_err("incomplete element must fail");
        assert_eq!(err.to_string(), "incomplete generated XML element");
        assert!(uncontextual_error);

        let outside = |_: &mut Interner, _: &mut String, _: &mut Context| {
            Ok(Some(XmlEvent::Text("outside".into())))
        };
        let mut uncontextual_error = false;
        let err = super::forward_element(
            outside,
            &mut Context::new(Limits::default()),
            &mut Some(Interner::new()),
            &mut String::new(),
            &mut NoopSink,
            &mut uncontextual_error,
            &mut Vec::new(),
        )
        .expect_err("outside-subtree event must fail");
        assert_eq!(
            err.to_string(),
            "element source emitted content outside its subtree"
        );
        assert!(uncontextual_error);
    }
}

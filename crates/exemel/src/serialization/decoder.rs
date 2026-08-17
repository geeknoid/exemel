use super::{Context, ElementState, Error, FromXmlEvents, Limits};
use crate::stream::Framing;
use crate::{Interner, XmlEvent};

/// A decoder that accepts one event at a time and returns a Rust value at the end.
///
/// Use a decoder when your code receives events one at a time, for example from a [`ByteReader`](crate::stream::ByteReader) or a network session.
/// Create one with [`FromXmlEvents::decoder`], or with [`Self::from_document_state`] for a custom [`ElementState`].
/// Pass each event to [`Self::push`], then call [`Self::finish`] to get the value.
/// The decoder does not keep the events. It keeps only the state of the value that it builds.
///
/// The decoder keeps the first error. Later pushes do nothing and return the same error.
/// To record an error from your parser, call [`Self::fail`].
/// [`Self::finish`] returns the first error, or an error if the input is incomplete.
///
/// # Examples
///
/// Decode one element from events that you build in code:
///
/// ```
/// use exemel::model::{XmlEvent, XmlName};
/// use exemel::serialization::{Decoder, FromXmlEvents, Limits};
///
/// let name = XmlName::new("count");
/// let mut decoder = Decoder::from_subtree_state(u32::element_state(), Limits::default());
/// for event in [XmlEvent::start_element(name), XmlEvent::text("42"), XmlEvent::end_element(name)] {
///     if decoder.push(&event).is_err() {
///         break;
///     }
/// }
/// assert!(decoder.is_complete());
/// assert_eq!(decoder.finish()?, 42);
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
#[derive(Debug)]
pub struct Decoder<T, S> {
    state: S,
    framing: Framing,
    value: Option<T>,
    error: Option<Error>,
    document: bool,
    context: Context,
    root_local: Option<&'static str>,
    root_namespace: Option<&'static str>,
}

impl<T: FromXmlEvents, S: ElementState<T>> Decoder<T, S> {
    pub(crate) fn new(state: S, limits: Limits, document: bool) -> Self {
        let mut decoder = Self::from_state(state, limits, document);
        decoder.root_local = T::ROOT_LOCAL;
        decoder.root_namespace = T::ROOT_NAMESPACE;
        decoder
    }
}

impl<T, S: ElementState<T>> Decoder<T, S> {
    /// Creates a decoder for a complete document with a mapping state that you supply.
    ///
    /// The decoder requires document boundary events and exactly one complete root element.
    /// It does not check the root name. The state decides which root names it accepts.
    #[must_use]
    pub fn from_document_state(state: S, limits: Limits) -> Self {
        Self::from_state(state, limits, true)
    }

    /// Creates a decoder for exactly one element with a mapping state that you supply.
    ///
    /// The decoder does not accept document boundary events.
    #[must_use]
    pub fn from_subtree_state(state: S, limits: Limits) -> Self {
        Self::from_state(state, limits, false)
    }

    fn from_state(state: S, limits: Limits, document: bool) -> Self {
        Self {
            state,
            framing: Framing::new(document),
            value: None,
            error: None,
            document,
            context: Context::new(limits),
            root_local: None,
            root_namespace: None,
        }
    }

    /// Processes one event.
    ///
    /// The decoder does not keep the event. After an error, the method does nothing and returns that error again.
    ///
    /// # Errors
    ///
    /// Returns the first error. [`Self::finish`] returns the same error as an owned value.
    pub fn push(&mut self, event: &crate::model::XmlEvent<'_, '_>) -> Result<(), &Error> {
        if self.error.is_none() {
            self.error = if let Some((event, names)) = event.lending_raw_parts() {
                self.accept(event, names).err()
            } else {
                let mut names = self
                    .context
                    .foreign_names
                    .take()
                    .unwrap_or_else(|| self.context.limits().name_interner());
                let result = event
                    .to_raw(&mut names)
                    .map_err(|error| self.context.limits().name_error(error))
                    .and_then(|event| self.accept(&event, &names));
                self.context.foreign_names = Some(names);
                result.err()
            };
        }
        self.error.as_ref().map_or(Ok(()), Err)
    }

    fn accept(&mut self, event: &XmlEvent<'_>, names: &Interner) -> Result<(), Error> {
        let root_start =
            // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "The later root-name check also pattern-matches StartElement; other event kinds never use this flag.")]
            !self.framing.has_root() && matches!(event, XmlEvent::StartElement { .. });
        self.context.observe(event)?;
        self.framing.push(event, names)?;
        if root_start
            && self.document
            && let XmlEvent::StartElement { expanded, .. } = event
            && (self
                .root_local
                .is_some_and(|local| local != names.resolve(expanded.local))
                || self.root_namespace.is_some_and(|namespace| {
                    expanded.namespace.map(|atom| names.resolve(atom)) != Some(namespace)
                }))
        {
            return Err(Error::mapping("unexpected root element"));
        }
        let pending = self.framing.has_root() && self.value.is_none();
        if
        // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "Every accepted root end produces the value or returns an invalid-depth error, so pending is already false for an accepted EndDocument.")]
        pending && !matches!(event, XmlEvent::EndDocument) {
            self.value = self.state.push(event, names, &mut self.context)?;
            if self.value.is_some() != self.framing.element_complete() {
                return Err(Error::mapping("mapping completed at an invalid depth"));
            }
        }
        Ok(())
    }

    /// Records an error from your parser or application, and stops decoding.
    ///
    /// If the decoder already has an error, the method keeps the first error.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::serialization::FromXmlEvents;
    ///
    /// let mut decoder = u32::decoder();
    /// decoder.fail(exemel::serialization::Error::mapping("connection closed"));
    /// assert!(!decoder.is_complete());
    /// let error = decoder.finish().err().ok_or("expected an error")?;
    /// assert_eq!(error.to_string(), "connection closed");
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn fail(&mut self, error: impl Into<Error>) {
        if self.error.is_none() {
            self.error = Some(error.into());
        }
    }

    /// Returns `true` if the decoder received all required end events without an error.
    #[must_use]
    pub fn is_complete(&self) -> bool {
        let complete = self.error.is_none() && self.framing.complete();
        // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "An accepted root end sets a value or records invalid-depth error. Error-free complete framing therefore already implies value.is_some(); the preceding framing check remains necessary and is not suppressed.")]
        complete && self.value.is_some()
    }

    /// Returns the value after all required end events arrived.
    ///
    /// # Errors
    ///
    /// Returns the first error unchanged.
    /// If the input is incomplete, returns "incomplete XML event stream".
    pub fn finish(self) -> Result<T, Error> {
        if let Some(error) = self.error {
            return Err(error);
        }
        match self.value {
            Some(value) if self.framing.complete() => Ok(value),
            _ => Err(Error::mapping("incomplete XML event stream")),
        }
    }
}

/// A decoder that accepts the events of exactly one element and returns a Rust value.
///
/// Create one with [`FromXmlEvents::element_decoder`].
/// Unlike [`Decoder`], it accepts no document boundary events and does not check the element name.
/// Use it for an element inside a larger stream that your code reads.
/// It keeps the first error in the same way as [`Decoder`].
///
/// # Examples
///
/// ```
/// use exemel::model::{XmlEvent, XmlName};
/// use exemel::serialization::FromXmlEvents;
///
/// let name = XmlName::new("enabled");
/// let mut decoder = bool::element_decoder();
/// for event in [XmlEvent::start_element(name), XmlEvent::text("true"), XmlEvent::end_element(name)] {
///     if decoder.push(&event).is_err() {
///         break;
///     }
/// }
/// assert!(decoder.is_complete());
/// assert!(decoder.finish()?);
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
#[derive(Debug)]
pub struct ElementDecoder<T, S>(Decoder<T, S>);

impl<T: FromXmlEvents, S: ElementState<T>> ElementDecoder<T, S> {
    pub(crate) fn new(state: S, limits: Limits) -> Self {
        Self(Decoder::new(state, limits, false))
    }

    /// Processes one event. After an error, the method does nothing and returns that error again.
    ///
    /// # Errors
    ///
    /// Returns the first mapping or XML error.
    pub fn push(&mut self, event: &crate::model::XmlEvent<'_, '_>) -> Result<(), &Error> {
        self.0.push(event)
    }

    /// Returns `true` if the element ended without an error.
    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.0.is_complete()
    }

    /// Records an error from your parser or application, and stops decoding.
    ///
    /// If the decoder already has an error, the method keeps the first error.
    pub fn fail(&mut self, error: impl Into<Error>) {
        self.0.fail(error);
    }

    /// Returns the value after the element ended.
    ///
    /// # Errors
    ///
    /// Returns the first error unchanged, or an error if the input is incomplete.
    pub fn finish(self) -> Result<T, Error> {
        self.0.finish()
    }
}

pub(crate) fn check_root<T: FromXmlEvents>(
    event: &crate::model::XmlEvent<'_, '_>,
) -> Result<(), Error> {
    if let crate::model::EventKind::StartElement { name, .. } = event.kind()
        && (T::ROOT_LOCAL.is_some_and(|local| local != name.local)
            || T::ROOT_NAMESPACE.is_some_and(|namespace| name.namespace != Some(namespace)))
    {
        return Err(Error::mapping("unexpected root element"));
    }
    Ok(())
}
use super::element_state::NativeState as _;

use alloc::{borrow::Cow, string::String, vec::Vec};
use core::marker::PhantomData;

use super::{Context, Error, Limits, ReadOptions};
use crate::stream::Framing;
use crate::stream::adapters::{EventReader, StringEventReader};
use crate::{Interner, XmlEvent, XmlText};
use core::fmt;
use core::str;

/// A mapping state that receives events and can keep text that borrows from the input.
///
/// This is the borrowed form of [`ElementState`](super::ElementState).
/// The input must stay alive and unchanged for the lifetime `'de`, for example a `&'de str`.
/// The event reference itself is temporary. Only text stored as `XmlText::Borrowed` has the lifetime `'de`.
/// Implement this trait for a custom borrowed mapping, or use [`PublicBorrowedState`] with a closure.
///
/// # Examples
///
/// This state collects the text fragments of an element.
/// Each fragment borrows from the input when the input text has no escapes:
///
/// ```
/// use std::borrow::Cow;
///
/// use exemel::model::{EventKind, XmlEvent};
/// use exemel::serialization::{BorrowedElementState, Context, Error, FromXmlEventsBorrowed};
///
/// /// The text fragments of one element, borrowed where the input allows.
/// struct Fragments<'de>(Vec<Cow<'de, str>>);
///
/// struct FragmentState<'de> {
///     depth: usize,
///     parts: Vec<Cow<'de, str>>,
/// }
///
/// impl<'de> BorrowedElementState<'de, Fragments<'de>> for FragmentState<'de> {
///     fn push(
///         &mut self,
///         event: &XmlEvent<'_, 'de>,
///         _context: &mut Context,
///     ) -> Result<Option<Fragments<'de>>, Error> {
///         match event.kind() {
///             EventKind::StartElement { .. } => self.depth += 1,
///             EventKind::EndElement { .. } => {
///                 self.depth -= 1;
///                 if self.depth == 0 {
///                     return Ok(Some(Fragments(std::mem::take(&mut self.parts))));
///                 }
///             }
///             _ => self.parts.extend(event.text_cow()),
///         }
///         Ok(None)
///     }
/// }
///
/// impl<'de> FromXmlEventsBorrowed<'de> for Fragments<'de> {
///     fn borrowed_element_state<'state>() -> impl BorrowedElementState<'de, Self> + 'state
///     where
///         Self: 'state,
///         'de: 'state,
///     {
///         FragmentState { depth: 0, parts: Vec::new() }
///     }
/// }
///
/// let input = String::from("<p>fish <b>and</b> chips</p>");
/// let fragments = Fragments::from_xml_str_borrowed(&input)?;
/// assert_eq!(fragments.0, ["fish ", "and", " chips"]);
/// assert!(matches!(fragments.0[0], Cow::Borrowed(_)));
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
pub trait BorrowedElementState<'de, T> {
    /// Receives one event and returns the value when the element ends.
    ///
    /// The state must not keep the event reference. It can keep borrowed text with the lifetime `'de`.
    /// It returns `Ok(None)` until it receives the end tag of its element.
    ///
    /// # Errors
    ///
    /// Returns the first mapping error.
    fn push(
        &mut self,
        event: &crate::model::XmlEvent<'_, 'de>,
        context: &mut Context,
    ) -> Result<Option<T>, Error>;
}

trait NativeBorrowedFn<'de, T>:
    FnMut(&XmlEvent<'de>, &Interner, &mut Context) -> Result<Option<T>, Error>
{
    fn accept(
        &mut self,
        event: &crate::model::XmlEvent<'_, 'de>,
        context: &mut Context,
    ) -> Result<Option<T>, Error>;
}

impl<'de, T, F> NativeBorrowedFn<'de, T> for F
where
    F: FnMut(&XmlEvent<'de>, &Interner, &mut Context) -> Result<Option<T>, Error>,
{
    fn accept(
        &mut self,
        event: &crate::model::XmlEvent<'_, 'de>,
        context: &mut Context,
    ) -> Result<Option<T>, Error> {
        if let Some((event, names)) = event.raw_parts() {
            return self(event, names, context);
        }
        let mut names = context
            .foreign_names
            .take()
            .unwrap_or_else(|| context.limits().name_interner());
        let result = event
            .to_input_raw(&mut names)
            .map_err(|error| context.limits().name_error(error))
            .and_then(|event| self(&event, &names, context));
        context.foreign_names = Some(names);
        result
    }
}

#[doc(hidden)]
impl<'de, T, F: NativeBorrowedFn<'de, T>> BorrowedElementState<'de, T> for F {
    fn push(
        &mut self,
        event: &crate::model::XmlEvent<'_, 'de>,
        context: &mut Context,
    ) -> Result<Option<T>, Error> {
        self.accept(event, context)
    }
}

pub(super) trait NativeBorrowedState<'de, T>: BorrowedElementState<'de, T> {
    fn push_raw(
        &mut self,
        event: &XmlEvent<'de>,
        names: &Interner,
        context: &mut Context,
    ) -> Result<Option<T>, Error> {
        self.push(&crate::model::XmlEvent::borrow_raw(event, names), context)
    }
}

impl<'de, T, S: BorrowedElementState<'de, T> + ?Sized> NativeBorrowedState<'de, T> for S {}

/// A [`BorrowedElementState`] that calls a closure for each event.
///
/// The closure receives each event and the [`Context`], and returns `Ok(Some(value))` when the element ends.
/// It can keep text that borrows from the input.
///
/// # Examples
///
/// Wrap the built-in `&str` state, so that the value points into the input:
///
/// ```
/// use exemel::model::XmlEvent;
/// use exemel::serialization::{
///     BorrowedElementState, Context, FromXmlEventsBorrowed, PublicBorrowedState,
/// };
///
/// /// A tag whose text points into the input.
/// struct Tag<'a>(&'a str);
///
/// impl<'de> FromXmlEventsBorrowed<'de> for Tag<'de> {
///     const ROOT_LOCAL: Option<&'static str> = Some("tag");
///
///     fn borrowed_element_state<'state>() -> impl BorrowedElementState<'de, Self> + 'state
///     where
///         Self: 'state,
///         'de: 'state,
///     {
///         let mut text = <&str>::borrowed_element_state();
///         PublicBorrowedState::new(move |event: &XmlEvent<'_, 'de>, context: &mut Context| {
///             Ok(text.push(event, context)?.map(Tag))
///         })
///     }
/// }
///
/// let input = String::from("<tag>urgent</tag>");
/// let tag = Tag::from_xml_str_borrowed(&input)?;
/// assert_eq!(tag.0, "urgent");
/// assert!(input.as_bytes().as_ptr_range().contains(&tag.0.as_ptr()));
/// assert!(Tag::from_xml_str_borrowed("<label>urgent</label>").is_err());
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
pub struct PublicBorrowedState<F>(F);

impl<F> fmt::Debug for PublicBorrowedState<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PublicBorrowedState")
            .finish_non_exhaustive()
    }
}

impl<F> PublicBorrowedState<F> {
    /// Creates a state from a closure that receives each event.
    #[must_use]
    pub fn new<'de, T>(state: F) -> Self
    where
        F: FnMut(&crate::model::XmlEvent<'_, 'de>, &mut Context) -> Result<Option<T>, Error>,
    {
        Self(state)
    }
}

impl<'de, T, F> BorrowedElementState<'de, T> for PublicBorrowedState<F>
where
    F: FnMut(&crate::model::XmlEvent<'_, 'de>, &mut Context) -> Result<Option<T>, Error>,
{
    fn push(
        &mut self,
        event: &crate::model::XmlEvent<'_, 'de>,
        context: &mut Context,
    ) -> Result<Option<T>, Error> {
        (self.0)(event, context)
    }
}

/// A Rust type that the library can read from XML events and that can borrow text from the input.
///
/// The input must stay alive and unchanged while you use the value.
/// The value borrows text only when the input text needs no change.
/// Text with an escape, such as `&amp;`, or text that the reader joins, needs owned storage.
/// So use `Cow<str>` for text that can contain escapes. A `&str` field returns an error for such text.
///
/// The library implements the trait for `&str`, `Cow<str>`, `&[u8]`, `Cow<[u8]>`, `Option<T>`, `Vec<T>`, the scalar types, and some other standard types.
/// The built-in text and byte mappings accept result lifetimes that are shorter than `'de`.
/// With the `derive` feature, write `#[derive(FromXmlEventsBorrowed)]` and mark borrowed fields with `#[xml(borrow)]`.
///
/// # Examples
///
/// ```
/// use std::borrow::Cow;
///
/// use exemel::serialization::FromXmlEventsBorrowed;
///
/// let plain = String::from("<name>plain</name>");
/// assert_eq!(<&str>::from_xml_str_borrowed(&plain)?, "plain");
///
/// // Escaped text needs owned storage, which `Cow` allows and `&str` does not.
/// let escaped = String::from("<name>fish &amp; chips</name>");
/// let text = Cow::<str>::from_xml_str_borrowed(&escaped)?;
/// assert!(matches!(text, Cow::Owned(ref text) if text == "fish & chips"));
/// assert!(<&str>::from_xml_str_borrowed(&escaped).is_err());
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
pub trait FromXmlEventsBorrowed<'de>: Sized {
    #[doc(hidden)]
    const IS_OPTION: bool = false;
    /// The local name that the document root must have, or `None` to accept any name.
    ///
    /// The document methods check it. [`Self::borrowed_element_decoder`] does not.
    const ROOT_LOCAL: Option<&'static str> = None;
    /// The namespace URI that the document root must have, or `None` to accept any namespace.
    const ROOT_NAMESPACE: Option<&'static str> = None;
    /// Creates the mapping state for one element.
    ///
    /// A manual implementation must supply only this method.
    /// The input and the borrowed fields of the result can outlive the state.
    /// Text that the state borrowed from the input stays valid after you drop the state.
    fn borrowed_element_state<'state>() -> impl BorrowedElementState<'de, Self> + 'state
    where
        Self: 'state,
        'de: 'state;
    /// Creates a decoder for a complete document, with the limits that you supply.
    ///
    /// See [`BorrowedDecoder`] for the push loop.
    #[must_use]
    fn borrowed_decoder<'state>(
        limits: Limits,
    ) -> BorrowedDecoder<'de, Self, impl BorrowedElementState<'de, Self> + 'state>
    where
        Self: 'state,
        'de: 'state,
    {
        BorrowedDecoder::new(Self::borrowed_element_state(), limits, true)
    }
    /// Creates a decoder for exactly one element, with the limits that you supply.
    ///
    /// The decoder accepts no document boundary events and does not check the root name.
    #[must_use]
    fn borrowed_element_decoder<'state>(
        limits: Limits,
    ) -> BorrowedDecoder<'de, Self, impl BorrowedElementState<'de, Self> + 'state>
    where
        Self: 'state,
        'de: 'state,
    {
        BorrowedDecoder::new(Self::borrowed_element_state(), limits, false)
    }

    /// Reads a value from a complete UTF-8 document, and borrows text from it where possible.
    ///
    /// Escapes, normalized text, and joined text need owned storage. Use `Cow<str>` for them.
    /// A `&str` result returns an error when the text needs owned storage.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::serialization::FromXmlEventsBorrowed;
    ///
    /// let input = String::from("<names><item>Ada</item><item>Grace</item></names>");
    /// let names = Vec::<&str>::from_xml_str_borrowed(&input)?;
    /// assert_eq!(names, ["Ada", "Grace"]);
    /// # Ok::<(), exemel::serialization::Error>(())
    /// ```
    ///
    /// The result cannot outlive the input:
    ///
    /// ```compile_fail
    /// use exemel::serialization::FromXmlEventsBorrowed;
    ///
    /// let value: &str = {
    ///     let source = String::from("<value>borrowed</value>");
    ///     <&str>::from_xml_str_borrowed(&source).unwrap()
    /// };
    /// println!("{value}");
    /// ```
    ///
    /// # Errors
    ///
    /// Returns a parser, mapping, or borrowing error, including an error in XML after the root element.
    fn from_xml_str_borrowed(input: &'de str) -> Result<Self, Error> {
        Self::from_xml_str_borrowed_with_options(input, &ReadOptions::default())
    }

    /// Reads a value that borrows from a UTF-8 document, with the parser options and limits that you supply.
    ///
    /// # Errors
    ///
    /// Returns the parser or mapping error unchanged.
    /// Also returns an error for reader options that are not normalized.
    fn from_xml_str_borrowed_with_options(
        input: &'de str,
        options: &ReadOptions,
    ) -> Result<Self, Error> {
        options.reader_options().check_normalized()?;
        Self::from_events_borrowed_with_limits(
            &mut StringEventReader::from_str_with_options(input, options.reader_options()),
            *options.limits(),
        )
    }

    /// Reads a value from a complete document in an event reader, and borrows text where possible.
    ///
    /// A reader with owned event text can fill `Cow` results, but not a nonempty `&str`.
    /// The method does not extend the lifetime of an event or of the reader.
    /// The reader must resolve namespaces, expand entities, and disable recovery.
    ///
    /// # Errors
    ///
    /// Returns the parser or mapping error unchanged.
    fn from_events_borrowed(reader: &mut (impl EventReader<'de> + ?Sized)) -> Result<Self, Error> {
        Self::from_events_borrowed_with_limits(reader, Limits::default())
    }

    /// Reads a value from a complete document in an event reader, with the limits that you supply.
    ///
    /// The reader must resolve namespaces, expand entities, and disable recovery.
    ///
    /// # Errors
    ///
    /// Returns a parser, mapping, or borrowing error, including an error in XML after the root element.
    fn from_events_borrowed_with_limits(
        reader: &mut (impl EventReader<'de> + ?Sized),
        limits: Limits,
    ) -> Result<Self, Error> {
        let mut decoder = Self::borrowed_decoder(limits);
        while let Some(event) = reader.next_event() {
            match event {
                Ok(event) if decoder.push(&event).is_ok() => {}
                Ok(_) => break,
                Err(error) => {
                    decoder.fail(Error::Parse(error));
                    break;
                }
            }
        }
        decoder.finish()
    }

    /// Reads a value from UTF-8 bytes, and borrows text from them where possible.
    ///
    /// The method does not convert the bytes to another encoding.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::serialization::FromXmlEventsBorrowed;
    ///
    /// let input = b"<code>A7</code>".to_vec();
    /// assert_eq!(<&str>::from_utf8_borrowed(&input)?, "A7");
    /// assert!(<&str>::from_utf8_borrowed(b"<code>\xff</code>").is_err());
    /// # Ok::<(), exemel::serialization::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error for invalid UTF-8, malformed XML, or text that the result cannot borrow.
    fn from_utf8_borrowed(input: &'de [u8]) -> Result<Self, Error> {
        Self::from_utf8_borrowed_with_options(input, &ReadOptions::default())
    }

    /// Reads a value from UTF-8 bytes, with the parser options and limits that you supply.
    ///
    /// # Errors
    ///
    /// Returns an error for reader options that are not normalized, invalid UTF-8,
    /// malformed XML, or text that the result cannot borrow.
    fn from_utf8_borrowed_with_options(
        input: &'de [u8],
        options: &ReadOptions,
    ) -> Result<Self, Error> {
        options.reader_options().check_normalized()?;
        let input = str::from_utf8(input).map_err(crate::Error::from)?;
        Self::from_xml_str_borrowed_with_options(input, options)
    }
}

/// A Rust type that the library can read from an element of a document, borrowing text from the document.
///
/// Keep the document alive while you use the result.
/// The result borrows text that the document stores without change.
/// Helpers that parse a temporary document cannot lend text, so they return owned values instead.
/// The library implements the trait for `&str`, `Cow<str>`, `&[u8]`, `Cow<[u8]>`, `Option<T>`, `Vec<T>`, the scalar types, and some other standard types.
/// With the `derive` feature, write `#[derive(FromXmlElementBorrowed)]` and mark borrowed fields with `#[xml(borrow)]`.
///
/// # Examples
///
/// ```
/// # #[cfg(feature = "readwrite-dom")]
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use exemel::dom::Document;
/// use exemel::serialization::FromXmlElementBorrowed;
/// use exemel::stream::adapters::StringEventReader;
///
/// let document = Document::parse(StringEventReader::from_str("<title>Dune</title>"))?;
/// let root = document.document_element().ok_or("missing title")?;
/// let title = <&str>::from_xml_element_borrowed(root)?;
/// assert_eq!(title, "Dune");
/// # Ok(())
/// # }
/// # #[cfg(not(feature = "readwrite-dom"))]
/// # fn main() {}
/// ```
///
/// The result cannot outlive the document:
///
/// ```compile_fail
/// use exemel::dom::{ElementRef, Navigator};
/// use exemel::serialization::FromXmlElementBorrowed;
/// fn leak<S: Navigator>(elem: ElementRef<'_, S>) -> &'static str {
///     <&str>::from_xml_element_borrowed(elem).unwrap()
/// }
/// ```
#[cfg(feature = "dom")]
pub trait FromXmlElementBorrowed<'de>: Sized {
    #[doc(hidden)]
    const IS_OPTION: bool = false;
    /// Reads a value from one element, as part of a larger mapping.
    ///
    /// A manual implementation must supply this method.
    /// The [`Context`] carries the limits of the whole mapping.
    ///
    /// # Errors
    ///
    /// Returns a conversion or limit error.
    /// Also returns an error if the document cannot lend the requested text.
    fn from_xml_element_borrowed_with_context<S: crate::dom::Navigator + ?Sized + 'de>(
        elem: crate::dom::ElementRef<'de, S>,
        context: &mut Context,
    ) -> Result<Self, Error>;
    /// Reads a value from one element, with the default [`Limits`].
    ///
    /// The method does not check the element name.
    ///
    /// # Errors
    ///
    /// Returns a conversion, borrowing, or limit error.
    fn from_xml_element_borrowed<S: crate::dom::Navigator + ?Sized + 'de>(
        elem: crate::dom::ElementRef<'de, S>,
    ) -> Result<Self, Error> {
        Self::from_xml_element_borrowed_with_context(elem, &mut Context::new(Limits::default()))
    }
}

/// A decoder that accepts one event at a time and returns a value that can borrow input text.
///
/// This is the borrowed form of [`Decoder`](super::Decoder).
/// Create one with [`FromXmlEventsBorrowed::borrowed_decoder`] or [`FromXmlEventsBorrowed::borrowed_element_decoder`].
/// Pass each event to [`Self::push`], then call [`Self::finish`] to get the value.
/// The decoder keeps the first error. Later pushes return that error and do nothing.
/// It returns a value only after the input is complete.
///
/// # Examples
///
/// ```
/// use exemel::serialization::{FromXmlEventsBorrowed, Limits};
/// use exemel::stream::adapters::StringEventReader;
///
/// let input = String::from("<city>Oslo</city>");
/// let mut decoder = <&str>::borrowed_decoder(Limits::default());
/// let mut reader = StringEventReader::from_str(&input);
/// while let Some(event) = reader.next_event() {
///     if decoder.push(&event?).is_err() {
///         break;
///     }
/// }
/// assert_eq!(decoder.finish()?, "Oslo");
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct BorrowedDecoder<'de, T, S> {
    state: S,
    framing: Framing,
    context: Context,
    value: Option<T>,
    error: Option<Error>,
    document: bool,
    lifetime: PhantomData<&'de str>,
}

impl<'de, T: FromXmlEventsBorrowed<'de>, S: BorrowedElementState<'de, T>>
    BorrowedDecoder<'de, T, S>
{
    fn new(state: S, limits: Limits, document: bool) -> Self {
        Self {
            state,
            framing: Framing::new(document),
            context: Context::new(limits),
            value: None,
            error: None,
            document,
            lifetime: PhantomData,
        }
    }
    /// Processes one event.
    ///
    /// The decoder does not keep the event reference. It can keep text that borrows from the input.
    /// After an error, the method does nothing and returns that error again.
    ///
    /// # Errors
    ///
    /// Returns the first decoding error. [`Self::finish`] returns the same error.
    pub fn push(&mut self, event: &crate::model::XmlEvent<'_, 'de>) -> Result<(), &Error> {
        if self.error.is_none() {
            self.error = if let Some((event, names)) = event.raw_parts() {
                self.accept(event, names).err()
            } else {
                let mut names = self
                    .context
                    .foreign_names
                    .take()
                    .unwrap_or_else(|| self.context.limits().name_interner());
                let result = event
                    .to_input_raw(&mut names)
                    .map_err(|error| self.context.limits().name_error(error))
                    .and_then(|event| self.accept(&event, &names));
                self.context.foreign_names = Some(names);
                result.err()
            };
        }
        self.error.as_ref().map_or(Ok(()), Err)
    }
    fn accept(&mut self, event: &XmlEvent<'de>, names: &Interner) -> Result<(), Error> {
        let root =
            // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "root is used only in the later StartElement pattern guard; for every other event that pattern prevents root-name validation regardless of this flag.")]
            !self.framing.has_root() && matches!(event, XmlEvent::StartElement { .. });
        self.context.observe(event)?;
        self.framing.push(event, names)?;
        if root
            && self.document
            && let XmlEvent::StartElement { expanded, .. } = event
            && (T::ROOT_LOCAL.is_some_and(|name| names.resolve(expanded.local) != name)
                || T::ROOT_NAMESPACE.is_some_and(|uri| {
                    expanded.namespace.map(|atom| names.resolve(atom)) != Some(uri)
                }))
        {
            return Err(Error::mapping("unexpected root element"));
        }
        let pending = self.framing.has_root() && self.value.is_none();
        if
        // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "An accepted root end must already produce the value; otherwise the preceding depth check fails. Therefore pending is false at every accepted EndDocument.")]
        pending && !matches!(event, XmlEvent::EndDocument) {
            self.value = self.state.push_raw(event, names, &mut self.context)?;
            if self.value.is_some() != self.framing.element_complete() {
                return Err(Error::mapping("mapping completed at an invalid depth"));
            }
        }
        Ok(())
    }
    /// Records an error from your parser or application, and stops decoding.
    ///
    /// If the decoder already has an error, the method keeps the first error.
    pub fn fail(&mut self, error: impl Into<Error>) {
        if self.error.is_none() {
            self.error = Some(error.into());
        }
    }
    /// Returns the value after the input is complete.
    ///
    /// # Errors
    ///
    /// Returns the first error. If the input is incomplete, returns an error that says so.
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

fn text_state<'de>() -> impl BorrowedElementState<'de, Cow<'de, str>> {
    let mut started = false;
    let mut value = Some(Cow::Borrowed(""));
    move |event: &XmlEvent<'de>, names: &Interner, context: &mut Context| {
        match event {
            XmlEvent::StartElement { .. } if !started => {
                super::derive_support::events::reject_nil(event, names)?;
                started = true;
            }
            XmlEvent::Text(text) | XmlEvent::CData(text) if started => {
                let value = value
                    .as_mut()
                    .ok_or_else(|| Error::mapping("borrowed value is already complete"))?;
                let length = context
                    .limits()
                    .add_scalar_bytes(value.len(), text.as_str().len())?;
                if value.is_empty() {
                    *value = match text {
                        XmlText::Borrowed(text) => Cow::Borrowed(text),
                        XmlText::Owned(text) => Cow::Owned(String::from(text.as_ref())),
                    };
                } else if !text.is_empty() {
                    if let Cow::Borrowed(first) = value {
                        let mut joined = String::with_capacity(length);
                        joined.push_str(first);
                        joined.push_str(text.as_str());
                        *value = Cow::Owned(joined);
                    } else {
                        value.to_mut().push_str(text.as_str());
                    }
                }
            }
            XmlEvent::Comment(_) | XmlEvent::ProcessingInstruction { .. } if started => {}
            XmlEvent::EndElement { .. } if started => {
                return value
                    .take()
                    .map(Some)
                    .ok_or_else(|| Error::mapping("borrowed value is already complete"));
            }
            _ => return Err(Error::mapping("expected scalar element content")),
        }
        Ok(None)
    }
}

#[cfg(test)]
mod scalar_mutation_regressions {
    use super::*;
    use crate::XmlName;
    use alloc::string::ToString;

    #[test]
    fn borrowed_scalar_preserves_borrowing_and_reports_state_and_budget_errors() {
        let mut names = Interner::new();
        let start =
            super::super::derive_support::events::start(XmlName::new("v"), Vec::new(), &mut names)
                .expect("valid root");
        let end = super::super::derive_support::events::end(XmlName::new("v"), &mut names)
            .expect("valid end");
        let mut context = Context::new(Limits::default());
        for event in [XmlEvent::Comment("before".into()), end.clone()] {
            assert_eq!(
                text_state()
                    .push_raw(&event, &names, &mut context)
                    .expect_err("content before root")
                    .to_string(),
                "expected scalar element content"
            );
        }
        let mut state = text_state();
        state
            .push_raw(&start, &names, &mut context)
            .expect("root accepted");
        state
            .push_raw(
                &XmlEvent::Text(XmlText::Borrowed("borrowed")),
                &names,
                &mut context,
            )
            .expect("text accepted");
        state
            .push_raw(&XmlEvent::Text(XmlText::Borrowed("")), &names, &mut context)
            .expect("empty text preserves the borrow");
        assert!(matches!(
            state
                .push_raw(&end, &names, &mut context)
                .expect("complete"),
            Some(Cow::Borrowed("borrowed"))
        ));
        for event in [XmlEvent::Text("later".into()), end] {
            assert_eq!(
                state
                    .push_raw(&event, &names, &mut context)
                    .expect_err("already complete")
                    .to_string(),
                "borrowed value is already complete"
            );
        }
        let mut state = text_state();
        let mut context = Context::new(Limits::default().with_scalar_bytes(0));
        state
            .push_raw(&start, &names, &mut context)
            .expect("root accepted");
        assert!(matches!(
            state.push_raw(&XmlEvent::Text("x".into()), &names, &mut context),
            Err(Error::LimitExceeded {
                limit: super::super::Limit::ScalarBytes,
                maximum: 0
            })
        ));
    }
}

impl<'de: 'a, 'a> FromXmlEventsBorrowed<'de> for Cow<'a, str> {
    fn borrowed_element_state<'state>() -> impl BorrowedElementState<'de, Self> + 'state
    where
        Self: 'state,
        'de: 'state,
    {
        let mut state = text_state();
        move |event: &XmlEvent<'de>,
              names: &Interner,
              context: &mut Context|
              -> Result<Option<Self>, Error> { state.push_raw(event, names, context) }
    }
}

impl<'de: 'a, 'a> FromXmlEventsBorrowed<'de> for &'a str {
    fn borrowed_element_state<'state>() -> impl BorrowedElementState<'de, Self> + 'state
    where
        Self: 'state,
        'de: 'state,
    {
        let mut state = text_state();
        move |event: &XmlEvent<'de>,
              names: &Interner,
              context: &mut Context|
              -> Result<Option<Self>, Error> {
            state
                .push_raw(event, names, context)?
                .map(|value| match value {
                    Cow::Borrowed(value) => Ok(value),
                    Cow::Owned(_) => Err(Error::mapping(
                        "source text requires owned storage; use Cow<str>",
                    )),
                })
                .transpose()
        }
    }
}

impl<'de: 'a, 'a> FromXmlEventsBorrowed<'de> for Cow<'a, [u8]> {
    fn borrowed_element_state<'state>() -> impl BorrowedElementState<'de, Self> + 'state
    where
        Self: 'state,
        'de: 'state,
    {
        let mut state = text_state();
        move |event: &XmlEvent<'de>,
              names: &Interner,
              context: &mut Context|
              -> Result<Option<Self>, Error> {
            state.push_raw(event, names, context).map(|value| {
                value.map(|value| match value {
                    Cow::Borrowed(value) => Cow::Borrowed(value.as_bytes()),
                    Cow::Owned(value) => Cow::Owned(value.into_bytes()),
                })
            })
        }
    }
}

impl<'de: 'a, 'a> FromXmlEventsBorrowed<'de> for &'a [u8] {
    fn borrowed_element_state<'state>() -> impl BorrowedElementState<'de, Self> + 'state
    where
        Self: 'state,
        'de: 'state,
    {
        let mut state = <&str>::borrowed_element_state();
        move |event: &XmlEvent<'de>,
              names: &Interner,
              context: &mut Context|
              -> Result<Option<Self>, Error> {
            state
                .push_raw(event, names, context)
                .map(|value| value.map(str::as_bytes))
        }
    }
}

impl<'de, T: FromXmlEventsBorrowed<'de>> FromXmlEventsBorrowed<'de> for Vec<T> {
    fn borrowed_element_state<'state>() -> impl BorrowedElementState<'de, Self> + 'state
    where
        Self: 'state,
        'de: 'state,
    {
        let mut started = false;
        let mut values = Some(Self::new());
        let mut active = None;
        move |event: &XmlEvent<'de>, names: &Interner, context: &mut Context| {
            if !started {
                super::derive_support::events::reject_nil(event, names)?;
                if !matches!(event, XmlEvent::StartElement { .. }) {
                    return Err(Error::mapping("expected sequence wrapper"));
                }
                started = true;
                return Ok(None);
            }
            let values_ref = values
                .as_mut()
                .ok_or_else(|| Error::mapping("borrowed sequence is already complete"))?;
            let index = values_ref.len();
            if active.is_none() {
                if super::option::insignificant(event) {
                    return Ok(None);
                }
                match event {
                    XmlEvent::EndElement { .. } => return Ok(values.take()),
                    XmlEvent::StartElement { expanded, .. }
                        if super::derive_support::events::matches_name(
                            names, *expanded, "item", None,
                        ) =>
                    {
                        context
                            .collection_entries(index.saturating_add(1))
                            .map_err(|error| error.at_index(index))?;
                        active = Some(T::borrowed_element_state());
                    }
                    _ => return Err(Error::mapping("unexpected sequence content").at_index(index)),
                }
            }
            if let Some(state) = &mut active
                && let Some(value) = state
                    .push_raw(event, names, context)
                    .map_err(|error| error.at_index(index))?
            {
                values_ref.push(value);
                active = None;
            }
            Ok(None)
        }
    }
}

impl<'de, T: FromXmlEventsBorrowed<'de>> FromXmlEventsBorrowed<'de> for Option<T> {
    const IS_OPTION: bool = true;
    const ROOT_LOCAL: Option<&'static str> = T::ROOT_LOCAL;
    const ROOT_NAMESPACE: Option<&'static str> = T::ROOT_NAMESPACE;
    fn borrowed_element_state<'state>() -> impl BorrowedElementState<'de, Self> + 'state
    where
        Self: 'state,
        'de: 'state,
    {
        let mut phase = 0;
        let mut inner = None;
        let mut value = None;
        move |event: &XmlEvent<'de>, names: &Interner, context: &mut Context| {
            if phase == 0 {
                if !matches!(event, XmlEvent::StartElement { .. }) {
                    return Err(Error::mapping("expected option element"));
                }
                if super::derive_support::events::nil(event, names)? {
                    phase = 1;
                    return Ok(None);
                }
                if T::IS_OPTION {
                    phase = 3;
                    return Ok(None);
                }
                phase = 2;
            }
            if phase == 1 {
                return match event {
                    XmlEvent::EndElement { .. } => {
                        // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "All phases above five use the same completed-state error, so seven is equivalent to six.")]
                        phase = 6;
                        Ok(Some(None))
                    }
                    XmlEvent::Comment(_) | XmlEvent::ProcessingInstruction { .. } => Ok(None),
                    XmlEvent::Text(text) | XmlEvent::CData(text) if text.is_empty() => Ok(None),
                    _ => Err(Error::mapping("null element contains value content")),
                };
            }
            if phase == 3 {
                if super::option::insignificant(event) {
                    return Ok(None);
                }
                match event {
                    XmlEvent::StartElement { expanded, .. }
                        if super::derive_support::events::matches_name(
                            names, *expanded, "some", None,
                        ) =>
                    {
                        phase = 4;
                    }
                    _ => return Err(Error::mapping("nested option requires one 'some' element")),
                }
            }
            if phase == 2 || phase == 4 {
                let state = inner.get_or_insert_with(T::borrowed_element_state);
                if let Some(decoded) = state.push_raw(event, names, context)? {
                    if phase == 2 {
                        // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "All phases above five use the same completed-state error, so seven is equivalent to six.")]
                        phase = 6;
                        return Ok(Some(Some(decoded)));
                    }
                    value = Some(decoded);
                    inner = None;
                    phase = 5;
                }
                return Ok(None);
            }
            if phase == 5 {
                if super::option::insignificant(event) {
                    return Ok(None);
                }
                if matches!(event, XmlEvent::EndElement { .. }) {
                    // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "All phases above five use the same completed-state error, so seven is equivalent to six.")]
                    phase = 6;
                    return Ok(value.take().map(Some));
                }
                return Err(Error::mapping(
                    "nested option requires exactly one 'some' element",
                ));
            }
            Err(Error::mapping("option mapping is already complete"))
        }
    }
}

macro_rules! owned_values {
    ($($ty:ty),+ $(,)?) => {$(
        impl<'de> FromXmlEventsBorrowed<'de> for $ty {
            fn borrowed_element_state<'state>() -> impl BorrowedElementState<'de, Self> + 'state
            where
                Self: 'state,
                'de: 'state,
            {
                let mut state = <Self as super::FromXmlEvents>::element_state();
                move |event: &XmlEvent<'de>, names: &Interner, context: &mut Context| super::element_state::push_raw(&mut state, event, names, context)
            }
        }
        #[cfg(feature = "dom")]
        impl<'de> FromXmlElementBorrowed<'de> for $ty {
            fn from_xml_element_borrowed_with_context<S: crate::dom::Navigator + ?Sized + 'de>(elem: crate::dom::ElementRef<'de, S>, context: &mut Context) -> Result<Self, Error> {
                <Self as super::FromXmlElement>::from_xml_element_with_context(elem, context)
            }
        }
    )+};
}
owned_values!(
    (),
    bool,
    char,
    String,
    u8,
    u16,
    u32,
    u64,
    u128,
    usize,
    i8,
    i16,
    i32,
    i64,
    i128,
    isize,
    f32,
    f64
);

#[cfg(feature = "dom")]
mod element {
    use super::*;
    use crate::dom::{ElementRef, Navigator};
    use crate::serialization::derive_support::dom;

    impl<'de, T: FromXmlElementBorrowed<'de>> FromXmlElementBorrowed<'de> for Option<T> {
        const IS_OPTION: bool = true;
        fn from_xml_element_borrowed_with_context<S: Navigator + ?Sized + 'de>(
            elem: ElementRef<'de, S>,
            context: &mut Context,
        ) -> Result<Self, Error> {
            let nil = dom::nil_with_context(elem, context)?;
            if !nil && !T::IS_OPTION {
                return T::from_xml_element_borrowed_with_context(elem, context).map(Some);
            }
            context.enter_element()?;
            let result = (|| {
                if nil {
                    return Ok(None);
                }
                let mut children = elem.as_node().child_elements();
                let child = children
                    .next()
                    .ok_or_else(|| Error::mapping("nested option requires one 'some' element"))?;
                if child.local_name() != "some"
                    || child.namespace_uri().is_some()
                    || children.next().is_some()
                {
                    return Err(Error::mapping(
                        "nested option requires exactly one 'some' element",
                    ));
                }
                for node in elem.as_node().children() {
                    if matches!(node.kind(), crate::NodeKind::Text | crate::NodeKind::CData) {
                        let text = node.string_value();
                        context.observe_text(&text)?;
                        if !text
                            .bytes()
                            .all(|byte| matches!(byte, b' ' | b'\t' | b'\r' | b'\n'))
                        {
                            return Err(Error::mapping("unexpected text in nested option"));
                        }
                    }
                }
                T::from_xml_element_borrowed_with_context(child, context).map(Some)
            })();
            context.leave_element();
            result
        }
    }
    impl<'de: 'a, 'a> FromXmlElementBorrowed<'de> for Cow<'a, str> {
        fn from_xml_element_borrowed_with_context<S: Navigator + ?Sized + 'de>(
            elem: ElementRef<'de, S>,
            context: &mut Context,
        ) -> Result<Self, Error> {
            context.enter_element()?;
            let result = (|| {
                dom::reject_nil_with_context(elem, context)?;
                if elem.as_node().child_elements().next().is_some() {
                    return Err(Error::mapping("scalar element contains child elements"));
                }
                dom::direct_text_cow(elem, context)
            })();
            context.leave_element();
            result
        }
    }
    impl<'de: 'a, 'a> FromXmlElementBorrowed<'de> for &'a str {
        fn from_xml_element_borrowed_with_context<S: Navigator + ?Sized + 'de>(
            elem: ElementRef<'de, S>,
            context: &mut Context,
        ) -> Result<Self, Error> {
            match Cow::<str>::from_xml_element_borrowed_with_context(elem, context)? {
                Cow::Borrowed(value) => Ok(value),
                Cow::Owned(_) => Err(Error::mapping(
                    "source text requires owned storage; use Cow<str>",
                )),
            }
        }
    }
    impl<'de: 'a, 'a> FromXmlElementBorrowed<'de> for Cow<'a, [u8]> {
        fn from_xml_element_borrowed_with_context<S: Navigator + ?Sized + 'de>(
            elem: ElementRef<'de, S>,
            context: &mut Context,
        ) -> Result<Self, Error> {
            Ok(
                match Cow::<str>::from_xml_element_borrowed_with_context(elem, context)? {
                    Cow::Borrowed(value) => Cow::Borrowed(value.as_bytes()),
                    Cow::Owned(value) => Cow::Owned(value.into_bytes()),
                },
            )
        }
    }
    impl<'de: 'a, 'a> FromXmlElementBorrowed<'de> for &'a [u8] {
        fn from_xml_element_borrowed_with_context<S: Navigator + ?Sized + 'de>(
            elem: ElementRef<'de, S>,
            context: &mut Context,
        ) -> Result<Self, Error> {
            <&str>::from_xml_element_borrowed_with_context(elem, context).map(str::as_bytes)
        }
    }
    impl<'de, T: FromXmlElementBorrowed<'de>> FromXmlElementBorrowed<'de> for Vec<T> {
        fn from_xml_element_borrowed_with_context<S: Navigator + ?Sized + 'de>(
            elem: ElementRef<'de, S>,
            context: &mut Context,
        ) -> Result<Self, Error> {
            context.enter_element()?;
            let result = (|| {
                dom::reject_nil_with_context(elem, context)?;
                let mut values = Self::new();
                for node in elem.as_node().children() {
                    if let Some(child) = node.as_element() {
                        if child.local_name() != "item" || child.namespace_uri().is_some() {
                            return Err(Error::mapping("unexpected sequence item name")
                                .at_index(values.len()));
                        }
                        context
                            .collection_entries(values.len().saturating_add(1))
                            .map_err(|error| error.at_index(values.len()))?;
                        values.push(
                            T::from_xml_element_borrowed_with_context(child, context)
                                .map_err(|error| error.at_index(values.len()))?,
                        );
                    } else {
                        match node.kind() {
                            crate::NodeKind::Comment | crate::NodeKind::ProcessingInstruction => {}
                            crate::NodeKind::Text | crate::NodeKind::CData => {
                                let text = node.string_value();
                                context
                                    .observe_text(&text)
                                    .map_err(|error| error.at_index(values.len()))?;
                                if !text
                                    .bytes()
                                    .all(|byte| matches!(byte, b' ' | b'\r' | b'\n' | b'\t'))
                                {
                                    return Err(Error::mapping("unexpected sequence content")
                                        .at_index(values.len()));
                                }
                            }
                            _ => {
                                return Err(Error::mapping("unexpected sequence content")
                                    .at_index(values.len()));
                            }
                        }
                    }
                }
                Ok(values)
            })();
            context.leave_element();
            result
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;

    #[test]
    fn borrowed_option_rejects_non_start_element_at_phase_zero() {
        let mut state = Option::<Option<&str>>::borrowed_element_state();
        let names = Interner::new();
        let mut context = Context::new(Limits::default());
        let event = XmlEvent::Text(XmlText::Borrowed("text"));
        let err = state
            .push_raw(&event, &names, &mut context)
            .expect_err("phase 0 must require StartElement");
        assert!(err.to_string().contains("expected option element"), "{err}");
    }
}

use alloc::string::String;

use super::{Context, Error};
use crate::{Interner, XmlEvent, XmlName};
use core::fmt;

/// The helper that an [`EventSource`] uses to create its events.
///
/// The encoder passes it to [`EventSource::next_event`].
/// Call [`Self::start`], [`Self::text`], and [`Self::end`] to create events.
/// The helper stores the names in the private name table of the encoder, so your code does not need access to it.
/// It also gives access to the [`Context`] of the operation.
///
/// # Examples
///
/// ```
/// use exemel::model::XmlName;
/// use exemel::serialization::{EventContext, EventSource, PublicSource, ToXmlEvents};
///
/// struct Total(u32);
///
/// impl ToXmlEvents for Total {
///     fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
///         let mut step = 0;
///         PublicSource::new(move |context: &mut EventContext<'_>| {
///             step += 1;
///             match step {
///                 1 => context.start(name, []).map(Some),
///                 2 => context.text(&self.0).map(Some),
///                 3 => context.end(name).map(Some),
///                 _ => Ok(None),
///             }
///         })
///     }
/// }
///
/// let xml = Total(12).to_xml_string(XmlName::new("total"))?;
/// assert!(xml.ends_with("<total>12</total>"));
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
#[derive(Debug)]
pub struct EventContext<'a> {
    pub(crate) names: &'a mut Interner,
    pub(crate) text: &'a mut String,
    pub(crate) context: &'a mut Context,
}

impl EventContext<'_> {
    /// Returns the resource counters of this operation.
    pub fn context(&mut self) -> &mut Context {
        self.context
    }

    /// Creates a start tag with attributes, and adds the namespace declarations that it needs.
    ///
    /// # Errors
    ///
    /// Returns an error for a bad name, a bad attribute, or namespace bindings that conflict.
    pub fn start<'a>(
        &mut self,
        name: XmlName<'_>,
        attributes: impl IntoIterator<Item = (XmlName<'a>, String)>,
    ) -> Result<GeneratedEvent, Error> {
        super::derive_support::events::start(name, attributes.into_iter().collect(), self.names)
            .map(GeneratedEvent)
    }

    /// Creates an end tag.
    ///
    /// # Errors
    ///
    /// Returns an error if the name is not valid.
    pub fn end(&mut self, name: XmlName<'_>) -> Result<GeneratedEvent, Error> {
        super::derive_support::events::end(name, self.names).map(GeneratedEvent)
    }

    /// Creates a text event from a value that implements `Display`.
    ///
    /// The method formats the value in a buffer that the operation uses again for each value.
    ///
    /// # Errors
    ///
    /// Returns a formatting error or a scalar limit error.
    pub fn text(&mut self, value: &impl fmt::Display) -> Result<GeneratedEvent, Error> {
        super::derive_support::events::text(value, self.text, self.context).map(GeneratedEvent)
    }
}

/// An event that an [`EventContext`] created for the encoder.
///
/// You cannot build this type directly.
/// Call [`EventContext::start`], [`EventContext::text`], or [`EventContext::end`] to get one.
///
/// # Examples
///
/// A helper that writes an amount in cents as a decimal number:
///
/// ```
/// use exemel::serialization::{Error, EventContext, GeneratedEvent};
///
/// fn price(context: &mut EventContext<'_>, cents: u32) -> Result<GeneratedEvent, Error> {
///     let text = format!("{}.{:02}", cents / 100, cents % 100);
///     context.text(&text)
/// }
/// ```
#[derive(Debug)]
pub struct GeneratedEvent(pub(crate) XmlEvent<'static>);

/// A producer that creates the events of one element and its content, one event at a time.
///
/// A [`ToXmlEvents`](super::ToXmlEvents) implementation returns one of these from `element_source`.
/// The encoder calls [`Self::next_event`] until it returns `Ok(None)`.
/// Because the source creates events on request, the output does not need to fit in memory.
/// To use a closure, wrap it with [`PublicSource::new`].
///
/// # Examples
///
/// ```
/// use exemel::model::XmlName;
/// use exemel::serialization::{Error, EventContext, EventSource, GeneratedEvent, ToXmlEvents};
///
/// struct Hello(String);
///
/// enum Step {
///     Start,
///     Text,
///     End,
///     Done,
/// }
///
/// /// Produces `<name lang="en">Hello, …!</name>` one event at a time.
/// struct HelloSource<'a> {
///     name: XmlName<'a>,
///     who: &'a str,
///     step: Step,
/// }
///
/// impl EventSource for HelloSource<'_> {
///     fn next_event(
///         &mut self,
///         context: &mut EventContext<'_>,
///     ) -> Result<Option<GeneratedEvent>, Error> {
///         let (event, next) = match self.step {
///             Step::Start => {
///                 let attributes = vec![(XmlName::new("lang"), String::from("en"))];
///                 (context.start(self.name, attributes)?, Step::Text)
///             }
///             Step::Text => (context.text(&format_args!("Hello, {}!", self.who))?, Step::End),
///             Step::End => (context.end(self.name)?, Step::Done),
///             Step::Done => return Ok(None),
///         };
///         self.step = next;
///         Ok(Some(event))
///     }
/// }
///
/// impl ToXmlEvents for Hello {
///     fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
///         HelloSource { name, who: &self.0, step: Step::Start }
///     }
/// }
///
/// let xml = Hello("Ada".into()).to_xml_string(XmlName::new("greeting"))?;
/// assert!(xml.contains(r#"<greeting lang="en">Hello, Ada!</greeting>"#));
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
pub trait EventSource {
    /// Returns the next event, or `Ok(None)` after the end tag.
    ///
    /// The method must not copy the rest of the element into a buffer.
    /// Format scalar values with [`EventContext::text`] or [`Context::format`].
    /// Before you produce a collection entry, check the count with [`Context::collection_entries`].
    /// Do not produce document boundary events.
    ///
    /// # Errors
    ///
    /// Returns a mapping, formatting, or limit error.
    fn next_event(
        &mut self,
        context: &mut EventContext<'_>,
    ) -> Result<Option<GeneratedEvent>, Error>;
}

trait NativeSourceFn {
    fn generate(&mut self, context: &mut EventContext<'_>)
    -> Result<Option<GeneratedEvent>, Error>;
}

impl<F> NativeSourceFn for F
where
    F: FnMut(&mut Interner, &mut String, &mut Context) -> Result<Option<XmlEvent<'static>>, Error>,
{
    fn generate(
        &mut self,
        context: &mut EventContext<'_>,
    ) -> Result<Option<GeneratedEvent>, Error> {
        self(context.names, context.text, context.context).map(|event| event.map(GeneratedEvent))
    }
}

#[doc(hidden)]
impl<F: NativeSourceFn> EventSource for F {
    fn next_event(
        &mut self,
        context: &mut EventContext<'_>,
    ) -> Result<Option<GeneratedEvent>, Error> {
        self.generate(context)
    }
}

pub(super) fn next_raw(
    source: &mut (impl EventSource + ?Sized),
    names: &mut Interner,
    text: &mut String,
    context: &mut Context,
) -> Result<Option<XmlEvent<'static>>, Error> {
    source
        .next_event(&mut EventContext {
            names,
            text,
            context,
        })
        .map(|event| event.map(|event| event.0))
}

/// An [`EventSource`] that calls a closure for each event.
///
/// The closure receives the [`EventContext`] and returns the next event, or `Ok(None)` at the end.
///
/// # Examples
///
/// ```
/// use exemel::model::XmlName;
/// use exemel::serialization::{EventContext, EventSource, PublicSource, ToXmlEvents};
///
/// struct Point {
///     x: i32,
///     y: i32,
/// }
///
/// impl ToXmlEvents for Point {
///     fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
///         let mut step = 0;
///         PublicSource::new(move |context: &mut EventContext<'_>| {
///             step += 1;
///             match step {
///                 1 => {
///                     let attributes = vec![
///                         (XmlName::new("x"), self.x.to_string()),
///                         (XmlName::new("y"), self.y.to_string()),
///                     ];
///                     context.start(name, attributes).map(Some)
///                 }
///                 2 => context.end(name).map(Some),
///                 _ => Ok(None),
///             }
///         })
///     }
/// }
///
/// let xml = Point { x: 3, y: -4 }.to_xml_string(XmlName::new("point"))?;
/// assert!(xml.contains(r#"<point x="3" y="-4""#));
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
pub struct PublicSource<F>(F);

impl<F> fmt::Debug for PublicSource<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PublicSource").finish_non_exhaustive()
    }
}

impl<F> PublicSource<F> {
    /// Creates a source from a closure that returns one event for each call.
    #[must_use]
    pub fn new(source: F) -> Self
    where
        F: FnMut(&mut EventContext<'_>) -> Result<Option<GeneratedEvent>, Error>,
    {
        Self(source)
    }
}

impl<F> EventSource for PublicSource<F>
where
    F: FnMut(&mut EventContext<'_>) -> Result<Option<GeneratedEvent>, Error>,
{
    fn next_event(
        &mut self,
        context: &mut EventContext<'_>,
    ) -> Result<Option<GeneratedEvent>, Error> {
        (self.0)(context)
    }
}

pub(super) trait NativeSource: EventSource {
    fn next(
        &mut self,
        names: &mut Interner,
        text: &mut String,
        context: &mut Context,
    ) -> Result<Option<XmlEvent<'static>>, Error> {
        next_raw(self, names, text, context)
    }
}

impl<T: EventSource + ?Sized> NativeSource for T {}

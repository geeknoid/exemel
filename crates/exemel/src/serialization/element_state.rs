use super::{Context, Error};
use crate::{Interner, XmlEvent};
use core::fmt;

/// The state that builds a Rust value from the events of one element, one event at a time.
///
/// A [`FromXmlEvents`](super::FromXmlEvents) implementation returns one of these from `element_state`.
/// The state receives each event of its element, from the start tag to the matching end tag.
/// It must finish with each event before it returns, and it returns the value only for the matching end tag.
/// The decoder checks the event structure and counts the resources, so the state does not need to.
///
/// To use a closure that takes an event and a [`Context`], wrap it with [`PublicState::new`].
///
/// # Examples
///
/// ```
/// use exemel::model::{EventKind, XmlEvent};
/// use exemel::serialization::{Context, Decoder, ElementState, Error, Limits};
/// use exemel::stream::adapters::{EventReader, StringEventReader};
///
/// /// Counts the direct children of one element.
/// #[derive(Default)]
/// struct ChildCount {
///     depth: usize,
///     children: usize,
/// }
///
/// impl ElementState<usize> for ChildCount {
///     fn push_event(
///         &mut self,
///         event: &XmlEvent<'_, '_>,
///         _context: &mut Context,
///     ) -> Result<Option<usize>, Error> {
///         match event.kind() {
///             EventKind::StartElement { .. } => {
///                 self.depth += 1;
///                 if self.depth == 2 {
///                     self.children += 1;
///                 }
///             }
///             EventKind::EndElement { .. } => {
///                 self.depth -= 1;
///                 if self.depth == 0 {
///                     return Ok(Some(self.children));
///                 }
///             }
///             _ => {}
///         }
///         Ok(None)
///     }
/// }
///
/// let mut decoder = Decoder::from_document_state(ChildCount::default(), Limits::default());
/// let mut reader = StringEventReader::from_str("<list><a/><b><c/></b></list>");
/// while let Some(event) = reader.next_event() {
///     if decoder.push(&event?).is_err() {
///         break;
///     }
/// }
/// assert_eq!(decoder.finish()?, 2);
/// # Ok::<(), Box<dyn core::error::Error>>(())
/// ```
pub trait ElementState<T> {
    /// Processes one event, with the limits of the whole operation.
    ///
    /// Returns `Ok(None)` until the element ends, then `Ok(Some(value))`.
    ///
    /// # Errors
    ///
    /// Returns a mapping error with its original source and path.
    fn push_event(
        &mut self,
        event: &crate::model::XmlEvent<'_, '_>,
        context: &mut Context,
    ) -> Result<Option<T>, Error>;
}

trait NativeStateFn<T>:
    FnMut(&XmlEvent<'_>, &Interner, &mut Context) -> Result<Option<T>, Error>
{
    fn accept(
        &mut self,
        event: &crate::model::XmlEvent<'_, '_>,
        context: &mut Context,
    ) -> Result<Option<T>, Error>;
}

impl<T, F> NativeStateFn<T> for F
where
    F: FnMut(&XmlEvent<'_>, &Interner, &mut Context) -> Result<Option<T>, Error>,
{
    fn accept(
        &mut self,
        event: &crate::model::XmlEvent<'_, '_>,
        context: &mut Context,
    ) -> Result<Option<T>, Error> {
        if let Some((event, names)) = event.lending_raw_parts() {
            return self(event, names, context);
        }
        let mut names = context
            .foreign_names
            .take()
            .unwrap_or_else(|| context.limits().name_interner());
        let result = event
            .to_raw(&mut names)
            .map_err(|error| context.limits().name_error(error))
            .and_then(|event| self(&event, &names, context));
        context.foreign_names = Some(names);
        result
    }
}

#[doc(hidden)]
impl<T, F: NativeStateFn<T>> ElementState<T> for F {
    fn push_event(
        &mut self,
        event: &crate::model::XmlEvent<'_, '_>,
        context: &mut Context,
    ) -> Result<Option<T>, Error> {
        self.accept(event, context)
    }
}

pub(crate) fn push_raw<T>(
    state: &mut (impl ElementState<T> + ?Sized),
    event: &XmlEvent<'_>,
    names: &Interner,
    context: &mut Context,
) -> Result<Option<T>, Error> {
    state.push_event(&crate::model::XmlEvent::borrow_raw(event, names), context)
}

/// An [`ElementState`] that calls a closure for each event.
///
/// The closure receives each event and the [`Context`], and returns `Ok(Some(value))` when the element ends.
///
/// # Examples
///
/// ```
/// use exemel::model::XmlEvent;
/// use exemel::serialization::{Context, ElementState, FromXmlEvents, PublicState};
///
/// #[derive(Debug, PartialEq)]
/// struct Celsius(f64);
///
/// impl FromXmlEvents for Celsius {
///     fn element_state() -> impl ElementState<Self> {
///         let mut degrees = f64::element_state();
///         PublicState::new(move |event: &XmlEvent<'_, '_>, context: &mut Context| {
///             Ok(degrees.push_event(event, context)?.map(Celsius))
///         })
///     }
/// }
///
/// assert_eq!(Celsius::from_xml_str("<celsius>21.5</celsius>")?, Celsius(21.5));
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
pub struct PublicState<F>(F);

impl<F> fmt::Debug for PublicState<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PublicState").finish_non_exhaustive()
    }
}

impl<F> PublicState<F> {
    /// Creates a state from a closure that receives each event.
    #[must_use]
    pub fn new<T>(state: F) -> Self
    where
        F: FnMut(&crate::model::XmlEvent<'_, '_>, &mut Context) -> Result<Option<T>, Error>,
    {
        Self(state)
    }
}

impl<T, F> ElementState<T> for PublicState<F>
where
    F: FnMut(&crate::model::XmlEvent<'_, '_>, &mut Context) -> Result<Option<T>, Error>,
{
    fn push_event(
        &mut self,
        event: &crate::model::XmlEvent<'_, '_>,
        context: &mut Context,
    ) -> Result<Option<T>, Error> {
        (self.0)(event, context)
    }
}

pub(super) trait NativeState<T>: ElementState<T> {
    fn push(
        &mut self,
        event: &XmlEvent<'_>,
        names: &Interner,
        context: &mut Context,
    ) -> Result<Option<T>, Error> {
        push_raw(self, event, names, context)
    }
}

impl<T, S: ElementState<T> + ?Sized> NativeState<T> for S {}

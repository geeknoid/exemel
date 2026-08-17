//! Reads typed values from the elements at one path in an XML document, without a document tree.
//!
//! A *projection* selects the elements at an exact path from the root, and maps each one to a Rust value of type `T`.
//! For example, the path `orders`, `order`, `id` selects each `id` element in each `order` element of the `orders` root.
//! Use a projection when you need only some values from a large document.
//! Also use it when you want each value as soon as its element ends.
//! To read every child of the root element as a record, [`Records`](super::Records) is simpler.
//!
//! # Paths
//!
//! A path is a slice of [`XmlName`] values, and the first name matches the root element.
//! Each step matches an expanded name, which is a namespace URI and a local name.
//! Prefixes do not affect the match.
//! A path is not an `XPath` expression. It has no wildcards, and it matches only at its exact depth.
//! An empty path causes an error when processing starts. A path with no matches gives no values.
//!
//! ```
//! use exemel::{model::XmlName, serialization::projection::Projection};
//!
//! let path = [XmlName::new("root"), XmlName::new("value")];
//! let projection = Projection::<u32>::new(&path);
//! assert_eq!(projection.project_str("<root><value>7</value></root>")?, [7]);
//! assert_eq!(projection.project_bytes(b"<root><value>9</value></root>")?, [9]);
//! # Ok::<(), exemel::serialization::Error>(())
//! ```
//!
//! # Collecting all values
//!
//! The `project_*` methods of [`Projection`] read the whole input and return all selected values in a `Vec`:
//!
//! - Strings and byte buffers: [`Projection::project_str`] and [`Projection::project_bytes`] read complete input from memory.
//! - Event readers: [`Projection::project_events`] reads from an event reader that you configure.
//! - Borrowed values: [`Projection::project_str_borrowed`] and [`Projection::project_events_borrowed`] return values that borrow text from the input where possible.
//! - Files and blocking sources: `project_file` and `project_reader` read the input a part at a time. They need the `std` feature.
//!
//! These methods check the whole input before they return.
//! If any part of the input is bad, they return an error and no values.
//! They keep all selected values in memory, but they do not build a document tree.
//! Each method has a `_with_options` form.
//! The string, byte, reader, and file forms take [`LoadOptions`], which holds reader options and mapping limits.
//! The event forms take [`Options`], because you configure the event reader yourself.
//! These methods never load an external resource. A request for one fails.
//!
//! To use a projection inside another mapping, [`Projection::collect`] creates a seed that collects the values.
//!
//! # Sessions
//!
//! A session gives you each value as soon as its element ends, and keeps no list of results.
//! There are three kinds of session:
//!
//! - Owned event session: [`Projection::events`] creates an [`EventProjector`] for events that you supply. The values own their text.
//! - Borrowed event session: [`Projection::borrowed_events`] creates an [`EventProjector`] whose values can borrow text from stable input.
//! - Byte session: [`Projection::bytes`] creates a [`ByteProjector`] for chunks of encoded bytes. The values own their text.
//!
//! Each call to `push` returns an iterator of values.
//! Read that iterator until it returns `None` before you push more input.
//! At the end, call `finish` to consume the session and check the end of the document.
//! For a byte session, `finish` also returns an iterator. Read it until `None` to get the last values and errors.
//! An empty chunk does not end the input.
//!
//! If you drop or forget an iterator before it returns `None`, the session is cancelled.
//! This occurs even if the iterator already gave its last value.
//!
//! This event session adds each match as it arrives, without a list of results.
//! The path selects the `value` children of the root, not `value` elements at other depths:
//!
//! ```
//! use exemel::model::XmlName;
//! use exemel::serialization::projection::{Options, Projection};
//! use exemel::stream::adapters::StringEventReader;
//!
//! let qualified = |local: &'static str| XmlName {
//!     local,
//!     namespace: Some("urn:data"),
//!     prefix: None,
//! };
//! let path = [qualified("root"), qualified("value")];
//! let mut session = Projection::<u32>::new(&path).events(&Options::default());
//! let mut reader = StringEventReader::from_str(
//!     r#"<d:root xmlns:d="urn:data"><d:value>7</d:value>
//!        <d:other><d:value>100</d:value></d:other><d:value>9</d:value></d:root>"#,
//! );
//! let mut sum = 0;
//! while let Some(event) = reader.next_event() {
//!     let event = event?;
//!     for value in session.push(&event)? {
//!         sum += value?;
//!     }
//! }
//! session.finish()?;
//! assert_eq!(sum, 16);
//! # Ok::<(), exemel::serialization::Error>(())
//! ```
//!
//! A byte session reads chunks of encoded input.
//! Read the iterator from `finish` too, because the last values and errors come from it:
//!
//! ```
//! use exemel::serialization::projection::{Options, Projection};
//! use exemel::{model::XmlName, stream::ByteReader};
//!
//! let path = [XmlName::new("root"), XmlName::new("value")];
//! let mut session = Projection::<u32>::new(&path)
//!     .bytes(ByteReader::new(), &Options::default())?;
//! let mut sum = 0;
//! for chunk in [b"<root><value>7</value>".as_slice(), b"<value>9</value></root>"] {
//!     for value in session.push(chunk)? {
//!         sum += value?;
//!     }
//! }
//! for value in session.finish()? {
//!     sum += value?;
//! }
//! assert_eq!(sum, 16);
//! # Ok::<(), exemel::serialization::Error>(())
//! ```
//!
//! A byte session cannot give values that borrow from the input, so this code does not compile:
//!
//! ```compile_fail
//! use exemel::serialization::projection::{Options, Projection};
//! use exemel::{model::XmlName, stream::ByteReader};
//! let path = [XmlName::new("value")];
//! let session = Projection::<&str>::new(&path)
//!     .bytes(ByteReader::new(), &Options::default()).unwrap();
//! ```
//!
//! # Errors and cancellation
//!
//! A session keeps its first error and cannot continue after it.
//! The values that the session already gave you stay usable after a later parsing, mapping, limit, or cancellation error.
//! But do not use those values as proof that the whole document is valid. Only a successful `finish` proves that.
//! If your own parser fails, pass its error to the `fail` method of the session.
//! A byte session fails each request for an external resource.
//! To supply external resources, run a [`ByteReader`] yourself and push its events into an event session.
//!
//! # Limits
//!
//! [`Options`] holds two sets of [`Limits`](super::Limits):
//!
//! - Document limits: They apply to the whole input, including the elements that the path skips. Their collection-entry limit is the maximum number of selected elements.
//! - Value limits: They apply to each selected element separately. The counts start again for each match.
//! - Reader limits: The reader options of [`LoadOptions`], or of your own reader, apply to the whole input. They never reset.
//!
//! # Memory use
//!
//! A session keeps no list of completed values.
//! Apart from the input that you keep, its memory use depends on one value of type `T`, the element depth, and the reader state.
//! One `T` can itself be large, so set the mapping limits and the reader limits.
//! An event session checks the order of the events, but it needs well-formed events from a parser.
//! A byte session also parses the elements that the path skips, so it finds syntax errors in them.

mod byte_projector;
mod event_projector;
mod load_options;
mod loading;
mod options;
mod selection;

use alloc::vec::Vec;
use core::mem;

use core::marker::PhantomData;

use super::{
    BorrowedElementState, Context, ElementState, Error, FromXmlEvents, FromXmlEventsBorrowed,
    FromXmlSeed,
};
use crate::stream::ByteReader;
use crate::{Interner, XmlEvent, XmlName};
#[doc(inline)]
pub use byte_projector::{ByteProjectionItems, ByteProjector};
#[doc(inline)]
pub use event_projector::{EventProjector, ProjectionItems};
#[doc(inline)]
pub use load_options::LoadOptions;
#[doc(inline)]
pub use options::Options;
use selection::Selection;

/// An exact element path from the root, and the Rust type to map each selected element to.
///
/// A projection is cheap to create and borrows its path.
/// Use the `project_*` methods to collect all values, or start a session to get each value as soon as its element ends.
/// The [module documentation](self) explains paths, sessions, and limits.
///
/// # Examples
///
/// ```
/// use exemel::model::XmlName;
/// use exemel::serialization::projection::Projection;
///
/// let path = [XmlName::new("orders"), XmlName::new("order"), XmlName::new("id")];
/// let projection = Projection::<u32>::new(&path);
/// let ids = projection
///     .project_str("<orders><order><id>4</id></order><order><id>5</id></order></orders>")?;
/// assert_eq!(ids, [4, 5]);
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
#[derive(Debug)]
pub struct Projection<'p, T> {
    path: &'p [XmlName<'p>],
    marker: PhantomData<fn() -> T>,
}

impl<T> Clone for Projection<'_, T> {
    fn clone(&self) -> Self {
        Self::new(self.path)
    }
}

impl<'p, T> Projection<'p, T> {
    /// Creates a projection that selects the elements at `path`.
    ///
    /// The first name in `path` matches the root element.
    /// An empty path causes an error when processing starts, not here.
    #[must_use]
    pub const fn new(path: &'p [XmlName<'p>]) -> Self {
        Self {
            path,
            marker: PhantomData,
        }
    }

    /// Starts an event session whose values can borrow text from stable input that you own.
    ///
    /// The events themselves need to live only until `push` returns.
    /// Only text that an event borrows from the input can stay in a value.
    /// Text with escapes, or text in more than one part, needs owned storage, so use `Cow<str>` for it.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::borrow::Cow;
    /// use exemel::serialization::projection::{Options, Projection};
    /// use exemel::{model::XmlName, stream::adapters::StringEventReader};
    ///
    /// let input = "<names><name>Ada</name><name>Ada &amp; Grace</name></names>";
    /// let path = [XmlName::new("names"), XmlName::new("name")];
    /// let mut session = Projection::<Cow<'_, str>>::new(&path).borrowed_events(&Options::default());
    /// let mut reader = StringEventReader::from_str(input);
    /// let mut names = Vec::new();
    /// while let Some(event) = reader.next_event() {
    ///     let event = event?;
    ///     for name in session.push(&event)? {
    ///         names.push(name?);
    ///     }
    /// }
    /// session.finish()?;
    /// assert!(matches!(names[0], Cow::Borrowed("Ada")));
    /// assert_eq!(names[1], "Ada & Grace");
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// A borrowed value cannot live longer than its input, so this code does not compile:
    ///
    /// ```compile_fail
    /// use exemel::serialization::projection::{Options, Projection};
    /// use exemel::{model::XmlName, stream::adapters::StringEventReader};
    /// let path = [XmlName::new("value")];
    /// let mut values = Vec::new();
    /// {
    ///     let input = String::from("<value>borrowed</value>");
    ///     let mut reader = StringEventReader::from_str(&input);
    ///     let mut session = Projection::<&str>::new(&path)
    ///         .borrowed_events(&Options::default());
    ///     while let Some(event) = reader.next_event() {
    ///         values.extend(session.push(&event.unwrap()).unwrap()
    ///             .collect::<Result<Vec<_>, _>>().unwrap());
    ///     }
    ///     session.finish().unwrap();
    /// }
    /// println!("{values:?}");
    /// ```
    pub fn borrowed_events<'de>(
        self,
        options: &Options,
    ) -> EventProjector<T, impl BorrowedElementState<'de, T> + 'p>
    where
        T: FromXmlEventsBorrowed<'de> + 'p,
        'de: 'p,
    {
        let mut selection = Selection::new(self.path, options);
        EventProjector::new(
            move |event: &XmlEvent<'de>, names: &Interner, context: &mut Context| {
                selection.push(
                    event,
                    names,
                    context,
                    T::borrowed_element_state,
                    |state, event, names, context| {
                        super::borrowed::NativeBorrowedState::push_raw(state, event, names, context)
                    },
                )
            },
            options,
        )
    }
}

impl<'p, T: FromXmlEvents + 'p> Projection<'p, T> {
    /// Starts an event session whose values own their text.
    ///
    /// The session keeps no list of completed values.
    /// Push each event and read each returned iterator until it returns `None`.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::serialization::projection::{Options, Projection};
    /// use exemel::{model::XmlName, stream::adapters::StringEventReader};
    ///
    /// let path = [XmlName::new("log"), XmlName::new("line")];
    /// let mut session = Projection::<String>::new(&path).events(&Options::default());
    /// let mut reader = StringEventReader::from_str("<log><line>start</line><line>stop</line></log>");
    /// let mut lines = Vec::new();
    /// while let Some(event) = reader.next_event() {
    ///     let event = event?;
    ///     for line in session.push(&event)? {
    ///         lines.push(line?);
    ///     }
    /// }
    /// session.finish()?;
    /// assert_eq!(lines, ["start", "stop"]);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn events(
        self,
        options: &Options,
    ) -> EventProjector<T, impl for<'de> BorrowedElementState<'de, T> + 'p> {
        let mut selection = Selection::new(self.path, options);
        EventProjector::new(
            move |event: &XmlEvent<'_>, names: &Interner, context: &mut Context| {
                selection.push(
                    event,
                    names,
                    context,
                    T::element_state,
                    |state, event, names, context| state.push(event, names, context),
                )
            },
            options,
        )
    }

    /// Starts a byte session that parses chunks of encoded input with the reader that you supply.
    ///
    /// The values own their text. The options of `reader` set the parser limits.
    /// The session fetches no external resources.
    /// For external resources, run a [`ByteReader`] yourself and push its events into [`Self::events`].
    ///
    /// # Errors
    ///
    /// Returns [`Error::Parse`] with `UnsupportedFeature` if the reader enables recovery,
    /// disables namespaces, or emits unexpanded entity references.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::serialization::projection::{Options, Projection};
    /// use exemel::{model::XmlName, stream::ByteReader};
    ///
    /// let path = [XmlName::new("prices"), XmlName::new("price")];
    /// let mut session = Projection::<u32>::new(&path).bytes(ByteReader::new(), &Options::default())?;
    /// let mut prices = Vec::new();
    /// for chunk in [b"<prices><price>3".as_slice(), b"</price><price>5</price></prices>"] {
    ///     for price in session.push(chunk)? {
    ///         prices.push(price?);
    ///     }
    /// }
    /// for price in session.finish()? {
    ///     prices.push(price?);
    /// }
    /// assert_eq!(prices, [3, 5]);
    /// # Ok::<(), exemel::serialization::Error>(())
    /// ```
    pub fn bytes(
        self,
        reader: ByteReader,
        options: &Options,
    ) -> Result<ByteProjector<T, impl for<'de> BorrowedElementState<'de, T> + 'p>, Error> {
        reader.options().check_normalized()?;
        Ok(ByteProjector::new(reader, self.events(options)))
    }

    /// Creates a seed that collects all selected values from a complete document into a `Vec`.
    ///
    /// Use the seed with any function that takes a [`FromXmlSeed`].
    /// The limits of the decoder apply to the whole document, and again to each value.
    /// The collection-entry limit is also the maximum number of selected elements.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::serialization::{FromXmlSeed, Limits, projection::Projection};
    /// use exemel::{model::XmlName, stream::adapters::StringEventReader};
    ///
    /// let path = [XmlName::new("team"), XmlName::new("member")];
    /// let mut reader = StringEventReader::from_str("<team><member>Ada</member><member>Lin</member></team>");
    /// let members = Projection::<String>::new(&path).collect().read_events(&mut reader, Limits::default())?;
    /// assert_eq!(members, ["Ada", "Lin"]);
    /// # Ok::<(), exemel::serialization::Error>(())
    /// ```
    #[must_use]
    pub const fn collect(self) -> Collection<'p, T> {
        Collection(self)
    }
}

/// A seed that collects all selected values from a document into a `Vec`.
///
/// [`Projection::collect`] creates it.
///
/// # Examples
///
/// ```
/// use exemel::serialization::{FromXmlSeed, Limits, projection::Projection};
/// use exemel::{model::XmlName, stream::adapters::StringEventReader};
///
/// let path = [XmlName::new("list"), XmlName::new("n")];
/// let limits = Limits::default();
/// let mut decoder = Projection::<u8>::new(&path).collect().decoder(limits);
/// let mut reader = StringEventReader::from_str("<list><n>1</n><n>2</n></list>");
/// while let Some(event) = reader.next_event() {
///     if decoder.push(&event?).is_err() {
///         break;
///     }
/// }
/// assert_eq!(decoder.finish()?, [1, 2]);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct Collection<'p, T>(Projection<'p, T>);

impl<T> Clone for Collection<'_, T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<T: FromXmlEvents> FromXmlSeed for Collection<'_, T> {
    type Value = Vec<T>;

    fn element_state(self) -> impl ElementState<Self::Value> {
        let mut selection = None;
        let mut values = Vec::new();
        move |event: &XmlEvent<'_>, names: &Interner, context: &mut Context| {
            let selection = selection.get_or_insert_with(|| {
                Selection::new(self.0.path, &Options::with_limits(*context.limits()))
            });
            if let Some(value) = selection.push(
                event,
                names,
                context,
                T::element_state,
                |state, event, names, context| state.push(event, names, context),
            )? {
                values.push(value);
            }
            Ok(selection.root_closed().then(|| mem::take(&mut values)))
        }
    }
}
use super::element_state::NativeState as _;

#[cfg(test)]
mod clone_tests {
    use super::*;
    use crate::serialization::Limits;
    use crate::stream::adapters::StringEventReader;
    use core::ptr;

    #[test]
    fn con75_projection_and_collection_clones_share_paths_not_session_state() {
        let path = [XmlName::new("root"), XmlName::new("take")];
        let projection = Projection::<u32>::new(&path);
        let cloned = projection.clone();
        assert!(ptr::eq(projection.path, cloned.path));
        assert_eq!(
            projection
                .project_str("<root><take>1</take></root>")
                .expect("projection"),
            [1],
        );
        assert_eq!(
            cloned
                .project_str("<root><take>2</take><take>3</take></root>")
                .expect("projection"),
            [2, 3],
        );
        let collection = cloned.collect();
        let another = collection.clone();
        assert_eq!(
            collection
                .read_events(
                    &mut StringEventReader::from_str("<root><take>4</take></root>"),
                    Limits::default(),
                )
                .expect("collection"),
            [4],
        );
        assert_eq!(
            another
                .read_events(
                    &mut StringEventReader::from_str("<root/>"),
                    Limits::default(),
                )
                .expect("collection"),
            [] as [u32; 0],
        );
    }
}

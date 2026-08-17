#[cfg(feature = "dom")]
use super::Context;
use super::{Decoder, ElementState, Error, FromXmlEvents, Limits, map, sequence};
use crate::XmlName;
use crate::stream::{ByteReader, ResourceRequest, adapters::EventReader};

/// A value that reads XML events into a destination that you own, such as an existing collection.
///
/// Use a seed to add input to a value that already exists, instead of creating a new value.
/// The seed can borrow the destination.
/// Entries that the seed added stay in the destination after a later error, or after you drop the decoder.
/// A seed cannot keep references to the input events after `push` returns.
/// The library has [`SequenceSeed`] for collections and [`MapSeed`] for maps.
///
/// # Examples
///
/// ```
/// use exemel::model::{XmlEvent, XmlName};
/// use exemel::serialization::{Context, ElementState, FromXmlSeed, Limits, PublicState, SequenceSeed};
/// use exemel::stream::adapters::StringEventReader;
///
/// /// Appends `<line>` entries to an existing log and returns how many were added.
/// struct AppendLines<'a>(&'a mut Vec<String>);
///
/// impl FromXmlSeed for AppendLines<'_> {
///     type Value = usize;
///
///     fn element_state(self) -> impl ElementState<usize> {
///         let before = self.0.len();
///         let mut lines = SequenceSeed::new(self.0)
///             .with_item_name(XmlName::new("line"))
///             .element_state();
///         PublicState::new(move |event: &XmlEvent<'_, '_>, context: &mut Context| {
///             Ok(lines
///                 .push_event(event, context)?
///                 .map(|log: &mut Vec<String>| log.len() - before))
///         })
///     }
/// }
///
/// let mut log = vec![String::from("boot")];
/// let mut reader = StringEventReader::from_str("<log><line>start</line><line>ready</line></log>");
/// let added = AppendLines(&mut log).read_events(&mut reader, Limits::default())?;
/// assert_eq!(added, 2);
/// assert_eq!(log, ["boot", "start", "ready"]);
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
pub trait FromXmlSeed: Sized {
    /// The result of the seed, which can borrow the destination.
    type Value;
    /// Creates the mapping state for one element.
    fn element_state(self) -> impl ElementState<Self::Value>;
    /// Creates a decoder for a complete document, with the limits that you supply.
    fn decoder(self, limits: Limits) -> Decoder<Self::Value, impl ElementState<Self::Value>> {
        Decoder::from_document_state(self.element_state(), limits)
    }
    /// Creates a decoder for exactly one element, without document boundary events.
    fn element_decoder(
        self,
        limits: Limits,
    ) -> Decoder<Self::Value, impl ElementState<Self::Value>> {
        Decoder::from_subtree_state(self.element_state(), limits)
    }

    /// Reads a complete document from an event reader into the destination.
    ///
    /// The updates that the seed completed stay in the destination after a later error.
    /// The reader must resolve namespaces, expand entities, and disable recovery.
    ///
    /// # Errors
    ///
    /// Returns the parser or mapping error unchanged.
    fn read_events<'de>(
        self,
        reader: &mut (impl EventReader<'de> + ?Sized),
        limits: Limits,
    ) -> Result<Self::Value, Error> {
        let mut decoder = self.decoder(limits);
        while let Some(event) = reader.next_event() {
            match event {
                Ok(event) if decoder.push(&event).is_ok() => {}
                Ok(_) => break,
                Err(error) => {
                    decoder.fail(error);
                    break;
                }
            }
        }
        decoder.finish()
    }

    /// Reads a complete document from chunks of encoded bytes into the destination.
    ///
    /// The reader must resolve namespaces, expand entities, and disable recovery.
    /// An empty chunk does not mean the end of the input.
    /// The `resource` callback must answer or fail each request for an external resource.
    /// The updates that the seed completed stay in the destination after a later error.
    ///
    /// # Errors
    ///
    /// Returns the parser, resource, or mapping error unchanged, including an error at the end of the input.
    fn read_byte_chunks(
        self,
        reader: ByteReader,
        chunks: impl IntoIterator<Item = impl AsRef<[u8]>>,
        limits: Limits,
        resource: impl FnMut(ResourceRequest<'_>) -> crate::Result<()>,
    ) -> Result<Self::Value, Error> {
        super::loading::decode_byte_chunks(reader, chunks, self.decoder(limits), resource)
    }
}

/// A value that reads an element of a document into a destination that you own.
///
/// This is the document form of [`FromXmlSeed`].
/// The updates that the seed completed stay in the destination after a later error.
///
/// # Examples
///
/// ```
/// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))] {
/// # #[cfg(feature = "readwrite-dom")]
/// # use exemel::dom::Document;
/// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
/// # use exemel::dom::ReadOnlyDocument as Document;
/// use exemel::dom::{ElementRef, Navigator};
/// use exemel::serialization::{Context, Error, FromXmlElementSeed, Limits};
/// use exemel::stream::adapters::StringEventReader;
///
/// /// Appends the names of an element's children to an existing list.
/// struct ChildNames<'a>(&'a mut Vec<String>);
///
/// impl FromXmlElementSeed for ChildNames<'_> {
///     type Value = usize;
///
///     fn read_xml_element_with_context<S: Navigator + ?Sized>(
///         self,
///         elem: ElementRef<'_, S>,
///         context: &mut Context,
///     ) -> Result<usize, Error> {
///         context.enter_element()?;
///         let before = self.0.len();
///         for child in elem.as_node().child_elements() {
///             if let Err(error) = context.collection_entries(self.0.len() - before + 1) {
///                 context.leave_element();
///                 return Err(error);
///             }
///             self.0.push(child.local_name().into());
///         }
///         context.leave_element();
///         Ok(self.0.len() - before)
///     }
/// }
///
/// let document = Document::parse(StringEventReader::from_str("<list><a/><b/></list>"))?;
/// let root = document.document_element().ok_or("missing root")?;
/// let mut names = vec![String::from("start")];
/// let mut context = Context::new(Limits::default());
/// assert_eq!(ChildNames(&mut names).read_xml_element_with_context(root, &mut context)?, 2);
/// assert_eq!(names, ["start", "a", "b"]);
/// # }
/// # Ok::<(), Box<dyn core::error::Error>>(())
/// ```
#[cfg(feature = "dom")]
pub trait FromXmlElementSeed: Sized {
    /// The result of the seed.
    type Value;
    /// Reads one element into the destination, with the limits of the enclosing mapping.
    ///
    /// # Errors
    ///
    /// Returns a mapping error. The updates that the seed completed stay in the destination.
    fn read_xml_element_with_context<S: crate::dom::Navigator + ?Sized>(
        self,
        elem: crate::dom::ElementRef<'_, S>,
        context: &mut Context,
    ) -> Result<Self::Value, Error>;
}

/// A seed that adds the entries of a sequence to an existing collection.
///
/// The collection keeps its existing values.
/// The collection-entry limit counts only the entries of this input, including duplicates that a set drops.
/// The entries use `<item>` elements, unless you call [`Self::with_item_name`].
///
/// # Examples
///
/// ```
/// use exemel::serialization::{FromXmlSeed, Limits, SequenceSeed};
/// use exemel::stream::adapters::StringEventReader;
///
/// let mut values = vec![1u32];
/// let mut reader = StringEventReader::from_str("<values><item>2</item><item>bad</item></values>");
/// let result = SequenceSeed::new(&mut values).read_events(&mut reader, Limits::default());
/// assert!(result.is_err());
/// assert_eq!(values, [1, 2]);
/// ```
#[derive(Debug)]
pub struct SequenceSeed<'a, C> {
    target: &'a mut C,
    item: XmlName<'a>,
}

impl<'a, C> SequenceSeed<'a, C> {
    /// Creates a seed that adds to `target` and does not clear it.
    #[must_use]
    pub const fn new(target: &'a mut C) -> Self {
        Self {
            target,
            item: XmlName::new("item"),
        }
    }
    /// Sets the name of the entry elements.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::model::XmlName;
    /// use exemel::serialization::{FromXmlSeed, Limits, SequenceSeed};
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let mut values = vec![1_u32];
    /// let mut reader = StringEventReader::from_str("<values><entry>2</entry><entry>3</entry></values>");
    /// SequenceSeed::new(&mut values)
    ///     .with_item_name(XmlName::new("entry"))
    ///     .read_events(&mut reader, Limits::default())?;
    /// assert_eq!(values, [1, 2, 3]);
    /// # Ok::<(), exemel::serialization::Error>(())
    /// ```
    ///
    /// The seed and its decoder borrow the name, so the name must live as long as they do:
    ///
    /// ```compile_fail
    /// use exemel::{model::XmlName, serialization::{FromXmlSeed, Limits, SequenceSeed}};
    /// let mut values = Vec::<u32>::new();
    /// let decoder;
    /// {
    ///     let local = String::from("entry");
    ///     decoder = SequenceSeed::new(&mut values)
    ///         .with_item_name(XmlName::new(&local))
    ///         .decoder(Limits::default());
    /// }
    /// let _ = decoder.finish();
    /// ```
    #[must_use]
    pub const fn with_item_name(mut self, item: XmlName<'a>) -> Self {
        self.item = item;
        self
    }
}

impl<'a, C: sequence::Input> FromXmlSeed for SequenceSeed<'a, C>
where
    C::Item: FromXmlEvents,
{
    type Value = &'a mut C;
    fn element_state(self) -> impl ElementState<Self::Value> {
        sequence::state_with(self.target, self.item, |target, value| {
            target.insert_value(value)
        })
    }
}

#[cfg(feature = "dom")]
impl<'a, C: sequence::Input> FromXmlElementSeed for SequenceSeed<'a, C>
where
    C::Item: super::FromXmlElement,
{
    type Value = &'a mut C;
    fn read_xml_element_with_context<S: crate::dom::Navigator + ?Sized>(
        self,
        elem: crate::dom::ElementRef<'_, S>,
        context: &mut Context,
    ) -> Result<Self::Value, Error> {
        sequence::element::read_with(self.target, elem, self.item, context, |target, value| {
            target.insert_value(value)
        })
    }
}

/// A seed that adds the entries of a map to an existing map.
///
/// A duplicate key returns an error and does not replace the value.
/// This includes a key that was in the map before the input.
/// The entries that the seed added before an error stay in the map.
///
/// # Examples
///
/// ```
/// use std::collections::BTreeMap;
///
/// use exemel::serialization::{FromXmlSeed, Limits, MapSeed};
/// use exemel::stream::adapters::StringEventReader;
///
/// let mut prices = BTreeMap::from([(String::from("tea"), 3_u32)]);
/// let mut reader =
///     StringEventReader::from_str("<prices><entry><key>coffee</key><value>4</value></entry></prices>");
/// MapSeed::new(&mut prices).read_events(&mut reader, Limits::default())?;
/// assert_eq!(prices["coffee"], 4);
///
/// // A duplicate key fails and keeps the existing value.
/// let mut reader =
///     StringEventReader::from_str("<prices><entry><key>tea</key><value>9</value></entry></prices>");
/// assert!(MapSeed::new(&mut prices).read_events(&mut reader, Limits::default()).is_err());
/// assert_eq!(prices["tea"], 3);
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
#[derive(Debug)]
pub struct MapSeed<'a, M> {
    target: &'a mut M,
}

impl<'a, M> MapSeed<'a, M> {
    /// Creates a seed that adds to `target` and does not clear it.
    #[must_use]
    pub const fn new(target: &'a mut M) -> Self {
        Self { target }
    }
}

impl<'a, M: map::Input> FromXmlSeed for MapSeed<'a, M>
where
    M::Key: FromXmlEvents,
    M::Value: FromXmlEvents,
{
    type Value = &'a mut M;
    fn element_state(self) -> impl ElementState<Self::Value> {
        sequence::state_with(
            self.target,
            XmlName::new("entry"),
            |target, entry: map::Entry<M::Key, M::Value>| {
                target.insert_entry(entry.key, entry.value)
            },
        )
    }
}

#[cfg(feature = "dom")]
impl<'a, M: map::Input> FromXmlElementSeed for MapSeed<'a, M>
where
    M::Key: super::FromXmlElement,
    M::Value: super::FromXmlElement,
{
    type Value = &'a mut M;
    fn read_xml_element_with_context<S: crate::dom::Navigator + ?Sized>(
        self,
        elem: crate::dom::ElementRef<'_, S>,
        context: &mut Context,
    ) -> Result<Self::Value, Error> {
        sequence::element::read_with(
            self.target,
            elem,
            XmlName::new("entry"),
            context,
            |target, entry: map::Entry<M::Key, M::Value>| {
                target.insert_entry(entry.key, entry.value)
            },
        )
    }
}

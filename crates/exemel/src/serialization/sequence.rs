use alloc::{
    collections::{LinkedList, VecDeque},
    string::String,
    vec::Vec,
};
use core::fmt;
use core::slice;

use core::marker::PhantomData;

use super::derive_support::events;
use super::{Context, ElementState, Error, EventSource, FromXmlEvents, Limit, ToXmlEvents};
use crate::{Interner, XmlEvent, XmlName};
use core::hash;

/// The name of the entry elements in a [`Sequence`].
///
/// Implement this trait on a marker type, and pass the type to [`Sequence::with_item_name`].
/// The wrapper element uses the name that the caller gives, not this name.
/// When the library reads entries, it compares the local name and the namespace, and ignores the prefix.
///
/// # Examples
///
/// ```
/// use exemel::model::XmlName;
/// use exemel::serialization::{FromXmlEvents, ItemName, Sequence, ToXmlEvents};
///
/// struct Step;
///
/// impl ItemName for Step {
///     const LOCAL: &'static str = "step";
/// }
///
/// let steps = Sequence::new(vec![1_u32, 2]).with_item_name::<Step>();
/// let xml = steps.to_xml_string(XmlName::new("steps"))?;
/// assert!(xml.contains("<steps><step>1</step><step>2</step></steps>"));
/// assert_eq!(Sequence::<Vec<u32>, Step>::from_xml_str(xml)?.into_inner(), [1, 2]);
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
pub trait ItemName {
    /// The local name of each entry element. The default is `item`.
    const LOCAL: &'static str = "item";
    /// The namespace URI of each entry element. The default is no namespace.
    const NAMESPACE: Option<&'static str> = None;
    /// The prefix to use for the entry elements in the output. The default is no prefix.
    const PREFIX: Option<&'static str> = None;
}

/// The default entry name of a [`Sequence`], which is `item` with no namespace.
///
/// # Examples
///
/// ```
/// use exemel::serialization::{DefaultItemName, FromXmlEvents, Sequence};
///
/// // `Sequence<C>` means `Sequence<C, DefaultItemName>`.
/// let values = Sequence::<Vec<u32>, DefaultItemName>::from_xml_str("<v><item>4</item><item>5</item></v>")?;
/// assert_eq!(values.into_inner(), [4, 5]);
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct DefaultItemName;
impl ItemName for DefaultItemName {}

/// A collection that maps to a wrapper element with one child element for each entry.
///
/// A plain `Vec<T>` field maps to repeated elements next to each other, with no wrapper element.
/// Use `Sequence` in a struct field to keep a wrapper element around the entries.
/// For example, `Option<Sequence<Vec<T>>>` tells an absent list apart from a list that is present and empty.
/// The entries use `<item>` elements, unless you choose another name with [`Self::with_item_name`].
///
/// # Examples
///
/// ```
/// use exemel::serialization::{ItemName, Sequence};
///
/// struct Entry;
/// impl ItemName for Entry {
///     const LOCAL: &'static str = "entry";
///     const NAMESPACE: Option<&'static str> = Some("urn:entries");
///     const PREFIX: Option<&'static str> = Some("e");
/// }
///
/// let values = Sequence::new(vec![1u32, 2]).with_item_name::<Entry>();
/// assert_eq!(values.value(), &[1, 2]);
/// # #[cfg(feature = "readwrite-dom")] {
/// use exemel::serialization::{FromXmlElement, ToXmlElement};
/// let xml = values.to_xml_element_string(exemel::model::XmlName::new("values"))?;
/// let decoded = Sequence::<Vec<u32>, Entry>::from_xml(xml)?;
/// assert_eq!(decoded.into_inner(), [1, 2]);
/// # }
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
///
/// Use an optional wrapper when an absent list differs from a present empty list:
///
/// ```
/// # #[cfg(feature = "derive")] {
/// use exemel::serialization::{self, FromXmlEvents, Sequence};
///
/// #[derive(FromXmlEvents)]
/// # #[xml(crate = "exemel")]
/// struct Batch {
///     values: Option<Sequence<Vec<u32>>>,
/// }
///
/// let absent: Batch = serialization::FromXmlEvents::from_xml_str("<batch/>")?;
/// assert!(absent.values.is_none());
/// let empty: Batch = serialization::FromXmlEvents::from_xml_str("<batch><values/></batch>")?;
/// assert!(empty.values.ok_or("missing values")?.value().is_empty());
/// let full: Batch = serialization::FromXmlEvents::from_xml_str(
///     "<batch><values><item>7</item><item>9</item></values></batch>",
/// )?;
/// assert_eq!(full.values.ok_or("missing values")?.into_inner(), [7, 9]);
/// # }
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub struct Sequence<C, N = DefaultItemName> {
    value: C,
    marker: PhantomData<fn() -> N>,
}

impl<C: fmt::Debug, N> fmt::Debug for Sequence<C, N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Sequence").field(&self.value).finish()
    }
}

impl<C> Sequence<C> {
    /// Wraps a collection whose entries use `<item>` elements with no namespace.
    #[must_use]
    pub const fn new(value: C) -> Self {
        Self {
            value,
            marker: PhantomData,
        }
    }
}

impl<C, N> Sequence<C, N> {
    /// Changes the name of the entry elements, for reading and for writing, to the name that `M` gives.
    #[must_use]
    pub fn with_item_name<M: ItemName>(self) -> Sequence<C, M> {
        Sequence {
            value: self.value,
            marker: PhantomData,
        }
    }

    /// Returns a reference to the collection.
    #[must_use]
    pub const fn value(&self) -> &C {
        &self.value
    }

    /// Returns the collection and drops the wrapper.
    #[must_use]
    pub fn into_inner(self) -> C {
        self.value
    }
}

impl<C: Clone, N> Clone for Sequence<C, N> {
    fn clone(&self) -> Self {
        Self {
            value: self.value.clone(),
            marker: PhantomData,
        }
    }
}
impl<C: PartialEq, N> PartialEq for Sequence<C, N> {
    fn eq(&self, other: &Self) -> bool {
        self.value == other.value
    }
}
impl<C: Eq, N> Eq for Sequence<C, N> {}
impl<C: Copy, N> Copy for Sequence<C, N> {}
impl<C: Default, N> Default for Sequence<C, N> {
    fn default() -> Self {
        Self::from(C::default())
    }
}
impl<C: hash::Hash, N> hash::Hash for Sequence<C, N> {
    fn hash<H: hash::Hasher>(&self, state: &mut H) {
        self.value.hash(state);
    }
}
impl<C, N> From<C> for Sequence<C, N> {
    fn from(value: C) -> Self {
        Self {
            value,
            marker: PhantomData,
        }
    }
}
impl<C, N> AsRef<C> for Sequence<C, N> {
    fn as_ref(&self) -> &C {
        &self.value
    }
}
impl<C, N> AsMut<C> for Sequence<C, N> {
    fn as_mut(&mut self) -> &mut C {
        &mut self.value
    }
}
wrapper_collection!([C, N,] Sequence<C, N>, C, value);

pub(super) trait Input: Sized {
    type Item;
    fn empty() -> Self;
    fn insert_value(&mut self, value: Self::Item) -> Result<(), Error>;
}

pub(super) trait Output {
    type Item;
    type Iter<'a>: Iterator<Item = &'a Self::Item>
    where
        Self: 'a;
    fn values(&self) -> Self::Iter<'_>;
}

macro_rules! collection {
    ($ty:ident, $iter:path, $insert:ident) => {
        impl<T> Input for $ty<T> {
            type Item = T;
            fn empty() -> Self {
                Self::new()
            }
            fn insert_value(&mut self, value: T) -> Result<(), Error> {
                self.$insert(value);
                Ok(())
            }
        }
        impl<T> Output for $ty<T> {
            type Item = T;
            type Iter<'a>
                = $iter
            where
                T: 'a;
            fn values(&self) -> Self::Iter<'_> {
                self.iter()
            }
        }
        impl<T: FromXmlEvents> FromXmlEvents for $ty<T> {
            fn element_state() -> impl ElementState<Self> {
                state::<Self>(item_name::<DefaultItemName>())
            }
        }
        impl<T: ToXmlEvents> ToXmlEvents for $ty<T> {
            fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
                source(self.values(), name, item_name::<DefaultItemName>())
            }
            fn write_direct(
                &self,
                name: XmlName<'_>,
                writer: &mut super::DirectWriter<'_>,
            ) -> Result<(), Error> {
                write_sequence(self.values(), name, item_name::<DefaultItemName>(), writer)
            }
        }
        #[cfg(feature = "dom")]
        impl<T: super::FromXmlElement> super::FromXmlElement for $ty<T> {
            fn from_xml_element_with_context<S: crate::dom::Navigator + ?Sized>(
                elem: crate::dom::ElementRef<'_, S>,
                context: &mut Context,
            ) -> Result<Self, Error> {
                element::read(elem, item_name::<DefaultItemName>(), context)
            }
        }
        #[cfg(feature = "readwrite-dom")]
        impl<T: super::ToXmlElement> super::ToXmlElement for $ty<T> {
            fn append_xml_element_with_context<'a>(
                &self,
                parent: &'a mut crate::dom::NodeMut<'_>,
                name: XmlName<'_>,
                context: &mut Context,
            ) -> Result<crate::dom::ElementMut<'a>, Error> {
                element::append(
                    self.values(),
                    parent,
                    name,
                    item_name::<DefaultItemName>(),
                    context,
                )
            }
            fn write_xml_element_with_context(
                &self,
                name: XmlName<'_>,
                out: &mut String,
                context: &mut Context,
            ) -> Result<(), Error> {
                element::write(
                    self.values(),
                    name,
                    item_name::<DefaultItemName>(),
                    out,
                    context,
                )
            }
        }
    };
}

collection!(Vec, slice::Iter<'a, T>, push);
collection!(
    VecDeque,
    alloc::collections::vec_deque::Iter<'a, T>,
    push_back
);
collection!(
    LinkedList,
    alloc::collections::linked_list::Iter<'a, T>,
    push_back
);

impl<T> Output for [T] {
    type Item = T;
    type Iter<'a>
        = slice::Iter<'a, T>
    where
        T: 'a;
    fn values(&self) -> Self::Iter<'_> {
        self.iter()
    }
}
impl<C: Output + ?Sized> Output for &C {
    type Item = C::Item;
    type Iter<'a>
        = C::Iter<'a>
    where
        Self: 'a;
    fn values(&self) -> Self::Iter<'_> {
        C::values(self)
    }
}

fn item_name<N: ItemName>() -> XmlName<'static> {
    XmlName {
        local: N::LOCAL,
        namespace: N::NAMESPACE,
        prefix: N::PREFIX,
    }
}

pub(super) fn state<C: Input>(item: XmlName<'static>) -> impl ElementState<C>
where
    C::Item: FromXmlEvents,
{
    state_with(C::empty(), item, C::insert_value)
}

pub(super) fn state_with<C, T: FromXmlEvents>(
    values: C,
    item: XmlName<'_>,
    mut insert: impl FnMut(&mut C, T) -> Result<(), Error>,
) -> impl ElementState<C> {
    let mut started = false;
    let mut values = Some(values);
    let mut active = None;
    let mut count = 0usize;
    move |event: &XmlEvent<'_>, names: &Interner, context: &mut Context| {
        if !started {
            events::validate_name(item)?;
            events::reject_nil(event, names)?;
            if !matches!(event, XmlEvent::StartElement { .. }) {
                return Err(Error::mapping("expected sequence wrapper"));
            }
            started = true;
            return Ok(None);
        }
        if active.is_none() {
            if super::option::insignificant(event) {
                return Ok(None);
            }
            match event {
                XmlEvent::EndElement { .. } => {
                    return values
                        .take()
                        .map(Some)
                        .ok_or_else(|| Error::mapping("sequence mapping is already complete"));
                }
                XmlEvent::StartElement { expanded, .. }
                    if events::matches_name(names, *expanded, item.local, item.namespace) =>
                {
                    context
                        .collection_entries(count.saturating_add(1))
                        .map_err(|error| error.at_index(count))?;
                    active = Some(T::element_state());
                }
                _ => return Err(Error::mapping("unexpected sequence content").at_index(count)),
            }
        }
        if let Some(state) = &mut active
            && let Some(value) = state
                .push(event, names, context)
                .map_err(|error| error.at_index(count))?
        {
            insert(
                values
                    .as_mut()
                    .ok_or_else(|| Error::mapping("sequence mapping is already complete"))?,
                value,
            )
            .map_err(|error| error.at_index(count))?;
            active = None;
            count += 1;
        }
        Ok(None)
    }
}

fn source<'a, T: ToXmlEvents + 'a>(
    values: impl Iterator<Item = &'a T> + 'a,
    name: XmlName<'a>,
    item: XmlName<'static>,
) -> impl EventSource + 'a {
    source_with(values, name, item, |value, item| value.element_source(item))
}

fn write_sequence<'a, T: ToXmlEvents + 'a>(
    values: impl Iterator<Item = &'a T>,
    name: XmlName<'_>,
    item: XmlName<'static>,
    writer: &mut super::DirectWriter<'_>,
) -> Result<(), Error> {
    events::validate_name(item)?;
    let context = writer.context();
    context
        .limits()
        .check(Limit::Depth, context.depth().saturating_add(1))?;
    writer.start(name, Vec::new())?;
    for (index, value) in values.enumerate() {
        (|| -> Result<(), Error> {
            let context = writer.context();
            context.collection_entries(index.saturating_add(1))?;
            context
                .limits()
                .check(Limit::Depth, context.depth().saturating_add(1))?;
            value.write_direct(item, writer)
        })()
        .map_err(|error| writer.index_error(error, index))?;
    }
    writer.end(name)
}

pub(super) fn source_with<'a, I, S>(
    mut values: I,
    name: XmlName<'a>,
    item: XmlName<'static>,
    mut make_source: impl FnMut(I::Item, XmlName<'static>) -> S + 'a,
) -> impl EventSource + 'a
where
    I: Iterator + 'a,
    S: EventSource + 'a,
{
    let mut phase = 0;
    let mut active = None;
    let mut count = 0usize;
    move |names: &mut Interner, text: &mut String, context: &mut Context| {
        if phase == 0 {
            events::validate_name(item)?;
            context
                .limits()
                .check(Limit::Depth, context.depth().saturating_add(1))?;
            phase = 1;
            return events::start(name, Vec::new(), names).map(Some);
        }
        while phase == 1 {
            if
            // #[gamma::skip(cond.always_false, tag = "timeout", reason = "Without creating an active source the sequence loop never consumes the next input item.")]
            // #[gamma::skip(cond.negate, tag = "timeout", reason = "Inverting source initialization leaves the empty sequence state spinning without consuming input.")]
            // #[gamma::skip(option.is_none_to_is_some, tag = "timeout", reason = "Initializing only an already-active source leaves the empty state spinning without input progress.")]
            active.is_none() {
                if let Some(value) = values.next() {
                    context
                        .collection_entries(count.saturating_add(1))
                        .map_err(|error| error.at_index(count))?;
                    context
                        .limits()
                        .check(Limit::Depth, context.depth().saturating_add(1))
                        .map_err(|error| error.at_index(count))?;
                    active = Some(make_source(value, item));
                } else {
                    phase =
                        // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Phases two and three are both terminal; the source generates events only at phases zero and one.")]
                        2;
                    return events::end(name, names).map(Some);
                }
            }
            if let Some(active) = &mut active
                && let Some(event) = active
                    .next(names, text, context)
                    .map_err(|error| error.at_index(count))?
            {
                return Ok(Some(event));
            }
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Retaining the exhausted child source repeatedly polls it without fetching the next item.")]
            active = None;
            count += 1;
        }
        Ok(None)
    }
}

impl<C: Input, N: ItemName> FromXmlEvents for Sequence<C, N>
where
    C::Item: FromXmlEvents,
{
    fn element_state() -> impl ElementState<Self> {
        let mut state = state::<C>(item_name::<N>());
        move |event: &XmlEvent<'_>, names: &Interner, context: &mut Context| {
            state.push(event, names, context).map(|value| {
                value.map(|value| Self {
                    value,
                    marker: PhantomData,
                })
            })
        }
    }
}

impl<C: Output, N: ItemName> ToXmlEvents for Sequence<C, N>
where
    C::Item: ToXmlEvents,
{
    fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
        source(self.value.values(), name, item_name::<N>())
    }
    fn write_direct(
        &self,
        name: XmlName<'_>,
        writer: &mut super::DirectWriter<'_>,
    ) -> Result<(), Error> {
        write_sequence(self.value.values(), name, item_name::<N>(), writer)
    }
}

impl<T: ToXmlEvents> ToXmlEvents for [T] {
    fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
        source(self.iter(), name, item_name::<DefaultItemName>())
    }
    fn write_direct(
        &self,
        name: XmlName<'_>,
        writer: &mut super::DirectWriter<'_>,
    ) -> Result<(), Error> {
        write_sequence(self.iter(), name, item_name::<DefaultItemName>(), writer)
    }
}

#[cfg(feature = "dom")]
pub(super) mod element {
    use super::*;
    use crate::dom::{ElementRef, Navigator};
    use crate::serialization::{FromXmlElement, derive_support::dom};
    #[cfg(feature = "readwrite-dom")]
    use {
        crate::dom::{ElementMut, NodeMut},
        crate::serialization::ToXmlElement,
    };

    pub(in crate::serialization) fn read<C: Input, S: Navigator + ?Sized>(
        elem: ElementRef<'_, S>,
        item: XmlName<'_>,
        context: &mut Context,
    ) -> Result<C, Error>
    where
        C::Item: FromXmlElement,
    {
        read_with(C::empty(), elem, item, context, C::insert_value)
    }

    pub(in crate::serialization) fn read_with<C, T: FromXmlElement, S: Navigator + ?Sized>(
        mut values: C,
        elem: ElementRef<'_, S>,
        item: XmlName<'_>,
        context: &mut Context,
        mut insert: impl FnMut(&mut C, T) -> Result<(), Error>,
    ) -> Result<C, Error> {
        events::validate_name(item)?;
        dom::reject_nil_with_context(elem, context)?;
        context.enter_element()?;
        let result = (|| {
            let mut count = 0usize;
            for node in elem.as_node().children() {
                if let Some(child) = node.as_element() {
                    if child.local_name() != item.local || child.namespace_uri() != item.namespace {
                        return Err(Error::mapping("unexpected sequence item name").at_index(count));
                    }
                    context
                        .collection_entries(count.saturating_add(1))
                        .map_err(|error| error.at_index(count))?;
                    let value = T::from_xml_element_with_context(child, context)
                        .map_err(|error| error.at_index(count))?;
                    insert(&mut values, value).map_err(|error| error.at_index(count))?;
                    count += 1;
                } else {
                    match node.kind() {
                        crate::NodeKind::Comment | crate::NodeKind::ProcessingInstruction => {}
                        crate::NodeKind::Text | crate::NodeKind::CData => {
                            let text = node.string_value();
                            context
                                .observe_text(&text)
                                .map_err(|error| error.at_index(count))?;
                            if !text
                                .bytes()
                                .all(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
                            {
                                return Err(
                                    Error::mapping("unexpected sequence content").at_index(count)
                                );
                            }
                        }
                        _ => {
                            return Err(
                                Error::mapping("unexpected sequence content").at_index(count)
                            );
                        }
                    }
                }
            }
            Ok(values)
        })();
        context.leave_element();
        result
    }

    #[cfg(feature = "readwrite-dom")]
    pub(super) fn append<'a, 'v, T: ToXmlElement + 'v>(
        values: impl Iterator<Item = &'v T>,
        parent: &'a mut NodeMut<'_>,
        name: XmlName<'_>,
        item: XmlName<'_>,
        context: &mut Context,
    ) -> Result<ElementMut<'a>, Error> {
        append_with(
            values,
            parent,
            name,
            item,
            context,
            |value, parent, name, context| {
                value
                    .append_xml_element_with_context(parent, name, context)
                    .map(|_| ())
            },
        )
    }

    #[cfg(feature = "readwrite-dom")]
    pub(in crate::serialization) fn append_with<'a, I: Iterator>(
        values: I,
        parent: &'a mut NodeMut<'_>,
        name: XmlName<'_>,
        item: XmlName<'_>,
        context: &mut Context,
        mut append_value: impl FnMut(
            I::Item,
            &mut NodeMut<'_>,
            XmlName<'_>,
            &mut Context,
        ) -> Result<(), Error>,
    ) -> Result<ElementMut<'a>, Error> {
        events::validate_name(name)?;
        events::validate_name(item)?;
        context.enter_element()?;
        let result = (|| {
            let parent = parent;
            let mut elem = parent.append_element_ns(name.namespace, name.prefix, name.local)?;
            for (index, value) in values.enumerate() {
                context
                    .collection_entries(index.saturating_add(1))
                    .map_err(|error| error.at_index(index))?;
                append_value(value, &mut elem.as_node_mut(), item, context)
                    .map_err(|error| error.at_index(index))?;
            }
            Ok(elem)
        })();
        context.leave_element();
        result
    }

    #[cfg(feature = "readwrite-dom")]
    pub(super) fn write<'v, T: ToXmlElement + 'v>(
        values: impl Iterator<Item = &'v T>,
        name: XmlName<'_>,
        item: XmlName<'_>,
        out: &mut String,
        context: &mut Context,
    ) -> Result<(), Error> {
        write_with(
            values,
            name,
            item,
            out,
            context,
            ToXmlElement::write_xml_element_with_context,
        )
    }

    #[cfg(feature = "readwrite-dom")]
    pub(in crate::serialization) fn write_with<I: Iterator>(
        values: I,
        name: XmlName<'_>,
        item: XmlName<'_>,
        out: &mut String,
        context: &mut Context,
        mut write_value: impl FnMut(
            I::Item,
            XmlName<'_>,
            &mut String,
            &mut Context,
        ) -> Result<(), Error>,
    ) -> Result<(), Error> {
        events::validate_name(name)?;
        events::validate_name(item)?;
        context.enter_element()?;
        let previous_namespace = context.replace_element_namespace(name);
        let result = (|| {
            let entries = values
                .size_hint()
                .0
                .min(context.limits().collection_entries());
            if entries >= 64 {
                let additional = entries
                    .min(256)
                    .saturating_mul(16)
                    .min(context.limits().buffered_bytes().saturating_sub(out.len()));
                out.reserve(additional);
            }
            super::super::scalar::write_open(name, out, context)?;
            for (index, value) in values.enumerate() {
                context
                    .collection_entries(index.saturating_add(1))
                    .map_err(|error| error.at_index(index))?;
                write_value(value, item, out, context).map_err(|error| error.at_index(index))?;
            }
            super::super::scalar::write_close(name, out);
            Ok(())
        })();
        context.replace_default_namespace(previous_namespace);
        context.leave_element();
        result
    }

    impl<C: Input, N: ItemName> FromXmlElement for Sequence<C, N>
    where
        C::Item: FromXmlElement,
    {
        fn from_xml_element_with_context<S: Navigator + ?Sized>(
            elem: ElementRef<'_, S>,
            context: &mut Context,
        ) -> Result<Self, Error> {
            read(elem, item_name::<N>(), context).map(|value| Self {
                value,
                marker: PhantomData,
            })
        }
    }
    #[cfg(feature = "readwrite-dom")]
    impl<C: Output, N: ItemName> ToXmlElement for Sequence<C, N>
    where
        C::Item: ToXmlElement,
    {
        fn append_xml_element_with_context<'a>(
            &self,
            parent: &'a mut NodeMut<'_>,
            name: XmlName<'_>,
            context: &mut Context,
        ) -> Result<ElementMut<'a>, Error> {
            append(self.value.values(), parent, name, item_name::<N>(), context)
        }
        fn write_xml_element_with_context(
            &self,
            name: XmlName<'_>,
            out: &mut String,
            context: &mut Context,
        ) -> Result<(), Error> {
            write(self.value.values(), name, item_name::<N>(), out, context)
        }
    }
    #[cfg(feature = "readwrite-dom")]
    impl<T: ToXmlElement> ToXmlElement for [T] {
        fn append_xml_element_with_context<'a>(
            &self,
            parent: &'a mut NodeMut<'_>,
            name: XmlName<'_>,
            context: &mut Context,
        ) -> Result<ElementMut<'a>, Error> {
            append(
                self.iter(),
                parent,
                name,
                item_name::<DefaultItemName>(),
                context,
            )
        }
        fn write_xml_element_with_context(
            &self,
            name: XmlName<'_>,
            out: &mut String,
            context: &mut Context,
        ) -> Result<(), Error> {
            write(
                self.iter(),
                name,
                item_name::<DefaultItemName>(),
                out,
                context,
            )
        }
    }
}
use super::{element_state::NativeState as _, event_source::NativeSource as _};

#[cfg(all(test, feature = "readonly-dom"))]
mod dec06_regressions {
    use super::super::Limits;
    use super::*;

    #[test]
    fn dom_sequence_validates_the_requested_item_name_before_reading() {
        let document = crate::dom::ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str("<v/>"),
        )
        .expect("document");
        let root = document.document_element().expect("root");
        super::element::read::<Vec<String>, _>(
            root,
            XmlName::new("not:item"),
            &mut Context::new(Limits::default()),
        )
        .expect_err("invalid item name");
    }
}

#[cfg(test)]
mod mutation_killing_tests {
    use super::super::{DirectWriter, Limits, PathSegment};
    use super::*;
    use crate::event::Declaration;
    use crate::sink::{Sink, SinkAttr, SinkNs};
    use alloc::string::ToString as _;

    struct NoopSink;

    impl Sink for NoopSink {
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
    fn sequence_hash_distinguishes_distinct_contents() {
        use core::hash::{Hash, Hasher};

        struct FnvHasher(u64);

        impl Hasher for FnvHasher {
            fn finish(&self) -> u64 {
                self.0
            }

            fn write(&mut self, bytes: &[u8]) {
                for &byte in bytes {
                    self.0 ^= u64::from(byte);
                    self.0 = self.0.wrapping_mul(0x0100_0000_01b3);
                }
            }
        }

        let hash_of = |seq: &Sequence<Vec<u32>>| {
            let mut hasher = FnvHasher(0xcbf2_9ce4_8422_2325);
            seq.hash(&mut hasher);
            hasher.finish()
        };

        assert_ne!(
            hash_of(&Sequence::<Vec<u32>>::from(alloc::vec![1])),
            hash_of(&Sequence::<Vec<u32>>::from(alloc::vec![2]))
        );
    }

    #[test]
    fn write_sequence_validates_names_and_enforces_contextual_depth_boundaries() {
        // 1. Invalid item name fails immediately even when sequence is empty.
        let mut sink = NoopSink;
        let mut writer = DirectWriter::new(&mut sink, Limits::default());
        assert_eq!(
            super::write_sequence::<u32>(
                core::iter::empty(),
                XmlName::new("r"),
                XmlName::new("1bad"),
                &mut writer,
            )
            .expect_err("invalid item name")
            .to_string(),
            "invalid XML mapping name"
        );

        // 2. Empty sequence at exact depth 1 succeeds; at depth 0 fails BEFORE writer.start so field_error attaches path.
        let mut sink = NoopSink;
        let mut writer = DirectWriter::new(&mut sink, Limits::default().with_depth(1));
        super::write_sequence::<u32>(
            core::iter::empty(),
            XmlName::new("r"),
            XmlName::new("i"),
            &mut writer,
        )
        .expect("empty sequence fits depth 1");

        let mut sink = NoopSink;
        let mut writer = DirectWriter::new(&mut sink, Limits::default().with_depth(0));
        let err = super::write_sequence::<u32>(
            core::iter::empty(),
            XmlName::new("r"),
            XmlName::new("i"),
            &mut writer,
        )
        .expect_err("depth 0 rejects wrapper");
        assert!(matches!(
            err.cause(),
            Error::LimitExceeded {
                limit: Limit::Depth,
                maximum: 0
            }
        ));
        assert_eq!(
            writer.field_error(err, "items").path().next(),
            Some(&PathSegment::Field(String::from("items"))),
            "wrapper depth pre-check must remain contextual"
        );

        // 3. Invalid wrapper name fails in writer.start.
        let mut sink = NoopSink;
        let mut writer = DirectWriter::new(&mut sink, Limits::default().with_depth(2));
        assert_eq!(
            super::write_sequence::<u32>(
                core::iter::empty(),
                XmlName::new("1bad"),
                XmlName::new("i"),
                &mut writer,
            )
            .expect_err("invalid wrapper name")
            .to_string(),
            "invalid XML mapping name"
        );

        // 4. Non-empty sequence at exact depth 2 succeeds; at depth 1 fails BEFORE child start so Index(0) path is attached.
        let items = [7u32];
        let mut sink = NoopSink;
        let mut writer = DirectWriter::new(&mut sink, Limits::default().with_depth(2));
        super::write_sequence(
            items.iter(),
            XmlName::new("r"),
            XmlName::new("i"),
            &mut writer,
        )
        .expect("single item fits depth 2");

        let mut sink = NoopSink;
        let mut writer = DirectWriter::new(&mut sink, Limits::default().with_depth(1));
        let err = super::write_sequence(
            items.iter(),
            XmlName::new("r"),
            XmlName::new("i"),
            &mut writer,
        )
        .expect_err("depth 1 rejects item");
        assert!(matches!(
            err.cause(),
            Error::LimitExceeded {
                limit: Limit::Depth,
                maximum: 1
            }
        ));
        assert_eq!(
            err.path().next(),
            Some(&PathSegment::Index(0)),
            "item depth pre-check must attach Index(0)"
        );
    }

    #[test]
    fn write_sequence_depth_precheck_runs_before_write_direct() {
        struct NoopDirect;
        impl crate::serialization::ToXmlEvents for NoopDirect {
            fn element_source<'a>(
                &'a self,
                _name: XmlName<'a>,
            ) -> impl crate::serialization::EventSource + 'a {
                |_names: &mut crate::Interner,
                 _text: &mut String,
                 _context: &mut crate::serialization::Context| Ok(None)
            }
            fn write_direct(
                &self,
                _name: XmlName<'_>,
                _writer: &mut DirectWriter<'_>,
            ) -> Result<(), Error> {
                Ok(())
            }
        }
        let mut sink = NoopSink;
        let mut writer = DirectWriter::new(&mut sink, Limits::default().with_depth(1));
        let err = super::write_sequence(
            [NoopDirect].iter(),
            XmlName::new("r"),
            XmlName::new("i"),
            &mut writer,
        )
        .expect_err("depth pre-check rejects item before write_direct runs");
        assert!(matches!(
            err.cause(),
            Error::LimitExceeded {
                limit: Limit::Depth,
                maximum: 1
            }
        ));
        assert_eq!(err.path().next(), Some(&PathSegment::Index(0)));
    }

    #[cfg(feature = "readwrite-dom")]
    #[test]
    fn dom_sequence_write_preallocates_exact_bounded_capacity_from_size_hint() {
        struct HintOnly(usize);

        impl Iterator for HintOnly {
            type Item = u32;
            fn next(&mut self) -> Option<Self::Item> {
                None
            }
            fn size_hint(&self) -> (usize, Option<usize>) {
                (self.0, Some(self.0))
            }
        }

        let run = |hint: usize, out: &mut String, limits: Limits| {
            super::element::write_with(
                HintOnly(hint),
                XmlName::new("r"),
                XmlName::new("i"),
                out,
                &mut Context::new(limits),
                |_, _, _, _| Ok(()),
            )
            .expect("write_with succeeds");
        };

        let mut below = String::new();
        run(63, &mut below, Limits::default());
        assert!(below.capacity() < 100);

        let mut at_min = String::new();
        run(64, &mut at_min, Limits::default());
        assert_eq!(at_min.capacity(), 64 * 16);

        let mut at_cap = String::new();
        run(256, &mut at_cap, Limits::default());
        assert_eq!(at_cap.capacity(), 256 * 16);

        let mut above_cap = String::new();
        run(257, &mut above_cap, Limits::default());
        assert_eq!(above_cap.capacity(), 256 * 16);

        let mut limited_entries = String::new();
        run(
            100,
            &mut limited_entries,
            Limits::default().with_collection_entries(10),
        );
        assert!(limited_entries.capacity() < 100);

        let mut prefixed = String::from("0123456789");
        run(
            100,
            &mut prefixed,
            Limits::default().with_buffered_bytes(510),
        );
        assert_eq!(prefixed.capacity(), 510);
    }
}

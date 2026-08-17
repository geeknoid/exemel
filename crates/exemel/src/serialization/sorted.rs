use alloc::{string::String, vec::Vec};
use core::mem;

use super::value_adapter::{delegate_input, wrapper};
use super::{Context, Error, EventSource, Limit, ToXmlEvents, map, sequence};
use crate::{Interner, XmlName};

/// A wrapper that writes the entries of a map in the order of their keys.
///
/// Use it with a map that has no fixed order, such as `HashMap`, to get the same output every time.
/// The wrapper sorts by the `Ord` implementation of the key type. Plain maps keep their own output order.
/// Keys that compare equal with `Ord` are equal for the sort.
/// So for a stable output order, `Ord` must agree with key equality.
/// Input follows the rules of the wrapped map.
///
/// # Performance
///
/// Before output, the wrapper stores one pair of references for each entry, and sorting costs O(n log n).
/// The `buffered_bytes` and `collection_entries` limits bound that storage.
///
/// # Examples
///
/// ```
/// # #[cfg(feature = "std")] {
/// use std::collections::HashMap;
///
/// use exemel::model::XmlName;
/// use exemel::serialization::{SortedMap, ToXmlEvents};
///
/// let stock = SortedMap(HashMap::from([
///     (String::from("pear"), 2_u32),
///     (String::from("apple"), 5),
/// ]));
/// let xml = stock.to_xml_string(XmlName::new("stock"))?;
/// assert!(xml.contains(
///     "<stock><entry><key>apple</key><value>5</value></entry>\
///      <entry><key>pear</key><value>2</value></entry></stock>"
/// ));
/// # }
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct SortedMap<M>(pub M);

wrapper_conversions!(SortedMap<M>, 0);
wrapper_collection!([M,] SortedMap<M>, M, 0);

/// A wrapper that writes the items of a set in sorted order.
///
/// Use it with a set that has no fixed order, such as `HashSet`, to get the same output every time.
/// The wrapper sorts by the `Ord` implementation of the item type. Plain sets keep their own output order.
/// Input follows the rule of the wrapped collection for duplicate items.
///
/// # Performance
///
/// Before output, the wrapper stores one reference for each item, and sorting costs O(n log n).
/// The `buffered_bytes` and `collection_entries` limits bound that storage.
///
/// # Examples
///
/// ```
/// # #[cfg(feature = "std")] {
/// use std::collections::HashSet;
///
/// use exemel::model::XmlName;
/// use exemel::serialization::{SortedSet, ToXmlEvents};
///
/// let tags = SortedSet(HashSet::from([3_u32, 1, 2]));
/// let xml = tags.to_xml_string(XmlName::new("tags"))?;
/// assert!(xml.contains("<tags><item>1</item><item>2</item><item>3</item></tags>"));
/// # }
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct SortedSet<S>(pub S);

wrapper_conversions!(SortedSet<S>, 0);
wrapper_collection!([S,] SortedSet<S>, S, 0);

wrapper!(SortedMap);
wrapper!(SortedSet);
delegate_input!(SortedMap);
delegate_input!(SortedSet);

fn collect<T>(values: impl Iterator<Item = T>, context: &Context) -> Result<Vec<T>, Error> {
    let (minimum, _) = values.size_hint();
    let item_bytes = mem::size_of::<T>().max(
        // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "The private callers collect references or reference pairs, at least two bytes on Rust targets; max(0) and max(1) give the same item size.")]
        // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "The private callers collect references or reference pairs, at least two bytes on Rust targets; max(1) and max(2) give the same item size.")]
        1,
    );
    context.collection_entries(minimum)?;
    context
        .limits()
        .check(Limit::BufferedBytes, minimum.saturating_mul(item_bytes))?;
    let capacity_limit =
        (context.limits().buffered_bytes() / item_bytes).min(context.limits().collection_entries());
    let mut buffer = Vec::with_capacity(minimum);
    for value in values {
        let count = buffer.len().saturating_add(1);
        context.collection_entries(count)?;
        context
            .limits()
            .check(Limit::BufferedBytes, count.saturating_mul(item_bytes))?;
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Eager reserve_exact changes only spare capacity: min(capacity_limit) preserves the same checked storage bound, and every admitted value is still pushed once.")]
        if buffer.len() == buffer.capacity() {
            let capacity = buffer
                .capacity()
                .saturating_mul(
                    // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Growing by three rather than two changes only bounded spare capacity; min(capacity_limit) and the per-item checks preserve all limits and output values.")]
                    2,
                )
                .max(
                    // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "An initial capacity of two instead of one is still capped by capacity_limit; it changes no admitted element, ordering, or error.")]
                    1,
                )
                .min(capacity_limit);
            buffer.reserve_exact(capacity.saturating_sub(buffer.len()));
        }
        buffer.push(value);
    }
    Ok(buffer)
}

type MapReferences<'a, M> = Vec<(&'a <M as map::Output>::Key, &'a <M as map::Output>::Value)>;

#[cfg(test)]
mod campaign_regressions {
    use super::*;
    use crate::serialization::Limits;
    use core::iter;
    use core::slice;

    #[test]
    fn campaign_sort_reservations_stay_within_the_tighter_storage_limit() {
        let items = [0_u8; 5];
        let item_bytes = mem::size_of::<&u8>();
        for (byte_items, entry_limit, maximum_capacity) in [(5, 9, 5), (9, 5, 5), (6, 6, 6)] {
            let limits = Limits::default()
                .with_buffered_bytes(byte_items * item_bytes)
                .with_collection_entries(entry_limit);
            // A zero lower bound exercises incremental reservations.
            let values = items.iter().filter(|_| true);
            let buffer = collect(values, &Context::new(limits)).expect("five admitted references");
            assert_eq!(buffer.len(), items.len());
            assert!(
                buffer.capacity() <= maximum_capacity,
                "reservation exceeded tighter storage bound: {} > {maximum_capacity}",
                buffer.capacity()
            );
        }
    }

    #[test]
    fn campaign_empty_sort_accepts_the_unbounded_byte_limit_without_overflow() {
        let context = Context::new(Limits::default().with_buffered_bytes(usize::MAX));
        assert_eq!(
            collect(iter::empty::<&u8>(), &context)
                .expect("an empty sort does not exhaust any limit"),
            [] as [&u8; 0]
        );
    }

    #[test]
    fn dec10_incremental_sort_buffers_never_exceed_small_exact_storage_limits() {
        let values = [0_u8; 9];
        for count in 1..=values.len() {
            let limits = Limits::default()
                .with_collection_entries(count)
                .with_buffered_bytes(count * mem::size_of::<&u8>());
            let buffer = collect(
                values[..count].iter().filter(|_| true),
                &Context::new(limits),
            )
            .expect("exact reference budget");
            assert_eq!(buffer.len(), count);
            assert!(
                buffer.capacity() <= count,
                "capacity {} exceeds {count}",
                buffer.capacity()
            );
        }
    }

    #[test]
    fn dec10_late_sorting_a_short_iterator_does_not_reserve_the_entire_budget() {
        let values = [5_u8, 3, 1, 4, 2];
        let limits = Limits::default()
            .with_collection_entries(64)
            .with_buffered_bytes(1024);
        let buffer = collect(values.iter().filter(|_| true), &Context::new(limits))
            .expect("a short inexact iterator fits");
        assert_eq!(buffer, values.iter().collect::<Vec<_>>());
        assert!(
            buffer.capacity() <= values.len() * 2,
            "a short input reserved {} entries from a budget of 64",
            buffer.capacity()
        );
    }

    #[test]
    fn dec10_sorted_maps_reorder_an_explicitly_unsorted_output_iterator() {
        struct Unsorted;
        impl map::Output for Unsorted {
            type Key = u8;
            type Value = u8;
            type Iter<'a> = core::iter::Zip<slice::Iter<'a, u8>, slice::Iter<'a, u8>>;
            fn entries(&self) -> Self::Iter<'_> {
                [3, 1, 2].iter().zip([30, 10, 20].iter())
            }
        }
        let values = sorted_map(&Unsorted, &Context::new(Limits::default())).expect("sort");
        assert_eq!(values, [(&1, &10), (&2, &20), (&3, &30)]);
    }
}

fn sorted_map<'a, M: map::Output>(
    value: &'a M,
    context: &Context,
) -> Result<MapReferences<'a, M>, Error>
where
    M::Key: Ord,
{
    let mut values = collect(value.entries(), context)?;
    values.sort_unstable_by(|a, b| a.0.cmp(b.0));
    Ok(values)
}

fn sorted_set<'a, S: sequence::Output>(
    value: &'a S,
    context: &Context,
) -> Result<Vec<&'a S::Item>, Error>
where
    S::Item: Ord,
{
    let mut values = collect(value.values(), context)?;
    values.sort_unstable();
    Ok(values)
}

impl<M: map::Output> ToXmlEvents for SortedMap<M>
where
    M::Key: Ord + ToXmlEvents,
    M::Value: ToXmlEvents,
{
    fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
        let mut source = None;
        move |names: &mut Interner, text: &mut String, context: &mut Context| {
            let source = match &mut source {
                Some(source) => source,
                slot @ None => slot.insert(sequence::source_with(
                    sorted_map(&self.0, context)?.into_iter(),
                    name,
                    XmlName::new("entry"),
                    |(key, value), name| map::entry_source(key, value, name),
                )),
            };
            source.next(names, text, context)
        }
    }
}

impl<S: sequence::Output> ToXmlEvents for SortedSet<S>
where
    S::Item: Ord + ToXmlEvents,
{
    fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
        let mut source = None;
        move |names: &mut Interner, text: &mut String, context: &mut Context| {
            let source = match &mut source {
                Some(source) => source,
                slot @ None => slot.insert(sequence::source_with(
                    sorted_set(&self.0, context)?.into_iter(),
                    name,
                    XmlName::new("item"),
                    |value, name| value.element_source(name),
                )),
            };
            source.next(names, text, context)
        }
    }
}

#[cfg(feature = "readwrite-dom")]
mod element {
    use super::*;
    use crate::dom::{ElementMut, NodeMut};
    use crate::serialization::ToXmlElement;

    impl<M: map::Output> ToXmlElement for SortedMap<M>
    where
        M::Key: Ord + ToXmlElement,
        M::Value: ToXmlElement,
    {
        fn append_xml_element_with_context<'a>(
            &self,
            parent: &'a mut NodeMut<'_>,
            name: XmlName<'_>,
            context: &mut Context,
        ) -> Result<ElementMut<'a>, Error> {
            sequence::element::append_with(
                sorted_map(&self.0, context)?.into_iter(),
                parent,
                name,
                XmlName::new("entry"),
                context,
                |(key, value), parent, name, context| {
                    map::Entry { key, value }
                        .append_xml_element_with_context(parent, name, context)
                        .map(|_| ())
                },
            )
        }
        fn write_xml_element_with_context(
            &self,
            name: XmlName<'_>,
            out: &mut String,
            context: &mut Context,
        ) -> Result<(), Error> {
            sequence::element::write_with(
                sorted_map(&self.0, context)?.into_iter(),
                name,
                XmlName::new("entry"),
                out,
                context,
                |(key, value), name, out, context| {
                    map::Entry { key, value }.write_xml_element_with_context(name, out, context)
                },
            )
        }
    }

    impl<S: sequence::Output> ToXmlElement for SortedSet<S>
    where
        S::Item: Ord + ToXmlElement,
    {
        fn append_xml_element_with_context<'a>(
            &self,
            parent: &'a mut NodeMut<'_>,
            name: XmlName<'_>,
            context: &mut Context,
        ) -> Result<ElementMut<'a>, Error> {
            sequence::element::append_with(
                sorted_set(&self.0, context)?.into_iter(),
                parent,
                name,
                XmlName::new("item"),
                context,
                |value, parent, name, context| {
                    value
                        .append_xml_element_with_context(parent, name, context)
                        .map(|_| ())
                },
            )
        }
        fn write_xml_element_with_context(
            &self,
            name: XmlName<'_>,
            out: &mut String,
            context: &mut Context,
        ) -> Result<(), Error> {
            sequence::element::write_with(
                sorted_set(&self.0, context)?.into_iter(),
                name,
                XmlName::new("item"),
                out,
                context,
                ToXmlElement::write_xml_element_with_context,
            )
        }
    }
}
use super::event_source::NativeSource as _;

#[cfg(test)]
mod tests {
    use super::{Context, Error, Limit, collect};
    use crate::serialization::Limits;

    #[test]
    fn collecting_an_inexact_iterator_grows_without_losing_items_or_limits() -> Result<(), Error> {
        let limits = Limits::default()
            .with_collection_entries(2)
            .with_buffered_bytes(2 * size_of::<u32>());
        let values = || (0u32..4).filter(|n| n % 2 == 1);
        assert_eq!(collect(values(), &Context::new(limits))?, [1, 3]);
        assert!(matches!(
            collect(values(), &Context::new(limits.with_collection_entries(1))),
            Err(Error::LimitExceeded {
                limit: Limit::CollectionEntries,
                maximum: 1
            }),
        ));
        assert!(matches!(
            collect(values(), &Context::new(limits.with_buffered_bytes(size_of::<u32>()))),
            Err(Error::LimitExceeded { limit: Limit::BufferedBytes, maximum }) if maximum == size_of::<u32>(),
        ));
        Ok(())
    }
}

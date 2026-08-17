use alloc::{
    collections::{BTreeMap, btree_map},
    string::String,
    vec::Vec,
};
#[cfg(feature = "std")]
use core::hash::{BuildHasher, Hash};
use core::marker::PhantomData;
#[cfg(feature = "std")]
use std::collections::{HashMap, hash_map};

use super::derive_support::events;
use super::{
    Context, ElementState, Error, EventSource, FromXmlEvents, Limit, ToXmlEvents, sequence,
};
use crate::{Interner, XmlEvent, XmlName};

pub(super) trait Input: Sized {
    type Key;
    type Value;
    fn empty() -> Self;
    fn insert_entry(&mut self, key: Self::Key, value: Self::Value) -> Result<(), Error>;
}

pub(super) trait Output {
    type Key;
    type Value;
    type Iter<'a>: Iterator<Item = (&'a Self::Key, &'a Self::Value)>
    where
        Self: 'a;
    fn entries(&self) -> Self::Iter<'_>;
}

impl<M: Output + ?Sized> Output for &M {
    type Key = M::Key;
    type Value = M::Value;
    type Iter<'a>
        = M::Iter<'a>
    where
        Self: 'a;
    fn entries(&self) -> Self::Iter<'_> {
        M::entries(self)
    }
}

impl<K: Ord, V> Input for BTreeMap<K, V> {
    type Key = K;
    type Value = V;
    // #[gamma::skip(fn_value.empty_collection, tag = "equivalent", reason = "Self is BTreeMap here, so the replacement BTreeMap::new is the identical constructor.")]
    fn empty() -> Self {
        Self::new()
    }
    fn insert_entry(&mut self, key: K, value: V) -> Result<(), Error> {
        match self.entry(key) {
            btree_map::Entry::Vacant(entry) => {
                entry.insert(value);
                Ok(())
            }
            btree_map::Entry::Occupied(_) => {
                Err(Error::mapping("duplicate map key").at_field("key"))
            }
        }
    }
}

impl<K, V> Output for BTreeMap<K, V> {
    type Key = K;
    type Value = V;
    type Iter<'a>
        = btree_map::Iter<'a, K, V>
    where
        Self: 'a;
    fn entries(&self) -> Self::Iter<'_> {
        self.iter()
    }
}

#[cfg(feature = "std")]
impl<K: Eq + Hash, V, S: BuildHasher + Default> Input for HashMap<K, V, S> {
    type Key = K;
    type Value = V;
    // #[gamma::skip(fn_value.empty_collection, tag = "equivalent", reason = "HashMap::default is implemented as with_hasher(Default::default()), including the same single S::default call.")]
    fn empty() -> Self {
        Self::with_hasher(S::default())
    }
    fn insert_entry(&mut self, key: K, value: V) -> Result<(), Error> {
        match self.entry(key) {
            hash_map::Entry::Vacant(entry) => {
                entry.insert(value);
                Ok(())
            }
            hash_map::Entry::Occupied(_) => {
                Err(Error::mapping("duplicate map key").at_field("key"))
            }
        }
    }
}

#[cfg(feature = "std")]
impl<K, V, S> Output for HashMap<K, V, S> {
    type Key = K;
    type Value = V;
    type Iter<'a>
        = hash_map::Iter<'a, K, V>
    where
        Self: 'a;
    fn entries(&self) -> Self::Iter<'_> {
        self.iter()
    }
}

pub(super) trait EntryValue {
    type Key;
    type Value;
    fn into_pair(self) -> (Self::Key, Self::Value);
}

struct Entries<M, E> {
    map: M,
    marker: PhantomData<fn() -> E>,
}

impl<M: Input, E: EntryValue<Key = M::Key, Value = M::Value>> sequence::Input for Entries<M, E> {
    type Item = E;
    fn empty() -> Self {
        Self {
            map: M::empty(),
            marker: PhantomData,
        }
    }
    fn insert_value(&mut self, value: E) -> Result<(), Error> {
        let (key, value) = value.into_pair();
        self.map.insert_entry(key, value)
    }
}

pub(super) fn state<M: Input, E>() -> impl ElementState<M>
where
    E: EntryValue<Key = M::Key, Value = M::Value> + FromXmlEvents,
{
    let mut state = sequence::state::<Entries<M, E>>(XmlName::new("entry"));
    move |event: &XmlEvent<'_>, names: &Interner, context: &mut Context| {
        state
            .push(event, names, context)
            .map(|value| value.map(|entries| entries.map))
    }
}

pub(super) struct Entry<K, V> {
    pub(super) key: K,
    pub(super) value: V,
}

impl<K, V> EntryValue for Entry<K, V> {
    type Key = K;
    type Value = V;
    fn into_pair(self) -> (K, V) {
        (self.key, self.value)
    }
}

pub(super) fn missing(name: &str) -> Error {
    Error::MissingField(String::from(name)).at_field(name)
}

impl<K: FromXmlEvents, V: FromXmlEvents> FromXmlEvents for Entry<K, V> {
    fn element_state() -> impl ElementState<Self> {
        let mut started = false;
        let mut key = None;
        let mut value = None;
        let mut key_state = None;
        let mut value_state = None;
        move |event: &XmlEvent<'_>, names: &Interner, context: &mut Context| {
            if !started {
                events::reject_nil(event, names)?;
                if !matches!(event, XmlEvent::StartElement { .. }) {
                    return Err(Error::mapping("expected map entry"));
                }
                started = true;
                return Ok(None);
            }
            if key_state.is_none() && value_state.is_none() {
                if super::option::insignificant(event) {
                    return Ok(None);
                }
                match event {
                    XmlEvent::StartElement { expanded, .. }
                        if events::matches_name(names, *expanded, "key", None) =>
                    {
                        if key.is_some() {
                            return Err(Error::DuplicateField(String::from("key")).at_field("key"));
                        }
                        key_state = Some(K::element_state());
                    }
                    XmlEvent::StartElement { expanded, .. }
                        if events::matches_name(names, *expanded, "value", None) =>
                    {
                        if value.is_some() {
                            return Err(
                                Error::DuplicateField(String::from("value")).at_field("value")
                            );
                        }
                        value_state = Some(V::element_state());
                    }
                    XmlEvent::EndElement { .. } => {
                        return Ok(Some(Self {
                            key: key.take().ok_or_else(|| missing("key"))?,
                            value: value.take().ok_or_else(|| missing("value"))?,
                        }));
                    }
                    _ => return Err(Error::mapping("map entry requires key and value children")),
                }
            }
            if let Some(state) = &mut key_state {
                if let Some(decoded) = state
                    .push(event, names, context)
                    .map_err(|error| error.at_field("key"))?
                {
                    key = Some(decoded);
                    key_state = None;
                }
            } else if let Some(state) = &mut value_state
                && let Some(decoded) = state
                    .push(event, names, context)
                    .map_err(|error| error.at_field("value"))?
            {
                value = Some(decoded);
                value_state = None;
            }
            Ok(None)
        }
    }
}

pub(super) fn entry_source<'a, K: ToXmlEvents, V: ToXmlEvents>(
    key: &'a K,
    value: &'a V,
    name: XmlName<'a>,
) -> impl EventSource + 'a {
    let mut phase = 0;
    let mut key_source = None;
    let mut value_source = None;
    move |names: &mut Interner, text: &mut String, context: &mut Context| {
        if phase == 0 {
            context
                .limits()
                .check(Limit::Depth, context.depth().saturating_add(1))?;
            phase = 1;
            return events::start(name, Vec::new(), names).map(Some);
        }
        if phase == 1 {
            if key_source.is_none() {
                context
                    .limits()
                    .check(Limit::Depth, context.depth().saturating_add(1))
                    .map_err(|error| error.at_field("key"))?;
                key_source = Some(key.element_source(XmlName::new("key")));
            }
            if let Some(source) = &mut key_source
                && let Some(event) = source
                    .next(names, text, context)
                    .map_err(|error| error.at_field("key"))?
            {
                return Ok(Some(event));
            }
            key_source = None;
            phase = 2;
        }
        if phase == 2 {
            // The key element closed at this depth, so the key's depth check covers the value.
            let source =
                value_source.get_or_insert_with(|| value.element_source(XmlName::new("value")));
            if let Some(event) = source
                .next(names, text, context)
                .map_err(|error| error.at_field("value"))?
            {
                return Ok(Some(event));
            }
            phase = 3;
        }
        if phase == 3 {
            // #[gamma::skip(literal.int_to_zero, tag = "timeout", reason = "Resetting the completed entry to phase zero re-emits it indefinitely.")]
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Every phase above three follows the same exhausted-source path and returns no more events.")]
            phase = 4;
            return events::end(name, names).map(Some);
        }
        Ok(None)
    }
}

macro_rules! mappings {
    ($ty:ty; $($generic:ident),+) => {
        impl<$($generic),+> FromXmlEvents for $ty
        where Self: Input<Key = K, Value = V>, K: FromXmlEvents, V: FromXmlEvents {
            fn element_state() -> impl ElementState<Self> { state::<Self, Entry<K, V>>() }
        }
        impl<$($generic),+> ToXmlEvents for $ty
        where K: ToXmlEvents, V: ToXmlEvents {
            fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
                sequence::source_with(self.entries(), name, XmlName::new("entry"), |(key, value), name| entry_source(key, value, name))
            }
        }
        #[cfg(feature = "dom")]
        impl<$($generic),+> super::FromXmlElement for $ty
        where Self: Input<Key = K, Value = V>, K: super::FromXmlElement, V: super::FromXmlElement {
            fn from_xml_element_with_context<S: crate::dom::Navigator + ?Sized>(
                elem: crate::dom::ElementRef<'_, S>, context: &mut Context,
            ) -> Result<Self, Error> {
                element::read::<Self, Entry<K, V>, S>(elem, context)
            }
        }
        #[cfg(feature = "readwrite-dom")]
        impl<$($generic),+> super::ToXmlElement for $ty
        where K: super::ToXmlElement, V: super::ToXmlElement {
            fn append_xml_element_with_context<'a>(
                &self, parent: &'a mut crate::dom::NodeMut<'_>, name: XmlName<'_>, context: &mut Context,
            ) -> Result<crate::dom::ElementMut<'a>, Error> {
                sequence::element::append_with(self.entries(), parent, name, XmlName::new("entry"), context,
                    |(key, value), parent, name, context| Entry { key, value }.append_xml_element_with_context(parent, name, context).map(|_| ()))
            }
            fn write_xml_element_with_context(&self, name: XmlName<'_>, out: &mut String, context: &mut Context) -> Result<(), Error> {
                sequence::element::write_with(self.entries(), name, XmlName::new("entry"), out, context,
                    |(key, value), name, out, context| Entry { key, value }.write_xml_element_with_context(name, out, context))
            }
        }
    };
}

mappings!(BTreeMap<K, V>; K, V);
#[cfg(feature = "std")]
mappings!(HashMap<K, V, H>; K, V, H);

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

    pub(in crate::serialization) fn read<M: Input, E, S: Navigator + ?Sized>(
        elem: ElementRef<'_, S>,
        context: &mut Context,
    ) -> Result<M, Error>
    where
        E: EntryValue<Key = M::Key, Value = M::Value> + FromXmlElement,
    {
        sequence::element::read::<Entries<M, E>, S>(elem, XmlName::new("entry"), context)
            .map(|entries| entries.map)
    }

    pub(in crate::serialization) fn children<'a, S: Navigator + ?Sized>(
        elem: ElementRef<'a, S>,
        context: &mut Context,
    ) -> Result<[Option<ElementRef<'a, S>>; 2], Error> {
        let mut key = None;
        let mut value = None;
        for node in elem.as_node().children() {
            if let Some(child) = node.as_element() {
                let slot = match (child.local_name(), child.namespace_uri()) {
                    ("key", None) => &mut key,
                    ("value", None) => &mut value,
                    _ => return Err(Error::mapping("map entry requires key and value children")),
                };
                if slot.replace(child).is_some() {
                    return Err(Error::DuplicateField(String::from(child.local_name()))
                        .at_field(child.local_name()));
                }
            } else {
                match node.kind() {
                    crate::NodeKind::Comment | crate::NodeKind::ProcessingInstruction => {}
                    crate::NodeKind::Text | crate::NodeKind::CData => {
                        let text = node.string_value();
                        context.observe_text(&text)?;
                        if !text
                            .bytes()
                            .all(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
                        {
                            return Err(Error::mapping("unexpected map entry content"));
                        }
                    }
                    _ => return Err(Error::mapping("unexpected map entry content")),
                }
            }
        }
        Ok([key, value])
    }

    impl<K: FromXmlElement, V: FromXmlElement> FromXmlElement for Entry<K, V> {
        fn from_xml_element_with_context<S: Navigator + ?Sized>(
            elem: ElementRef<'_, S>,
            context: &mut Context,
        ) -> Result<Self, Error> {
            dom::reject_nil_with_context(elem, context)?;
            context.enter_element()?;
            let result = (|| {
                let [key, value] = children(elem, context)?;
                Ok(Self {
                    key: K::from_xml_element_with_context(
                        key.ok_or_else(|| missing("key"))?,
                        context,
                    )
                    .map_err(|error| error.at_field("key"))?,
                    value: V::from_xml_element_with_context(
                        value.ok_or_else(|| missing("value"))?,
                        context,
                    )
                    .map_err(|error| error.at_field("value"))?,
                })
            })();
            context.leave_element();
            result
        }
    }

    #[cfg(feature = "readwrite-dom")]
    impl<K: ToXmlElement, V: ToXmlElement> ToXmlElement for Entry<K, V> {
        fn append_xml_element_with_context<'a>(
            &self,
            parent: &'a mut NodeMut<'_>,
            name: XmlName<'_>,
            context: &mut Context,
        ) -> Result<ElementMut<'a>, Error> {
            events::validate_name(name)?;
            context.enter_element()?;
            let result = (|| {
                let parent = parent;
                let mut elem = parent.append_element_ns(name.namespace, name.prefix, name.local)?;
                self.key
                    .append_xml_element_with_context(
                        &mut elem.as_node_mut(),
                        XmlName::new("key"),
                        context,
                    )
                    .map_err(|error| error.at_field("key"))?;
                self.value
                    .append_xml_element_with_context(
                        &mut elem.as_node_mut(),
                        XmlName::new("value"),
                        context,
                    )
                    .map_err(|error| error.at_field("value"))?;
                Ok(elem)
            })();
            context.leave_element();
            result
        }
        fn write_xml_element_with_context(
            &self,
            name: XmlName<'_>,
            out: &mut String,
            context: &mut Context,
        ) -> Result<(), Error> {
            events::validate_name(name)?;
            context.enter_element()?;
            let previous_namespace = context.replace_element_namespace(name);
            let result = (|| {
                super::super::scalar::write_open(name, out, context)?;
                self.key
                    .write_xml_element_with_context(XmlName::new("key"), out, context)
                    .map_err(|error| error.at_field("key"))?;
                self.value
                    .write_xml_element_with_context(XmlName::new("value"), out, context)
                    .map_err(|error| error.at_field("value"))?;
                super::super::scalar::write_close(name, out);
                Ok(())
            })();
            context.replace_default_namespace(previous_namespace);
            context.leave_element();
            result
        }
    }
}
use super::{element_state::NativeState as _, event_source::NativeSource as _};

#[cfg(test)]
mod tests {
    use alloc::string::{String, ToString};
    use alloc::vec::Vec;

    use super::{Entry, entry_source};
    use crate::serialization::element_state::NativeState as _;
    use crate::serialization::event_source::NativeSource as _;
    use crate::serialization::{
        Context, Error, EventContext, EventSource, FromXmlEvents, Limit, Limits, PathSegment,
        PublicSource, ToXmlEvents,
    };
    use crate::{Interner, XmlEvent, XmlName};
    #[cfg(feature = "std")]
    use core::cell::Cell;

    #[cfg(feature = "readwrite-dom")]
    #[test]
    fn zero_campaign_entry_restores_its_parent_namespace_after_success_and_error() {
        use crate::serialization::ToXmlElement;

        for fail in [false, true] {
            let mut context = Context::new(Limits::default());
            context.replace_default_namespace(true);
            let entry = Entry {
                key: if fail { "\0" } else { "key" },
                value: "value",
            };
            let mut out = String::new();
            let result =
                entry.write_xml_element_with_context(XmlName::new("entry"), &mut out, &mut context);
            assert_eq!(result.is_err(), fail);
            assert!(context.has_default_namespace());
            assert_eq!(context.depth(), 0);
            if !fail {
                assert!(out.contains("<key xmlns=\"\">key</key>"));
                assert!(out.ends_with("</entry>"));
            }
        }
    }

    struct BareKey;

    impl ToXmlEvents for BareKey {
        fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
            let mut phase = 0;
            #[cfg(feature = "std")]
            let probe = DropProbe;
            PublicSource::new(move |context: &mut EventContext<'_>| {
                #[cfg(feature = "std")]
                let _probe = &probe;
                phase += 1;
                match phase {
                    1 => context.start(name, Vec::new()).map(Some),
                    2 => context.end(name).map(Some),
                    _ => Ok(None),
                }
            })
        }
    }

    #[test]
    fn duplicate_entry_fields_keep_their_original_names_and_paths() {
        for (xml, field) in [
            (
                "<entry><key>a</key><key>b</key><value>1</value></entry>",
                "key",
            ),
            (
                "<entry><key>a</key><value>1</value><value>2</value></entry>",
                "value",
            ),
        ] {
            let error = Entry::<String, u32>::from_xml_str(xml)
                .err()
                .expect("duplicate field");
            assert!(matches!(error.cause(), Error::DuplicateField(name) if name == field));
            assert_eq!(
                error.path().cloned().collect::<Vec<_>>(),
                [PathSegment::Field(field.into())]
            );
        }
    }

    #[test]
    fn entry_states_reject_unclaimed_children_and_non_whitespace_text() {
        for xml in [
            "<entry><extra>1</extra><key>a</key></entry>",
            "<entry>unexpected<key>a</key><value>1</value></entry>",
        ] {
            let error = Entry::<String, u32>::from_xml_str(xml)
                .err()
                .expect("unclaimed content");
            assert_eq!(
                error.to_string(),
                "map entry requires key and value children"
            );
        }
    }

    #[test]
    fn entry_sources_check_root_and_key_depth_before_calling_custom_sources() {
        let key = BareKey;
        let value = 1u32;
        for maximum in [0, 1] {
            let mut context = Context::new(Limits::default().with_depth(maximum));
            let mut names = Interner::new();
            let mut text = String::new();
            let mut source = entry_source(&key, &value, XmlName::new("entry"));
            let result = source.next(&mut names, &mut text, &mut context);
            if maximum == 0 {
                assert!(matches!(
                    result.expect_err("root depth").cause(),
                    Error::LimitExceeded {
                        limit: Limit::Depth,
                        maximum: 0
                    }
                ));
            } else {
                assert!(matches!(
                    result.expect("root"),
                    Some(XmlEvent::StartElement { .. })
                ));
                context.enter_element().expect("observe root");
                let error = source
                    .next(&mut names, &mut text, &mut context)
                    .expect_err("key depth");
                assert!(matches!(
                    error.cause(),
                    Error::LimitExceeded {
                        limit: Limit::Depth,
                        maximum: 1
                    }
                ));
                assert_eq!(
                    error.path().cloned().collect::<Vec<_>>(),
                    [PathSegment::Field("key".into())]
                );
            }
        }
    }

    #[cfg(feature = "std")]
    std::thread_local! {
        static RELEASES: Cell<usize> = const { Cell::new(0) };
    }

    #[cfg(feature = "std")]
    struct DropProbe;

    #[cfg(feature = "std")]
    impl Drop for DropProbe {
        fn drop(&mut self) {
            RELEASES.with(|count| count.set(count.get() + 1));
        }
    }

    #[cfg(feature = "std")]
    #[test]
    fn completed_key_sources_are_released_before_the_value_starts() {
        RELEASES.with(|count| count.set(0));
        let key = BareKey;
        let value = 1u32;
        let mut context = Context::new(Limits::default());
        let mut names = Interner::new();
        let mut text = String::new();
        let mut source = entry_source(&key, &value, XmlName::new("entry"));
        for _ in 0..3 {
            source
                .next(&mut names, &mut text, &mut context)
                .expect("header or key")
                .expect("event");
            assert_eq!(RELEASES.with(Cell::get), 0);
        }
        let event = source
            .next(&mut names, &mut text, &mut context)
            .expect("value")
            .expect("event");
        assert!(
            matches!(event, XmlEvent::StartElement { name, .. } if names.resolve(name.local) == "value")
        );
        assert_eq!(RELEASES.with(Cell::get), 1);
    }

    #[test]
    fn entries_must_start_with_an_element() {
        let mut context = Context::new(Limits::default());
        let names = Interner::new();
        let error = <Entry<String, String> as FromXmlEvents>::element_state()
            .push(&XmlEvent::EndDocument, &names, &mut context)
            .err();
        assert_eq!(
            error.map(|error| error.to_string()).as_deref(),
            Some("expected map entry")
        );
    }
}

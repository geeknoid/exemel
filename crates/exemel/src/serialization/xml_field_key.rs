//! Map keys used as names of flattened child elements.

use super::field_routing::{
    FieldKind, FieldName, FromXmlEventsFields, ToXmlEventsFields, reserved,
};
use core::mem;

use super::{
    Context, ElementState, Error, EventSource, FromXmlEvents, Limit, OwnedName, ToXmlEvents,
};
use crate::{Interner, XmlEvent, XmlName};
use alloc::{collections::BTreeMap, string::String, vec::Vec};

/// A map key type that converts to and from an XML element name.
///
/// A flattened map field, `#[xml(flatten)]`, uses the key of each entry as the name of a child element.
/// The library implements the trait for `String` and [`OwnedName`](super::OwnedName).
/// A `String` key accepts only names without a namespace. Use `OwnedName` for namespaced names.
/// Implement the trait to use your own key type.
///
/// # Examples
///
/// ```
/// # #[cfg(feature = "derive")] {
/// use std::collections::BTreeMap;
///
/// use exemel::model::XmlName;
/// use exemel::serialization::{Error, FromXmlEvents, ToXmlEvents, XmlFieldKey};
///
/// #[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
/// enum Channel {
///     Red,
///     Green,
/// }
///
/// impl XmlFieldKey for Channel {
///     fn from_xml_field_name(name: XmlName<'_>) -> Result<Self, Error> {
///         match (name.namespace, name.local) {
///             (None, "red") => Ok(Self::Red),
///             (None, "green") => Ok(Self::Green),
///             _ => Err(Error::mapping("unknown channel")),
///         }
///     }
///
///     fn xml_field_name(&self) -> XmlName<'_> {
///         XmlName::new(match self {
///             Self::Red => "red",
///             Self::Green => "green",
///         })
///     }
/// }
///
/// #[derive(FromXmlEvents, ToXmlEvents)]
/// # #[xml(crate = "exemel")]
/// struct Pixel {
///     #[xml(flatten)]
///     channels: BTreeMap<Channel, u8>,
/// }
///
/// let pixel = Pixel::from_xml_str("<pixel><red>255</red><green>8</green></pixel>")?;
/// assert_eq!(pixel.channels[&Channel::Green], 8);
/// let xml = pixel.to_xml_string(XmlName::new("pixel"))?;
/// assert!(xml.contains("<pixel><red>255</red><green>8</green></pixel>"));
/// assert!(Pixel::from_xml_str("<pixel><blue>1</blue></pixel>").is_err());
/// # }
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
pub trait XmlFieldKey: Sized {
    /// Creates a key from an XML name, without loss of the namespace.
    ///
    /// # Errors
    ///
    /// Returns an error if the key type cannot hold the name.
    fn from_xml_field_name(name: XmlName<'_>) -> Result<Self, Error>;
    /// Returns the XML name of this key.
    fn xml_field_name(&self) -> XmlName<'_>;
}

impl XmlFieldKey for String {
    fn from_xml_field_name(name: XmlName<'_>) -> Result<Self, Error> {
        if name.namespace.is_some() {
            return Err(Error::mapping(
                "namespaced flattened map keys require OwnedName",
            ));
        }
        Ok(Self::from(name.local))
    }
    fn xml_field_name(&self) -> XmlName<'_> {
        XmlName::new(self)
    }
}
impl XmlFieldKey for OwnedName {
    fn from_xml_field_name(name: XmlName<'_>) -> Result<Self, Error> {
        Ok(Self::new(name))
    }
    fn xml_field_name(&self) -> XmlName<'_> {
        self.as_name()
    }
}

fn check_key(name: XmlName<'_>, context: &Context) -> Result<(), Error> {
    context.limits().check(
        Limit::ScalarBytes,
        name.local
            .len()
            // #[gamma::skip(literal.int_increment, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
            .saturating_add(name.namespace.map_or(0, str::len))
            .saturating_add(name.prefix.map_or(0, str::len)),
    )?;
    super::derive_support::events::validate_name(name)
}

#[cfg(test)]
mod dec10_regressions {
    use super::*;

    #[test]
    fn dec10_field_map_keys_charge_only_present_name_components() {
        let context = Context::new(super::super::Limits::default().with_scalar_bytes(1));
        check_key(XmlName::new("a"), &context).expect("one local byte and no namespace or prefix");
        assert!(
            check_key(XmlName::new("ab"), &context).is_err(),
            "a second local byte exceeds the same budget"
        );
    }
}

fn state<K: XmlFieldKey, V: FromXmlEvents, M: Default>(
    contains: impl Fn(&M, &K) -> bool,
    insert: impl Fn(&mut M, K, V) -> Option<V>,
) -> impl ElementState<M> {
    let mut map = M::default();
    let mut started = false;
    let mut active = None;
    let mut index = 0usize;
    move |event: &XmlEvent<'_>, names: &Interner, context: &mut Context| {
        if !started {
            if !matches!(event, XmlEvent::StartElement { .. }) {
                return Err(Error::mapping("expected flattened map root"));
            }
            started = true;
            return Ok(None);
        }
        if active.is_none() {
            let XmlEvent::StartElement { name, expanded, .. } = event else {
                return if matches!(event, XmlEvent::EndElement { .. }) {
                    Ok(Some(mem::take(&mut map)))
                } else {
                    Err(Error::mapping("flattened map requires child elements"))
                };
            };
            context.collection_entries(index.saturating_add(1))?;
            let name = XmlName {
                local: names.resolve(expanded.local),
                namespace: expanded.namespace.map(|uri| names.resolve(uri)),
                prefix: name.prefix.map(|prefix| names.resolve(prefix)),
            };
            check_key(name, context)?;
            let value = K::from_xml_field_name(name).map_err(|error| error.at_index(index))?;
            if contains(&map, &value) {
                return Err(Error::mapping("duplicate flattened map key").at_index(index));
            }
            active = Some((value, V::element_state()));
        }
        if let Some((_, state)) = active.as_mut()
            && let Some(value) = super::element_state::push_raw(state, event, names, context)
                .map_err(|error| error.at_index(index))?
            && let Some((key, _)) = active.take()
        {
            insert(&mut map, key, value);
            index += 1;
        }
        Ok(None)
    }
}

fn source<'a, K: XmlFieldKey + 'a, V: ToXmlEvents + 'a>(
    mut entries: impl Iterator<Item = (&'a K, &'a V)> + 'a,
    name: XmlName<'a>,
) -> impl EventSource + 'a {
    let mut stage = 0;
    let mut index = 0usize;
    let mut active = None;
    move |names: &mut Interner, text: &mut String, context: &mut Context| {
        if stage == 0 {
            stage = 1;
            return super::derive_support::events::start(name, Vec::new(), names).map(Some);
        }
        loop {
            if let Some(source) = active.as_mut() {
                if let Some(event) = super::event_source::next_raw(source, names, text, context)
                    .map_err(|error| error.at_index(index - 1))?
                {
                    return Ok(Some(event));
                }
                active = None;
            }
            if stage == 1 {
                if let Some((key, value)) = entries.next() {
                    context.collection_entries(index.saturating_add(1))?;
                    check_key(key.xml_field_name(), context)?;
                    active = Some(value.element_source(key.xml_field_name()));
                    index += 1;
                    continue;
                }
                stage =
                    // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Stages two and three are terminal; only stage one fetches further entries.")]
                    2;
                return super::derive_support::events::end(name, names).map(Some);
            }
            return Ok(None);
        }
    }
}

#[cfg(test)]
mod dec06_regressions {
    use super::super::{Limits, element_state::NativeState as _, event_source::NativeSource as _};
    use super::*;
    use alloc::{rc::Rc, string::ToString, vec};
    use core::cell::Cell;

    fn mapping() -> impl ElementState<BTreeMap<String, String>> {
        state(
            |map: &BTreeMap<String, String>, key: &String| map.contains_key(key),
            BTreeMap::insert,
        )
    }

    #[test]
    fn flattened_map_entry_limits_indices_key_validation_and_duplicates_are_exact() {
        let mut names = Interner::new();
        for maximum in [1, 2] {
            let mut context = Context::new(Limits::default().with_collection_entries(maximum));
            let mut state = mapping();
            let root =
                super::super::derive_support::events::start(XmlName::new("v"), vec![], &mut names)
                    .expect("root");
            state.push(&root, &names, &mut context).expect("wrapper");
            for (index, key) in ["a", "b"].into_iter().enumerate() {
                let start = super::super::derive_support::events::start(
                    XmlName::new(key),
                    vec![],
                    &mut names,
                )
                .expect("child");
                let result = state.push(&start, &names, &mut context);
                if maximum == 1 && index == 1 {
                    assert!(result.is_err());
                    break;
                }
                result.expect("entry admitted");
                state
                    .push(&XmlEvent::Text("value".into()), &names, &mut context)
                    .expect("value");
                let end = super::super::derive_support::events::end(XmlName::new(key), &mut names)
                    .expect("end");
                state.push(&end, &names, &mut context).expect("entry end");
            }
        }
        let mut context = Context::new(Limits::default());
        let root =
            super::super::derive_support::events::start(XmlName::new("v"), vec![], &mut names)
                .expect("root");
        let child =
            super::super::derive_support::events::start(XmlName::new("a"), vec![], &mut names)
                .expect("child");
        let end =
            super::super::derive_support::events::end(XmlName::new("a"), &mut names).expect("end");
        let mut state = mapping();
        for event in [&root, &child, &XmlEvent::Text("value".into()), &end] {
            state
                .push(event, &names, &mut context)
                .expect("first entry");
        }
        assert_eq!(
            state
                .push(&child, &names, &mut context)
                .expect_err("duplicate")
                .to_string(),
            "[1]: duplicate flattened map key"
        );
        let mut state = mapping();
        state.push(&root, &names, &mut context).expect("root");
        let local = names.intern("bad:name");
        let invalid = XmlEvent::StartElement {
            name: crate::QName::local(local),
            expanded: crate::ExpandedName::no_namespace(local),
            attributes: vec![],
            namespaces: vec![],
            empty: false,
        };
        state
            .push(&invalid, &names, &mut context)
            .expect_err("invalid map key");
    }

    #[test]
    fn flattened_map_output_limits_and_exhausted_source_drop_are_exact() {
        struct Value(Rc<Cell<usize>>);
        struct Guard(Rc<Cell<usize>>);
        impl Drop for Guard {
            fn drop(&mut self) {
                self.0.set(self.0.get() + 1);
            }
        }
        impl ToXmlEvents for Value {
            fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
                let guard = Guard(Rc::clone(&self.0));
                let mut phase = 0;
                move |names: &mut Interner, _: &mut String, _: &mut Context| {
                    let _ = &guard;
                    let event = match phase {
                        0 => super::super::derive_support::events::start(name, vec![], names)
                            .map(Some),
                        1 => super::super::derive_support::events::end(name, names).map(Some),
                        _ => Ok(None),
                    };
                    phase += 1;
                    event
                }
            }
        }
        let drops = Rc::new(Cell::new(0));
        let entries = [
            (String::from("a"), Value(Rc::clone(&drops))),
            (String::from("b"), Value(Rc::clone(&drops))),
        ];
        for maximum in [0, 1, 2] {
            let mut source = source(
                entries.iter().map(|(key, value)| (key, value)),
                XmlName::new("v"),
            );
            let mut names = Interner::new();
            let mut context = Context::new(Limits::default().with_collection_entries(maximum));
            let mut text = String::new();
            source
                .next(&mut names, &mut text, &mut context)
                .expect("root");
            for index in 0..2 {
                let result = source.next(&mut names, &mut text, &mut context);
                if index == maximum {
                    assert!(result.is_err());
                    break;
                }
                result.expect("child root");
                source
                    .next(&mut names, &mut text, &mut context)
                    .expect("child end");
            }
        }
        drops.set(0);
        let mut source = source(
            entries[..1].iter().map(|(key, value)| (key, value)),
            XmlName::new("v"),
        );
        let mut names = Interner::new();
        let mut context = Context::new(Limits::default());
        let mut text = String::new();
        for _ in 0..4 {
            source
                .next(&mut names, &mut text, &mut context)
                .expect("event");
        }
        assert_eq!(drops.get(), 1);
    }
}

fn validate<'a, K: XmlFieldKey + 'a>(
    keys: impl Iterator<Item = &'a K>,
    names: &[FieldName],
) -> Result<(), Error> {
    for key in keys {
        if reserved(names, FieldKind::Element, key.xml_field_name()) {
            return Err(Error::mapping(
                "flattened map key collides with a known field",
            ));
        }
    }
    Ok(())
}

macro_rules! mappings{
    ($map:ident $(,$extra:ident)* ; read [$($read:tt)*] write [$($write:tt)*])=>{
        impl<K,V,$($extra,)*> FromXmlEventsFields for $map<K,V,$($extra,)*>
        where K:XmlFieldKey,V:FromXmlEvents,$($read)*{
            const NAMES:&'static[FieldName]=&[FieldName::CatchAll(FieldKind::Element)];
            fn fields_state()->impl ElementState<Self>{state(Self::contains_key,Self::insert)}
        }
        impl<K,V,$($extra,)*> ToXmlEventsFields for $map<K,V,$($extra,)*>
        where K:XmlFieldKey,V:ToXmlEvents,$($write)*{
            const NAMES:&'static[FieldName]=&[FieldName::CatchAll(FieldKind::Element)];
            fn validate_fields(&self,names:&[FieldName])->Result<(),Error>{validate(self.keys(),names)}
            fn fields_source<'a>(&'a self,name:XmlName<'a>)->impl EventSource+'a{source(self.iter(),name)}
        }
        #[cfg(feature = "dom")]
        impl<K,V,$($extra,)*> crate::serialization::derive_support::field_routing::FromXmlElementFields for $map<K,V,$($extra,)*>
        where K:XmlFieldKey,V:crate::serialization::FromXmlElement,$($read)*{
            const NAMES:&'static[FieldName]=&[FieldName::CatchAll(FieldKind::Element)];
            fn read_fields<SOURCE:crate::dom::Navigator+?Sized>(elem:crate::dom::ElementRef<'_,SOURCE>,context:&mut Context,names:&[FieldName])->Result<Self,Error>{
                let mut map=Self::default();let mut index=0usize;
                for child in elem.as_node().child_elements(){
                    let name=XmlName{local:child.local_name(),namespace:child.namespace_uri(),prefix:child.qname().prefix};
                    if reserved(names,FieldKind::Element,name){continue;}
                    context.collection_entries(index.saturating_add(1))?;check_key(name,context)?;
                    let key=K::from_xml_field_name(name).map_err(|error|error.at_index(index))?;
                    if map.contains_key(&key){return Err(Error::mapping("duplicate flattened map key").at_index(index));}
                    let value=V::from_xml_element_with_context(child,context).map_err(|error|error.at_index(index))?;
                    map.insert(key,value);index+=1;
                }Ok(map)
            }
        }
        #[cfg(feature = "readwrite-dom")]
        impl<K,V,$($extra,)*> crate::serialization::derive_support::field_routing::ToXmlElementFields for $map<K,V,$($extra,)*>
        where K:XmlFieldKey,V:crate::serialization::ToXmlElement,$($write)*{
            const NAMES:&'static[FieldName]=&[FieldName::CatchAll(FieldKind::Element)];
            fn validate_fields(&self,names:&[FieldName])->Result<(),Error>{validate(self.keys(),names)}
            fn write_attributes(&self,_:&mut String,_:&mut Context)->Result<(),Error>{Ok(())}
            fn write_content(&self,out:&mut String,context:&mut Context)->Result<(),Error>{
                for (index,(key,value)) in self.iter().enumerate(){
                    context.collection_entries(index.saturating_add(1))?;check_key(key.xml_field_name(),context)?;
                    value.write_xml_element_with_context(key.xml_field_name(),out,context).map_err(|error|error.at_index(index))?;
                }Ok(())
            }
            fn append_attributes(&self,_:&mut crate::dom::ElementMut<'_>,_:&mut Context)->Result<(),Error>{Ok(())}
            fn append_content(&self,elem:&mut crate::dom::ElementMut<'_>,context:&mut Context)->Result<(),Error>{
                for (index,(key,value)) in self.iter().enumerate(){
                    context.collection_entries(index.saturating_add(1))?;check_key(key.xml_field_name(),context)?;
                    value.append_xml_element_with_context(&mut elem.as_node_mut(),key.xml_field_name(),context).map_err(|error|error.at_index(index))?;
                }Ok(())
            }
        }
    };
}
mappings!(BTreeMap;read[K:Ord,]write[K:Ord,]);
#[cfg(feature = "std")]
mod standard {
    use super::*;
    use std::{
        collections::HashMap,
        hash::{BuildHasher, Hash},
    };
    mappings!(HashMap,S;read[K:Eq+Hash,S:BuildHasher+Default,]write[K:Eq+Hash,S:BuildHasher,]);
}

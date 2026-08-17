use alloc::collections::{BTreeSet, btree_set};
#[cfg(feature = "readwrite-dom")]
use alloc::string::String;
#[cfg(feature = "std")]
use core::hash::{BuildHasher, Hash};
#[cfg(feature = "std")]
use std::collections::{HashSet, hash_set};

#[cfg(feature = "dom")]
use super::Context;
use super::Error;
use super::{ElementState, EventSource, FromXmlEvents, ToXmlEvents, sequence};
use crate::XmlName;

impl<T: Ord> sequence::Input for BTreeSet<T> {
    type Item = T;
    // #[gamma::skip(fn_value.empty_collection, tag = "equivalent", reason = "Self is BTreeSet here; BTreeSet::new is exactly the original constructor.")]
    fn empty() -> Self {
        Self::new()
    }
    fn insert_value(&mut self, value: T) -> Result<(), Error> {
        self.insert(value);
        Ok(())
    }
}
impl<T> sequence::Output for BTreeSet<T> {
    type Item = T;
    type Iter<'a>
        = btree_set::Iter<'a, T>
    where
        T: 'a;
    fn values(&self) -> Self::Iter<'_> {
        self.iter()
    }
}

#[cfg(feature = "std")]
impl<T: Hash + Eq, S: BuildHasher + Default> sequence::Input for HashSet<T, S> {
    type Item = T;
    // #[gamma::skip(fn_value.empty_collection, tag = "equivalent", reason = "HashSet::default uses with_hasher(Default::default()), including the same single S::default call.")]
    fn empty() -> Self {
        Self::with_hasher(S::default())
    }
    fn insert_value(&mut self, value: T) -> Result<(), Error> {
        self.insert(value);
        Ok(())
    }
}
#[cfg(feature = "std")]
impl<T, S> sequence::Output for HashSet<T, S> {
    type Item = T;
    type Iter<'a>
        = hash_set::Iter<'a, T>
    where
        Self: 'a;
    fn values(&self) -> Self::Iter<'_> {
        self.iter()
    }
}

macro_rules! mappings {
    ($ty:ty; $($generic:ident),+) => {
        impl<$($generic),+> FromXmlEvents for $ty
        where Self: sequence::Input<Item = T>, T: FromXmlEvents {
            fn element_state() -> impl ElementState<Self> { sequence::state::<Self>(XmlName::new("item")) }
        }
        impl<$($generic),+> ToXmlEvents for $ty where T: ToXmlEvents {
            fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
                sequence::source_with(self.iter(), name, XmlName::new("item"), |value, item| value.element_source(item))
            }
        }
        #[cfg(feature = "dom")]
        impl<$($generic),+> super::FromXmlElement for $ty
        where Self: sequence::Input<Item = T>, T: super::FromXmlElement {
            fn from_xml_element_with_context<S: crate::dom::Navigator + ?Sized>(
                elem: crate::dom::ElementRef<'_, S>, context: &mut Context,
            ) -> Result<Self, Error> {
                sequence::element::read(elem, XmlName::new("item"), context)
            }
        }
        #[cfg(feature = "readwrite-dom")]
        impl<$($generic),+> super::ToXmlElement for $ty where T: super::ToXmlElement {
            fn append_xml_element_with_context<'a>(
                &self, parent: &'a mut crate::dom::NodeMut<'_>, name: XmlName<'_>, context: &mut Context,
            ) -> Result<crate::dom::ElementMut<'a>, Error> {
                sequence::element::append_with(self.iter(), parent, name, XmlName::new("item"), context,
                    |value, parent, name, context| value.append_xml_element_with_context(parent, name, context).map(|_| ()))
            }
            fn write_xml_element_with_context(&self, name: XmlName<'_>, out: &mut String, context: &mut Context) -> Result<(), Error> {
                sequence::element::write_with(self.iter(), name, XmlName::new("item"), out, context,
                    |value, name, out, context| value.write_xml_element_with_context(name, out, context))
            }
        }
    };
}

mappings!(BTreeSet<T>; T);
#[cfg(feature = "std")]
mappings!(HashSet<T, H>; T, H);

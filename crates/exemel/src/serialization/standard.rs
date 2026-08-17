use alloc::collections::binary_heap;
use alloc::{collections::BinaryHeap, ffi::CString, string::String};
use core::net::IpAddr;
use core::net::Ipv6Addr;
use core::net::SocketAddr;
use core::net::SocketAddrV4;
use core::net::SocketAddrV6;

use core::{
    marker::PhantomData,
    ops::{Bound, Range, RangeFrom, RangeFull, RangeInclusive, RangeTo, RangeToInclusive},
    time::Duration,
};

#[cfg(feature = "dom")]
use super::FromXmlElement;
#[cfg(feature = "readwrite-dom")]
use super::ToXmlElement;
use super::value_adapter::{TextValue, text_mapping};
use super::{
    Context, ElementState, Error, EventSource, FromXmlEvents, IntoXmlEvents, ToXmlEvents,
    compound_source, option, ordered, sequence,
};
use crate::{Interner, XmlEvent, XmlName};
use core::num::NonZeroI32;
use core::num::NonZeroI64;
use core::num::NonZeroIsize;
use core::num::NonZeroU8;
use core::num::NonZeroU16;
use core::num::NonZeroU32;
use core::num::NonZeroU64;
use core::num::NonZeroU128;
use core::num::NonZeroUsize;

macro_rules! lexical {
    ($($ty:ty),+ $(,)?) => {$(
        impl TextValue for $ty {
            fn parse(text: &str, _: &Context) -> Result<Self, Error> {
                text.parse().map_err(Error::custom)
            }
            fn format(&self, context: &Context) -> Result<String, Error> {
                let mut text = String::new();
                context.format(self, &mut text)?;
                Ok(text)
            }
        }
        impl IntoXmlEvents for $ty {
            fn into_element_source<'a>(self, name: XmlName<'a>) -> impl EventSource + 'a
            where Self: 'a {
                super::value_adapter::source_with(name, move |context| self.format(context))
            }
        }
        text_mapping!([] $ty);
    )+};
}
lexical!(
    NonZeroU8,
    NonZeroU16,
    NonZeroU32,
    NonZeroU64,
    NonZeroU128,
    NonZeroUsize,
    core::num::NonZeroI8,
    core::num::NonZeroI16,
    NonZeroI32,
    NonZeroI64,
    core::num::NonZeroI128,
    NonZeroIsize,
    core::net::IpAddr,
    core::net::Ipv4Addr,
    core::net::Ipv6Addr,
    core::net::SocketAddrV4,
);

trait Structured: Sized {
    type Owned;
    type View<'a>
    where
        Self: 'a;
    fn read(value: Self::Owned) -> Result<Self, Error>;
    fn view(&self) -> Self::View<'_>;
    fn validate(&self) -> Result<(), Error> {
        Ok(())
    }
}

trait StructuredSource {
    fn source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a;
}

macro_rules! source_via_view {
    ([$($generic:tt)*] $ty:ty, $source:path) => {
        impl<$($generic)*> StructuredSource for $ty {
            fn source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
                $source(self.view(), name)
            }
        }
    };
}

macro_rules! structured {
    ([] $ty:ty) => { structured!([] $ty, [], []); };
    ([$($generic:tt)*] $ty:ty, [$($events:tt)*], [$($dom:tt)*]) => {
        impl<$($generic)*> FromXmlEvents for $ty
        where Self: Structured, <Self as Structured>::Owned: FromXmlEvents {
            fn element_state() -> impl ElementState<Self> {
                let mut state = <Self as Structured>::Owned::element_state();
                move |event: &XmlEvent<'_>, names: &Interner, context: &mut Context| {
                    state.push(event, names, context)?.map(<Self as Structured>::read).transpose()
                }
            }
        }
        impl<$($events)*> ToXmlEvents for $ty {
            fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
                let mut source = None;
                move |names: &mut Interner, text: &mut String, context: &mut Context| {
                    let source = match &mut source {
                        Some(source) => source,
                        slot @ None => {
                            self.validate()?;
                            slot.insert(StructuredSource::source(self, name))
                        }
                    };
                    source.next(names, text, context)
                }
            }
        }
        #[cfg(feature = "dom")]
        impl<$($generic)*> FromXmlElement for $ty
        where Self: Structured, <Self as Structured>::Owned: FromXmlElement {
            fn from_xml_element_with_context<S: crate::dom::Navigator + ?Sized>(
                elem: crate::dom::ElementRef<'_, S>, context: &mut Context,
            ) -> Result<Self, Error> {
                <Self as Structured>::read(<Self as Structured>::Owned::from_xml_element_with_context(elem, context)?)
            }
        }
        #[cfg(feature = "readwrite-dom")]
        impl<$($dom)*> ToXmlElement for $ty {
            fn append_xml_element_with_context<'a>(
                &self, parent: &'a mut crate::dom::NodeMut<'_>, name: XmlName<'_>, context: &mut Context,
            ) -> Result<crate::dom::ElementMut<'a>, Error> {
                self.validate()?;
                self.view().append_xml_element_with_context(parent, name, context)
            }
            fn write_xml_element_with_context(
                &self, name: XmlName<'_>, out: &mut String, context: &mut Context,
            ) -> Result<(), Error> {
                self.validate()?;
                self.view().write_xml_element_with_context(name, out, context)
            }
        }
    };
}

impl<T> Structured for Range<T> {
    type Owned = (T, T);
    type View<'a>
        = (&'a T, &'a T)
    where
        T: 'a;
    fn read((start, end): Self::Owned) -> Result<Self, Error> {
        Ok(start..end)
    }
    fn view(&self) -> Self::View<'_> {
        (&self.start, &self.end)
    }
}
impl<T: PartialOrd> Structured for RangeInclusive<T> {
    type Owned = (T, T);
    type View<'a>
        = (&'a T, &'a T)
    where
        T: 'a;
    fn read((start, end): Self::Owned) -> Result<Self, Error> {
        Ok(start..=end)
    }

    fn view(&self) -> Self::View<'_> {
        (self.start(), self.end())
    }
    fn validate(&self) -> Result<(), Error> {
        if self.is_empty() && self.start() <= self.end() {
            return Err(Error::mapping(
                "exhausted inclusive ranges cannot be represented by endpoints",
            ));
        }
        Ok(())
    }
}
#[cfg(test)]
mod campaign_structured {
    use super::*;
    use alloc::string::ToString as _;

    #[test]
    fn campaign_exhausted_singleton_ranges_cannot_be_encoded_as_live_endpoints() {
        let mut range = u8::MAX..=u8::MAX;
        assert_eq!(range.by_ref().last(), Some(u8::MAX));
        assert!(range.is_empty());
        assert_eq!(range.start(), range.end());
        assert_eq!(
            range
                .validate()
                .expect_err("exhausted inclusive range")
                .to_string(),
            "exhausted inclusive ranges cannot be represented by endpoints"
        );
        (u8::MAX..=u8::MAX).validate().expect("live singleton");
    }

    #[test]
    fn campaign_structured_values_keep_distinct_invalid_payload_diagnostics() {
        for (tag, payload) in [(0, Some(1u8)), (1, None), (2, None), (3, Some(1))] {
            assert_eq!(
                <Bound<u8> as Structured>::read((tag, payload))
                    .expect_err("invalid tagged bound")
                    .to_string(),
                "invalid bound tag or payload"
            );
        }
        assert_eq!(
            <Duration as Structured>::read((1, 1_000_000_000))
                .expect_err("out-of-range nanoseconds")
                .to_string(),
            "duration nanoseconds must be below one billion"
        );
        for (flow, scope) in [(1, 0), (0, 1)] {
            assert_eq!(
                <SocketAddr as Structured>::read((
                    IpAddr::V4(core::net::Ipv4Addr::LOCALHOST),
                    80,
                    flow,
                    scope
                ))
                .expect_err("IPv6-only component")
                .to_string(),
                "IPv4 socket cannot have IPv6 flow or scope"
            );
        }
    }
}

macro_rules! one_bound {
    ($ty:ident, $field:ident) => {
        impl<T> Structured for $ty<T> {
            type Owned = (T,);
            type View<'a> = (&'a T,) where T: 'a;
            fn read((value,): Self::Owned) -> Result<Self, Error> { Ok(Self { $field: value }) }
            fn view(&self) -> Self::View<'_> { (&self.$field,) }
        }
        structured!([T] $ty<T>, [T: ToXmlEvents], [T: ToXmlElement]);
        source_via_view!([T: ToXmlEvents] $ty<T>, compound_source::one);
    };
}
one_bound!(RangeFrom, start);
one_bound!(RangeTo, end);
one_bound!(RangeToInclusive, end);
structured!([T] Range<T>, [T: ToXmlEvents], [T: ToXmlElement]);
structured!([T] RangeInclusive<T>, [T: ToXmlEvents + PartialOrd], [T: ToXmlElement + PartialOrd]);
source_via_view!([T: ToXmlEvents] Range<T>, compound_source::pair);
source_via_view!([T: ToXmlEvents + PartialOrd] RangeInclusive<T>, compound_source::pair);

impl Structured for RangeFull {
    type Owned = ();
    type View<'a> = ();
    fn read((): ()) -> Result<Self, Error> {
        Ok(Self)
    }
    fn view(&self) {}
}
impl<T> Structured for PhantomData<T> {
    type Owned = ();
    type View<'a>
        = ()
    where
        T: 'a;
    fn read((): ()) -> Result<Self, Error> {
        Ok(Self)
    }
    fn view(&self) {}
}
structured!([] RangeFull);
structured!([T] PhantomData<T>, [T], [T]);

impl StructuredSource for RangeFull {
    fn source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
        ().element_source(name)
    }
}

impl<T> StructuredSource for PhantomData<T> {
    fn source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
        ().element_source(name)
    }
}

impl<T> Structured for Bound<T> {
    type Owned = (u8, Option<T>);
    type View<'a>
        = (u8, Option<&'a T>)
    where
        T: 'a;
    fn read(value: Self::Owned) -> Result<Self, Error> {
        match value {
            (0, None) => Ok(Self::Unbounded),
            (1, Some(value)) => Ok(Self::Included(value)),
            (2, Some(value)) => Ok(Self::Excluded(value)),
            _ => Err(Error::mapping("invalid bound tag or payload")),
        }
    }
    fn view(&self) -> Self::View<'_> {
        match self {
            Self::Unbounded => (0, None),
            Self::Included(value) => (1, Some(value)),
            Self::Excluded(value) => (2, Some(value)),
        }
    }
}
structured!([T] Bound<T>, [T: ToXmlEvents], [T: ToXmlElement]);

impl<T: ToXmlEvents> StructuredSource for Bound<T> {
    fn source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
        let (tag, value) = self.view();
        ordered::source(
            name,
            compound_source::cons(
                tag,
                0,
                compound_source::cons_with(
                    move || option::source(value, ordered::ITEM),
                    1,
                    ordered::empty_source(),
                ),
            ),
        )
    }
}

impl Structured for Duration {
    type Owned = (u64, u32);
    type View<'a> = Self::Owned;
    fn read((seconds, nanos): Self::Owned) -> Result<Self, Error> {
        if nanos >= 1_000_000_000 {
            return Err(Error::mapping(
                "duration nanoseconds must be below one billion",
            ));
        }
        Ok(Self::new(seconds, nanos))
    }
    fn view(&self) -> Self::View<'_> {
        (self.as_secs(), self.subsec_nanos())
    }
}
structured!([] Duration);
source_via_view!([] Duration, compound_source::pair);

impl IntoXmlEvents for Duration {
    fn into_element_source<'a>(self, name: XmlName<'a>) -> impl EventSource + 'a
    where
        Self: 'a,
    {
        compound_source::pair((self.as_secs(), self.subsec_nanos()), name)
    }
}

// SocketAddrV6's display form omits flowinfo, so retain every component.
impl Structured for SocketAddrV6 {
    type Owned = (Ipv6Addr, u16, u32, u32);
    type View<'a> = Self::Owned;
    fn read((ip, port, flow, scope): Self::Owned) -> Result<Self, Error> {
        Ok(Self::new(ip, port, flow, scope))
    }
    fn view(&self) -> Self::View<'_> {
        (*self.ip(), self.port(), self.flowinfo(), self.scope_id())
    }
}
structured!([] core::net::SocketAddrV6);
source_via_view!([] core::net::SocketAddrV6, compound_source::four);

impl Structured for SocketAddr {
    type Owned = (IpAddr, u16, u32, u32);
    type View<'a> = Self::Owned;
    fn read((ip, port, flow, scope): Self::Owned) -> Result<Self, Error> {
        match ip {
            IpAddr::V4(ip) if flow == 0 && scope == 0 => Ok(Self::V4(SocketAddrV4::new(ip, port))),
            IpAddr::V6(ip) => Ok(Self::V6(SocketAddrV6::new(ip, port, flow, scope))),
            IpAddr::V4(_) => Err(Error::mapping("IPv4 socket cannot have IPv6 flow or scope")),
        }
    }
    fn view(&self) -> Self::View<'_> {
        match self {
            Self::V4(value) => ((*value.ip()).into(), value.port(), 0, 0),
            Self::V6(value) => (
                (*value.ip()).into(),
                value.port(),
                value.flowinfo(),
                value.scope_id(),
            ),
        }
    }
}
structured!([] core::net::SocketAddr);
source_via_view!([] core::net::SocketAddr, compound_source::four);

impl<T: Ord> sequence::Input for BinaryHeap<T> {
    type Item = T;
    // #[gamma::skip(fn_value.empty_collection, tag = "equivalent", reason = "Self is BinaryHeap here; the replacement BinaryHeap::new is the identical constructor.")]
    fn empty() -> Self {
        Self::new()
    }
    fn insert_value(&mut self, value: T) -> Result<(), Error> {
        self.push(value);
        Ok(())
    }
}
impl<T> sequence::Output for BinaryHeap<T> {
    type Item = T;
    type Iter<'a>
        = binary_heap::Iter<'a, T>
    where
        T: 'a;
    fn values(&self) -> Self::Iter<'_> {
        self.iter()
    }
}
impl<T: Ord + FromXmlEvents> FromXmlEvents for BinaryHeap<T> {
    fn element_state() -> impl ElementState<Self> {
        sequence::state::<Self>(XmlName::new("item"))
    }
}
impl<T: ToXmlEvents> ToXmlEvents for BinaryHeap<T> {
    fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
        sequence::source_with(self.iter(), name, XmlName::new("item"), |value, name| {
            value.element_source(name)
        })
    }
}
#[cfg(feature = "dom")]
impl<T: Ord + super::FromXmlElement> super::FromXmlElement for BinaryHeap<T> {
    fn from_xml_element_with_context<S: crate::dom::Navigator + ?Sized>(
        elem: crate::dom::ElementRef<'_, S>,
        context: &mut Context,
    ) -> Result<Self, Error> {
        sequence::element::read(elem, XmlName::new("item"), context)
    }
}
#[cfg(feature = "readwrite-dom")]
impl<T: super::ToXmlElement> super::ToXmlElement for BinaryHeap<T> {
    fn append_xml_element_with_context<'a>(
        &self,
        parent: &'a mut crate::dom::NodeMut<'_>,
        name: XmlName<'_>,
        context: &mut Context,
    ) -> Result<crate::dom::ElementMut<'a>, Error> {
        sequence::element::append_with(
            self.iter(),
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
            self.iter(),
            name,
            XmlName::new("item"),
            out,
            context,
            ToXmlElement::write_xml_element_with_context,
        )
    }
}

impl TextValue for CString {
    fn parse(text: &str, _: &Context) -> Result<Self, Error> {
        Self::new(text).map_err(Error::custom)
    }
    fn format(&self, context: &Context) -> Result<String, Error> {
        let value = self.to_str().map_err(Error::custom)?;
        let mut text = String::new();
        context.format(&value, &mut text)?;
        Ok(text)
    }
}
text_mapping!([] CString);

#[cfg(feature = "std")]
mod platform {
    use super::*;
    use std::{
        ffi::OsString,
        path::PathBuf,
        time::{SystemTime, UNIX_EPOCH},
    };

    impl Structured for SystemTime {
        type Owned = (bool, Duration);
        type View<'a> = Self::Owned;
        fn read((before, duration): Self::Owned) -> Result<Self, Error> {
            if before {
                UNIX_EPOCH.checked_sub(duration)
            } else {
                UNIX_EPOCH.checked_add(duration)
            }
            .ok_or_else(|| Error::mapping("system time is outside the platform range"))
        }
        fn view(&self) -> Self::View<'_> {
            match self.duration_since(UNIX_EPOCH) {
                Ok(duration) => (false, duration),
                Err(error) => (true, error.duration()),
            }
        }
    }
    structured!([] SystemTime);
    source_via_view!([] SystemTime, compound_source::pair);

    impl TextValue for OsString {
        fn parse(text: &str, _: &Context) -> Result<Self, Error> {
            Ok(Self::from(text))
        }
        fn format(&self, context: &Context) -> Result<String, Error> {
            let value = self
                .to_str()
                .ok_or_else(|| Error::mapping("OS string is not UTF-8; select PlatformBytes"))?;
            let mut text = String::new();
            context.format(&value, &mut text)?;
            Ok(text)
        }
    }
    impl TextValue for PathBuf {
        fn parse(text: &str, _: &Context) -> Result<Self, Error> {
            Ok(Self::from(text))
        }
        fn format(&self, context: &Context) -> Result<String, Error> {
            let value = self
                .to_str()
                .ok_or_else(|| Error::mapping("path is not UTF-8; select PlatformBytes"))?;
            let mut text = String::new();
            context.format(&value, &mut text)?;
            Ok(text)
        }
    }
    text_mapping!([] OsString);
    text_mapping!([] PathBuf);
}
use super::{element_state::NativeState as _, event_source::NativeSource as _};

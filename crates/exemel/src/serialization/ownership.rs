#[cfg(feature = "readwrite-dom")]
use alloc::string::String;
#[cfg(target_has_atomic = "ptr")]
use alloc::sync::Arc;
use alloc::{borrow::Cow, boxed::Box, rc::Rc};
use core::{
    cell::{Cell, RefCell},
    marker::PhantomData,
};

use super::value_adapter::wrapper;
use super::{
    BorrowedElementState, Context, ElementState, Error, EventSource, FromXmlEvents,
    FromXmlEventsBorrowed, ToXmlEvents, snapshot,
};
use crate::{Interner, XmlEvent, XmlName};
#[cfg(feature = "std")]
use alloc::format;
#[cfg(feature = "std")]
use std::sync::Mutex;
#[cfg(feature = "std")]
use std::sync::RwLock;

struct PointerState<T, P> {
    state: Option<Box<dyn ElementState<T>>>,
    marker: PhantomData<P>,
}

impl<T: FromXmlEvents + 'static, P: From<T>> ElementState<P> for PointerState<T, P> {
    fn push_event(
        &mut self,
        event: &crate::model::XmlEvent<'_, '_>,
        context: &mut Context,
    ) -> Result<Option<P>, Error> {
        self.state
            .get_or_insert_with(|| Box::new(T::element_state()))
            .push_event(event, context)
            .map(|value| value.map(P::from))
    }
}

struct PointerSource<'a, T: ?Sized> {
    value: &'a T,
    name: XmlName<'a>,
    source: Option<Box<dyn EventSource + 'a>>,
}

impl<T: ToXmlEvents + ?Sized> EventSource for PointerSource<'_, T> {
    fn next_event(
        &mut self,
        context: &mut super::EventContext<'_>,
    ) -> Result<Option<super::GeneratedEvent>, Error> {
        self.source
            .get_or_insert_with(|| Box::new(self.value.element_source(self.name)))
            .next_event(context)
    }
}

macro_rules! pointer {
    ($pointer:ident) => {
        impl<T: FromXmlEvents + 'static> FromXmlEvents for $pointer<T> {
            const IS_OPTION: bool = T::IS_OPTION;
            const ROOT_LOCAL: Option<&'static str> = T::ROOT_LOCAL;
            const ROOT_NAMESPACE: Option<&'static str> = T::ROOT_NAMESPACE;
            fn element_state() -> impl ElementState<Self> {
                PointerState::<T, Self> {
                    state: None,
                    marker: PhantomData,
                }
            }
        }
        impl<T: ToXmlEvents + ?Sized> ToXmlEvents for $pointer<T> {
            const IS_OPTION: bool = T::IS_OPTION;
            const ROOT_LOCAL: Option<&'static str> = T::ROOT_LOCAL;
            const ROOT_NAMESPACE: Option<&'static str> = T::ROOT_NAMESPACE;
            const ROOT_PREFIX: Option<&'static str> = T::ROOT_PREFIX;
            fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
                PointerSource {
                    value: self.as_ref(),
                    name,
                    source: None,
                }
            }
        }
        #[cfg(feature = "dom")]
        impl<T: super::FromXmlElement> super::FromXmlElement for $pointer<T> {
            const IS_OPTION: bool = T::IS_OPTION;
            const ROOT_LOCAL: Option<&'static str> = T::ROOT_LOCAL;
            const ROOT_NAMESPACE: Option<&'static str> = T::ROOT_NAMESPACE;
            fn from_xml_element_with_context<S: crate::dom::Navigator + ?Sized>(
                elem: crate::dom::ElementRef<'_, S>,
                context: &mut Context,
            ) -> Result<Self, Error> {
                T::from_xml_element_with_context(elem, context).map(Self::new)
            }
        }
        #[cfg(feature = "readwrite-dom")]
        impl<T: super::ToXmlElement + ?Sized> super::ToXmlElement for $pointer<T> {
            const IS_OPTION: bool = T::IS_OPTION;
            const ROOT_LOCAL: Option<&'static str> = T::ROOT_LOCAL;
            const ROOT_NAMESPACE: Option<&'static str> = T::ROOT_NAMESPACE;
            const ROOT_PREFIX: Option<&'static str> = T::ROOT_PREFIX;
            fn append_xml_element_with_context<'a>(
                &self,
                parent: &'a mut crate::dom::NodeMut<'_>,
                name: XmlName<'_>,
                context: &mut Context,
            ) -> Result<crate::dom::ElementMut<'a>, Error> {
                self.as_ref()
                    .append_xml_element_with_context(parent, name, context)
            }
            fn write_xml_element_with_context(
                &self,
                name: XmlName<'_>,
                out: &mut String,
                context: &mut Context,
            ) -> Result<(), Error> {
                self.as_ref()
                    .write_xml_element_with_context(name, out, context)
            }
        }
    };
}
pointer!(Rc);
#[cfg(target_has_atomic = "ptr")]
pointer!(Arc);

struct BorrowedPointerState<'de, 'state, T, P> {
    state: Option<Box<dyn BorrowedElementState<'de, T> + 'state>>,
    marker: PhantomData<P>,
}

impl<'de: 'state, 'state, T: FromXmlEventsBorrowed<'de> + 'state, P: From<T>>
    BorrowedElementState<'de, P> for BorrowedPointerState<'de, 'state, T, P>
{
    fn push(
        &mut self,
        event: &crate::model::XmlEvent<'_, 'de>,
        context: &mut Context,
    ) -> Result<Option<P>, Error> {
        self.state
            .get_or_insert_with(|| Box::new(T::borrowed_element_state()))
            .push(event, context)
            .map(|value| value.map(P::from))
    }
}

macro_rules! borrowed_pointer {
    ($pointer:ident) => {
        impl<'de, T: FromXmlEventsBorrowed<'de>> FromXmlEventsBorrowed<'de> for $pointer<T> {
            const IS_OPTION: bool = T::IS_OPTION;
            const ROOT_LOCAL: Option<&'static str> = T::ROOT_LOCAL;
            const ROOT_NAMESPACE: Option<&'static str> = T::ROOT_NAMESPACE;

            fn borrowed_element_state<'state>() -> impl BorrowedElementState<'de, Self> + 'state
            where
                Self: 'state,
                'de: 'state,
            {
                BorrowedPointerState::<'de, 'state, T, Self> {
                    state: None,
                    marker: PhantomData,
                }
            }
        }

        #[cfg(feature = "dom")]
        impl<'de, T: super::FromXmlElementBorrowed<'de>> super::FromXmlElementBorrowed<'de>
            for $pointer<T>
        {
            const IS_OPTION: bool = T::IS_OPTION;

            fn from_xml_element_borrowed_with_context<S: crate::dom::Navigator + ?Sized + 'de>(
                elem: crate::dom::ElementRef<'de, S>,
                context: &mut Context,
            ) -> Result<Self, Error> {
                T::from_xml_element_borrowed_with_context(elem, context).map(Self::new)
            }
        }
    };
}
borrowed_pointer!(Box);
borrowed_pointer!(Rc);
#[cfg(target_has_atomic = "ptr")]
borrowed_pointer!(Arc);

impl ToXmlEvents for Cow<'_, str> {
    fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
        self.as_ref().element_source(name)
    }
}

#[cfg(feature = "readwrite-dom")]
impl super::ToXmlElement for Cow<'_, str> {
    fn append_xml_element_with_context<'a>(
        &self,
        parent: &'a mut crate::dom::NodeMut<'_>,
        name: XmlName<'_>,
        context: &mut Context,
    ) -> Result<crate::dom::ElementMut<'a>, Error> {
        self.as_ref()
            .append_xml_element_with_context(parent, name, context)
    }

    fn write_xml_element_with_context(
        &self,
        name: XmlName<'_>,
        out: &mut String,
        context: &mut Context,
    ) -> Result<(), Error> {
        self.as_ref()
            .write_xml_element_with_context(name, out, context)
    }
}

/// A wrapper that maps the current value of a cell, an atomic value, or a lock.
///
/// Output borrows or locks the container only while it copies the value.
/// The `buffered_bytes` limit bounds the copied events.
/// Output returns an error for a conflicting borrow, a lock that is not available, or a poisoned lock.
/// Atomic loads use `SeqCst`.
/// Input creates a new container.
/// The mapping does not keep pointer identity or cycles.
///
/// # Examples
///
/// ```
/// use core::cell::RefCell;
///
/// use exemel::model::XmlName;
/// use exemel::serialization::{FromXmlEvents, Snapshot, ToXmlEvents};
///
/// let counter = Snapshot(RefCell::new(7_u32));
/// let xml = counter.to_xml_string(XmlName::new("counter"))?;
/// assert!(xml.contains("<counter>7</counter>"));
///
/// let decoded = Snapshot::<RefCell<u32>>::from_xml_str(xml)?;
/// assert_eq!(*decoded.0.borrow(), 7);
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Snapshot<T>(pub T);

wrapper_conversions!(Snapshot<T>, 0);

wrapper!(Snapshot);

pub(super) trait Container: Sized {
    type Value;
    fn construct(value: Self::Value) -> Self;
    fn with<R>(&self, f: impl FnOnce(&Self::Value) -> Result<R, Error>) -> Result<R, Error>;
}
impl<T: Copy> Container for Cell<T> {
    type Value = T;
    fn construct(value: T) -> Self {
        Self::new(value)
    }
    fn with<R>(&self, f: impl FnOnce(&T) -> Result<R, Error>) -> Result<R, Error> {
        f(&self.get())
    }
}
impl<T> Container for RefCell<T> {
    type Value = T;
    fn construct(value: T) -> Self {
        Self::new(value)
    }
    fn with<R>(&self, f: impl FnOnce(&T) -> Result<R, Error>) -> Result<R, Error> {
        let value = self.try_borrow().map_err(Error::custom)?;
        f(&value)
    }
}
#[cfg(feature = "std")]
impl<T> Container for Mutex<T> {
    type Value = T;
    fn construct(value: T) -> Self {
        Self::new(value)
    }
    fn with<R>(&self, f: impl FnOnce(&T) -> Result<R, Error>) -> Result<R, Error> {
        let value = self
            .try_lock()
            .map_err(|error| Error::mapping(format!("mutex snapshot: {error}")))?;
        f(&value)
    }
}
#[cfg(feature = "std")]
impl<T> Container for RwLock<T> {
    type Value = T;
    fn construct(value: T) -> Self {
        Self::new(value)
    }
    fn with<R>(&self, f: impl FnOnce(&T) -> Result<R, Error>) -> Result<R, Error> {
        let value = self
            .try_read()
            .map_err(|error| Error::mapping(format!("rwlock snapshot: {error}")))?;
        f(&value)
    }
}

macro_rules! atomic {
    ($cfg:literal; $($ty:ident => $value:ty),+ $(,)?) => {$(
        #[cfg(target_has_atomic = $cfg)]
        impl Container for core::sync::atomic::$ty {
            type Value = $value;
            fn construct(value: Self::Value) -> Self { Self::new(value) }
            fn with<R>(&self, f: impl FnOnce(&Self::Value) -> Result<R, Error>) -> Result<R, Error> {
                f(&self.load(core::sync::atomic::Ordering::SeqCst))
            }
        }
    )+};
}
atomic!("8"; AtomicBool => bool, AtomicU8 => u8, AtomicI8 => i8);
atomic!("16"; AtomicU16 => u16, AtomicI16 => i16);
atomic!("32"; AtomicU32 => u32, AtomicI32 => i32);
atomic!("64"; AtomicU64 => u64, AtomicI64 => i64);
atomic!("ptr"; AtomicUsize => usize, AtomicIsize => isize);

impl<C: Container> FromXmlEvents for Snapshot<C>
where
    C::Value: FromXmlEvents,
{
    const IS_OPTION: bool = C::Value::IS_OPTION;
    const ROOT_LOCAL: Option<&'static str> = C::Value::ROOT_LOCAL;
    const ROOT_NAMESPACE: Option<&'static str> = C::Value::ROOT_NAMESPACE;
    fn element_state() -> impl ElementState<Self> {
        let mut inner = C::Value::element_state();
        move |event: &XmlEvent<'_>, names: &Interner, context: &mut Context| {
            inner
                .push(event, names, context)
                .map(|value| value.map(|value| Self(C::construct(value))))
        }
    }
}
impl<C: Container> ToXmlEvents for Snapshot<C>
where
    C::Value: ToXmlEvents,
{
    const IS_OPTION: bool = C::Value::IS_OPTION;
    const ROOT_LOCAL: Option<&'static str> = C::Value::ROOT_LOCAL;
    const ROOT_NAMESPACE: Option<&'static str> = C::Value::ROOT_NAMESPACE;
    const ROOT_PREFIX: Option<&'static str> = C::Value::ROOT_PREFIX;
    fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
        snapshot::source(move |names, context| {
            self.0
                .with(|value| snapshot::capture(value, name, names, context))
        })
    }
}
#[cfg(feature = "dom")]
impl<C: Container> super::FromXmlElement for Snapshot<C>
where
    C::Value: super::FromXmlElement,
{
    const IS_OPTION: bool = C::Value::IS_OPTION;
    const ROOT_LOCAL: Option<&'static str> = C::Value::ROOT_LOCAL;
    const ROOT_NAMESPACE: Option<&'static str> = C::Value::ROOT_NAMESPACE;
    fn from_xml_element_with_context<S: crate::dom::Navigator + ?Sized>(
        elem: crate::dom::ElementRef<'_, S>,
        context: &mut Context,
    ) -> Result<Self, Error> {
        C::Value::from_xml_element_with_context(elem, context)
            .map(|value| Self(C::construct(value)))
    }
}
#[cfg(feature = "readwrite-dom")]
impl<C: Container> super::ToXmlElement for Snapshot<C>
where
    C::Value: super::ToXmlElement,
{
    const IS_OPTION: bool = C::Value::IS_OPTION;
    const ROOT_LOCAL: Option<&'static str> = C::Value::ROOT_LOCAL;
    const ROOT_NAMESPACE: Option<&'static str> = C::Value::ROOT_NAMESPACE;
    const ROOT_PREFIX: Option<&'static str> = C::Value::ROOT_PREFIX;
    fn append_xml_element_with_context<'a>(
        &self,
        parent: &'a mut crate::dom::NodeMut<'_>,
        name: XmlName<'_>,
        context: &mut Context,
    ) -> Result<crate::dom::ElementMut<'a>, Error> {
        self.0
            .with(|value| value.append_xml_element_with_context(parent, name, context))
    }
    fn write_xml_element_with_context(
        &self,
        name: XmlName<'_>,
        out: &mut String,
        context: &mut Context,
    ) -> Result<(), Error> {
        self.0
            .with(|value| value.write_xml_element_with_context(name, out, context))
    }
}
use super::element_state::NativeState as _;

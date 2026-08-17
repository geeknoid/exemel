use alloc::rc;
#[cfg(feature = "readwrite-dom")]
use alloc::string::String;
#[cfg(target_has_atomic = "ptr")]
use alloc::sync;

use super::{Context, ElementState, Error, EventSource, FromXmlEvents, ToXmlEvents, snapshot};
use crate::{Interner, XmlEvent, XmlName};

macro_rules! weak {
    ($name:ident, $module:ident, $strong:ident) => {
        /// A wrapper that maps the value behind a weak pointer.
        ///
        /// Output upgrades the pointer and writes the value. If no strong owner of the value exists, output returns an error.
        /// Output copies the events of the value, and the `buffered_bytes` limit bounds that copy.
        /// Input creates a new strong owner, and the wrapper keeps it.
        /// The decoded weak pointer stays valid while that owner exists.
        /// The mapping does not keep the identity of shared values or the structure of a graph.
        ///
        /// # Examples
        ///
        /// ```
        /// use exemel::model::XmlName;
        #[doc = concat!("use exemel::serialization::{FromXmlEvents, ToXmlEvents, ", stringify!($name), "};")]
        ///
        #[doc = concat!("let shared = std::", stringify!($module), "::", stringify!($strong), "::new(5_u32);")]
        #[doc = concat!("let pointer = ", stringify!($name), "::new(std::", stringify!($module), "::", stringify!($strong), "::downgrade(&shared));")]
        /// let xml = pointer.to_xml_string(XmlName::new("count"))?;
        /// assert!(xml.ends_with("<count>5</count>"));
        ///
        #[doc = concat!("let decoded = ", stringify!($name), "::<u32>::from_xml_str(&xml)?;")]
        /// let value = decoded.value().upgrade().ok_or("expected a live pointer")?;
        /// assert_eq!(*value, 5);
        ///
        /// drop(shared);
        /// assert!(pointer.to_xml_string(XmlName::new("count")).is_err());
        /// # Ok::<(), Box<dyn std::error::Error>>(())
        /// ```
        #[derive(Debug, Clone)]
        pub struct $name<T> {
            weak: $module::Weak<T>,
            owner: Option<$module::$strong<T>>,
        }
        impl<T> $name<T> {
            /// Wraps a weak pointer. The wrapper does not keep a strong owner.
            #[must_use]
            pub const fn new(weak: $module::Weak<T>) -> Self {
                Self { weak, owner: None }
            }
            /// Returns a reference to the weak pointer.
            #[must_use]
            pub const fn value(&self) -> &$module::Weak<T> {
                &self.weak
            }
            /// Returns the strong owner that the wrapper keeps after input, or `None` for a wrapper from [`Self::new`].
            #[must_use]
            pub const fn retained_owner(&self) -> Option<&$module::$strong<T>> {
                self.owner.as_ref()
            }
            /// Returns the weak pointer and the strong owner, so that you decide when to drop the owner.
            #[must_use]
            pub fn into_parts(self) -> ($module::Weak<T>, Option<$module::$strong<T>>) {
                (self.weak, self.owner)
            }
            fn retained(value: $module::$strong<T>) -> Self {
                Self {
                    weak: $module::$strong::downgrade(&value),
                    owner: Some(value),
                }
            }
            fn upgrade(&self) -> Result<$module::$strong<T>, Error> {
                self.weak
                    .upgrade()
                    .ok_or_else(|| Error::mapping("weak pointer has expired"))
            }
        }
        impl<T: FromXmlEvents + 'static> FromXmlEvents for $name<T> {
            const IS_OPTION: bool = T::IS_OPTION;
            const ROOT_LOCAL: Option<&'static str> = T::ROOT_LOCAL;
            const ROOT_NAMESPACE: Option<&'static str> = T::ROOT_NAMESPACE;
            fn element_state() -> impl ElementState<Self> {
                let mut inner = $module::$strong::<T>::element_state();
                move |event: &XmlEvent<'_>, names: &Interner, context: &mut Context| {
                    inner
                        .push(event, names, context)
                        .map(|value| value.map(Self::retained))
                }
            }
        }
        impl<T: ToXmlEvents> ToXmlEvents for $name<T> {
            const IS_OPTION: bool = T::IS_OPTION;
            const ROOT_LOCAL: Option<&'static str> = T::ROOT_LOCAL;
            const ROOT_NAMESPACE: Option<&'static str> = T::ROOT_NAMESPACE;
            const ROOT_PREFIX: Option<&'static str> = T::ROOT_PREFIX;
            fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
                snapshot::source(move |names, context| {
                    snapshot::capture(self.upgrade()?.as_ref(), name, names, context)
                })
            }
        }
        #[cfg(feature = "dom")]
        impl<T: super::FromXmlElement> super::FromXmlElement for $name<T> {
            const IS_OPTION: bool = T::IS_OPTION;
            const ROOT_LOCAL: Option<&'static str> = T::ROOT_LOCAL;
            const ROOT_NAMESPACE: Option<&'static str> = T::ROOT_NAMESPACE;
            fn from_xml_element_with_context<S: crate::dom::Navigator + ?Sized>(
                elem: crate::dom::ElementRef<'_, S>,
                context: &mut Context,
            ) -> Result<Self, Error> {
                $module::$strong::<T>::from_xml_element_with_context(elem, context)
                    .map(Self::retained)
            }
        }
        #[cfg(feature = "readwrite-dom")]
        impl<T: super::ToXmlElement> super::ToXmlElement for $name<T> {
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
                self.upgrade()?
                    .append_xml_element_with_context(parent, name, context)
            }
            fn write_xml_element_with_context(
                &self,
                name: XmlName<'_>,
                out: &mut String,
                context: &mut Context,
            ) -> Result<(), Error> {
                self.upgrade()?
                    .write_xml_element_with_context(name, out, context)
            }
        }
    };
}
weak!(WeakRc, rc, Rc);
#[cfg(target_has_atomic = "ptr")]
weak!(WeakArc, sync, Arc);
use super::element_state::NativeState as _;

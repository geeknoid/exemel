use core::time::Duration;
use std::time::Instant;

use super::{Context, ElementState, Error, EventSource, FromXmlEvents, ToXmlEvents};
use crate::{Interner, XmlEvent, XmlName};
#[cfg(feature = "readwrite-dom")]
use alloc::string::String;

/// A monotonic instant, stored as an offset from an origin instant that you choose.
///
/// An `Instant` has no fixed value that you can write, so the XML stores `(before_origin, duration)` instead.
/// It does not store an operating-system clock value.
/// Read the offset, then call [`Self::resolve`] with the same origin to get the instant again.
/// The mapping does not read the wall clock.
///
/// # Examples
///
/// ```
/// use std::time::{Duration, Instant};
///
/// use exemel::model::XmlName;
/// use exemel::serialization::{FromXmlEvents, InstantOffset, ToXmlEvents};
///
/// let origin = Instant::now();
/// let deadline = origin + Duration::from_secs(90);
/// let xml = InstantOffset::new(deadline, origin).to_xml_string(XmlName::new("deadline"))?;
/// let decoded = InstantOffset::from_xml_str(xml)?;
/// assert_eq!(decoded.resolve(origin)?, deadline);
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct InstantOffset {
    before: bool,
    duration: Duration,
}

impl InstantOffset {
    /// Creates an offset that stores `value` relative to `origin`.
    #[must_use]
    pub fn new(value: Instant, origin: Instant) -> Self {
        if let Some(duration) = value.checked_duration_since(origin) {
            Self {
                before: false,
                duration,
            }
        } else {
            Self {
                before: true,
                duration: origin.duration_since(value),
            }
        }
    }

    /// Returns the instant at this offset from `origin`.
    ///
    /// # Errors
    ///
    /// Returns an error if the result is outside the range of `Instant` on this platform.
    pub fn resolve(self, origin: Instant) -> Result<Instant, Error> {
        if self.before {
            origin.checked_sub(self.duration)
        } else {
            origin.checked_add(self.duration)
        }
        .ok_or_else(|| Error::mapping("instant offset exceeds platform range"))
    }
}

impl FromXmlEvents for InstantOffset {
    fn element_state() -> impl ElementState<Self> {
        let mut state = <(bool, Duration)>::element_state();
        move |event: &XmlEvent<'_>, names: &Interner, context: &mut Context| {
            state.push(event, names, context).map(|value| {
                value.map(|(before, duration)| Self {
                    before: before && !duration.is_zero(),
                    duration,
                })
            })
        }
    }
}
impl ToXmlEvents for InstantOffset {
    fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
        super::compound_source::pair((&self.before, &self.duration), name)
    }
}
#[cfg(feature = "dom")]
impl super::FromXmlElement for InstantOffset {
    fn from_xml_element_with_context<S: crate::dom::Navigator + ?Sized>(
        elem: crate::dom::ElementRef<'_, S>,
        context: &mut Context,
    ) -> Result<Self, Error> {
        let (before, duration) = <(bool, Duration)>::from_xml_element_with_context(elem, context)?;
        Ok(Self {
            before: before && !duration.is_zero(),
            duration,
        })
    }
}
#[cfg(feature = "readwrite-dom")]
impl super::ToXmlElement for InstantOffset {
    fn append_xml_element_with_context<'a>(
        &self,
        parent: &'a mut crate::dom::NodeMut<'_>,
        name: XmlName<'_>,
        context: &mut Context,
    ) -> Result<crate::dom::ElementMut<'a>, Error> {
        (self.before, self.duration).append_xml_element_with_context(parent, name, context)
    }
    fn write_xml_element_with_context(
        &self,
        name: XmlName<'_>,
        out: &mut String,
        context: &mut Context,
    ) -> Result<(), Error> {
        (self.before, self.duration).write_xml_element_with_context(name, out, context)
    }
}
use super::element_state::NativeState as _;

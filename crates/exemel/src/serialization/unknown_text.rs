use super::field_routing::{FieldKind, FieldName, FromXmlEventsFields, ToXmlEventsFields};
use super::{Context, ElementState, EventSource, FromXmlEvents, ToXmlEvents};
use crate::{Interner, XmlEvent, XmlName};
use alloc::string::String;
use core::fmt;

/// The direct text of an element that no named or flattened text field reads.
///
/// Use it on a derived struct field with `#[xml(catch_all = "text")]`.
/// Input joins the text pieces of the element. Output writes the text back.
///
/// # Examples
///
/// ```
/// # #[cfg(feature = "derive")] {
/// use exemel::serialization::{FromXmlEvents, UnknownText};
///
/// #[derive(FromXmlEvents)]
/// # #[xml(crate = "exemel")]
/// struct Label {
///     #[xml(attribute)]
///     lang: String,
///     #[xml(catch_all = "text")]
///     text: UnknownText,
/// }
///
/// let label = Label::from_xml_str(r#"<label lang="en">Hello</label>"#)?;
/// assert_eq!(label.lang, "en");
/// assert_eq!(label.text.0, "Hello");
/// # }
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct UnknownText(pub String);

wrapper_conversions!(UnknownText, String);

impl UnknownText {
    /// Creates an empty capture.
    #[must_use]
    pub const fn new() -> Self {
        Self(String::new())
    }
    /// Recovers the captured text.
    #[must_use]
    pub fn into_inner(self) -> String {
        self.0
    }
}

impl fmt::Display for UnknownText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromXmlEventsFields for UnknownText {
    const NAMES: &'static [FieldName] = &[FieldName::CatchAll(FieldKind::Text)];
    fn fields_state() -> impl ElementState<Self> {
        let mut state = String::element_state();
        move |event: &XmlEvent<'_>, names: &Interner, context: &mut Context| {
            super::element_state::push_raw(&mut state, event, names, context)
                .map(|value| value.map(Self))
        }
    }
}

impl ToXmlEventsFields for UnknownText {
    const NAMES: &'static [FieldName] = &[FieldName::CatchAll(FieldKind::Text)];
    fn fields_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
        self.0.element_source(name)
    }
}

#[cfg(feature = "dom")]
mod dom {
    use super::super::Error;
    use super::super::field_routing::reserved;
    use super::*;
    use crate::dom::{ElementRef, Navigator};
    use crate::serialization::derive_support::field_routing::FromXmlElementFields;
    #[cfg(feature = "readwrite-dom")]
    use {
        crate::dom::ElementMut,
        crate::serialization::{Limit, derive_support::field_routing::ToXmlElementFields},
    };

    impl FromXmlElementFields for UnknownText {
        const NAMES: &'static [FieldName] = &[FieldName::CatchAll(FieldKind::Text)];
        fn read_fields<S: Navigator + ?Sized>(
            elem: ElementRef<'_, S>,
            context: &mut Context,
            names: &[FieldName],
        ) -> Result<Self, Error> {
            if reserved(names, FieldKind::Text, XmlName::new("")) {
                return Ok(Self::default());
            }
            crate::serialization::derive_support::dom::direct_text_cow(elem, context)
                .map(|text| Self(text.into_owned()))
        }
    }

    #[cfg(feature = "readwrite-dom")]
    impl ToXmlElementFields for UnknownText {
        const NAMES: &'static [FieldName] = &[FieldName::CatchAll(FieldKind::Text)];
        fn write_attributes(&self, _: &mut String, _: &mut Context) -> Result<(), Error> {
            Ok(())
        }
        fn write_content(&self, out: &mut String, context: &mut Context) -> Result<(), Error> {
            context.write_text(&self.0, out)
        }
        fn append_attributes(&self, _: &mut ElementMut<'_>, _: &mut Context) -> Result<(), Error> {
            Ok(())
        }
        fn append_content(
            &self,
            elem: &mut ElementMut<'_>,
            context: &mut Context,
        ) -> Result<(), Error> {
            context.limits().check(Limit::ScalarBytes, self.0.len())?;
            if !self.0.chars().all(crate::chars::is_xml_char_10) {
                return Err(Error::mapping("invalid XML text"));
            }
            elem.append_text(&self.0)?;
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::UnknownText;
    use alloc::string::String;

    #[test]
    fn into_inner_returns_captured_text() {
        assert_eq!(
            UnknownText::from(String::from("hello")).into_inner(),
            "hello"
        );
    }

    #[cfg(feature = "readwrite-dom")]
    #[test]
    fn append_content_rejects_forbidden_xml_characters_with_expected_message() {
        use crate::serialization::derive_support::field_routing::ToXmlElementFields as _;
        use crate::serialization::{Context, Limits};
        use alloc::string::ToString;

        let mut doc = crate::dom::Document::new().expect("doc");
        let mut root = doc.append_element("root").expect("root");
        let error = UnknownText(String::from("\0"))
            .append_content(&mut root, &mut Context::new(Limits::default()))
            .expect_err("NUL character must be rejected");
        assert_eq!(error.to_string(), "invalid XML text");
    }
}

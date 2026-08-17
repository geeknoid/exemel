//! Shared-root contracts for explicit flattened mappings.

#[cfg(feature = "dom")]
use super::Context;
use super::{ElementState, Error, EventSource};
use crate::XmlName;
#[cfg(feature = "dom")]
use alloc::string::String;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FieldKind {
    Attribute,
    Element,
    Text,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FieldName {
    Name(FieldKind, &'static str, Option<&'static str>),
    Flatten(&'static [Self]),
    CatchAll(FieldKind),
}

const fn same_string(a: &str, b: &str) -> bool {
    let a = a.as_bytes();
    let b = b.as_bytes();
    if a.len() != b.len() {
        return false;
    }
    let mut index = 0;
    while index < a.len() {
        if a[index] != b[index] {
            return false;
        }
        index += 1;
    }
    true
}

const fn same_namespace(a: Option<&str>, b: Option<&str>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => same_string(a, b),
        _ => false,
    }
}

const fn count(
    names: &[FieldName],
    kind: FieldKind,
    local: &str,
    namespace: Option<&str>,
    capture: bool,
) -> usize {
    let mut count = 0;
    let mut index = 0;
    while index < names.len() {
        count += match names[index] {
            FieldName::Flatten(inner) => self::count(inner, kind, local, namespace, capture),
            FieldName::Name(category, name, uri) => {
                if !capture
                    && category as u8 == kind as u8
                    && same_string(name, local)
                    && same_namespace(uri, namespace)
                {
                    1
                } else {
                    0
                }
            }
            FieldName::CatchAll(category) => {
                if capture && category as u8 == kind as u8 {
                    1
                } else {
                    0
                }
            }
        };
        index += 1;
    }
    count
}

const fn check(entries: &[FieldName], all: &[FieldName]) {
    let mut index = 0;
    while index < entries.len() {
        match entries[index] {
            FieldName::Flatten(inner) => check(inner, all),
            FieldName::Name(kind, local, namespace) => assert!(
                count(all, kind, local, namespace, false) <= 1,
                "flattened XML field names collide"
            ),
            FieldName::CatchAll(kind) => assert!(
                count(all, kind, "", None, true) <= 1,
                "multiple catch-all fields claim the same XML category"
            ),
        }
        index += 1;
    }
}

pub const fn validate_static(names: &[FieldName]) {
    check(names, names);
}

/// Validate the category claimed by a catch-all mapping.
///
/// # Panics
/// Panics if metadata is empty, names an individual field, or claims another category.
#[expect(
    clippy::panic,
    reason = "invalid catch-all metadata is diagnosed during constant evaluation"
)]
pub const fn validate_capture(names: &[FieldName], kind: FieldKind) {
    let mut index = 0;
    assert!(
        !names.is_empty(),
        "catch-all mapping must claim its XML category"
    );
    while index < names.len() {
        match names[index] {
            FieldName::CatchAll(category) => assert!(
                category as u8 == kind as u8,
                "catch-all mapping claims the wrong XML category"
            ),
            FieldName::Flatten(inner) => validate_capture(inner, kind),
            FieldName::Name(..) => panic!("catch-all mapping must claim a complete XML category"),
        }
        index += 1;
    }
}

#[cfg(feature = "dom")]
#[must_use]
fn claims(names: &[FieldName], kind: FieldKind, name: XmlName<'_>) -> bool {
    count(names, kind, name.local, name.namespace, false) != 0
        || count(
            names, kind,
            // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "Dec13 67e6dc3c60c3: The capture=true count only matches catch-all categories, which ignore the dummy local name.")]
            "", None, true,
        ) != 0
}

#[must_use]
pub(crate) fn reserved(names: &[FieldName], kind: FieldKind, name: XmlName<'_>) -> bool {
    count(names, kind, name.local, name.namespace, false) != 0
}

pub(super) fn collision(
    names: &[FieldName],
    kind: FieldKind,
    name: XmlName<'_>,
) -> Result<(), Error> {
    if reserved(names, kind, name) {
        Err(Error::mapping(
            "captured XML name collides with a known field",
        ))
    } else {
        Ok(())
    }
}

pub trait FromXmlEventsFields: Sized {
    const NAMES: &'static [FieldName];
    const DENY_UNKNOWN: bool = false;
    fn fields_state() -> impl ElementState<Self>;
}

pub trait ToXmlEventsFields {
    const NAMES: &'static [FieldName];
    fn validate_fields(&self, _reserved: &[FieldName]) -> Result<(), Error> {
        Ok(())
    }
    fn fields_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a;
}

#[cfg(feature = "dom")]
pub trait FromXmlElementFields: Sized {
    const NAMES: &'static [FieldName];
    const DENY_UNKNOWN: bool = false;
    fn read_fields<S: crate::dom::Navigator + ?Sized>(
        elem: crate::dom::ElementRef<'_, S>,
        context: &mut Context,
        _reserved: &[FieldName],
    ) -> Result<Self, Error>;
}

#[cfg(feature = "readwrite-dom")]
pub trait ToXmlElementFields {
    const NAMES: &'static [FieldName];
    fn validate_fields(&self, _reserved: &[FieldName]) -> Result<(), Error> {
        Ok(())
    }
    fn write_attributes(&self, out: &mut String, context: &mut Context) -> Result<(), Error>;
    fn write_content(&self, out: &mut String, context: &mut Context) -> Result<(), Error>;
    fn append_attributes(
        &self,
        elem: &mut crate::dom::ElementMut<'_>,
        context: &mut Context,
    ) -> Result<(), Error>;
    fn append_content(
        &self,
        elem: &mut crate::dom::ElementMut<'_>,
        context: &mut Context,
    ) -> Result<(), Error>;
}

#[cfg(feature = "dom")]
pub fn validate_element<S: crate::dom::Navigator + ?Sized>(
    elem: crate::dom::ElementRef<'_, S>,
    names: &[FieldName],
    deny_unknown: bool,
    _context: &mut Context,
) -> Result<(), Error> {
    if !deny_unknown {
        return Ok(());
    }
    for attr in elem.attributes() {
        let name = XmlName {
            local: attr.local_name(),
            namespace: attr.namespace_uri(),
            prefix: None,
        };
        if !(claims(names, FieldKind::Attribute, name)
            || name.local == "nil"
                && name.namespace == Some("http://www.w3.org/2001/XMLSchema-instance"))
        {
            return Err(Error::UnknownField(String::from(name.local)));
        }
    }
    for child in elem.as_node().child_elements() {
        let name = XmlName {
            local: child.local_name(),
            namespace: child.namespace_uri(),
            prefix: None,
        };
        if !claims(names, FieldKind::Element, name) {
            return Err(Error::UnknownField(String::from(name.local)));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{FieldKind, FieldName, collision};
    use crate::XmlName;
    use alloc::string::ToString as _;

    #[test]
    fn campaign_capture_collisions_report_the_known_field_and_namespace() {
        let reserved = [FieldName::Name(FieldKind::Attribute, "id", Some("urn:a"))];
        let name = XmlName {
            local: "id",
            namespace: Some("urn:a"),
            prefix: Some("a"),
        };
        assert_eq!(
            collision(&reserved, FieldKind::Attribute, name)
                .expect_err("reserved attribute")
                .to_string(),
            "captured XML name collides with a known field"
        );
        collision(&reserved, FieldKind::Element, name).expect("different category");
        collision(
            &reserved,
            FieldKind::Attribute,
            XmlName {
                namespace: Some("urn:b"),
                ..name
            },
        )
        .expect("different expanded name");
    }
}

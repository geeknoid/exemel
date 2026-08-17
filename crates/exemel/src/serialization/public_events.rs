//! String-valued helpers used by generated mapping implementations.

use super::{Context, Error, ParseValueError};

use crate::model::{Attributes, EventKind, XmlEvent, XmlName};
use alloc::string::String;
use core::fmt;

#[must_use]
pub fn matches_name(name: XmlName<'_>, namespace: Option<&str>, local: &str) -> bool {
    name.matches(namespace, local)
}

#[must_use]
pub fn attribute<'a>(
    attributes: Attributes<'a>,
    namespace: Option<&str>,
    local: &str,
) -> Option<&'a str> {
    attributes.get(namespace, local)
}

pub fn nil(event: &XmlEvent<'_, '_>) -> Result<bool, Error> {
    if let EventKind::StartElement { attributes, .. } = event.kind() {
        attribute(attributes, Some(super::option::XSI), "nil")
            .map_or(Ok(false), super::option::parse_nil)
    } else {
        Ok(false)
    }
}

pub fn reject_nil(event: &XmlEvent<'_, '_>) -> Result<(), Error> {
    if nil(event)? {
        Err(Error::mapping("null is not allowed for a required value"))
    } else {
        Ok(())
    }
}

#[must_use]
pub fn missing_field(name: &str) -> Error {
    Error::MissingField(String::from(name))
}

#[must_use]
pub fn duplicate_field(name: &str) -> Error {
    Error::DuplicateField(String::from(name))
}

#[must_use]
pub fn parse_error(name: &str, source: ParseValueError) -> Error {
    Error::invalid_value(name, source)
}

pub fn format(value: &impl fmt::Display, context: &Context) -> Result<String, Error> {
    let mut output = String::new();
    context.format(value, &mut output)?;
    Ok(output)
}

pub fn validate_name(name: XmlName<'_>) -> Result<(), Error> {
    super::derive_support::events::validate_name(name)
}

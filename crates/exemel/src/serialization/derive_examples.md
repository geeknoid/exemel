# Derive examples

These examples derive the mapping traits with the macros from the `exemel_derive` crate.
The `#[xml(...)]` attributes on types and fields select the XML shape.
The examples need the `derive` and `readwrite-dom` features.

## Reading and writing a value

Derive `ToXmlElement` and `FromXmlElement` to write and read the same type.
The `attribute` key maps the `id` field to an XML attribute.
The `rename` key gives the `name` field the element name `display-name`.
`from_xml` parses the string and reads the document element.

```
# use exemel::{dom, model, serialization};
use {exemel::serialization::FromXmlElement as _, exemel::serialization::ToXmlElement as _};
use exemel_derive::{FromXmlElement, ToXmlElement};

#[derive(Debug, PartialEq, Eq, ToXmlElement, FromXmlElement)]
struct Endpoint {
    #[xml(attribute)]
    id: u32,
    #[xml(rename = "display-name")]
    name: String,
}

# fn main() -> Result<(), exemel::serialization::Error> {
let endpoint = Endpoint {
    id: 7,
    name: "front door".into(),
};
let xml = endpoint.to_xml_element_string(exemel::model::XmlName::new("endpoint"))?;

assert_eq!(xml, r#"<endpoint id="7"><display-name>front door</display-name></endpoint>"#);
assert_eq!(Endpoint::from_xml(&xml)?, endpoint);
# Ok(())
# }
```

## Writing an element

The `text` key maps a field to the direct text of the element.
The writer escapes the `<` and `>` characters in the text.
The caller supplies the element name `note`.

```
# use exemel::{dom, model, serialization};
use exemel::serialization::ToXmlElement as _;
use exemel_derive::ToXmlElement;

#[derive(ToXmlElement)]
struct Note {
    #[xml(attribute)]
    lang: String,
    #[xml(text)]
    body: String,
}

# fn main() -> Result<(), exemel::serialization::Error> {
let note = Note {
    lang: "en".into(),
    body: "hello <world>".into(),
};

assert_eq!(note.to_xml_element_string(exemel::model::XmlName::new("note"))?, r#"<note lang="en">hello &lt;world&gt;</note>"#);
# Ok(())
# }
```

## Reading an element

`from_xml` reads the `lang` attribute and the direct text of the element.
A text field joins all direct text of the element and omits the text of child elements.
The type does not use `deny_unknown`, so the reader ignores the unknown `child` element.

```
# use exemel::{dom, model, serialization};
use exemel::serialization::FromXmlElement as _;
use exemel_derive::FromXmlElement;

#[derive(Debug, PartialEq, FromXmlElement)]
struct Note {
    #[xml(attribute)]
    lang: String,
    #[xml(text)]
    body: String,
}

# fn main() -> Result<(), exemel::serialization::Error> {
let note = Note::from_xml(r#"<note lang="en">hello<child>ignored</child> world</note>"#)?;
assert_eq!(
    note,
    Note {
        lang: "en".into(),
        body: "hello world".into()
    }
);
# Ok(())
# }
```

## Borrowing from a document

The `FromXmlElementBorrowed` derive reads fields that borrow from a parsed document.
The `borrow` key marks each borrowed field.
Borrowed attributes and text accept `&str`, `&[u8]`, and `Cow`.
The result cannot outlive the document.

```compile_fail,E0597
# use exemel::{dom, model, serialization};
# use exemel::serialization::FromXmlElementBorrowed as _;
# use exemel_derive::FromXmlElementBorrowed;
# #[derive(FromXmlElementBorrowed)]
# struct Note<'a> {
#     #[xml(text, borrow)]
#     text: &'a str,
# }
let note;
{
    let reader = exemel::stream::adapters::StringEventReader::from_str("<note>hello</note>");
    let document = dom::Document::parse(reader).unwrap();
    note = Note::from_xml_element_borrowed(document.document_element().unwrap()).unwrap();
}
assert_eq!(note.text, "hello");
```

```
# use exemel::{dom, model, serialization};
use std::borrow::Cow;
use exemel::serialization::FromXmlElementBorrowed as _;
use exemel::stream::adapters::StringEventReader;
use exemel_derive::FromXmlElementBorrowed;

#[derive(FromXmlElementBorrowed)]
struct Note<'a> {
    #[xml(attribute, borrow)]
    id: &'a str,
    #[xml(text, borrow)]
    text: Cow<'a, str>,
}

# fn main() -> Result<(), Box<dyn std::error::Error>> {
let input = String::from("<note id='n'>hello</note>");
let document = exemel::dom::Document::parse(StringEventReader::from_str(&input))?;
let root = document.document_element().ok_or("missing document element")?;
let note = Note::from_xml_element_borrowed(root)?;
assert_eq!(note.id, "n");
assert_eq!(note.text, Cow::Borrowed("hello"));
# Ok(())
# }
```

## Custom bounds and flattened fields

`bound(read = "")` disables inferred read bounds. The field type still needs
to implement `FromXmlValue`.

```compile_fail,E0277
# use exemel::{dom, model, serialization};
use exemel_derive::FromXmlElement;

#[derive(FromXmlElement)]
#[xml(bound(read = ""))]
struct Record<T> {
    value: T,
}
```

Flattened fields must use distinct XML names. An alias also counts as a name.

```compile_fail,E0080
# use exemel::{dom, model, serialization};
use exemel::serialization::FromXmlElement as _;
use exemel_derive::FromXmlElement;

#[derive(FromXmlElement)]
struct First {
    #[xml(alias = "shared")]
    value: u32,
}

#[derive(FromXmlElement)]
struct Second {
    shared: u32,
}

#[derive(FromXmlElement)]
struct Record {
    #[xml(flatten)]
    first: First,
    #[xml(flatten)]
    second: Second,
}

let _ = Record::from_xml("<root/>");
```

A catch-all field must use a type that handles its XML category.

```compile_fail,E0080
# use exemel::{dom, model, serialization};
use exemel::serialization::FromXmlElement as _;
use exemel_derive::FromXmlElement;

#[derive(FromXmlElement)]
struct Record {
    #[xml(catch_all = "children")]
    attributes: serialization::UnknownAttributes,
}

let _ = Record::from_xml("<root/>");
```

## Borrowing from events

The `FromXmlEventsBorrowed` derive reads borrowed fields directly from XML events.
`borrowed_decoder` creates a decoder with explicit limits.
`push` accepts one event at a time, and `finish` returns the value.
In this example, the input contains `&amp;`, and the `Cow` field holds owned text.

```
use std::borrow::Cow;
use exemel::serialization::{FromXmlEventsBorrowed as _, Limits};
use exemel::stream::adapters::StringEventReader;
use exemel_derive::FromXmlEventsBorrowed;

#[derive(FromXmlEventsBorrowed)]
# #[xml(crate = "exemel")]
struct Note<'a> {
    #[xml(attribute, borrow)]
    id: &'a str,
    #[xml(text, borrow)]
    text: Cow<'a, str>,
}

# fn main() -> Result<(), Box<dyn std::error::Error>> {
let input = String::from("<note id='n'>hello &amp; goodbye</note>");
let limits = Limits::default();
let mut decoder = Note::borrowed_decoder(limits);
let mut reader = StringEventReader::from_str(&input);
while let Some(event) = reader.next_event() {
    if decoder.push(&event?).is_err() {
        break;
    }
}
let note = decoder.finish()?;
assert_eq!(note.id, "n");
assert_eq!(note.text, "hello & goodbye");
assert!(matches!(note.text, Cow::Owned(_)));
# Ok(())
# }
```

## Event mapping with a runtime root name

The event derives need only the `derive` feature.
The type has no container `rename`, so the caller selects the root name at run time.
`XmlName` borrows its strings, so keep them alive until the write ends.

```
use exemel::model::XmlName;
use exemel::serialization::{self, ToXmlEvents as _};
use exemel_derive::{FromXmlEvents, ToXmlEvents};

#[derive(Debug, PartialEq, FromXmlEvents, ToXmlEvents)]
# #[xml(crate = "exemel")]
struct Reading {
    #[xml(attribute)]
    sensor: u32,
    value: i32,
}

let local = String::from("temperature");
let reading = Reading { sensor: 7, value: 21 };
let xml = reading.to_xml_string(XmlName::new(&local))?;
assert!(xml.contains("<temperature sensor=\"7\">"));
assert_eq!(<Reading as serialization::FromXmlEvents>::from_xml_str(&xml)?, reading);
# Ok::<(), serialization::Error>(())
```

## A custom scalar field

Implement `FromXmlValue` and `ToXmlValue` to control how a value reads and writes text.
The `scalar` key maps the field to a child element that uses this text conversion.
Return `ParseValueError::custom` when the input breaks a rule for the type.
The mapping error keeps the field path and the original scalar error.

```
use exemel::serialization::{self, FromXmlValue, ToXmlValue, ParseValueError};
use exemel_derive::{FromXmlEvents, ToXmlEvents};

#[derive(Debug, PartialEq)]
struct Percent(u8);

impl FromXmlValue for Percent {
    fn parse_xml_value(input: &str) -> Result<Self, ParseValueError> {
        let value = u8::parse_xml_value(input)?;
        if value > 100 {
            return Err(ParseValueError::custom("percentage must not exceed 100"));
        }
        Ok(Self(value))
    }
}

impl ToXmlValue for Percent {
    fn xml_value(&self) -> impl core::fmt::Display {
        self.0
    }
}

#[derive(Debug, PartialEq, FromXmlEvents, ToXmlEvents)]
# #[xml(crate = "exemel")]
struct Status {
    #[xml(scalar)]
    progress: Percent,
}

let status: Status = serialization::FromXmlEvents::from_xml_str("<status><progress>75</progress></status>")?;
assert_eq!(status.progress, Percent(75));
let error = <Status as serialization::FromXmlEvents>::from_xml_str("<status><progress>101</progress></status>")
    .err()
    .ok_or("expected an error")?;
assert!(error.path().next().is_some());
let serialization::Error::InvalidValue { source, .. } = error.cause() else {
    return Err("expected an invalid value".into());
};
assert_eq!(source.to_string(), "percentage must not exceed 100");
# Ok::<(), Box<dyn std::error::Error>>(())
```

## Nested elements and namespaces

The `nested` key maps the `address` field through the element mapping of `Address`.
The container keys give the root element the name `customer` and the namespace `urn:customers`.
Fields do not inherit the root namespace.
The `deny_unknown` key rejects attributes and child elements that have no field mapping.
With the `readonly-dom` feature, `from_xml_element` also reads from a `ReadOnlyDocument`.

```
# use exemel::{dom, model, serialization};
use {exemel::serialization::FromXmlElement as _, exemel::serialization::ToXmlElement as _};
use exemel_derive::{FromXmlElement, ToXmlElement};

#[derive(Debug, PartialEq, ToXmlElement, FromXmlElement)]
struct Address {
    city: String,
}

#[derive(Debug, PartialEq, ToXmlElement, FromXmlElement)]
#[xml(rename = "customer", namespace = "urn:customers", prefix = "c", deny_unknown)]
struct Customer {
    #[xml(attribute, rename = "id")]
    identifier: u32,
    #[xml(nested)]
    address: Address,
    #[xml(scalar, rename = "active")]
    enabled: bool,
}

# fn main() -> Result<(), Box<dyn std::error::Error>> {
let customer = Customer {
    identifier: 7,
    address: Address { city: "Paris".into() },
    enabled: true,
};
let xml = customer.to_xml_element_string(exemel::model::XmlName::new("customer"))?;
assert_eq!(Customer::from_xml(&xml)?, customer);
# #[cfg(feature = "readonly-dom")] {
let document = exemel::dom::ReadOnlyDocument::parse(exemel::stream::adapters::StringEventReader::from_str(&xml))?;
let root = document.document_element().ok_or("missing document element")?;
assert_eq!(Customer::from_xml_element(root)?, customer);
# }
# Ok(())
# }
```

# exemel_derive

`exemel_derive` contains the derive macros of the [Exemel](https://crates.io/crates/exemel) XML library.
The macros generate code that reads and writes Rust values as XML.
Enable the `derive` feature of `exemel`, which is a default feature.
Import the macros and their traits from `exemel::serialization`, not from this crate.

## Derives

Each derive implements the trait of the same name.
The table gives the `exemel` features that each derive requires.

| Derive | Generated code | Required `exemel` features |
| --- | --- | --- |
| `FromXmlElement` | Reads a value from a document element | `derive`, `dom` |
| `FromXmlElementBorrowed` | Reads a value from a document element, and can borrow stable document text | `derive`, `dom` |
| `ToXmlElement` | Writes a value as a document element | `derive`, `readwrite-dom` |
| `FromXmlEvents` | Decodes a value from XML events | `derive` |
| `FromXmlEventsBorrowed` | Decodes a value from XML events, and keeps only explicitly borrowed input text | `derive` |
| `ToXmlEvents` | Produces XML events for a value on demand | `derive` |

The element input derives read from either document store or a navigator that the caller supplies.
The event derives need neither `dom` nor `std`.

## Supported types and fields

The owned derives support named-field, unit, newtype, and tuple structs, plus enums.
A newtype is a struct with one unnamed field.
The borrowed derives support named-field structs and newtypes.
Borrowed flattened mappings require manual implementations.
Unions and unsupported field mappings fail to compile.

Fields map to child elements by default.
Use `#[xml(attribute)]` for an attribute, `#[xml(text)]` for direct text, and `#[xml(rename = "...")]` for a different XML name.
Use `namespace` and `prefix` for namespaced output.
Reading matches namespace URIs, not prefixes.
`#[xml(deny_unknown)]` rejects unexpected content.

## Documentation

The [attribute reference](src/xml_attributes.md) describes each `#[xml(...)]` option.
The [derive examples](https://docs.rs/exemel/latest/exemel/serialization/index.html#derive-examples) show the macros in use.
The [`exemel` README](https://github.com/geeknoid/exemel/blob/main/crates/exemel/README.md) describes the features and the mapping limits.
`exemel_derive` has no Cargo features and requires Rust 1.95.
It uses the MIT license.

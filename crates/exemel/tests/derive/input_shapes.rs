//! Round trips for generics, `where` clauses, lifetimes, raw identifiers, and empty structs.
//!
//! Runtime assertions verify the generated code's behavior rather than only its token shape.

#![expect(clippy::unwrap_used, reason = "derive input-shape tests")]

use core::fmt::Debug;

use exemel::model::XmlName;
use exemel_derive::{FromXmlElement, ToXmlElement};
use {exemel::serialization::FromXmlElement as _, exemel::serialization::ToXmlElement as _};

#[derive(ToXmlElement)]
struct BorrowNameCollision<'__exemel_parent, '__exemel_parent_> {
    first: &'__exemel_parent str,
    second: &'__exemel_parent_ str,
}

#[test]
fn parent_borrow_lifetime_does_not_shadow_struct_lifetimes() {
    use exemel::dom::Document;
    use exemel::model::XmlName;

    let mut document = Document::new().unwrap();
    let mut parent = document.root_mut().into_node();
    let mut element = {
        let first = String::from("one");
        let second = String::from("two");
        BorrowNameCollision {
            first: &first,
            second: &second,
        }
        .append_xml_element(&mut parent, XmlName::new("root"))
        .unwrap()
    };
    element.set_attribute("extra", "yes").unwrap();
    assert_eq!(element.as_ref().as_node().string_value(), "onetwo");
}
/// A `where` clause must survive onto the generated impl. If it is dropped, this does not compile;
/// if it is duplicated or misplaced, likewise — so compiling at all is half the assertion, and the
/// round trip is the other half.
#[derive(ToXmlElement, FromXmlElement, PartialEq, Debug)]
struct Bounded<T>
where
    T: Clone + Debug,
{
    #[xml(attribute)]
    id: u32,
    value: T,
}

#[test]
fn a_struct_with_a_where_clause_round_trips() {
    let value = Bounded {
        id: 7,
        value: "x".to_owned(),
    };
    let xml = value.to_xml_element_string(XmlName::new("b")).unwrap();
    assert_eq!(xml, r#"<b id="7"><value>x</value></b>"#);
    assert_eq!(Bounded::<String>::from_xml(&xml).unwrap(), value);
}

/// Two bounded generic parameters used in different XML positions.
#[derive(ToXmlElement, FromXmlElement, PartialEq, Debug)]
struct TwoParams<A, B>
where
    A: Debug,
    B: Debug,
{
    #[xml(attribute)]
    key: A,
    body: B,
}

#[test]
fn a_struct_generic_in_both_an_attribute_and_an_element_round_trips() {
    let value = TwoParams {
        key: 3u8,
        body: true,
    };
    let xml = value.to_xml_element_string(XmlName::new("t")).unwrap();
    assert_eq!(xml, r#"<t key="3"><body>true</body></t>"#);
    assert_eq!(TwoParams::<u8, bool>::from_xml(&xml).unwrap(), value);
}

/// Raw identifiers are the case most likely to be mishandled: the field is named `r#type`, but the
/// element name the user expects is `type`. A naive `ident.to_string()` yields `r#type`, which is
/// not a legal XML name at all, so this fails loudly rather than subtly if it regresses.
#[derive(ToXmlElement, FromXmlElement, PartialEq, Debug)]
struct RawIdents {
    #[xml(attribute)]
    r#type: String,
    r#match: String,
    r#struct: Option<String>,
}

#[test]
fn raw_identifier_fields_map_to_their_bare_xml_names() {
    let value = RawIdents {
        r#type: "t".to_owned(),
        r#match: "m".to_owned(),
        r#struct: Some("s".to_owned()),
    };
    let xml = value.to_xml_element_string(XmlName::new("r")).unwrap();
    assert_eq!(
        xml, r#"<r type="t"><match>m</match><struct>s</struct></r>"#,
        "the `r#` prefix is Rust syntax, not part of the name, and must not reach the document"
    );
    assert_eq!(RawIdents::from_xml(&xml).unwrap(), value);
}

/// A raw identifier that is renamed must use the rename, not the identifier.
#[derive(ToXmlElement, FromXmlElement, PartialEq, Debug)]
struct RenamedRawIdent {
    #[xml(attribute, rename = "kind")]
    r#type: String,
}

#[test]
fn a_renamed_raw_identifier_uses_the_rename() {
    let value = RenamedRawIdent {
        r#type: "k".to_owned(),
    };
    let xml = value.to_xml_element_string(XmlName::new("r")).unwrap();
    assert_eq!(xml, r#"<r kind="k"></r>"#);
    assert_eq!(RenamedRawIdent::from_xml(&xml).unwrap(), value);
}

/// A struct with no fields at all: the expansion must produce an empty element and must not, for
/// instance, emit a start tag with no matching end tag.
#[derive(ToXmlElement, FromXmlElement, PartialEq, Debug)]
#[expect(
    clippy::empty_structs_with_brackets,
    reason = "empty named structs retain field-based mapping rather than strict unit mapping"
)]
struct Empty {}

#[test]
fn a_struct_with_no_fields_round_trips_as_an_empty_element() {
    let value = Empty {};
    let xml = value.to_xml_element_string(XmlName::new("e")).unwrap();
    assert_eq!(xml, "<e></e>");
    assert_eq!(Empty::from_xml(&xml).unwrap(), value);
    assert_eq!(Empty::from_xml("<e/>").unwrap(), value);
}

/// A lifetime parameter is legal on the container even though `FromXmlElement` refuses borrowed *field*
/// types, and `ToXmlElement` may borrow freely. This pins that the parameter is carried onto the impl
/// rather than dropped.
#[derive(ToXmlElement, PartialEq, Debug)]
struct Borrowing<'a> {
    #[xml(attribute)]
    name: &'a str,
    body: &'a str,
}

#[test]
fn a_struct_with_a_lifetime_serializes() {
    let owned = "hello".to_owned();
    let value = Borrowing {
        name: "n",
        body: &owned,
    };
    assert_eq!(
        value.to_xml_element_string(XmlName::new("b")).unwrap(),
        r#"<b name="n"><body>hello</body></b>"#
    );
}

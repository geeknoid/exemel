//! Borrowed or owned XML text values.

use exemel::model::XmlText;
use std::borrow::{Borrow, Cow};
use std::collections::HashMap;
use std::hash::Hash;

#[test]
fn string_conversion_reuses_owned_xml_text() {
    fn consume(value: impl Into<String>) -> String {
        value.into()
    }

    let borrowed = XmlText::from("a<&b");
    assert_eq!(String::from(borrowed.clone()), "a<&b");
    assert_eq!(consume(borrowed), "a<&b");
    let owned = XmlText::from(String::from("a<&b"));
    let pointer = owned.as_ptr();
    let result = consume(owned);
    assert_eq!(result, "a<&b");
    assert_eq!(result.as_ptr(), pointer);
}

#[test]
fn xml_text_hash_depends_on_its_contents() {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::Hasher;

    fn hash(text: &XmlText<'_>) -> u64 {
        let mut state = DefaultHasher::new();
        text.hash(&mut state);
        state.finish()
    }

    assert_ne!(hash(&XmlText::from("alpha")), hash(&XmlText::from("beta")));
    assert_eq!(
        hash(&XmlText::Borrowed("same")),
        hash(&XmlText::from(String::from("same")))
    );
}

#[test]
fn xml_text_views_conversions_and_map_lookups_agree_on_content() {
    let b = XmlText::Borrowed("hi");
    assert_eq!(b.as_str(), "hi");
    assert!(!b.is_empty());
    assert!(XmlText::Borrowed("").is_empty());
    assert!(b.eq("hi"));
    assert_eq!(&*b, "hi");
    assert_eq!(format!("{b}"), "hi");
    assert!(format!("{b:?}").contains("hi"));

    let owned = XmlText::from(String::from("hi"));
    assert_eq!(b, owned);
    assert_eq!(XmlText::Borrowed("hi").into_string(), "hi");
    assert_eq!(owned.clone().into_string(), "hi");
    let static_text = b.into_owned();
    assert_eq!(static_text.as_str(), "hi");

    let from_borrow = XmlText::from(Cow::Borrowed("c"));
    let from_owned = XmlText::from(Cow::Owned(String::from("c")));
    assert_eq!(from_borrow, from_owned);
    assert_eq!(XmlText::from("z"), XmlText::Borrowed("z"));

    let mut map: HashMap<XmlText<'static>, u32> = HashMap::new();
    map.insert(XmlText::Owned("k".into()), 1);
    assert_eq!(map.get(&XmlText::Borrowed("k")), Some(&1));
}

#[test]
fn xml_text_borrows_as_str_and_converts_to_the_owned_variant() {
    let owned = XmlText::from(String::from("owned"));
    assert_eq!(AsRef::<str>::as_ref(&owned), "owned");
    assert_eq!(Borrow::<str>::borrow(&owned), "owned");
    assert_eq!(owned.clone().into_owned(), XmlText::Owned("owned".into()));
}

#[test]
fn xml_text_equality_and_hash_are_content_based() {
    assert_ne!(XmlText::from("a"), XmlText::from("b"));
    assert_eq!(XmlText::from("a"), XmlText::from("a"));
    // PartialEq<str>: compare against a bare `str` via the method to avoid an owned temporary.
    assert!(!XmlText::from("a").eq("b"));
    assert!(XmlText::from("a").eq("a"));
    // Hashing must match the underlying str so lookups by &str (via Borrow<str>) succeed.
    let mut m: HashMap<XmlText<'_>, i32> = HashMap::new();
    m.insert(XmlText::from("key"), 7);
    assert_eq!(m.get("key"), Some(&7));
    assert_eq!(m.get("other"), None);
}

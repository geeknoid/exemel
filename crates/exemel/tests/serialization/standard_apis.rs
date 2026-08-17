//! Interactions between mapping wrappers and standard collection APIs.
#![expect(clippy::unwrap_used, reason = "test fixtures")]

use exemel::model::XmlName;
use exemel::serialization::Content;
use exemel::serialization::OwnedName;
use exemel::serialization::UnknownAttributes;
use exemel::serialization::{
    AttributeMap, Binary, BufferedElement, Context, FromXmlEvents, Hex, Limits, MixedContent,
    PlatformBytes, Scalar, Sequence, Snapshot, SortedMap, SortedSet, ToXmlEvents, UnknownChildren,
    UnknownText,
};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, hash_map::RandomState};
use std::ffi::CString;
use std::hash::BuildHasher;

#[test]
fn sequence_hash_distinguishes_distinct_contents() {
    let hashes = RandomState::new();
    assert_ne!(
        hashes.hash_one(Sequence::<Vec<u32>>::from(vec![1])),
        hashes.hash_one(Sequence::<Vec<u32>>::from(vec![2]))
    );
}

#[test]
fn into_inner_returns_captured_text() {
    assert_eq!(
        UnknownText::from(String::from("hello")).into_inner(),
        "hello"
    );
}

#[test]
fn converted_wrappers_mutate_map_and_recover_owned_values() {
    let mut binary = Binary::from(vec![1_u8, 2]);
    binary.as_mut().push(3);
    let xml = binary.to_xml_string(XmlName::new("bytes")).unwrap();
    assert_eq!(
        Binary::<Vec<u8>>::from_xml_str(&xml).unwrap().into_inner(),
        [1, 2, 3]
    );
    let hex = Hex::from(binary.into_inner());
    let xml = hex.to_xml_string(XmlName::new("hex")).unwrap();
    assert_eq!(Hex::<Vec<u8>>::from_xml_str(&xml).unwrap(), hex);

    let mut scalar = Scalar::from(7_u32);
    *scalar.as_mut() += 1;
    let snapshot = Snapshot::from(Cell::new(scalar.into_inner()));
    snapshot.as_ref().set(9);
    let xml = snapshot.to_xml_string(XmlName::new("n")).unwrap();
    assert_eq!(u32::from_xml_str(&xml).unwrap(), 9);
    assert_eq!(snapshot.into_inner().into_inner(), 9);

    let platform = PlatformBytes::from(CString::new("platform").unwrap());
    let xml = platform.to_xml_string(XmlName::new("p")).unwrap();
    assert_eq!(
        PlatformBytes::<CString>::from_xml_str(&xml)
            .unwrap()
            .into_inner(),
        platform.into_inner()
    );
}

#[test]
fn collection_wrappers_preserve_mapping_after_extend_mutation_and_owned_iteration() {
    let mut sorted: SortedMap<BTreeMap<String, u32>> =
        [("b".into(), 2), ("a".into(), 1)].into_iter().collect();
    sorted.extend([("c".into(), 3)]);
    for (_, value) in &mut sorted {
        *value *= 10;
    }
    let mut attributes = AttributeMap::from(sorted.into_iter().collect::<BTreeMap<_, _>>());
    for (_, value) in &mut attributes {
        *value += 1;
    }
    let xml = attributes.to_xml_string(XmlName::new("map")).unwrap();
    let decoded = AttributeMap::<BTreeMap<String, u32>>::from_xml_str(&xml).unwrap();
    assert_eq!(
        decoded
            .iter()
            .map(|(key, value)| (key.as_str(), *value))
            .collect::<Vec<_>>(),
        [("a", 11), ("b", 21), ("c", 31)]
    );

    let mut set: SortedSet<BTreeSet<u32>> = decoded.into_iter().map(|(_, value)| value).collect();
    set.extend([11, 41]);
    assert_eq!(set.iter().copied().collect::<Vec<_>>(), [11, 21, 31, 41]);
    let mut sequence: Sequence<Vec<u32>> = Sequence::from(set.into_iter().collect::<Vec<_>>());
    sequence.extend([51]);
    for value in &mut sequence {
        *value += 1;
    }
    let xml = sequence.to_xml_string(XmlName::new("items")).unwrap();
    let recovered = Sequence::<Vec<u32>>::from_xml_str(&xml).unwrap();
    assert_eq!(
        recovered.into_iter().collect::<Vec<_>>(),
        [12, 22, 32, 42, 52]
    );
}

#[test]
fn captured_elements_compare_and_hash_resolved_content_not_interner_identity() {
    let first =
        BufferedElement::from_xml_str("<x:item xmlns:x='urn:test' n='7'>value</x:item>").unwrap();
    let second =
        BufferedElement::from_xml_str("<x:item xmlns:x='urn:test' n='7'>value</x:item>").unwrap();
    let mut children = UnknownChildren::new();
    children.extend([first]);
    let equivalent = UnknownChildren::from(vec![second]);
    assert_eq!(children, equivalent);
    let hashes = RandomState::new();
    assert_eq!(hashes.hash_one(&children), hashes.hash_one(&equivalent));
    let children: UnknownChildren = children.into_iter().collect();
    let child = children.into_inner().pop().unwrap();
    assert_eq!(
        child
            .decode_with_context::<String>(&Context::new(Limits::new()))
            .unwrap(),
        "value"
    );
    let changed =
        BufferedElement::from_xml_str("<x:item xmlns:x='urn:other' n='7'>value</x:item>").unwrap();
    assert_ne!(child, changed);

    let mut text = UnknownText::from(String::from("captured"));
    text.as_mut().push_str(" text");
    assert_eq!(text.to_string(), "captured text");
    let mut mixed: MixedContent<u32> = vec![Content::Text(text.into_inner())].into();
    mixed.as_mut().push(Content::Element {
        name: OwnedName::new(XmlName::new("n")),
        value: 7,
    });
    let xml = mixed.to_xml_string(XmlName::new("p")).unwrap();
    let decoded = MixedContent::<u32>::from_xml_str(&xml).unwrap();
    assert_eq!(decoded, mixed);
}

#[cfg(feature = "derive")]
#[test]
fn unknown_collection_conversions_preserve_captured_fields_on_output() {
    #[derive(FromXmlEvents, ToXmlEvents)]
    #[xml(crate = "exemel")]
    struct Capture {
        #[xml(catch_all = "attributes")]
        attributes: UnknownAttributes,
        #[xml(catch_all = "children")]
        children: UnknownChildren,
        #[xml(catch_all = "text")]
        text: UnknownText,
    }

    let mut value = Capture::from_xml_str("<v id='7'>before<a>one</a></v>").unwrap();
    for (_, text) in &mut value.attributes {
        text.push('0');
    }
    value
        .attributes
        .extend([(OwnedName::new(XmlName::new("extra")), "yes".into())]);
    value
        .children
        .extend([BufferedElement::from_xml_str("<b>two</b>").unwrap()]);
    value.text.as_mut().push_str(" after");
    value.attributes = value.attributes.into_iter().collect();
    let xml = value.to_xml_string(XmlName::new("v")).unwrap();
    let recovered = Capture::from_xml_str(&xml).unwrap();
    assert_eq!(recovered.attributes, value.attributes);
    assert_eq!(recovered.children, value.children);
    assert_eq!(recovered.text, value.text);
}

#[test]
fn wrapper_constructors_as_ref_and_borrowed_iteration_preserve_entries() {
    let mut unknown_attrs = UnknownAttributes::new();
    assert_eq!(unknown_attrs.as_ref().len(), 0);
    unknown_attrs.extend([(OwnedName::new(XmlName::new("k")), String::from("v"))]);
    for (_, value) in unknown_attrs.iter_mut() {
        value.push('!');
    }
    let borrowed_attrs: Vec<_> = (&unknown_attrs)
        .into_iter()
        .map(|(name, value)| (name.as_name().local, value.as_str()))
        .collect();
    assert_eq!(borrowed_attrs, [("k", "v!")]);
    assert_eq!(unknown_attrs.into_inner().len(), 1);

    let mut unknown_children = UnknownChildren::new();
    unknown_children.extend([BufferedElement::from_xml_str("<a/>").expect("parse a")]);
    assert_eq!(unknown_children.as_ref().len(), 1);
    for child in unknown_children.iter_mut() {
        *child = BufferedElement::from_xml_str("<b/>").expect("parse b");
    }
    assert_eq!((&unknown_children).into_iter().count(), 1);
    assert_eq!(
        (&unknown_children)
            .into_iter()
            .next()
            .expect("one child")
            .name()
            .local,
        "b"
    );

    let mut unknown_text = UnknownText::new();
    assert_eq!(unknown_text.as_ref(), "");
    unknown_text.as_mut().push_str("note");
    assert_eq!(unknown_text.as_ref(), "note");

    let mut sequence = Sequence::new(vec![1_u32, 2]);
    for item in sequence.iter_mut() {
        *item += 10;
    }
    assert_eq!(
        (&sequence).into_iter().copied().collect::<Vec<_>>(),
        [11, 12]
    );

    let mut sorted_map: SortedMap<BTreeMap<String, u32>> =
        SortedMap::from(BTreeMap::from([(String::from("a"), 1)]));
    for (_, value) in sorted_map.iter_mut() {
        *value += 5;
    }
    assert_eq!(
        (&sorted_map)
            .into_iter()
            .map(|(k, v)| (k.as_str(), *v))
            .collect::<Vec<_>>(),
        [("a", 6)]
    );

    let sorted_set: SortedSet<BTreeSet<u32>> = [3_u32, 4].into_iter().collect();
    assert_eq!(
        (&sorted_set).into_iter().copied().collect::<Vec<_>>(),
        [3, 4]
    );

    let mut attr_map: AttributeMap<BTreeMap<String, u32>> =
        AttributeMap::from(BTreeMap::from([(String::from("x"), 2)]));
    for (_, value) in attr_map.iter_mut() {
        *value *= 3;
    }
    assert_eq!(
        (&attr_map)
            .into_iter()
            .map(|(k, v)| (k.as_str(), *v))
            .collect::<Vec<_>>(),
        [("x", 6)]
    );
}

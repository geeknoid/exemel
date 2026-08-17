#![expect(clippy::unwrap_used, reason = "test code")]
//! `string_range`: string matches mapped to text-node offsets.

use crate::legacy_dom::LegacyNavigatorExt;

use exemel::dom::Document;
use exemel::dom::ElementHandle;
use exemel::dom::NavigatorExt;
use exemel::stream::adapters::StringEventReader;
use exemel::xpath::XPointerRange;
use exemel::xpath::string_range;

#[test]
fn finds_matches_and_maps_to_text_node_offsets() {
    let doc = Document::parse(StringEventReader::from_str(
        "<p>hello world, hello there</p>",
    ))
    .unwrap();
    let p = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let text = doc.cursor_children(p).next().unwrap(); // the single text node
    let ranges = string_range(
        NavigatorExt::node(&doc, p).expect("retained source position"),
        "hello",
        None,
        None,
    );
    assert_eq!(ranges.len(), 2);
    // First "hello" at char offset 0..5, second at 14..19.
    assert_eq!(
        (ranges[0].start().node(), ranges[0].start().offset()),
        (text, 0)
    );
    assert_eq!(
        (ranges[0].end().node(), ranges[0].end().offset()),
        (text, 5)
    );
    assert_eq!(
        (ranges[1].start().node(), ranges[1].start().offset()),
        (text, 13)
    );
    assert_eq!(
        (ranges[1].end().node(), ranges[1].end().offset()),
        (text, 18)
    );
}

#[test]
fn offset_and_length_adjust_the_range() {
    let doc = Document::parse(StringEventReader::from_str("<p>abcXYZdef</p>")).unwrap();
    let p = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    // Match "XYZ" (starts at char 3); offset 1, length 3 -> the match itself.
    let r = string_range(
        NavigatorExt::node(&doc, p).expect("retained source position"),
        "XYZ",
        Some(1),
        Some(3),
    );
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].start().offset(), 3);
    assert_eq!(r[0].end().offset(), 6);
    // offset 4 (one past the 3-char match), length 3 -> "def".
    let r = string_range(
        NavigatorExt::node(&doc, p).expect("retained source position"),
        "XYZ",
        Some(4),
        Some(3),
    );
    assert_eq!(r[0].start().offset(), 6);
    assert_eq!(r[0].end().offset(), 9);
}

#[test]
fn spans_across_nested_elements() {
    let doc = Document::parse(StringEventReader::from_str("<p>foo<b>bar</b>baz</p>")).unwrap();
    let p = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    // Flattened text is "foobarbaz"; "obar" spans the "foo" text node into the <b> text node.
    let ranges = string_range(
        NavigatorExt::node(&doc, p).expect("retained source position"),
        "obar",
        None,
        None,
    );
    assert_eq!(ranges.len(), 1);
    // Start is in the "foo" text node (offset 2 = the second 'o').
    let foo = doc.cursor_children(p).next().unwrap();
    assert_eq!(
        (ranges[0].start().node(), ranges[0].start().offset()),
        (foo, 2)
    );
    // The match ends at the boundary between "bar" and "baz"; that boundary is reported as the
    // start (offset 0) of the "baz" text node.
    let baz = doc.cursor_children(p).nth(2).unwrap();
    assert_eq!((ranges[0].end().node(), ranges[0].end().offset()), (baz, 0));
}

#[test]
fn empty_search_and_no_match_return_nothing() {
    let doc = Document::parse(StringEventReader::from_str("<p>hello</p>")).unwrap();
    let p = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    assert_eq!(
        string_range(
            NavigatorExt::node(&doc, p).expect("retained source position"),
            "",
            None,
            None
        ),
        [] as [XPointerRange; 0]
    );
    assert_eq!(
        string_range(
            NavigatorExt::node(&doc, p).expect("retained source position"),
            "zzz",
            None,
            None
        ),
        [] as [XPointerRange; 0]
    );
}

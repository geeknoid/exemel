//! Typed value parsing with `value_as` and typed setters.
#![expect(
    clippy::assertions_on_result_states,
    clippy::unwrap_used,
    reason = "test code"
)]

use crate::legacy_dom::LegacyNavigatorExt as _;
use exemel::dom::Document;

#[test]
fn value_as_and_set_typed_work_across_node_kinds() {
    let mut doc = Document::new().unwrap();
    let root = doc.create_element("r").unwrap().into_handle().as_node();
    doc.edit(doc.root_handle())
        .unwrap()
        .append_child(root)
        .unwrap();

    // Element text value round-trips through set_typed / value_as.
    let e = doc.create_element("n").unwrap().into_handle().as_node();
    doc.edit(root).unwrap().append_child(e).unwrap();
    doc.edit(e).unwrap().set_value(41).unwrap();
    assert_eq!(doc.resolve(e).unwrap().value_as::<i32>().unwrap(), 41);

    // Attribute, text, cdata, comment, and PI nodes accept set_typed.
    doc.edit(e)
        .unwrap()
        .into_element()
        .unwrap()
        .set_attribute("a", "0")
        .unwrap();
    let a = doc.cursor_attributes(e).next().unwrap();
    doc.edit(a).unwrap().set_value(7).unwrap();
    assert_eq!(
        doc.resolve(e)
            .unwrap()
            .as_element()
            .unwrap()
            .attribute("a")
            .as_deref(),
        Some("7")
    );

    for node in [
        doc.create_text("x").unwrap().into_handle().as_node(),
        doc.create_cdata("x").unwrap().into_handle().as_node(),
        doc.create_comment("x").unwrap().into_handle().as_node(),
    ] {
        doc.edit(root).unwrap().append_child(node).unwrap();
        doc.edit(node).unwrap().set_value(3).unwrap();
        assert_eq!(doc.resolve(node).unwrap().value_as::<u8>().unwrap(), 3);
    }
    let pi = doc.create_pi("t", "d").unwrap().into_handle();
    doc.edit(root).unwrap().append_child(pi).unwrap();
    doc.edit(pi).unwrap().set_value(9).unwrap();

    assert!(doc.root_mut().into_node().set_value(1).is_err());
}

#[test]
fn value_as_parses_booleans() {
    let mut doc = Document::new().unwrap();
    let mut e = doc.append_element("flag").unwrap();
    e.set_text("true").unwrap();
    assert!(e.as_ref().as_node().value_as::<bool>().unwrap());
    e.set_text("0").unwrap();
    assert!(!e.as_ref().as_node().value_as::<bool>().unwrap());
    e.set_text("notabool").unwrap();
    assert!(e.as_ref().as_node().value_as::<bool>().is_err());
}

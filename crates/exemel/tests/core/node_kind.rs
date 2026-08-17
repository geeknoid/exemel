//! Node kind classification.

use exemel::model::NodeKind;

#[test]
fn text_and_cdata_are_character_data_and_elements_are_not() {
    assert!(NodeKind::Text.is_character_data());
    assert!(NodeKind::CData.is_character_data());
    assert!(!NodeKind::Element.is_character_data());
}

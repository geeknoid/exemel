use super::*;
use crate::serialization::{Limits, element_state::NativeState as _};
use alloc::string::ToString;
use alloc::vec;

#[test]
fn campaign_unit_terminal_phase_remains_exhausted_at_integer_boundary() {
    use crate::serialization::event_source::NativeSource as _;

    let mut names = Interner::new();
    let mut text = String::new();
    let mut context = Context::new(Limits::default());
    for phase in [i32::MAX - 1, i32::MAX] {
        let mut source = unit_source_with_phase(XmlName::new("v"), phase);
        for _ in 0..3 {
            assert!(
                source
                    .next(&mut names, &mut text, &mut context)
                    .expect("an exhausted source cannot fail")
                    .is_none()
            );
        }
    }
}

#[test]
fn unit_state_rejects_premature_content_nested_roots_and_nil() {
    let mut names = Interner::new();
    let mut context = Context::new(Limits::default());
    let start = events::start(XmlName::new("v"), Vec::new(), &mut names).expect("valid start");
    for event in [
        XmlEvent::Comment("before".into()),
        XmlEvent::Text("".into()),
        XmlEvent::EndElement {
            name: crate::QName::local(names.intern("v")),
            expanded: crate::ExpandedName::no_namespace(names.intern("v")),
        },
    ] {
        assert_eq!(
            <()>::element_state()
                .push(&event, &names, &mut context)
                .expect_err("content precedes root")
                .to_string(),
            "unit requires an empty element"
        );
    }
    let mut state = <()>::element_state();
    state
        .push(&start, &names, &mut context)
        .expect("root accepted");
    assert_eq!(
        state
            .push(&start, &names, &mut context)
            .expect_err("nested unit")
            .to_string(),
        "unit requires an empty element"
    );
    let attribute = events::start(
        XmlName::new("v"),
        vec![(XmlName::new("ordinary"), String::from("value"))],
        &mut names,
    )
    .expect("ordinary attribute is well-formed");
    assert_eq!(
        <()>::element_state()
            .push(&attribute, &names, &mut context)
            .expect_err("unit cannot have ordinary attributes")
            .to_string(),
        "unit requires an empty element"
    );
    let nil = events::start(
        XmlName::new("v"),
        vec![(
            XmlName {
                local: "nil",
                prefix: Some("xsi"),
                namespace: Some(crate::serialization::option::XSI),
            },
            String::from("true"),
        )],
        &mut names,
    )
    .expect("well-formed nil attribute");
    <()>::element_state()
        .push(&nil, &names, &mut context)
        .expect_err("unit value rejects nil");
}

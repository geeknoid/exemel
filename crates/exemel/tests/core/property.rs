//! Property tests for public XML names and cross-component workflows.

use bolero::check;
use exemel::model::{ExpandedName, QName};

#[test]
fn borrowed_names_compare_by_value_across_distinct_string_storage() {
    check!()
        .with_type::<(String, String)>()
        .for_each(|(namespace, local)| {
            let copied_namespace = namespace.clone();
            let copied_local = local.clone();
            assert_eq!(
                ExpandedName::new(Some(namespace), local),
                ExpandedName::new(Some(&copied_namespace), &copied_local)
            );
            assert_eq!(QName::local(local), QName::local(&copied_local));
            assert_eq!(
                QName::prefixed(namespace, local),
                QName::prefixed(&copied_namespace, &copied_local)
            );
        });
}

#[cfg(all(
    feature = "std",
    feature = "readwrite-dom",
    feature = "xsd",
    feature = "schematron",
    feature = "c14n"
))]
mod workflows {
    //! An opt-in failing assertion exercises replay without changing production code.
    #![expect(
        clippy::indexing_slicing,
        clippy::unwrap_used,
        clippy::panic,
        reason = "bounded generated replay inputs and test assertions"
    )]

    use exemel::dom::NodeRef;
    use std::collections::BTreeSet;

    use exemel::c14n::{CanonicalizationEngine, CanonicalizationMode};
    use exemel::dom::Document;
    use exemel::schematron::{Schematron, ValidationItem};
    use exemel::stream::adapters::StringEventReader;
    use exemel::xsd::{Schema, infer};
    use serde_json::{Value, json};
    use std::env;
    use std::fs;

    fn generated(kind: &str, seed: &[u8]) -> Value {
        let value = seed.first().copied().unwrap_or(0);
        let other = seed.get(1).copied().unwrap_or(1);
        let xml = format!("<r><v>{value}</v><v>{other}</v></r>");
        let schema = format!(
            "<schema><pattern><rule context=\"v\"><assert test=\". = '{value}'\">different</assert>\
             </rule></pattern></schema>"
        );
        json!({
            "version": 1, "kind": kind, "generator_bytes": seed, "xml": xml, "schema": schema,
            "values": [value, other], "mode": value % 3, "comments": other & 1 == 0,
            "subset_child_index": other % 2,
            "oracle": "inference-round-trip / independent-numeric-equality / literal-subtree-v1"
        })
    }

    fn exercise(case: &Value) {
        assert_eq!(case["version"], 1);
        let xml = case["xml"].as_str().unwrap();
        let document = Document::parse(StringEventReader::from_str(xml)).unwrap();
        match case["kind"].as_str().unwrap() {
            "inference" => {
                let source = infer(&document).unwrap();
                let schema =
                    Schema::compile(Document::parse(StringEventReader::from_str(&source)).unwrap())
                        .unwrap()
                        .into_result()
                        .unwrap();
                assert!(schema.validate(&document).unwrap().is_valid());
            }
            "paired" => {
                let schema = Schematron::compile(
                    Document::parse(StringEventReader::from_str(
                        case["schema"].as_str().unwrap(),
                    ))
                    .unwrap(),
                )
                .unwrap()
                .into_result()
                .unwrap();
                let findings = schema
                    .validate(&document)
                    .map(|item| match item.unwrap() {
                        ValidationItem::Message(message) => {
                            assert_eq!(message.text(), "different");
                            1
                        }
                        ValidationItem::Document(_) => panic!("unexpected request"),
                    })
                    .sum::<usize>();
                assert_eq!(
                    findings,
                    usize::from(case["values"][0] != case["values"][1])
                );
            }
            "subset" => {
                let mode = match case["mode"].as_u64().unwrap() {
                    0 => CanonicalizationMode::InclusiveXml10,
                    1 => CanonicalizationMode::InclusiveXml11,
                    2 => CanonicalizationMode::Exclusive,
                    _ => panic!("invalid replay mode"),
                };
                let selected =
                    usize::try_from(case["subset_child_index"].as_u64().unwrap()).unwrap();
                assert!(selected < 2);
                let element = document.document_element().unwrap();
                let node = element.as_node().children().nth(selected).unwrap();
                let mut nodes = BTreeSet::from([node.handle()]);
                nodes.extend(node.children().map(NodeRef::handle));
                let engine = CanonicalizationEngine::builder()
                    .mode(mode)
                    .comments(case["comments"].as_bool().unwrap())
                    .build();
                let memory = bytesbuf::mem::GlobalPool::new();
                let mut output = Vec::new();
                for chunk in engine.canonicalize_subset(&document, nodes.iter().copied(), &memory) {
                    chunk
                        .unwrap()
                        .consume_all_slices(|slice| output.extend_from_slice(slice));
                }
                assert_eq!(
                    String::from_utf8(output).unwrap(),
                    format!("<v>{}</v>", case["values"][selected])
                );
            }
            _ => panic!("unknown replay kind"),
        }
        if env::var_os("EXEMEL_PROPERTY_FORCE_FAILURE").is_some() {
            if let Some(path) = env::var_os("EXEMEL_PROPERTY_CAPTURE") {
                fs::write(path, serde_json::to_vec_pretty(case).unwrap()).unwrap();
            }
            panic!("controlled replay failure after the real property passed: {case}");
        }
    }

    fn property(kind: &str) {
        if let Some(path) = env::var_os("EXEMEL_PROPERTY_REPLAY") {
            let case: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
            assert_eq!(case["kind"], kind);
            exercise(&case);
        } else {
            bolero::check!()
                .with_type::<Vec<u8>>()
                .for_each(|seed| exercise(&generated(kind, seed)));
        }
    }

    #[test]
    fn inferred_schema_validates_its_source_document() {
        property("inference");
    }

    #[test]
    fn schematron_reports_a_finding_only_when_values_differ() {
        property("paired");
    }

    #[test]
    fn canonical_subset_serializes_the_selected_child_in_each_mode() {
        property("subset");
    }
}

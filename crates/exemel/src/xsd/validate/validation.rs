use super::check::{self, Checker};
use super::schema;
use super::{Psvi, ValidationErrorCategory, ValidationErrors};
use crate::dom::NodeSource;
use crate::dom::{Navigator, NodeRef};
use alloc::string::String;
use alloc::vec::Vec;

pub(crate) fn check_instance_precomputed(
    schema: &schema::Schema,
    schema_errors: &[String],
    instance: &(impl Navigator + ?Sized),
) -> Result<(), ValidationErrors> {
    check_instance_with_scratch(
        schema,
        schema_errors,
        instance,
        &mut super::regex::MatchScratch::default(),
        &mut Vec::new(),
    )
}

pub(in crate::xsd) fn check_instance_with_scratch(
    schema: &schema::Schema,
    schema_errors: &[String],
    instance: &(impl Navigator + ?Sized),
    scratch: &mut super::regex::MatchScratch,
    all_counts: &mut Vec<Vec<u32>>,
) -> Result<(), ValidationErrors> {
    let Some(inst_root) = NodeRef::from_position(instance, instance.storage_root())
        .child_elements()
        .next()
    else {
        return Err(one_msg("instance has no document element"));
    };
    let mut checker = Checker::new(schema, instance);
    checker.swap_match_scratch(scratch);
    checker.swap_all_counts_scratch(all_counts);
    checker.check_root(inst_root.as_node());
    checker.restore_resource_failure();
    checker.swap_match_scratch(scratch);
    checker.swap_all_counts_scratch(all_counts);
    // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="MatchScratch::reset only clears primitive lengths; every subsequent regex simulation rebuilds its active sets and clears its epsilon stack before use, retaining the same allocation capacity.")]
    scratch.reset();
    if schema_errors.is_empty() && checker.entries.is_empty() {
        Ok(())
    } else {
        Err(ValidationErrors::from_checker(
            schema_errors,
            checker.entries,
        ))
    }
}

pub(crate) fn check_instance_psvi_precomputed(
    schema: &schema::Schema,
    schema_errors: &[String],
    instance: &(impl Navigator + ?Sized),
) -> Result<Psvi, ValidationErrors> {
    let Some(inst_root) = NodeRef::from_position(instance, instance.storage_root())
        .child_elements()
        .next()
    else {
        return Err(one_msg("instance has no document element"));
    };
    let mut checker = Checker::new_with_psvi(schema, instance);
    checker.check_root(inst_root.as_node());
    checker.restore_resource_failure();
    if schema_errors.is_empty() && checker.entries.is_empty() {
        Ok(checker.take_psvi())
    } else {
        Err(ValidationErrors::from_checker(
            schema_errors,
            checker.entries,
        ))
    }
}

pub(crate) fn schema_correctness_errors(
    schema: &schema::Schema,
    upa_prechecked: bool,
) -> Result<Vec<String>, crate::xsd::CompilationError> {
    let mut remaining = schema.upa_work_remaining;
    check::schema_errors_with_budget(schema, schema.xsd11, upa_prechecked, &mut remaining)
}

fn one_msg(message: &str) -> ValidationErrors {
    ValidationErrors::from_instance_message(
        ValidationErrorCategory::ContentModel,
        String::from(message),
    )
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test code")]

    use super::*;
    use crate::dom::ReadOnlyDocument as Document;
    use crate::stream::adapters::StringEventReader;
    use crate::xsd::extract_hints_from_document;
    use alloc::format;
    use alloc::string::ToString;
    use alloc::vec;

    #[test]
    fn campaign_validation_round_trips_unused_warm_regex_and_all_group_storage_on_every_verdict() {
        let schema = super::super::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r" type="xs:string"/></xs:schema>"#,
            &|_| None,
        ).expect("schema");
        let mut scratch = super::super::regex::MatchScratch::default();
        assert!(super::super::regex::Regex::compile("(é|ö)c").is_match_with("éc", &mut scratch));
        let regex_capacity = scratch.retained_capacity();
        assert!(regex_capacity > 0);
        let mut all_counts = vec![Vec::<u32>::with_capacity(19)];
        let counts = all_counts[0].as_ptr();
        for (xml, valid) in [("<r>value</r>", true), ("<r><bad/></r>", false)] {
            let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(xml))
                .expect("document");
            assert_eq!(
                check_instance_with_scratch(&schema, &[], &doc, &mut scratch, &mut all_counts)
                    .is_ok(),
                valid
            );
            assert_eq!(scratch.retained_capacity(), regex_capacity);
            assert_eq!(all_counts.len(), 1);
            assert_eq!(all_counts[0].as_ptr(), counts);
            assert_eq!(all_counts[0].capacity(), 19);
        }
    }

    fn validates(schema: &schema::Schema, xml: &str) -> bool {
        let doc = Document::parse(StringEventReader::from_str(xml)).expect("valid instance XML");
        check_instance_precomputed(schema, &[], &doc).is_ok()
    }

    #[test]
    fn all_group_workspace_buffers_reset_after_failures_and_schema_changes() {
        use crate::xsd::{Schema as PreparedSchema, ValidationWorkspace};

        let document = |xml: &str| Document::parse(StringEventReader::from_str(xml)).unwrap();
        let prepared = |members: &str| {
            PreparedSchema::compile(document(&format!(
            "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'><xs:element name='r'><xs:complexType><xs:all>{members}</xs:all></xs:complexType></xs:element></xs:schema>"
        ))).unwrap().into_result().unwrap()
        };
        let first = prepared(
            "<xs:element name='a' type='xs:integer'/><xs:element name='b' type='xs:integer'/>",
        );
        let mut workspace = ValidationWorkspace::default();
        assert!(
            first
                .validate_with_workspace(&document("<r><b>2</b><a>1</a></r>"), &mut workspace)
                .unwrap()
                .is_valid()
        );
        assert!(
            !workspace.all_counts.is_empty(),
            "all-group capacity must return to the caller"
        );
        assert!(workspace.all_counts.iter().all(Vec::is_empty));
        assert!(
            !first
                .validate_with_workspace(&document("<r><a>1</a></r>"), &mut workspace)
                .unwrap()
                .is_valid()
        );
        assert!(workspace.all_counts.iter().all(Vec::is_empty));
        let other = prepared(
            "<xs:element name='x' type='xs:integer'/><xs:element name='y' type='xs:integer'/><xs:element name='z' type='xs:integer'/>",
        );
        assert!(
            other
                .validate_with_workspace(
                    &document("<r><z>3</z><y>2</y><x>1</x></r>"),
                    &mut workspace
                )
                .unwrap()
                .is_valid()
        );
        assert!(
            !other
                .validate_with_workspace(&document("<r><x>1</x></r>"), &mut workspace)
                .unwrap()
                .is_valid()
        );
        assert!(workspace.all_counts.iter().all(Vec::is_empty));
        workspace.clear();
        assert_eq!(workspace.all_counts.capacity(), 0);
        assert!(
            first
                .validate_with_workspace(&document("<r><a>1</a><b>2</b></r>"), &mut workspace)
                .unwrap()
                .is_valid()
        );
    }

    #[test]
    fn pattern_groups_preserve_or_within_a_group_and_and_across_groups() {
        let alternatives = crate::xsd::validate::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:element name="root"><xs:complexType><xs:sequence>
                <xs:element name="child"><xs:simpleType><xs:restriction base="xs:string">
                  <xs:pattern value="A.*"/><xs:pattern value=".*Z"/>
                </xs:restriction></xs:simpleType></xs:element>
              </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            &|_| None,
        )
        .expect("same-level patterns compile");
        assert!(validates(&alternatives, "<root><child>AB</child></root>"));

        let intersections = crate::xsd::validate::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:simpleType name="EndsZ"><xs:restriction base="xs:string">
                <xs:pattern value=".*Z"/>
              </xs:restriction></xs:simpleType>
              <xs:element name="root"><xs:complexType><xs:sequence>
                <xs:element name="child"><xs:simpleType><xs:restriction base="EndsZ">
                  <xs:pattern value="A.*"/>
                </xs:restriction></xs:simpleType></xs:element>
              </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            &|_| None,
        )
        .expect("derived pattern groups compile");
        assert!(validates(&intersections, "<root><child>AZ</child></root>"));
        assert!(!validates(&intersections, "<root><child>AB</child></root>"));
    }

    #[test]
    fn no_namespace_schema_hint_is_trimmed_and_collected() {
        let doc = Document::parse(StringEventReader::from_str(
            r#"<root xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
                xsi:noNamespaceSchemaLocation="  local.xsd  "/>"#,
        ))
        .expect("valid schema-location test document");
        assert_eq!(
            extract_hints_from_document(&doc).unwrap(),
            vec![crate::xsd::SchemaHint {
                namespace: None,
                location: "local.xsd".to_string(),
            }]
        );
    }

    /// Only the two location attributes in the XSI namespace are hints: attributes outside that
    /// namespace and other XSI attributes such as `xsi:nil` are skipped.
    #[test]
    fn only_xsi_location_attributes_are_treated_as_hints() {
        let doc = Document::parse(StringEventReader::from_str(
            r#"<root xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
                id="not-a-hint" xsi:nil="true"
                xsi:noNamespaceSchemaLocation="local.xsd"/>"#,
        ))
        .expect("valid schema-location test document");
        assert_eq!(
            extract_hints_from_document(&doc).unwrap(),
            vec![crate::xsd::SchemaHint {
                namespace: None,
                location: "local.xsd".to_string(),
            }]
        );
    }

    #[test]
    fn psvi_validation_surfaces_a_missing_root_and_precomputed_schema_errors() {
        let schema = schema::Schema::new();
        let empty = Document::new().unwrap();
        let err = check_instance_psvi_precomputed(&schema, &[], &empty)
            .expect_err("a document with no element must fail");
        assert_eq!(err.to_string(), "instance has no document element");

        let instance =
            Document::parse(StringEventReader::from_str("<root/>")).expect("valid instance");
        let errors = vec!["schema is invalid".to_string()];
        let err = check_instance_psvi_precomputed(&schema, &errors, &instance)
            .expect_err("schema fault must fail validation");
        assert!(
            err.iter()
                .any(|error| error.message() == "schema is invalid"),
            "{err:?}",
        );
    }

    #[test]
    fn precomputed_schema_errors_are_returned_before_instance_assessment() {
        let schema = schema::Schema::new();
        let instance =
            Document::parse(StringEventReader::from_str("<root/>")).expect("valid instance");
        let errors = vec!["schema is invalid".to_string()];
        let result = check_instance_precomputed(&schema, &errors, &instance);
        assert!(
            result
                .expect_err("schema fault must fail validation")
                .iter()
                .any(|error| error.message() == "schema is invalid")
        );
    }
}

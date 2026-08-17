# Exemel specification traceability

[CONFORMANCE.md](CONFORMANCE.md) counts the corpus cases that pass. A corpus is an external suite of
test cases with expected results. This document answers a different question. Does a test exercise
each normative feature of each specification that Exemel implements?

Line coverage cannot answer that question. A requirement that Exemel does not implement has no
lines to cover. Also, a test can run a feature only as a side effect and have no oracle for it. An
oracle is the expected result that a test compares with the actual result. The tables below list
the normative features of each specification and map each feature to its tests. Thus a missing test
shows as a row, not as an absence.

## How to read the tables

Each row names a feature area, the specification section that defines it, the tests that cover it,
and a status. A test reference has the form `path::test_name`. A test inside a module has the form
`path::module::test_name`. If you move or rename a test, update its row.

The Status column uses these values:

| Status | Meaning |
|---|---|
| Covered | At least one named in-repo test targets the feature area. |
| Corpus-only | Only an external conformance corpus exercises the feature area. A failure names a corpus case, not a behavior. |
| GAP | No test exercises the feature area. |

A harness is a test that runs every case of one corpus. Some sections also give the disposition of
corpus cases that do not pass, such as WontFix, Blocked, or Investigate.
[CONFORMANCE.md](CONFORMANCE.md#dispositions) defines each disposition.

A Corpus-only row is not always a defect. Its oracle is often strong, because the corpus authors
wrote the expected result from the specification. But the test needs the corpus files, and a
harness skips when they are absent. A Corpus-only row is a defect when a refactor can break the
behavior and the corpus reports the break only as an opaque case ID.

---

## XML 1.0 and 1.1 core

This table covers XML 1.0 and XML 1.1. The reader passes 2,240 of 2,240 W3C xmlconf cases for
well-formedness and also for DTD validation. The comparison with the xmlconf `OUTPUT` files passes
424 of 424 cases. [CONFORMANCE.md](CONFORMANCE.md#xml-reader) gives the details.

| Feature area | Spec ref | Covering tests | Status |
|---|---|---|---|
| Prolog, XML declaration (version, encoding, standalone) | XML 1.0 §2.8, §2.9, §4.3.3 | `crates/exemel/tests/reader/well_formedness.rs::declaration_is_parsed`, `crates/exemel/tests/reader/dtd.rs::doctype_placement_and_xml_declaration_errors_are_reported` | Covered |
| Element structure, tag matching, empty-element tags | §3, §3.1 | `crates/exemel/tests/reader/well_formedness.rs::empty_element_produces_start_then_end`, `crates/exemel/tests/reader/well_formedness.rs::mismatched_end_tag_is_rejected` | Covered |
| Attribute values, whitespace normalization | §3.3.3 | `crates/exemel/tests/reader/attributes.rs::single_and_double_quoted_values_are_parsed_in_order`, `crates/exemel/tests/reader/normalization.rs::attribute_whitespace_is_normalized` | Covered |
| Attribute uniqueness (WFC) | §3.1 WFC | `crates/exemel/tests/reader/attributes.rs::duplicate_attribute_is_rejected` | Covered |
| `xml:space` | §2.10 | `crates/exemel/tests/reader/string_event_reader.rs::xml_space_is_tracked`, `crates/exemel/tests/reader/well_formedness.rs::unrecognized_xml_space_is_accepted_and_malformed_declarations_are_rejected` | Covered |
| `xml:lang` | §2.12 | `crates/exemel/tests/reader/attributes.rs::xml_lang_is_carried_as_an_ordinary_attribute_in_the_xml_namespace`, `crates/exemel/tests/dom/document.rs::xml_lang_is_a_direct_accessor_and_scope_is_the_caller_s_ancestor_walk`, `crates/exemel/tests/xpath/functions.rs::lang_function_matches_inherited_xml_lang` | Covered |
| `xml:base` | XML Base | `crates/exemel/tests/dom/catalog.rs::applies_xml_base_to_relative_uri`, `crates/exemel/tests/dom/catalog.rs::xml_base_resolution_removes_dot_segments` | Covered |
| Character data, CDATA sections | §2.7 | `crates/exemel/tests/reader/well_formedness.rs::cdata_is_verbatim`, `crates/exemel/tests/reader/coalescing.rs::cdata_outside_root_is_rejected_even_when_coalescing` | Covered |
| Comments, processing instructions | §2.5, §2.6 | `crates/exemel/tests/reader/well_formedness.rs::comments_and_pis_produce_their_events`, `crates/exemel/tests/reader/dtd.rs::dtd_processing_instructions_come_before_the_doctype_only_when_requested`, `crates/exemel/src/writer/mod.rs::test_io_event_writer::comment_and_pi_reject_illegal_chars` | Covered |
| Character and entity references, predefined entities | §4.1, §4.6 | `crates/exemel/tests/reader/entities.rs::character_references_are_decoded_and_invalid_ones_rejected`, `crates/exemel/tests/reader/entities.rs::internal_entity_declared_in_doctype_is_expanded`, `crates/exemel/tests/reader/entities.rs::character_and_entity_reference_boundaries_are_enforced` | Covered |
| DTD subsets, general, parameter, and unparsed entities, NOTATION | §2.8, §4.2, §4.7 | `crates/exemel/tests/reader/entities.rs::external_and_parameter_entity_declarations_are_accepted`, `crates/exemel/tests/reader/dtd.rs::internal_parameter_entity_expands_to_declarations`, `crates/exemel/tests/reader/declaration_metadata.rs::unparsed_entities_are_reported_with_their_system_ids` | Covered |
| Element and ATTLIST declarations, defaults, attribute types | §3.2, §3.3 | `crates/exemel/tests/reader/declaration_metadata.rs::attlist_defaults_and_id_declarations_are_exposed`, `crates/exemel/tests/reader/validation.rs::id_attribute_constraints_are_enforced`, `crates/exemel/tests/reader/validation.rs::notation_and_nmtoken_constraints_are_enforced` | Covered |
| Conditional sections (INCLUDE, IGNORE) | §3.4 | `crates/exemel/tests/reader/validation.rs::conditional_sections_must_nest_properly_in_parameter_entities` | Covered |
| Well-formedness constraints | throughout | `crates/exemel/tests/reader/well_formedness.rs::mismatched_end_tag_is_rejected`, `crates/exemel/tests/reader/attributes.rs::duplicate_attribute_is_rejected`, `crates/exemel/tests/reader/conformance.rs::w3c_xml_conformance`, `crates/exemel/tests/reader/conformance.rs::w3c_xml_notwf_reasons` | Covered |
| Validity constraints | §3 VC | `crates/exemel/tests/reader/validation.rs::all_attributes_must_be_declared`, `crates/exemel/tests/reader/validation.rs::ndata_notation_must_be_declared`, `crates/exemel/tests/reader/conformance.rs::w3c_xml_validation` | Covered |
| Char range, Name, and NCName productions | §2.2, §2.3 | `crates/exemel/src/chars.rs::tests::chars_predicates_cover_boundaries`, `crates/exemel/src/chars.rs::tests::name_predicates_match_the_productions_at_every_codepoint`, `crates/exemel/tests/reader/namespaces.rs::prefixed_names_resolve_and_unprefixed_attributes_stay_unqualified` | Covered |
| XML 1.1 NameStartChar, restricted characters | XML 1.1 §2.2, §2.3 | `crates/exemel/tests/reader/characters.rs::xml11_restricted_characters_must_be_escaped` | Covered |
| XML 1.1 NEL and LSEP normalization | XML 1.1 §2.11 | `crates/exemel/tests/reader/normalization.rs::xml11_line_endings_are_normalized`, `crates/exemel/tests/reader/normalization.rs::xml10_preserves_nel_and_ls_literals` | Covered |
| End-of-line handling (CR and CR LF become LF) | §2.11 | `crates/exemel/tests/reader/normalization.rs::line_endings_are_normalized_in_text`, `crates/exemel/tests/reader/normalization.rs::line_endings_are_normalized_in_comments_and_cdata` | Covered |
| Encoding detection and decoding (BOM, UTF-16, legacy encodings) | Appendix F | `crates/exemel/tests/reader/io_event_reader.rs::utf8_bom_input_exposes_text_and_declaration_metadata`, `crates/exemel/tests/reader/io_event_reader.rs::split_encoded_input_decodes_including_utf16_and_utf8_boms`, `crates/exemel/tests/reader/io_event_reader.rs::decodes_declared_legacy_encoding_input` | Covered |
| Standalone declaration semantics | §2.9 VC | `crates/exemel/tests/reader/validation.rs::standalone_document_must_not_rely_on_external_declarations` | Covered |

## Namespaces in XML

This table covers Namespaces in XML 1.0 and 1.1. The xmlconf suite includes namespace cases, so the
reader counts above also apply here. Some tests are in the `test_namespaces` module of
`crates/exemel/src/reader/mod.rs`, so their references include that module name.

| Feature area | Spec ref | Covering tests | Status |
|---|---|---|---|
| Declaration, scoping, inheritance | §2 | `crates/exemel/src/reader/mod.rs::test_namespaces::resolves_prefixed_elements_and_inherits_into_children`, `crates/exemel/src/reader/mod.rs::test_namespaces::inner_declaration_shadows_and_is_popped_on_exit` | Covered |
| Default namespace | §5.2 | `crates/exemel/src/reader/mod.rs::test_namespaces::resolves_default_namespace_for_unprefixed_elements` | Covered |
| Undeclaring the default namespace (`xmlns=""`) | §5.2 | `crates/exemel/src/reader/mod.rs::test_namespaces::default_namespace_undeclared_by_empty_value` | Covered |
| Prefix undeclaration (`xmlns:p=""`), rejected under Namespaces 1.0 | Namespaces 1.0 | `crates/exemel/tests/reader/namespaces.rs::malformed_empty_tag_and_empty_prefix_binding_are_rejected` | Covered |
| Prefix undeclaration (`xmlns:p=""`), accepted under Namespaces 1.1 | Namespaces 1.1 §5 | `crates/exemel/tests/reader/namespaces.rs::xml11_allows_undeclaring_a_prefix_that_xml10_rejects` | Covered |
| Reserved prefixes `xml` and `xmlns` | §3, §4 | `crates/exemel/src/reader/mod.rs::test_namespaces::reserved_xml_prefix_always_resolves`, `crates/exemel/src/writer/mod.rs::test_io_event_writer::reserved_prefix_validation_matches_xml_namespace_rules` | Covered |
| Unbound prefix is an NSC violation | §6 NSC | `crates/exemel/tests/reader/namespaces.rs::scoped_redeclarations_are_allowed_and_reserved_prefixes_are_enforced`, `crates/exemel/src/reader/mod.rs::test_namespaces::unbound_prefix_resolves_to_none` | Covered |
| Attributes exempt from the default namespace | §5.2 | `crates/exemel/src/reader/mod.rs::test_namespaces::attributes_ignore_the_default_namespace_but_honor_prefixes` | Covered |
| QName production, prefix splitting | §4 | `crates/exemel/tests/reader/namespaces.rs::prefixed_names_resolve_and_unprefixed_attributes_stay_unqualified`, `crates/exemel/tests/core/names.rs::borrowed_names_display_and_compare_across_sources` | Covered |

---

## XPath 1.0

W3C publishes no conformance suite for XPath 1.0. A curated in-repo suite passes 49 of 49 cases. A
differential suite compares Exemel with the results that libxml2 stores in its test corpus, and it
passes 304 of 326 cases. The other 22 cases are WontFix, because XPath 1.0 does not allow the
libxml2 behavior. [CONFORMANCE.md](CONFORMANCE.md#xpath-10) lists them.

| Feature area | Spec ref | Covering tests | Status |
|---|---|---|---|
| All 13 axes | §2.2, §2.5 | `crates/exemel/tests/xpath/location_paths.rs::all_axes_node_tests_and_namespace_matching` | Covered |
| Node tests (name, `*`, `node()`, `text()`, `comment()`, `processing-instruction()`) | §2.3 | `crates/exemel/tests/xpath/location_paths.rs::all_axes_node_tests_and_namespace_matching`, `crates/exemel/tests/xpath/location_paths.rs::text_and_node_tests` | Covered |
| Predicates, positional and `last()` | §2.4 | `crates/exemel/tests/xpath/predicates.rs::position_and_last_select_by_index`, `crates/exemel/tests/xpath/predicates.rs::leading_positional_predicate_short_circuit` | Covered |
| Abbreviated syntax (`//`, `.`, `..`, `@`) | §2.5 | `crates/exemel/tests/xpath/location_paths.rs::attribute_steps_filter_and_select_values`, `crates/exemel/tests/xpath/location_paths.rs::all_axes_node_tests_and_namespace_matching` | Covered |
| The 4 data types and their conversions | §1, §4.2–§4.4 | `crates/exemel/tests/xpath/value.rs::public_value_conversions_cover_all_variants`, `crates/exemel/tests/xpath/operators.rs::arithmetic_logic_and_comparisons_coerce_operands` | Covered |
| Union, arithmetic, relational, equality, `and`, `or` | §3.3–§3.5 | `crates/exemel/tests/xpath/location_paths.rs::union_and_axes`, `crates/exemel/tests/xpath/operators.rs::boolean_logic_and_comparisons` | Covered |
| Node-set function library | §4.1 | `crates/exemel/tests/xpath/functions.rs::name_functions`, `crates/exemel/tests/xpath/functions.rs::id_function_uses_xml_id_index`, `crates/exemel/tests/xpath/functions.rs::string_number_name_and_id_functions` | Covered |
| String function library | §4.2 | `crates/exemel/tests/xpath/functions.rs::string_and_number_functions`, `crates/exemel/tests/xpath/functions.rs::string_functions_count_characters_not_bytes_or_code_units`, `crates/exemel/tests/xpath/conformance.rs::xpath10_conformance` | Covered |
| Boolean function library | §4.3 | `crates/exemel/tests/xpath/operators.rs::boolean_logic_and_comparisons`, `crates/exemel/tests/xpath/functions.rs::lang_function_matches_inherited_xml_lang` | Covered |
| Number function library | §4.4 | `crates/exemel/tests/xpath/functions.rs::count_and_sum`, `crates/exemel/tests/xpath/conformance_libxml2.rs::libxml2_xpath_conformance` | Covered |
| Variable references | §3.7 | `crates/exemel/tests/xpath/evaluation.rs::variables_filters_and_library_entry_points` | Covered |
| Data model, document order, string-value | §5 | `crates/exemel/tests/xpath/location_paths.rs::results_in_document_order`, `crates/exemel/tests/xpath/property.rs::generated_node_sets_are_deduped_and_in_document_order` | Covered |
| `string()` number formatting | §4.2 | `crates/exemel/tests/xpath/functions.rs::xpath10_rounding_arity_ids_and_names_follow_the_specification`, and the [22 spec-cited WontFix rows in CONFORMANCE.md](CONFORMANCE.md#xpath-10) | Covered |

## XSLT 1.0

A curated in-repo suite passes 22 of 22 cases. The OASIS XSLT/XPath Conformance Test Suite passes
3,145 of 3,158 occurrences. An occurrence is one entry in the suite catalog. Another 13 occurrences
are Blocked, and 15 are skipped, as [CONFORMANCE.md](CONFORMANCE.md#xslt-10) explains. Each area
below also has at least one named in-repo test.

| Feature area | Spec ref | Covering tests | Status |
|---|---|---|---|
| Stylesheet structure, LREs, simplified stylesheets | §2.2–§2.3 | `crates/exemel/tests/xslt/stylesheet_structure.rs::simplified_stylesheet_and_xsl_attributes_on_lre` | Covered |
| Template rules, match patterns, priority, conflict resolution | §5.2, §5.5 | `crates/exemel/tests/xslt/patterns.rs::absolute_and_descendant_patterns_with_priorities`, `crates/exemel/tests/xslt/patterns.rs::namespace_wildcard_has_lower_default_priority_than_qname` | Covered |
| `xsl:apply-templates`, modes | §5.4, §5.7 | `crates/exemel/tests/xslt/templates.rs::apply_templates_and_modes`, `crates/exemel/tests/xslt/templates.rs::modes_and_built_in_templates` | Covered |
| `xsl:call-template`, `xsl:param`, `xsl:with-param`, `xsl:variable` | §6, §11 | `crates/exemel/tests/xslt/templates.rs::call_template_with_param`, `crates/exemel/tests/xslt/variables.rs::caller_local_variables_are_not_visible_in_called_templates` | Covered |
| `xsl:for-each`, `xsl:if`, `xsl:choose` | §8, §9 | `crates/exemel/tests/xslt/control_flow.rs::for_each_and_attributes`, `crates/exemel/tests/xslt/control_flow.rs::if_and_choose` | Covered |
| `xsl:value-of`, `xsl:copy`, `xsl:copy-of` | §7.5–§7.6, §11.3 | `crates/exemel/tests/xslt/copying.rs::copy_of_element_preserves_attributes_and_nesting`, `crates/exemel/tests/xslt/copying.rs::xsl_copy_copies_namespace_not_attributes` | Covered |
| `xsl:element`, `xsl:attribute`, `xsl:attribute-set` | §7.1.2–§7.1.4 | `crates/exemel/tests/xslt/attribute_sets.rs::apply_to_dynamic_copied_and_literal_elements` | Covered |
| `xsl:text`, `xsl:processing-instruction`, `xsl:comment` | §7.2–§7.4 | `crates/exemel/tests/xslt/result_construction.rs::xsl_text_dynamic_nodes_comment_and_pi`, `crates/exemel/tests/xslt/result_construction.rs::comment_and_pi_output_are_sanitized` | Covered |
| `xsl:number` (levels, formats) | §7.7 | `crates/exemel/tests/xslt/numbering.rs::xsl_number_levels_multiple_any_and_format_variants` | Covered |
| `xsl:sort` | §10 | `crates/exemel/tests/xslt/sorting.rs::sort_text_and_number_orders`, `crates/exemel/tests/xslt/sorting.rs::sort_case_order_and_descending` | Covered |
| Keys (`xsl:key`, `key()`) | §12.2 | `crates/exemel/tests/xslt/keys.rs::xsl_key_and_key_function_validation`, `crates/exemel/tests/xslt/keys.rs::key_function_looks_up_nodes_by_use_value` | Covered |
| `xsl:import`, `xsl:include`, import precedence | §2.6.1–§2.6.2 | `crates/exemel/tests/xslt/imports.rs::included_import_precedence_is_lower_than_importer`, `crates/exemel/tests/xslt/imports.rs::imported_global_variable_is_overridden_by_importer` | Covered |
| Output methods, `xsl:output`, `disable-output-escaping` | §16 | `crates/exemel/tests/xslt/output.rs::methods_cdata_html_text_and_disable_escaping`, `crates/exemel/tests/xslt/output.rs::disable_output_escaping_survives_rtf_copy_of_but_not_string_value` | Covered |
| Whitespace stripping | §3.4 | `crates/exemel/tests/xslt/whitespace.rs::strip_space_specific_name_beats_preserve_wildcard` | Covered |
| Namespace aliasing | §7.1.1 | `crates/exemel/tests/xslt/namespaces.rs::namespace_alias_rewrites_result_namespace`, `crates/exemel/tests/xslt/namespaces.rs::namespace_alias_to_default_drops_prefix` | Covered |
| `xsl:decimal-format`, `format-number()` | §12.3 | `crates/exemel/tests/xslt/number_formatting.rs::format_number_special_values_and_pictures`, `crates/exemel/tests/xslt/number_formatting.rs::decimal_format_zero_digit_translation` | Covered |
| Extension functions and elements, fallback | §14–§15 | `crates/exemel/tests/xslt/extension_elements.rs::unimplemented_extension_element_performs_fallback`, `crates/exemel/tests/xslt/extension_elements.rs::extension_element_without_fallback_is_an_error` | Covered |
| Additional functions (`document`, `current`, `generate-id`, `system-property`, `element-available`, `unparsed-entity-uri`) | §12, §15 | `crates/exemel/tests/xslt/document_function.rs::document_with_nodeset_argument_unions_all_docs`, `crates/exemel/tests/xslt/functions.rs::element_available_is_true_only_for_instructions` | Covered |
| Result tree fragments | §11.1 | `crates/exemel/tests/xslt/result_tree_fragments.rs::node_set_of_rtf_is_navigable`, `crates/exemel/tests/xslt/result_tree_fragments.rs::fragments_are_not_node_sets_for_apply_templates_or_for_each` | Covered |
| Built-in template rules | §5.8 | `crates/exemel/tests/xslt/templates.rs::modes_and_built_in_templates` | Covered |
| Generated namespace-prefix stability | §7.1.3 | `crates/exemel/tests/xslt/namespaces.rs::xsl_attribute_namespace_generates_prefix_for_unprefixed_name`, `crates/exemel/tests/xslt/namespaces.rs::generated_attribute_prefix_does_not_shadow_an_ancestor_binding` | Covered |
| Recoverable-error semantics (invalid names, undeclared prefixes) | §17 | `crates/exemel/tests/xslt/result_construction.rs::xsl_element_invalid_name_recovers_by_processing_content`, `crates/exemel/tests/xslt/result_construction.rs::instruction_recovery_and_attribute_set_edges_are_observable` | Covered |

---

## XSD Structures

This table covers XML Schema Definition Language (XSD) 1.0 and 1.1 Structures. A feature name that
starts with "XSD 1.1" applies only to XSD 1.1. The W3C XML Schema Test Suite (XSTS) also covers these
features. The section [What the XSTS comparison leaves out](#what-the-xsts-comparison-leaves-out)
lists its exclusions.

| Feature area | Spec ref | Covering tests | Status |
|---|---|---|---|
| Element and attribute declarations, global and local | §3.2, §3.3 | `crates/exemel/tests/xsd/elements.rs::local_form_and_target_namespace_are_mutually_exclusive` | Covered |
| Simple and complex type definitions | §3.4, §3.14 | `crates/exemel/tests/xsd/simple_types.rs::simple_type_variety_and_final_rules` | Covered |
| Complex content extension and restriction | §3.4.6 | `crates/exemel/tests/xsd/composition.rs::redefine_self_extension_resolves_base_to_original` | Covered |
| Simple content extension and restriction | §3.4.6, §3.14.6 | `crates/exemel/tests/xsd/complex_types.rs::simple_type_final_extension_blocks_simple_content_extension` | Covered |
| Content models (sequence, choice, all), occurrence | §3.8, §3.9 | `crates/exemel/tests/xsd/content_models.rs::upa_boundary_ignores_elements_separated_by_a_required_group` | Covered |
| Model group and attribute group definitions | §3.6, §3.7 | `crates/exemel/tests/xsd/composition.rs::redefined_attribute_group_self_reference_pulls_in_original_attributes` | Covered |
| Wildcards (`xs:any`, `xs:anyAttribute`, `processContents`) | §3.10 | `crates/exemel/tests/xsd/wildcards.rs::wildcard_process_contents_defaults_to_strict`, `crates/exemel/tests/xsd/schema_checks.rs::any_attribute_must_be_last` | Covered |
| Substitution groups | §3.3.6 | `crates/exemel/tests/xsd/substitution_groups.rs::substitution_group_member_type_derivation` | Covered |
| Abstract elements and types | §3.3.1, §3.4.1 | `crates/exemel/tests/xsd/complex_types.rs::abstract_type_requires_xsi_type`, `crates/exemel/tests/xsd/substitution_groups.rs::abstract_element_only_via_substitution` | Covered |
| `block`, `final`, and their defaults | §3.3.1, §3.4.1, §3.15 | `crates/exemel/tests/xsd/complex_types.rs::final_blocks_derivation`, `crates/exemel/tests/xsd/schema_checks.rs::illegal_block_final_keywords_are_rejected` | Covered |
| `nillable`, `xsi:nil` | §3.3.1 | `crates/exemel/tests/xsd/elements.rs::xsi_nil_requires_nillable_and_accepts_boolean_one`, `crates/exemel/tests/xsd/elements.rs::nilled_element_must_be_empty_even_of_whitespace` | Covered |
| Identity constraints (`key`, `keyref`, `unique`) | §3.11 | `crates/exemel/tests/xsd/identity_constraints.rs::identity_key_and_keyref`, `crates/exemel/tests/xsd/identity_constraints.rs::keyref_ancestor_scope_resolution` | Covered |
| `include`, `import`, `redefine` | §4.2.1–§4.2.3 | `crates/exemel/tests/xsd/composition.rs::include_resolves_cross_document_types_and_refs`, `crates/exemel/tests/xsd/composition.rs::redefine_overrides_the_included_definition` | Covered |
| Chameleon includes | §4.2.1 | `crates/exemel/tests/xsd/composition.rs::chameleon_include_absorbs_refs_and_xpath_target_namespace` | Covered |
| Form qualification (`elementFormDefault`, `attributeFormDefault`) | §3.15.3 | `crates/exemel/tests/xsd/elements.rs::element_and_attribute_form_defaults_control_local_qualification` (all four combinations, plus a per-declaration `form` attribute) | Covered |
| `xsi:type` | §2.6.1, §3.3.4 | `crates/exemel/tests/xsd/xsi_type.rs::type_and_root_resolution_are_namespace_aware`, `crates/exemel/tests/xsd/xsi_type.rs::may_name_a_member_of_a_nested_union` | Covered |
| `xsi:schemaLocation`, `xsi:noNamespaceSchemaLocation` | §4.3.2 | `crates/exemel/tests/xsd/schema_hint.rs::instance_schema_location_hint_is_loaded` | Covered |
| Unique Particle Attribution (UPA) | §3.8.6 | `crates/exemel/tests/xsd/content_models.rs::upa_accounts_for_wildcards_and_substitution_group_members`, `crates/exemel/tests/xsd/content_models.rs::upa_runs_across_an_imported_group` | Covered |
| XSD 1.1 assertions (`xs:assert`) | 1.1 §3.13 | `crates/exemel/tests/xsd/assertions.rs::simple_type_assertion_binds_value_variable`, `crates/exemel/tests/xsd/assertions.rs::assertion_value_comparison_operators` | Covered |
| XSD 1.1 conditional type assignment (`xs:alternative`) | 1.1 §3.12 | `crates/exemel/tests/xsd/type_alternatives.rs::conditional_type_assignment_uses_first_matching_alternative` | Covered |
| XSD 1.1 open content, `defaultOpenContent` | 1.1 §3.4.2.2 | `crates/exemel/tests/xsd/content_models.rs::open_content_interleave_absorbs_over_count_element`, `crates/exemel/tests/xsd/content_models.rs::default_open_content_is_scoped_to_its_own_document` | Covered |
| XSD 1.1 `xs:override` | 1.1 §4.2.5 | `crates/exemel/tests/xsd/composition.rs::override_replaces_referenced_top_level_components` | Covered |
| XSD 1.1 inheritable attributes | 1.1 §3.3.5.6 | `crates/exemel/tests/xsd/attributes.rs::inheritable_attributes_are_visible_to_a_descendant_assertion`, `crates/exemel/tests/xsd/attributes.rs::nearest_ancestor_wins_when_an_inheritable_attribute_is_respecified`, `crates/exemel/tests/xsd/attributes.rs::elements_own_attribute_shadows_an_inherited_one_of_the_same_name`, `crates/exemel/tests/xsd/attributes.rs::wildcard_matched_inheritable_attributes_are_visible_to_a_descendant_assertion`, `crates/exemel/tests/xsd/attributes.rs::defaulted_inheritable_attribute_selects_a_descendant_type_alternative`, `crates/exemel/tests/xsd/attributes.rs::defaulted_inheritable_attribute_is_visible_to_a_descendant_assertion`. A defaulted inheritable attribute is inherited with an untyped value. | Covered |
| XSD 1.1 relaxed UPA and all-group rules | 1.1 §3.8.6 | `crates/exemel/tests/xsd/content_models.rs::sequence_boundary_wildcard_upa_is_relaxed_in_xsd11` | Covered |
| XSD 1.1 `targetNamespace` on local declarations | 1.1 §3.3.2 | `crates/exemel/tests/xsd/elements.rs::local_element_explicit_target_namespace_restricts_wildcard` | Covered |
| XSD 1.1 `notQName` and `##definedSibling` wildcards | 1.1 §3.10.2 | `crates/exemel/tests/xsd/wildcards.rs::wildcard_notqname_excludes_sibling_from_upa`, `crates/exemel/tests/xsd/wildcards.rs::wildcard_not_qname_requires_xsd11` | Covered |

## XSD Datatypes

This table covers XSD 1.0 and 1.1 Datatypes. A feature name that starts with "XSD 1.1" applies only
to XSD 1.1. The XSTS harness compares 80,832 validity verdicts, and all of them match, as
[CONFORMANCE.md](CONFORMANCE.md#xsd) shows.

| Feature area | Spec ref | Covering tests | Status |
|---|---|---|---|
| Type hierarchy (`anyType`, `anySimpleType`, `anyAtomicType`) | §3.1 | `crates/exemel/tests/xsd/xsi_type.rs::any_type_is_not_derived_from_any_simple_type` | Covered |
| string, boolean, decimal, float, double | §3.2, §3.3 | `crates/exemel/tests/xsd/property.rs::canonical_forms_validate`, `crates/exemel/tests/xsd/facets.rs::numeric_facets_do_not_use_f64_precision` | Covered |
| duration | §3.2.6 | `crates/exemel/tests/xsd/datatypes.rs::duration_seconds_require_an_integer_part_before_the_decimal`, `crates/exemel/tests/xsd/robustness.rs::absurd_duration_is_rejected_not_overflowed` | Covered |
| dateTime, time, date | §3.2.7–§3.2.9 | `crates/exemel/tests/xsd/datatypes.rs::date_time_calendar_ranges_are_enforced` | Covered |
| The Gregorian types | §3.2.10–§3.2.14 | `crates/exemel/tests/xsd/datatypes.rs::common_builtin_datatypes_are_not_strings`, `crates/exemel/tests/xsd/datatypes.rs::g_year_month_value_equality_year_zero` | Covered |
| hexBinary, base64Binary | §3.2.15–§3.2.16 | `crates/exemel/tests/xsd/datatypes.rs::common_builtin_datatypes_are_not_strings` (valid hex, invalid hex, and invalid base64 values) | Covered |
| anyURI | §3.2.17 | `crates/exemel/tests/xsd/datatypes.rs::anyuri_rejects_clear_rfc_violations_under_xsd_1_0` | Covered |
| QName, NOTATION | §3.2.18–§3.2.19 | `crates/exemel/tests/xsd/datatypes.rs::qname_is_distinct_from_notation_and_checks_prefixes`, `crates/exemel/tests/xsd/datatypes.rs::notation_may_not_be_used_directly` | Covered |
| Derived string types | §3.3.1–§3.3.9 | `crates/exemel/tests/xsd/datatypes.rs::nmtoken_allows_digit_start_and_nmtokens_lists` | Covered |
| ID, IDREF, IDREFS, ENTITY, ENTITIES | §3.3.10–§3.3.13 | `crates/exemel/tests/xsd/datatypes.rs::list_of_union_id_idref_classifies_tokens_per_member_type` | Covered |
| integer and its numeric subtypes | §3.3.13 and after | `crates/exemel/tests/xsd/facets.rs::integer_fraction_digits_must_be_zero` | Covered |
| XSD 1.1 dateTimeStamp, dayTimeDuration, yearMonthDuration | 1.1 §3.4.26–§3.4.28 | `crates/exemel/tests/xsd/facets.rs::datetimestamp_restriction_explicit_timezone_must_be_required`, `crates/exemel/tests/xsd/facets.rs::duration_range_facets_use_the_reference_datetime_order` | Covered |
| Length, pattern, enumeration, and whiteSpace facets | §4.3.1–§4.3.6 | `crates/exemel/tests/xsd/regex.rs::pattern_facet_is_anchored_and_case_sensitive`, `crates/exemel/tests/xsd/facets.rs::enumeration_uses_value_space`, `crates/exemel/tests/xsd/facets.rs::whitespace_collapse_uses_only_xml_whitespace` | Covered |
| Bounds and digit facets | §4.3.7–§4.3.12 | `crates/exemel/tests/xsd/facets.rs::date_facets_compare_date_values`, `crates/exemel/tests/xsd/facets.rs::total_and_fraction_digits` | Covered |
| XSD 1.1 explicitTimezone | 1.1 §4.3.27 | `crates/exemel/tests/xsd/facets.rs::explicit_timezone_facet` | Covered |
| Facet-based derivation validity | §5.2.3 | `crates/exemel/tests/xsd/facets.rs::simple_type_restrictions_inherit_base_facets` | Covered |
| List and union types | §4.1.2–§4.1.3 | `crates/exemel/tests/xsd/simple_types.rs::circular_multi_member_union_is_rejected`, `crates/exemel/tests/xsd/simple_types.rs::union_fixed_value_uses_first_valid_member` | Covered |
| Regular expression language | Appendix F | `crates/exemel/tests/xsd/regex.rs::class_subtraction_and_name_escapes_are_supported`, `crates/exemel/tests/xsd/regex.rs::two_letter_unicode_subcategories_match` | Covered |
| Canonical and lexical representation | §3.2.1 | `crates/exemel/tests/xsd/property.rs::canonical_forms_validate`, `crates/exemel/tests/xsd/property.rs::canonical_lexical_values_remain_valid_for_temporal_and_other_builtins` | Covered |
| Value-space equality and ordering | §3.2.1 | `crates/exemel/tests/xsd/identity_constraints.rs::keyref_datetime_and_duration_value_equality` | Covered |

### What the XSTS comparison leaves out

The XSTS harness is in `crates/exemel/tests/xsd/conformance.rs`. The `xsts_*` tests run separate
parts of the corpus in the same `xsd` binary. The harness leaves out
tests that XSTS marks `indeterminate` and tests for features that Exemel does not implement. Three
lists in the same file name the other cases that it leaves out. The 80,832 compared verdicts do not
include these cases, so no corpus oracle covers them:

- `UNICODE_REGEX_DIVERGENCES` lists 18 `Regex_w3c` instance tests. The suite dates from about 2004.
  These tests use code points that the Unicode database of that time left unassigned, and they
  expect them to fail a `\p{…}` match. Exemel matches against the current Unicode database. This
  difference is permanent and is not a defect. Still, no independent oracle covers these category
  assignments.
- `DOCUMENTED_DIVERGENCES` lists 35 pairs of test set and test group. A comment in the file gives the
  reason for each pair. For some pairs, the XML Schema working group never settled the verdict.
  Examples are `Particles_w3c/particlesZ026a`, `substitution-groups/sg-abstract-upa2`, and
  `Schema_w3c/schU3` to `schU5`. For these pairs, the Exemel reading of an unclear rule has no
  conformance backstop. Another conformant processor can legitimately differ.
- `SCHEMA_ONLY_DIVERGENCES` lists 1 pair, `Particles_w3c/particlesZ001`. The harness leaves out only
  its schema verdict and compares its instance verdicts as usual. Exemel reports the invalid
  restriction in this group as a schema error, and the corpus expects an instance error.

---

## Canonical XML

This table covers Canonical XML 1.0 and 1.1 and Exclusive XML Canonicalization 1.0. Canonicalization
(C14N) writes a document in one exact byte form. The harness
`crates/exemel/tests/c14n/conformance.rs::w3c_c14n_conformance` passes all 5 W3C examples. The
harness `crates/exemel/tests/c14n/conformance_libxml2.rs::libxml2_c14n_conformance` passes all 73
libxml2 cases. The last row uses property tests, which assert one rule over many generated inputs.

| Feature area | Spec ref | Covering tests | Status |
|---|---|---|---|
| Canonical form: document order, namespace and attribute ordering | C14N 1.0 §2.1 | `crates/exemel/tests/c14n/serialization.rs::attributes_are_sorted`, `crates/exemel/tests/c14n/namespaces.rs::namespace_declaration_sorted_default_first` | Covered |
| Superfluous namespace removal, Exclusive rendering | §2.3, Exclusive §2 | `crates/exemel/tests/c14n/namespaces.rs::redundant_namespace_redeclarations_are_dropped`, `crates/exemel/tests/c14n/namespaces.rs::exclusive_omits_unused_namespaces` | Covered |
| Attribute value normalization | §2.5 | `crates/exemel/tests/c14n/serialization.rs::attribute_values_escaped_canonically` | Covered |
| Character and entity reference replacement | §2.6 | `crates/exemel/tests/c14n/serialization.rs::text_is_escaped`, `crates/exemel/tests/c14n/serialization.rs::carriage_return_and_special_chars_are_escaped_in_text` | Covered |
| CDATA section replacement | §2.6 | `crates/exemel/tests/c14n/serialization.rs::cdata_sections_are_replaced_by_their_character_content`, `crates/exemel/tests/c14n/conformance.rs::w3c_c14n_conformance`, `crates/exemel/tests/c14n/conformance_libxml2.rs::libxml2_c14n_conformance` | Covered |
| Whitespace outside the document element | §2.4 | `crates/exemel/tests/c14n/serialization.rs::top_level_pi_and_comment_get_surrounding_newlines` | Covered |
| Line-ending normalization | XML §2.11, through C14N | `crates/exemel/tests/c14n/serialization.rs::source_line_endings_are_normalized_before_canonicalization` | Covered |
| Escaping per context (text, attribute, comment, PI) | §2.6 | `crates/exemel/tests/c14n/serialization.rs::special_chars_are_escaped_in_attributes`, `crates/exemel/tests/c14n/serialization.rs::processing_instructions_are_serialized` | Covered |
| With comments and without comments | §2.6 | `crates/exemel/tests/c14n/serialization.rs::comments_excluded_by_default_included_on_request` | Covered |
| Document subset (node-set) canonicalization | §2.1 | `crates/exemel/tests/c14n/subset.rs::omits_text_node_outside_node_set`, `crates/exemel/tests/c14n/subset.rs::namespace_ancestor_is_nearest_selected_element` | Covered |
| `xml:` attribute inheritance in C14N 1.0 | §2.3 | `crates/exemel/tests/c14n/xml_attrs.rs::xml_id_inheritance_depends_on_the_canonicalization_version`, `crates/exemel/tests/c14n/xml_attrs.rs::inclusive_10_leaves_apex_xml_base_unfixed` | Covered |
| `xml:` attribute inheritance in C14N 1.1 (`xml:base` fixup, `xml:id` dropped) | C14N 1.1 §2.3 | `crates/exemel/tests/c14n/xml_attrs.rs::inclusive_11_fixes_up_relative_xml_base_chain`, `crates/exemel/tests/c14n/xml_attrs.rs::xml11_xml_base_is_resolved_chain_not_raw_inherit` | Covered |
| Exclusive: `PrefixList`, visibly utilized prefixes, no `xml:` inheritance | Exclusive §2 | `crates/exemel/tests/c14n/namespaces.rs::exclusive_inclusive_prefix_list_forces_render`, `crates/exemel/tests/c14n/namespaces.rs::exclusive_emits_default_namespace_undeclaration` | Covered |
| Idempotence and perturbation invariance (property tests) | implicit | `crates/exemel/tests/c14n/property.rs::canonical_output_is_idempotent`, `crates/exemel/tests/c14n/property.rs::canonical_output_is_perturbation_invariant` | Covered |

## XML-DSig Core

This table covers XML Signature Syntax and Processing (XML-DSig). Section numbers follow XML-DSig
1.1. The merlin harness, `crates/exemel/tests/dsig/conformance_merlin.rs::merlin_dsig_conformance`,
processes all 14 cases, and it skips 2 external cases. The section [Where the remaining risk sits](#where-the-remaining-risk-sits)
explains what this harness does not prove.

| Feature area | Spec ref | Covering tests | Status |
|---|---|---|---|
| `SignedInfo`, `SignatureMethod`, `CanonicalizationMethod` | §4.4 | `crates/exemel/tests/dsig/transforms.rs::reference_without_canonicalization_transform_uses_xml10_default` | Covered |
| `HMACOutputLength` truncation and its minimum length | §4.4.2, §6.3.1 | `crates/exemel/tests/dsig/verification.rs::hmac_output_length_reaches_the_request_only_within_safe_limits`, `crates/exemel/tests/dsig/events.rs::streaming_metadata_carries_a_checked_hmac_output_length`, `crates/exemel/tests/dsig/differential.rs::pinned_merlin_hmac_bytes_and_declared_parameters` | Covered |
| Reference processing and digest verification | §3.2.1, §4.4.3 | `crates/exemel/tests/dsig/verification.rs::tampering_with_content_breaks_the_reference_digest` | Covered |
| URI forms (null, bare-name, XPointer, external) | §4.4.3.1–§4.4.3.3 | `crates/exemel/tests/dsig/references.rs::same_document_id_reference_round_trips`, `crates/exemel/tests/dsig/references.rs::xpointer_reference_forms_round_trip_when_signing`, `crates/exemel/tests/dsig/references.rs::verify_skips_external_reference_uri_without_dereferencing` | Covered |
| Transform: Canonical XML, Exclusive C14N | §6.5, §6.6.1 | `crates/exemel/tests/dsig/signing.rs::every_canonicalization_algorithm_round_trips_over_content_with_a_comment` | Covered |
| Transform: base64 | §6.6.2 | `crates/exemel/tests/dsig/transforms.rs::base64_transform_reference_digest_verifies` | Covered |
| Transform: XPath filtering, `here()` | §6.6.3 | `crates/exemel/tests/dsig/transforms.rs::xpath_transform_supports_here_and_namespace_bindings` | Covered |
| Transform: enveloped signature | §6.6.4 | `crates/exemel/tests/dsig/signing.rs::enveloped_signature_round_trips` | Covered |
| Transform: XSLT (behind the `dsig-xslt` feature) | §6.6.5 | `crates/exemel/tests/dsig/transforms.rs::xslt_transform_runs_the_embedded_stylesheet` | Covered |
| `SignatureValue` | §4.3 | `crates/exemel/tests/dsig/verification.rs::wrong_key_breaks_the_signature` | Covered |
| `KeyInfo` items from XML-DSig 1.1 (`X509Digest`, `DEREncodedKeyValue`, `KeyInfoReference`) | §4.5.4, §4.5.9, §4.5.10 | `crates/exemel/tests/dsig/key_info.rs::xmldsig11_key_info_round_trips`, `crates/exemel/src/dsig/key_info.rs::tests::parse_key_info_rejects_malformed_dsig11_values` | Covered |
| Classic `KeyInfo` children (`KeyName`, `KeyValue`, `X509Data`, `RetrievalMethod`) | §4.5 | `crates/exemel/src/dsig/key_info.rs::tests::every_x509_data_entry_kind_is_parsed`, `crates/exemel/src/dsig/key_info.rs::tests::every_key_info_item_kind_round_trips_through_signing`, `crates/exemel/tests/dsig/key_info.rs::key_info_does_not_influence_verification` | Covered |
| `Object`, `Manifest`, `SignatureProperties` | §4.6, §5.1, §5.2 | `crates/exemel/tests/dsig/manifest.rs::broken_manifest_reference_does_not_invalidate_the_signature`, `crates/exemel/tests/dsig/manifest.rs::uncovered_manifest_is_refused`, `crates/exemel/tests/dsig/manifest.rs::signature_properties_are_signed_only_when_a_reference_covers_them` | Covered |
| Core validation order (signature before dereferencing) | §3.2 | `crates/exemel/tests/dsig/robustness.rs::unauthenticated_signature_does_not_dereference_references` | Covered |
| XML Signature Wrapping defenses | §8 | `crates/exemel/tests/dsig/security.rs::signature_wrapping_duplicate_id_cannot_resolve`, `crates/exemel/tests/dsig/robustness.rs::wrapping_attack_relocating_signed_element_into_ds_object_is_not_reported_as_signed` | Covered |
| External URIs are never fetched | §8 | `crates/exemel/tests/dsig/security.rs::external_reference_uri_is_refused_when_signing` | Covered |
| Transform budgets, denial-of-service limits | hardening | `crates/exemel/tests/dsig/transform_budget.rs::exhausted_budget_is_a_clean_error`, `crates/exemel/tests/dsig/transform_budget.rs::budget_is_per_signature_not_shared` | Covered |

## ISO Schematron

This table covers ISO Schematron (ISO/IEC 19757-3:2016). The harness
`crates/exemel/tests/schematron/conformance_schxslt.rs::schxslt_schematron_conformance` passes 25 of
the 27 SchXslt testcases. The other 2 are WontFix, as [CONFORMANCE.md](CONFORMANCE.md#iso-schematron)
explains.

| Feature area | Spec ref | Covering tests | Status |
|---|---|---|---|
| `schema`, `ns` prefix bindings | §5.2, §5.3 | `crates/exemel/tests/schematron/namespaces.rs::namespaced_document_via_ns_bindings` | Covered |
| `pattern`, `rule`, `context`, `assert`, `report` | §5.4 | `crates/exemel/tests/schematron/report.rs::failed_assert_is_reported_and_invalidates`, `crates/exemel/tests/schematron/rules.rs::first_matching_rule_wins_per_node` | Covered |
| `let` scope, clause 1 (a pattern-level `let` is global) | §5.4.5 cl.1 | `crates/exemel/tests/schematron/variables.rs::pattern_lets_are_visible_to_later_patterns`, `crates/exemel/tests/schematron/variables.rs::pattern_lets_are_scoped_to_their_own_pattern` | Covered |
| `let` scope, clause 2 (element content as a node-set) | §5.4.5 cl.2 | `crates/exemel/tests/schematron/variables.rs::element_content_let_is_a_navigable_node_set` | Covered |
| Abstract patterns, `is-a`, `param` | §5.4.9, §6.4 | `crates/exemel/tests/schematron/patterns.rs::abstract_pattern_is_instantiated_via_is_a` | Covered |
| Abstract rules, `extends` | §5.4.4 | `crates/exemel/tests/schematron/rules.rs::abstract_rule_is_inlined_via_extends`, `crates/exemel/tests/schematron/robustness.rs::mutually_recursive_extends_is_rejected` | Covered |
| `include` and external `extends href` | §6.6 | `crates/exemel/tests/schematron/includes.rs::include_merges_external_patterns_via_resolver`, `crates/exemel/tests/schematron/security.rs::include_href_is_gated_by_the_resolver` | Covered |
| Phases and active patterns | §5.2, §6.2 | `crates/exemel/tests/schematron/phases.rs::phases_activate_only_listed_patterns` | Covered |
| Diagnostics, `xml:lang` | §5.4.13 | `crates/exemel/tests/schematron/messages.rs::diagnostics_are_rendered_and_attached` | Covered |
| Properties | §5.4.12 | `crates/exemel/tests/schematron/messages.rs::referenced_property_is_matched_by_exact_id` | Covered |
| `name`, `value-of`, `@path` | §5.4.14 | `crates/exemel/tests/schematron/messages.rs::properties_and_name_path_render_in_fired_messages` (2 corpus WontFix rows) | Covered |
| `pattern @documents` | §6.3 | `crates/exemel/tests/schematron/validation_inputs.rs::pattern_documents_handles_nodes_and_scalars`, `crates/exemel/tests/schematron/validation_errors.rs::missing_and_malformed_auxiliary_documents_fail_validation` | Covered |
| `document()` and base-URI resolution | §6.6 | `crates/exemel/tests/schematron/validation_inputs.rs::document_call_resolves_against_include_base_uri` | Covered |
| SVRL output | Annex D | `crates/exemel/tests/schematron/svrl.rs::output_carries_the_assertion_identity_text_diagnostics_and_properties`, `crates/exemel/tests/schematron/svrl.rs::location_of_each_message_selects_exactly_the_node_that_fired_it` | Covered |
| `queryBinding` other than XPath | §5.3, §6.4 | `crates/exemel/tests/schematron/compilation_errors.rs::unsupported_query_binding_is_rejected_at_compile_time` | Covered |

## XInclude 1.1

This table covers XML Inclusions (XInclude) 1.1. With the `xinclude` feature, Exemel sends each
include request to the application, and the application supplies the resource. No external corpus
runs against XInclude, so each row rests on in-repo tests only. All tests except one are in
`crates/exemel/tests/dom/xinclude.rs`.

| Feature area | Spec ref | Covering tests | Status |
|---|---|---|---|
| `xi:include` element, XML inclusion | §3.1, §4.2 | `crates/exemel/tests/dom/xinclude.rs::includes_an_xml_resource`, `crates/exemel/tests/dom/xinclude.rs::reports_validation_and_parse_errors_without_fallback` | Covered |
| `xpointer` and `fragid` attributes | §3.1.1 | `crates/exemel/tests/dom/xinclude.rs::fragid_selects_subresource_when_xpointer_is_absent`, `crates/exemel/tests/dom/xinclude.rs::xpointer_takes_precedence_over_fragid` | Covered |
| XPointer selection (`element()` scheme, bare names) | §3.1.1 | `crates/exemel/tests/dom/xinclude.rs::selects_a_subresource_with_element_scheme`, `crates/exemel/tests/dom/xinclude.rs::selects_a_subresource_by_barename_id`, `crates/exemel/tests/dom/xinclude_selection.rs::builtin_xpointer_forms_work_without_the_resolver` | Covered |
| `xi:fallback` | §3.2, §4.6 | `crates/exemel/tests/dom/xinclude.rs::uses_fallback_when_resource_is_missing`, `crates/exemel/tests/dom/xinclude.rs::empty_fallback_drops_the_include`, `crates/exemel/tests/dom/xinclude.rs::missing_resource_without_fallback_errors`, `crates/exemel/tests/dom/xinclude.rs::fallback_content_keeps_the_namespaces_in_scope_at_the_fallback_in_both_engines`, `crates/exemel/tests/dom/xinclude.rs::nested_fallbacks_keep_the_namespaces_of_every_enclosing_include_in_both_engines` | Covered |
| Inclusion location, relative URI resolution | §4.1 | `crates/exemel/tests/dom/xinclude.rs::caller_driven_requests_resolve_nested_relative_uris`, `crates/exemel/tests/dom/xinclude.rs::inclusion_locations_resolve_document_controlled_bases_before_caller_policy` | Covered |
| `accept` and `accept-language` | §4.1.2 | `crates/exemel/tests/dom/xinclude.rs::accept_and_accept_language_are_accepted` | Covered |
| Nested inclusion | §4.2 | `crates/exemel/tests/dom/xinclude.rs::processes_nested_includes` | Covered |
| Inclusion loops | §4.2.7 | `crates/exemel/tests/dom/xinclude.rs::detects_inclusion_loops`, `crates/exemel/tests/dom/xinclude.rs::loop_is_not_recovered_by_fallback` | Covered |
| Attribute copying | §4.3 | `crates/exemel/tests/dom/xinclude.rs::attribute_copy_rules_handle_local_foreign_and_xml_attrs`, `crates/exemel/tests/dom/xinclude.rs::set_xml_id_overrides_included_top_level_xml_id` | Covered |
| Text inclusion | §4.4 | `crates/exemel/tests/dom/xinclude.rs::includes_text_verbatim`, `crates/exemel/tests/dom/xinclude.rs::caller_driven_text_rejects_characters_the_document_version_does_not_allow` | Covered |
| Result of an include at the document level | §4.7 | `crates/exemel/tests/dom/xinclude.rs::a_document_element_include_must_yield_one_element_in_both_engines` | Covered |
| Namespace fixup | §4.7.4 | `crates/exemel/tests/dom/xinclude.rs::preserves_included_namespaces` | Covered |
| Base URI fixup | §4.7.5 | `crates/exemel/tests/dom/xinclude.rs::base_fixup_adds_xml_base_to_top_level_included_elements`, `crates/exemel/tests/dom/xinclude.rs::base_fixup_respects_existing_xml_base` | Covered |
| Language fixup | §4.7.6 | `crates/exemel/tests/dom/xinclude.rs::lang_fixup_copies_the_nearest_ancestor_language_onto_each_selected_element` | Covered |
| Nesting and size limits | hardening | `crates/exemel/tests/dom/xinclude.rs::nesting_limit_admits_exactly_64_nested_inclusions`, `crates/exemel/tests/dom/xinclude.rs::size_budget_admits_exactly_16_mib_of_resource_content` | Covered |

## XML Catalogs 1.1

This table covers OASIS XML Catalogs 1.1. With the `catalog` feature, `exemel::Catalog` maps
resource identifiers to URIs. A catalog maps identifiers only, and it does not load the mapped
resource. No external corpus runs against catalogs, and all tests are in
`crates/exemel/tests/dom/catalog.rs`.

| Feature area | Spec ref | Covering tests | Status |
|---|---|---|---|
| `public` and `system` entries | §6.5.3, §6.5.4 | `crates/exemel/tests/dom/catalog.rs::resolves_exact_public_and_system` | Covered |
| `rewriteSystem` | §6.5.5 | `crates/exemel/tests/dom/catalog.rs::rewrite_system_prefix_beats_suffix`, `crates/exemel/tests/dom/catalog.rs::rewrites_match_start_strings_only_at_component_boundaries` | Covered |
| `systemSuffix` | §6.5.6 | `crates/exemel/tests/dom/catalog.rs::system_suffix_matches_when_no_exact_or_rewrite` | Covered |
| `uri` and `rewriteURI` | §6.5.9, §6.5.10 | `crates/exemel/tests/dom/catalog.rs::resolves_uri_exact_and_rewrite` | Covered |
| `uriSuffix` | §6.5.11 | `crates/exemel/tests/dom/catalog.rs::resolves_uri_suffix_delegates_next_catalogs_and_skips_non_catalog_children` | Covered |
| `delegatePublic`, `delegateSystem`, `delegateURI` | §6.5.7, §6.5.8, §6.5.12 | `crates/exemel/tests/dom/catalog.rs::delegate_system_is_authoritative_for_matching_prefix`, `crates/exemel/tests/dom/catalog.rs::longest_matching_delegate_prefix_wins`, `crates/exemel/tests/dom/catalog.rs::matching_delegates_do_not_fall_through_to_next_catalogs`, `crates/exemel/tests/dom/catalog.rs::resolves_uri_suffix_delegates_next_catalogs_and_skips_non_catalog_children` | Covered |
| `nextCatalog` | §6.5.13 | `crates/exemel/tests/dom/catalog.rs::next_catalog_falls_through_to_a_loaded_catalog`, `crates/exemel/tests/dom/catalog.rs::resolves_uri_suffix_delegates_next_catalogs_and_skips_non_catalog_children` | Covered |
| `group` and `xml:base` | §6.5.2 | `crates/exemel/tests/dom/catalog.rs::applies_xml_base_to_relative_uri`, `crates/exemel/tests/dom/catalog.rs::entry_bases_and_loaded_catalog_locations_anchor_relative_targets_and_catalogs` | Covered |
| Identifier normalization | §6.2, §6.3 | `crates/exemel/tests/dom/catalog.rs::catalog_normalization_applies_to_both_sides_of_every_matching_kind` | Covered |
| Catalog circularities, depth limit | §5.3 | `crates/exemel/tests/dom/catalog.rs::absolute_scheme_references_and_depth_limit`, `crates/exemel/tests/dom/catalog.rs::next_catalog_chain_stops_at_depth_limit` | Covered |
| Resource failures | §8 | `crates/exemel/tests/dom/catalog.rs::skips_unloadable_malformed_or_incomplete_entries`, `crates/exemel/tests/dom/catalog.rs::malformed_catalogs_are_skipped_but_parser_resource_limits_propagate` | Covered |

---

## Open gaps

No row in this document has the status GAP or Corpus-only. Each feature area has at least one named
in-repo test. If a change removes the last named test of a feature area, set its status to GAP or
Corpus-only.

## Design decisions behind some rows

Some rows depend on a product decision, not only on a test. These decisions define the behavior that
the tests assert:

- Output in the Schematron Validation Report Language (SVRL) is a library API,
  `ValidationReport::to_svrl`. The SchXslt harness uses it to evaluate each expectation of a
  testcase.
- A Schematron schema whose `queryBinding` is not `xpath` or `xslt` fails to compile. Exemel does not
  evaluate such a schema as XPath 1.0.
- Exemel parses the classic `KeyInfo` children into typed values, as data only. The caller selects
  the trusted key, and Exemel never takes a verification key from `KeyInfo`.
- `Verification::verify_manifest` validates the references of a `ds:Manifest` on request. It reports
  each reference separately and does not change the signature verdict. XML-DSig §5.1 leaves that
  decision to the application.
- The `dsig` feature does not enable `dsig-xslt`. Thus the XSLT transform is available only when the
  caller enables `dsig-xslt`.

---

## Oracle strength

Coverage shows whether a test runs a behavior. It does not show whether the test fails when the
behavior is wrong. A test can run a code path and still assert nothing useful about it. Oracle
strength is this second measure.

The oracle classes, from strongest to weakest, are:

| Class | Source of the expected value | Where Exemel uses it |
| --- | --- | --- |
| Spec-blessed | An external conformance suite ships each case with its expected result. | xmlconf (2,240 cases), W3C XSTS, OASIS XSLT (3,158 occurrences), merlin, SchXslt, W3C C14N examples |
| Cross-implementation differential | Another mature implementation produces the same result. | libxml2 results for XPath and C14N, libxml2 reader and XSD engine loaded at run time, quick-xml for the reader, roxmltree for the DOM and the writer |
| Self-consistency | An invariant holds whatever the correct answer is, for example a round trip, idempotence, or two code paths that agree. | writer round trips, C14N idempotence, `Document` and `ReadOnlyDocument` agreement in C14N and XPath |
| Hand-asserted | A person wrote down the expected result. | most in-repo tests |
| Liveness-only | The test asserts only that the code returns and does not panic. | the 12 Bolero property tests whose names contain `never_panic` |

### Audit method

To audit oracle strength, classify each `#[test]` function in the workspace. Ask whether its body
reaches an assertion. The assertion can be in the test body or in a helper that the test calls.
A helper asserts if its body asserts or if it calls another asserting helper. Compute the set of
asserting helpers from this rule, not from a fixed list. These helpers assert, or panic on an
error:

- `ok` and `bad` in `crates/exemel/tests/xsd/support/mod.rs`
- `xslt` in `crates/exemel/tests/xslt/support/mod.rs`
- `reserialize` in the `test_io_event_writer` module of `crates/exemel/src/writer/mod.rs`

Helper awareness matters in this codebase. Many XSD tests call `ok(schema, doc)` or `bad(schema,
doc)`, and the assertion is inside the helper. A search for a literal `assert!` in each test body
reports these tests as having no oracle. Two other patterns also cause false reports. Raw string
literals that contain `{{` or `}}` confuse a simple brace counter. A `#[should_panic]` attribute is
itself the oracle of its test.

### Security tests with behavioral oracles

A weak oracle on a security property is the most harmful kind. The test suggests that something
guards the property, but the test cannot fail. These two tests use a behavioral oracle, so a
regression makes them fail:

- `crates/exemel/tests/xsd/security.rs::schema_location_ssrf_is_not_fetched_by_default` makes sure
  that validation does not fetch a `schemaLocation` URI by default. The test starts a loopback TCP
  listener and uses its address as the `schemaLocation` of an include. It asserts that validation
  succeeds and that the listener receives no request.
  `crates/exemel/tests/xsd/security.rs::loopback_probe_catches_an_ignored_fast_fetch` shows that the
  listener detects a connection.
- `crates/exemel/tests/schematron/security.rs::include_is_not_dereferenced_without_a_resolver` makes
  sure that `compile` does not read an `include` target without a resolver. The `href` points at a
  file that the test writes. That file holds a pattern that fails every document. If compilation
  succeeds, the test asserts that the validation report does not contain the message of that
  pattern.

A flaky oracle is as harmful as a weak oracle. A weak oracle never fails. A flaky oracle fails so
often that people ignore its real failures.

### Liveness-only tests

The 12 Bolero property tests whose names contain `never_panic` assert liveness on purpose. Bolero is
a property-testing framework that generates inputs. For these tests, liveness is the property under
test: no panic, no hang, and no unbounded recursion on any input. No oracle exists for the correct
output of a random byte string. Some of these tests also assert a semantic rule on the same input.
For example, `crates/exemel/tests/xpath/property.rs::eval_never_panics_and_node_sets_are_deduplicated`
also asserts that a node-set has no duplicates.

### Where the remaining risk sits

The largest oracle weakness is in the merlin XML-DSig harness, which
[CONFORMANCE.md](CONFORMANCE.md#xml-signature) describes. The harness accepts every RSA and DSA
signature value and does not verify it. Also, `references_valid()` is true for an external reference
that Exemel did not fetch. Thus the harness fully verifies only the two HMAC cases. It reports the
other 12 cases as "partially checked". Its digest and HMAC oracles are real.

The XSTS cases in the three exclusion lists also have no corpus oracle.

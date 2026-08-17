#![expect(
    clippy::panic,
    reason = "ParseFailure lacks Debug; invalid fixtures need explicit panic messages"
)]

use super::*;
use crate::stream::DtdPolicy;
use alloc::format;
use alloc::vec;
use core::fmt::Write as _;
use core::iter;

#[test]
fn dec10_long_ascii_names_can_end_at_the_input_boundary() {
    let name = "abcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuvwxyzabcdefgh";
    let mut parser = Parser::new(ReaderOptions::default());
    assert_eq!(
        parser
            .read_name(name, true)
            .unwrap_or_else(|_| panic!("the complete ASCII name is valid")),
        name
    );
    let mut parser = Parser::new(ReaderOptions::default());
    assert!(matches!(
        parser.read_name(name, false),
        Err(ParseFailure::NeedMore)
    ));
}

#[test]
fn dec10_incomplete_processing_instruction_names_keep_their_retry_and_limit() {
    let prefix = "<?averylongprocessinginstructiontarget";
    let mut parser =
        Parser::new(ReaderOptions::default().with_max_incremental_work(prefix.len() * 2));
    assert!(matches!(parser.next_event(prefix, false), Step::Event(_)));
    for _ in 0..12 {
        assert!(matches!(parser.next_event(prefix, false), Step::NeedMore));
    }

    let mut parser = Parser::new(ReaderOptions::default().with_max_name_len(2));
    assert!(matches!(parser.next_event("<?ab", false), Step::Event(_)));
    assert!(matches!(parser.next_event("<?ab", false), Step::NeedMore));
    let Step::Error(error) = parser.next_event("<?abc", false) else {
        panic!("the growing processing-instruction target exceeds the name limit");
    };
    assert_eq!(error.context(), Some("name length limit exceeded"));
}

#[test]
fn dec10_nontext_delimiter_retries_do_not_apply_the_text_limit() {
    let mut parser = Parser::new(ReaderOptions::default().with_max_text_len(1));
    assert!(matches!(
        parser.find_required(
            "<?xml version=",
            "?>",
            Error::invalid_xml_declaration,
            false
        ),
        Err(ParseFailure::NeedMore)
    ));
    assert!(
        parser
            .suspend_scan("<?xml version='1.0'")
            .expect("declaration bytes are not text")
    );
}

#[test]
fn dec10_released_parser_interner_accepts_names_beyond_reader_limits() {
    let mut parser = Parser::new(ReaderOptions::default().with_max_distinct_names(0));
    parser
        .interner
        .try_intern("after-reader")
        .expect_err("the reader's distinct-name limit is exhausted");
    let mut names = parser.into_interner();
    let atom = names
        .try_intern("after-reader")
        .expect("document editing is not constrained by reader options");
    assert_eq!(names.resolve(atom), "after-reader");
}

#[test]
fn dec10_inclusion_positions_discard_checkpoints_before_the_compacted_buffer() {
    let input = "a\nbc\r\ndef\nlast";
    let mut parser = Parser::new(ReaderOptions::default());
    parser.pos = 3;
    assert_eq!(parser.resolve_inclusion_point(input), (2, 2));
    parser.pos = 6;
    parser.compact(input, 6);
    parser.pos = 3;
    assert_eq!(parser.resolve_inclusion_point(&input[6..]), (3, 4));
}

#[test]
fn dec10_validating_siblings_do_not_inherit_the_previous_child_sequence() {
    let input = "<!DOCTYPE r [<!ELEMENT r (a,a)><!ELEMENT a (b)><!ELEMENT b EMPTY>]><r><a><b/></a><a><b/></a></r>";
    let mut parser = Parser::new(ReaderOptions::default().with_dtd(DtdPolicy::Validate));
    let mut starts = 0;
    for _ in 0..20 {
        match parser.next_event(input, true) {
            Step::Event(XmlEvent::StartElement { .. }) => starts += 1,
            Step::Event(_) => {}
            Step::Done => {
                assert_eq!(starts, 5);
                return;
            }
            _ => panic!("the declared sibling child sequences are valid"),
        }
    }
    panic!("the document must finish");
}

#[test]
fn dec10_sparse_attribute_bitmaps_do_not_retain_names_from_previous_tags() {
    let mut names = Interner::new();
    for index in 0..=2048 {
        names.intern(format!("n{index}"));
    }
    let attributes = |indices: Vec<usize>| {
        let mut attributes = String::new();
        for index in indices {
            write!(attributes, " n{index}='value'").expect("String writes cannot fail");
        }
        attributes
    };
    let first = attributes((0..18).map(|index| index * 64).collect());
    let second = attributes(
        (0..17)
            .map(|index| 1024 + index * 64)
            .chain(iter::once(0))
            .collect(),
    );
    let input = format!("<r><a{first}/><a{second}/></r>");
    let mut parser = Parser::with_interner(ReaderOptions::default(), names);
    let mut counts = vec![];
    for _ in 0..12 {
        match parser.next_event(&input, true) {
            Step::Event(XmlEvent::StartElement { attributes, .. }) => {
                counts.push(attributes.len());
            }
            Step::Event(_) => {}
            Step::Done => {
                assert_eq!(counts, [0, 18, 18]);
                return;
            }
            _ => panic!("unique attributes on separate tags are not duplicates"),
        }
    }
    panic!("the document must finish");
}

#[test]
fn dec10_general_attribute_parsing_preserves_nonempty_start_tags() {
    let input = "<r a='&amp;'><c/></r>";
    let mut parser = Parser::new(ReaderOptions::default());
    assert!(matches!(parser.next_event(input, true), Step::Event(_)));
    assert!(matches!(
        parser.next_event(input, true),
        Step::Event(XmlEvent::StartElement { empty: false, .. })
    ));
}

#[test]
fn dec10_incomplete_end_tag_whitespace_waits_for_the_terminator() {
    let mut parser = Parser::new(ReaderOptions::default());
    assert!(matches!(
        parser.parse_end_tag("</r ", false),
        Err(ParseFailure::NeedMore)
    ));
}

#[test]
fn dec10_indexed_declared_attribute_type_failures_remain_errors() {
    let mut input = String::from("<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r a0 ID #IMPLIED");
    for index in 1..18 {
        write!(input, " a{index} CDATA #IMPLIED").expect("String writes cannot fail");
    }
    input.push_str(">]><r a0='not an ID'/>");
    let mut parser = Parser::new(ReaderOptions::default().with_dtd(DtdPolicy::Validate));
    for _ in 0..8 {
        match parser.next_event(&input, true) {
            Step::Event(_) => {}
            Step::Error(error) => {
                assert!(error.is_well_formedness());
                return;
            }
            _ => panic!("the declared ID must reject whitespace"),
        }
    }
    panic!("the invalid attribute must be checked");
}

#[test]
fn dec10_preserved_reference_retries_enforce_the_full_reference_length() {
    let options = ReaderOptions::default()
        .with_entity_references_as_events(true)
        .with_max_text_len(5);
    let mut parser = Parser::new(options);
    let prefix = "<r>&amp";
    assert!(matches!(parser.next_event(prefix, false), Step::Event(_)));
    assert!(matches!(parser.next_event(prefix, false), Step::Event(_)));
    assert!(matches!(parser.next_event(prefix, false), Step::NeedMore));
    let Step::Error(error) = parser.next_event("<r>&ampxx", false) else {
        panic!("a reference continuation must retain its text-length check");
    };
    assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);

    let mut parser = Parser::new(options.with_max_text_len(4));
    assert!(matches!(
        parser.parse_coalesced_text("&amp;", true),
        Err(ParseFailure::Error(error)) if error.category() == crate::ErrorCategory::ResourceLimit
    ));
}

#[test]
fn dec10_general_reference_lookahead_rejects_markup_and_does_not_rescan_waits() {
    let options = ReaderOptions::default()
        .with_coalesce_character_data(false)
        .with_max_incremental_work(64);
    let mut parser = Parser::new(options);
    let input = "<r>&bad<";
    assert!(matches!(parser.next_event(input, false), Step::Event(_)));
    assert!(matches!(parser.next_event(input, false), Step::Event(_)));
    assert!(matches!(
        parser.next_event(input, false),
        Step::Error(error) if error.is_invalid_entity_reference()
    ));

    let prefix = "<r>&long_entity_name";
    let mut parser = Parser::new(options);
    assert!(matches!(parser.next_event(prefix, false), Step::Event(_)));
    assert!(matches!(parser.next_event(prefix, false), Step::Event(_)));
    for _ in 0..12 {
        assert!(matches!(parser.next_event(prefix, false), Step::NeedMore));
    }
}

#[test]
fn dec10_final_text_runs_propagate_exhausted_entity_budgets() {
    let mut parser = Parser::new(ReaderOptions::default().with_entity_expansion_limit(0));
    assert!(matches!(
        parser.parse_text("&amp;", true),
        Err(ParseFailure::Error(error)) if error.is_entity_limit_exceeded()
    ));
}

#[test]
fn dec10_dtd_defaults_reject_empty_name_lists_and_accept_token_separators() {
    let options = ReaderOptions::default().with_dtd(DtdPolicy::Validate);
    for kind in ["NMTOKEN", "NMTOKENS", "IDREFS", "ENTITIES"] {
        let input = format!("<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST unused a {kind} ''>]>");
        let mut parser = Parser::new(options);
        assert!(matches!(
            parser.parse_doctype(&input, true),
            Err(ParseFailure::Error(_))
        ));
    }
    for separator in ["&#9;", "&#10;", "&#13;"] {
        let input = format!(
            "<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST unused a NMTOKENS 'first{separator}second'>]>"
        );
        let mut parser = Parser::new(options);
        assert!(parser.parse_doctype(&input, true).is_ok());
    }
}

#[test]
fn dec10_dtd_value_and_external_declaration_failures_propagate() {
    let mut parser = Parser::new(ReaderOptions::default().with_entity_expansion_limit(0));
    assert!(matches!(
        parser.parse_doctype("<!DOCTYPE r [<!ATTLIST r a CDATA '&amp;'>]>", true),
        Err(ParseFailure::Error(error)) if error.is_entity_limit_exceeded()
    ));
    let mut parser = Parser::new(ReaderOptions::default());
    parser.provide_resource("bad.dtd", Some("<?xml encoding='UTF-8' broken"));
    assert!(matches!(
        parser.parse_doctype("<!DOCTYPE r SYSTEM 'bad.dtd'>", true),
        Err(ParseFailure::Error(error)) if error.is_malformed_doctype()
    ));
    let mut parser = Parser::new(ReaderOptions::default());
    assert!(matches!(
        parser.parse_external_id("PUBLIC 'public' 'unfinished", false, true),
        Err(ParseFailure::NeedMore)
    ));
}

#[test]
fn dec10_mixed_content_lookahead_accepts_odd_and_even_whitespace_runs() {
    for whitespace in ["", " ", "  ", "\t", "\r\n "] {
        let input = format!("({whitespace}#PCDATA)");
        let mut parser = Parser::new(ReaderOptions::default());
        let model = parser.parse_contentspec(&input, true).unwrap_or_else(|_| {
            panic!("mixed content allows whitespace after the opening parenthesis")
        });
        assert!(model.allows_text());
    }
}

#[test]
fn incomplete_fixed_prefixes_and_external_event_origins_do_not_leak_into_later_events() {
    let parser = Parser::new(ReaderOptions::default());
    assert!(matches!(
        parser.starts_with_or_need_more("<!", "<!DOCTYPE", true),
        Ok(false)
    ));
    assert!(matches!(
        parser.starts_with_or_need_more("<!", "<!DOCTYPE", false),
        Err(ParseFailure::NeedMore)
    ));
    let mut parser = Parser::new(ReaderOptions::default());
    parser.phase = Phase::Content;
    parser
        .pending
        .push_back(crate::reader::entity_event::EntityEvent {
            event: XmlEvent::Comment(crate::XmlText::Borrowed("external")),
            base_uri: Some("external.ent".into()),
        });
    let mut attributes = Some(vec![]);
    let mut namespaces = Some(vec![]);
    assert!(
        parser
            .next_inner_reusing("<r/>", true, &mut attributes, &mut namespaces)
            .is_ok()
    );
    assert_eq!(parser.event_base_uri.as_deref(), Some("external.ent"));
    assert!(
        parser
            .next_inner_reusing("<r/>", true, &mut attributes, &mut namespaces)
            .is_ok()
    );
    assert_eq!(parser.event_base_uri, None);
}

#[test]
fn prepaid_reference_fallbacks_charge_once_and_invalid_attribute_names_remain_invalid() {
    let raw = "&amp;&lt;";
    let mut parser = Parser::new(ReaderOptions::default().with_entity_expansion_limit(2));
    let run = Parser::scan_text_run(raw, false, |_, _, _| {});
    let text = parser
        .decode_text_run(raw, &run, &[])
        .unwrap_or_else(|_| panic!("the two references have already been paid for"));
    assert_eq!(text.as_str(), "&<");
    assert_eq!(parser.entity_budget.get(), 0);
    let mut parser = Parser::new(ReaderOptions::default());
    parser.has_external_subset = true;
    assert!(matches!(
        parser.validate_references_in_attr_raw("&bad name;"),
        Err(ParseFailure::Error(_))
    ));
}

#[test]
fn xml10_element_only_content_does_not_treat_nel_as_ignorable_whitespace() {
    let mut parser = Parser::new(ReaderOptions::default());
    parser.validation_stack.push(ValidationFrame {
        name: Atom::XML,
        children: vec![],
        declared: true,
        allows_text: false,
        is_empty: false,
        external_element_content: false,
        records_children: false,
    });
    assert!(matches!(
        parser.validate_text("\u{85}", false),
        Err(ParseFailure::Error(_))
    ));
    parser.doc_is_11 = true;
    assert!(matches!(
        parser.parse_text("\u{85}", true),
        Ok(XmlEvent::Text(value)) if value.as_str() == "\n"
    ));
}

#[test]
fn recovery_autoclosing_propagates_undeclared_child_validation_failures() {
    let mut parser = Parser::new(
        ReaderOptions::default()
            .with_dtd(DtdPolicy::Validate)
            .with_recover(true),
    );
    assert!(
        parser
            .parse_doctype("<!DOCTYPE r [<!ELEMENT r ANY>]>", true)
            .is_ok()
    );
    parser.pos = 0;
    assert!(parser.parse_start_tag("<r>", true).is_ok());
    parser.pos = 0;
    assert!(parser.parse_start_tag("<a>", true).is_ok());
    parser.pos = 0;
    assert!(matches!(
        parser.parse_end_tag("</r>", true),
        Err(ParseFailure::Error(_))
    ));
}

#[test]
fn namespace_index_rollbacks_discard_added_prefixes_and_restore_shadowed_bindings() {
    let mut parser = Parser::new(ReaderOptions::default().with_recover(true));
    let uri = parser.interner.intern("urn:original");
    let mut prefixes = vec![];
    for index in 0..LINEAR_SCAN_LIMIT + 2 {
        let prefix = parser.interner.intern(format!("p{index}"));
        parser.ns_push(Some(prefix), uri);
        prefixes.push(prefix);
    }
    let snapshot = parser.snapshot();
    let extra = parser.interner.intern("temporary");
    let other = parser.interner.intern("urn:temporary");
    parser.ns_push(Some(extra), other);
    parser.ns_push(Some(prefixes[0]), other);
    assert_eq!(parser.lookup_ns(Some(prefixes[0])), Some(other));
    parser.restore(snapshot);
    assert_eq!(parser.lookup_ns(Some(extra)), None);
    for prefix in prefixes {
        assert_eq!(parser.lookup_ns(Some(prefix)), Some(uri));
    }
}

#[test]
fn lending_does_not_bypass_a_complete_input_resource_suspension() {
    let mut parser = Parser::new(ReaderOptions::default());
    parser.request_resources = true;
    parser.phase = Phase::Content;
    assert!(!parser.can_lend_next("<!DOCTYPE r SYSTEM 'r.dtd'><r/>", true));
}

#[test]
fn whitespace_scanning_distinguishes_xml11_line_separator_from_other_unicode_spaces() {
    let mut parser = Parser::new(ReaderOptions::default());
    parser.doc_is_11 = true;
    assert_eq!(parser.ws_len_at("\u{2028}", 0), 3);
    assert_eq!(parser.ws_len_at("\u{2000}", 0), 0);
    parser.skip_ws(" \t\r\nname");
    assert_eq!(parser.rest(" \t\r\nname"), "name");
}

#[test]
fn preserved_entity_references_bound_only_the_reference_and_retry_only_incomplete_input() {
    let options = ReaderOptions::default()
        .with_entity_references_as_events(true)
        .with_max_text_len(5);
    let mut parser = Parser::new(options);
    let event = parser
        .parse_coalesced_text("&amp;<long_following_markup/>", true)
        .unwrap_or_else(|_| panic!("the following markup is not part of the reference"))
        .expect("campaign fixture must succeed");
    assert!(matches!(event, XmlEvent::EntityReference(value) if value.as_str() == "amp"));
    for complete in [false, true] {
        let mut parser = Parser::new(options);
        let failure = parser
            .parse_coalesced_text("&amp", complete)
            .expect_err("campaign fixture must be rejected");
        assert_eq!(matches!(failure, ParseFailure::NeedMore), !complete);
        assert_eq!(parser.retry_scan.get().is_some(), !complete);
    }
    let mut parser = Parser::new(options.with_dtd(DtdPolicy::Validate));
    parser.validation_stack.push(ValidationFrame {
        name: Atom::XML,
        children: vec![],
        declared: true,
        allows_text: false,
        is_empty: true,
        external_element_content: false,
        records_children: false,
    });
    assert!(matches!(
        parser.parse_coalesced_text("&amp;", true),
        Err(ParseFailure::Error(_))
    ));
}

#[test]
fn incomplete_delimiters_preserve_payload_and_retry_state() {
    for (input, expected) in [
        ("abc", "abc"),
        ("abc]", "abc"),
        ("abc]]", "abc"),
        ("abc]]>", "abc]]>"),
        ("]", ""),
        ("", ""),
    ] {
        let parser = Parser::new(ReaderOptions::default());
        assert_eq!(parser.incomplete_delimited_text(input, "]]>"), expected);
    }
    for complete in [false, true] {
        let parser = Parser::new(ReaderOptions::default());
        let failure = parser
            .find_required("unterminated", "-->", Error::unexpected_eof, complete)
            .expect_err("missing terminator");
        assert_eq!(matches!(failure, ParseFailure::NeedMore), !complete);
        assert_eq!(parser.retry_scan.get().is_some(), !complete);
    }
    for input in ["<r/>", "text", "<?p data?>"] {
        assert_eq!(Parser::detect_version_11(input, false), Some(false));
    }
}

#[test]
fn text_work_exhaustion_and_external_request_limits_have_exact_diagnostics() {
    let options = ReaderOptions::default().with_dtd(DtdPolicy::Validate);
    let mut parser = Parser::new(options);
    let atom = parser.interner.intern("r");
    let child = parser.interner.intern("a");
    parser.element_models.push((
        atom,
        ContentModel::Children(crate::reader::content_particle::ContentParticle {
            kind: crate::reader::content_particle::ParticleKind::Seq(vec![
                crate::reader::content_particle::ContentParticle {
                    kind: crate::reader::content_particle::ParticleKind::Name(child),
                    occ: crate::reader::occurrence::Occurrence::One,
                },
            ]),
            occ: crate::reader::occurrence::Occurrence::One,
        }),
        false,
    ));
    parser.dtd_work_remaining.set(0);
    parser.validation_stack.push(ValidationFrame {
        name: atom,
        children: vec![child],
        declared: true,
        allows_text: false,
        is_empty: false,
        external_element_content: false,
        records_children: true,
    });
    let ParseFailure::Error(error) = parser
        .validate_element_end()
        .expect_err("validation must charge the DTD work budget")
    else {
        unreachable!("validation does not request input");
    };
    assert_eq!(error.context(), Some("DTD work limit exceeded"));

    let mut parser = Parser::new(ReaderOptions::default().with_max_resource_requests(0));
    parser.request_resources = true;
    let ParseFailure::Error(error) = parser
        .resolve_external(None, "next.xml")
        .expect_err("resource request allowance is zero")
    else {
        unreachable!("the limit precedes resource suspension");
    };
    assert_eq!(
        error.context(),
        Some("external resource request limit exceeded")
    );
}

#[test]
fn inclusion_memo_is_ignored_when_rewinding_or_advancing_the_line_base() {
    let input = "a\nbc\r\ndef\nlast";
    let mut parser = Parser::new(ReaderOptions::default());
    parser.pos = input.len();
    assert_eq!(parser.resolve_inclusion_point(input), (4, 5));
    parser.pos = 3;
    assert_eq!(parser.resolve_inclusion_point(input), (2, 2));
    parser.pos = 6;
    parser.advance_base(input);
    parser.pos = 9;
    assert_eq!(parser.resolve_inclusion_point(input), (3, 4));
}

#[test]
fn name_limit_errors_that_already_have_a_position_are_not_relocated() {
    let mut parser = Parser::new(ReaderOptions::default());
    parser.pos = 7;
    let positioned =
        Error::resource_limit(Position::new(3, 2, 1)).with_context(DISTINCT_NAME_LIMIT);
    assert_eq!(
        parser.place_name_limit_error(positioned.clone()),
        positioned
    );
    let unrelated = Error::invalid_name(Position::START).with_context("invalid element name");
    assert_eq!(parser.place_name_limit_error(unrelated.clone()), unrelated);
}

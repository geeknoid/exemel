//! Error values, kinds, positions, and backtraces.
#![allow(
    clippy::unwrap_used,
    reason = "the lint fires only with some Cargo features"
)]

use exemel::ErrorCategory;
use exemel::model::XmlText;
use exemel::{Error, Position, Result};
use std::borrow::Borrow;
use std::error::Error as StdError;
use std::hash::Hash;
#[cfg(feature = "std")]
use std::io;

#[test]
fn interrupted_campaign_error_formatting_propagates_quote_and_truncation_failures() {
    use std::fmt::{self, Write};

    struct Reject<'a> {
        fragment: &'a str,
    }

    impl Write for Reject<'_> {
        fn write_str(&mut self, s: &str) -> fmt::Result {
            if s == self.fragment {
                Err(fmt::Error)
            } else {
                Ok(())
            }
        }
    }

    let quoted = Error::invalid_name(Position::START).with_context("'\"\\");
    for fragment in ["'", "\"", "\\"] {
        assert!(write!(Reject { fragment }, "{quoted}").is_err());
    }
    let long = Error::invalid_name(Position::START).with_context("x".repeat(1025));
    assert!(write!(Reject { fragment: "..." }, "{long}").is_err());
    assert!(format!("{long}").ends_with("..."));
}

#[cfg(feature = "std")]
#[test]
fn interrupted_campaign_io_error_equality_includes_kind_but_not_source() {
    let left =
        Error::io(Position::START, &io::Error::from(io::ErrorKind::NotFound)).with_context("same");
    let right = Error::io(
        Position::START,
        &io::Error::from(io::ErrorKind::PermissionDenied),
    )
    .with_context("same");
    assert_ne!(left, right);
    let debug = format!("{left:?}");
    assert!(debug.contains("source: None"), "{debug}");
    assert!(debug.contains("io_error_kind: Some(NotFound)"), "{debug}");
}

#[test]
fn every_kind_displays_a_message_with_its_position() {
    let kinds = [
        Error::unexpected_eof,
        Error::malformed_tag,
        Error::mismatched_end_tag,
        Error::undeclared_prefix,
        Error::duplicate_attribute,
        Error::invalid_char,
        Error::invalid_encoding,
        Error::entity_limit_exceeded,
        Error::invalid_entity_reference,
        Error::invalid_xml_declaration,
        Error::invalid_name,
        Error::depth_limit_exceeded,
        Error::not_single_root,
        Error::malformed_doctype,
        Error::dtd_prohibited,
        Error::well_formedness,
        Error::xinclude,
        Error::capacity_exceeded,
    ];
    for constructor in kinds {
        let error = constructor(Position::START);
        assert_ne!(error.to_string(), "");
        assert!(error.to_string().contains(" at line 1"));
    }
}

#[test]
fn classification_predicates_identify_only_their_kind() {
    type Predicate = fn(&Error) -> bool;
    type Case = (fn(Position) -> Error, Predicate);

    let predicates: [Case; 18] = [
        (Error::unexpected_eof, Error::is_unexpected_eof),
        (Error::malformed_tag, Error::is_malformed_tag),
        (Error::mismatched_end_tag, Error::is_mismatched_end_tag),
        (Error::undeclared_prefix, Error::is_undeclared_prefix),
        (Error::duplicate_attribute, Error::is_duplicate_attribute),
        (Error::invalid_char, Error::is_invalid_char),
        (Error::invalid_encoding, Error::is_invalid_encoding),
        (
            Error::entity_limit_exceeded,
            Error::is_entity_limit_exceeded,
        ),
        (
            Error::invalid_entity_reference,
            Error::is_invalid_entity_reference,
        ),
        (
            Error::invalid_xml_declaration,
            Error::is_invalid_xml_declaration,
        ),
        (Error::invalid_name, Error::is_invalid_name),
        (Error::depth_limit_exceeded, Error::is_depth_limit_exceeded),
        (Error::not_single_root, Error::is_not_single_root),
        (Error::malformed_doctype, Error::is_malformed_doctype),
        (Error::dtd_prohibited, Error::is_dtd_prohibited),
        (Error::well_formedness, Error::is_well_formedness),
        (Error::xinclude, Error::is_xinclude),
        (Error::capacity_exceeded, Error::is_capacity_exceeded),
    ];

    for (constructor, predicate) in predicates {
        let matching = constructor(Position::START);
        assert!(
            predicate(&matching),
            "{matching:?} predicate rejected its kind"
        );
        for (other_constructor, _) in predicates {
            let other = other_constructor(Position::START);
            if matching != other {
                assert!(
                    !predicate(&other),
                    "{matching:?} predicate accepted {other:?}"
                );
            }
        }
    }
}

#[test]
fn debug_and_display_show_kind_position_and_context() {
    let e = Error::malformed_tag(Position::new(5, 2, 3));
    assert!(e.is_malformed_tag());
    assert_eq!(e.context(), None);
    let d = format!("{e:?}");
    assert!(
        d.starts_with("Error { kind: MalformedTag, position: "),
        "{d}"
    );
    assert!(d.contains(", context: None"), "{d}");
    assert_eq!(d.contains(", backtrace: "), cfg!(feature = "std"), "{d}");
    let shown = format!("{e}");
    assert!(shown.contains("line 2"));
    let with = e.with_context("oops");
    assert!(format!("{with}").contains("oops"));
    let with_debug = format!("{with:?}");
    assert!(
        with_debug.contains(", context: Some(\"oops\")"),
        "{with_debug}"
    );
    assert_eq!(
        with_debug.contains(", backtrace: "),
        cfg!(feature = "std"),
        "{with_debug}"
    );
    let as_err: &dyn StdError = &with;
    assert_ne!(as_err.to_string(), "");
}

#[test]
fn equality_compares_every_value_component() {
    let base = Error::malformed_tag(Position::new(5, 2, 3)).with_context("ctx");
    assert_eq!(
        base,
        Error::malformed_tag(Position::new(5, 2, 3)).with_context("ctx")
    );
    assert_ne!(
        base,
        Error::invalid_name(Position::new(5, 2, 3)).with_context("ctx")
    );
    assert_ne!(
        base,
        Error::malformed_tag(Position::new(6, 2, 4)).with_context("ctx")
    );
    assert_ne!(
        base,
        Error::malformed_tag(Position::new(5, 2, 3)).with_context("other")
    );
}

#[test]
fn position_displays_line_and_column_and_defaults_to_start() {
    let p = Position::START;
    assert_eq!(p.line, 1);
    assert_eq!(p.column, 1);
    let p2 = Position::new(10, 3, 4);
    assert_eq!(format!("{p2}"), "line 3, column 4");
    assert!(format!("{p2:?}").contains("byte 10"));
    assert_eq!(Position::default(), Position::START);
}

#[test]
fn well_formedness_context_is_reported_with_invalid_input_category() {
    let e = Error::well_formedness(Position::START).with_context("boom");
    assert_eq!(e.context(), Some("boom"));
    assert_eq!(e.category(), ErrorCategory::InvalidInput);
    let as_err: &dyn StdError = &e;
    assert!(as_err.to_string().contains("boom"));
}

#[test]
fn reconstructed_categories_keep_their_classification_and_location() {
    use exemel::ErrorCategory;

    let position = Position::new(37, 4, 9);
    for category in [
        ErrorCategory::InvalidInput,
        ErrorCategory::UnsupportedFeature,
        ErrorCategory::ResourceLimit,
        ErrorCategory::Cancelled,
        ErrorCategory::InvalidState,
        ErrorCategory::Io,
    ] {
        let error = Error::from_category(category, position).with_context("upstream failure");
        assert_eq!(error.category(), category);
        assert_eq!(error.position(), position);
        assert_eq!(error.context(), Some("upstream failure"));
        assert!(error.to_string().contains("upstream failure"));
    }
}

#[test]
fn xinclude_kind_message_and_result_alias() {
    assert!(
        Error::xinclude(Position::START)
            .to_string()
            .starts_with("XInclude processing error")
    );
    let ok: Result<u32> = Ok(7);
    assert!(matches!(ok, Ok(7)));
}

fn assert_ord<T: Ord>() {}
fn assert_hash<T: Hash>() {}
fn assert_borrow<T: Borrow<str>>() {}

#[test]
fn canonical_traits_are_present() {
    assert_ord::<Position>();
    assert_hash::<Position>();
    assert_borrow::<XmlText<'_>>();

    let a = Position::new(1, 1, 1);
    let b = Position::new(5, 1, 6);
    assert!(a < b);

    let t = XmlText::Borrowed("hi");
    assert_eq!(Borrow::<str>::borrow(&t), "hi");
}

#[cfg(feature = "std")]
#[test]
fn error_display_stays_on_one_line_with_or_without_a_backtrace() {
    let err = Error::malformed_tag(Position::START);
    assert!(!format!("{err}").contains('\n'));
}

#[cfg(feature = "std")]
#[test]
fn captured_backtrace_is_available_but_excluded_from_error_display() {
    use std::backtrace::BacktraceStatus;
    use std::env;
    use std::process::Command;

    const CHILD_MARKER: &str = "EXEMEL_CORE_CAPTURED_BACKTRACE_CHILD";
    const PASSED: &str = "captured backtrace display assertions passed";
    if env::var_os(CHILD_MARKER).is_some() {
        let error = Error::malformed_tag(Position::START);
        assert_eq!(error.backtrace().status(), BacktraceStatus::Captured);
        assert_eq!(format!("{error}"), "malformed tag at line 1, column 1");
        println!("{PASSED}");
        return;
    }

    let output = Command::new(env::current_exe().unwrap())
        .args([
            "--exact",
            "error::captured_backtrace_is_available_but_excluded_from_error_display",
            "--nocapture",
        ])
        .env(CHILD_MARKER, "1")
        .env("RUST_BACKTRACE", "1")
        .env("RUST_LIB_BACKTRACE", "1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "child test failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains(PASSED));
}

#[test]
fn error_display_escapes_untrusted_context_and_bounds_multibyte_text() {
    let prefix = Error::invalid_entity_reference(Position::START).to_string();
    let context = "&a\nb;\r\t\u{1b}\u{2028}";
    let error = Error::invalid_entity_reference(Position::START).with_context(context);
    assert_eq!(
        error.to_string(),
        format!(r"{prefix}: &a\nb;\r\t\u{{1b}}\u{{2028}}")
    );
    assert_eq!(error.context(), Some(context));

    let context = format!("{}éignored", "a".repeat(1023));
    let error = Error::invalid_entity_reference(Position::START).with_context(context.clone());
    assert_eq!(
        error.to_string(),
        format!("{prefix}: {}...", "a".repeat(1023))
    );
    assert_eq!(error.context(), Some(context.as_str()));
    assert_eq!(error.clone(), error);

    let full = "a".repeat(1024);
    let error = Error::invalid_entity_reference(Position::START).with_context(full.clone());
    assert_eq!(error.to_string(), format!("{prefix}: {full}"));
    let error = Error::invalid_entity_reference(Position::START).with_context(format!("{full}b"));
    assert_eq!(error.to_string(), format!("{prefix}: {full}..."));
}

/// Cloning must not be able to smuggle a different backtrace into an equality comparison: two
/// errors describing the same fault are the same error.
#[test]
fn clone_compares_equal_despite_a_fresh_backtrace() {
    let err = Error::malformed_tag(Position::START).with_context("x");
    assert_eq!(err.clone(), err);
}

#[test]
fn error_hash_matches_equality_and_declaration_new_matches_default() {
    use exemel::model::Declaration;
    use std::collections::hash_map::DefaultHasher;
    use std::hash::Hasher;

    let hash_of = |err: &Error| {
        let mut hasher = DefaultHasher::new();
        err.hash(&mut hasher);
        hasher.finish()
    };

    let a = Error::malformed_tag(Position::new(5, 2, 3)).with_context("ctx");
    let b = Error::malformed_tag(Position::new(5, 2, 3)).with_context("ctx");
    let c = Error::invalid_name(Position::new(5, 2, 3)).with_context("ctx");
    assert_eq!(hash_of(&a), hash_of(&b));
    assert_ne!(hash_of(&a), hash_of(&c));

    assert_eq!(Declaration::new(), Declaration::default());
}

#[cfg(feature = "std")]
#[test]
fn error_io_hash_matches_equality() {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::Hasher;

    let hash_of = |err: &Error| {
        let mut hasher = DefaultHasher::new();
        err.hash(&mut hasher);
        hasher.finish()
    };

    let io_a = Error::io(
        Position::START,
        &io::Error::new(io::ErrorKind::NotFound, "missing"),
    );
    let io_b = Error::io(
        Position::START,
        &io::Error::new(io::ErrorKind::NotFound, "missing"),
    );
    let io_c = Error::io(
        Position::START,
        &io::Error::new(io::ErrorKind::PermissionDenied, "missing"),
    );
    assert_eq!(io_a, io_b);
    assert_eq!(hash_of(&io_a), hash_of(&io_b));
    assert_ne!(io_a, io_c);
    assert_ne!(hash_of(&io_a), hash_of(&io_c));
}

#[cfg(feature = "serde")]
#[test]
fn position_serializes_its_fields() {
    assert_eq!(
        serde_json::to_value(Position::new(10, 2, 4)).unwrap(),
        serde_json::json!({ "byte_offset": 10, "line": 2, "column": 4 })
    );
}

#[cfg(any(feature = "xsd", feature = "schematron", feature = "xslt"))]
#[test]
fn dec10_diagnostic_location_propagates_output_failure() {
    use core::fmt::{self, Write};
    use exemel::compile::CompilationDiagnostic;

    struct Reject;

    impl Write for Reject {
        fn write_str(&mut self, _: &str) -> fmt::Result {
            Err(fmt::Error)
        }
    }

    let diagnostic = CompilationDiagnostic::new("invalid rule")
        .with_location("rules.xml")
        .with_path("/rules/rule[2]");
    write!(&mut Reject, "{diagnostic}").expect_err("the formatter rejects the location");
}

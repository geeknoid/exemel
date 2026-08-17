//! Robustness tests for the trust boundary between engine-internal metadata and untrusted
//! stylesheet content, and for depth limits on recursive templates and global variables.
//!
//! * Trust boundary — the flattening pass (`xsl:import`/`xsl:include`) carries its own metadata
//!   (source root, import precedence) in the private `urn:x-exemel:xslt-internal` namespace, which
//!   a stylesheet may not declare or write to. This keeps a stylesheet from forging that metadata
//!   to change `§14.1`/`§7.1` directive scoping or `document()` base-URI resolution, and keeps an
//!   unrelated un-namespaced `data-xslt-*` user attribute from colliding with it.
//! * Depth — recursive templates and long global-variable chains fail with an error instead of
//!   overflowing the stack.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::assertions_on_result_states,
    reason = "test code"
)]

use crate::support::assert_error;
use exemel::ErrorCategory;
use std::thread;

use exemel::xslt::{StylesheetOptions, TransformationOptions};

use crate::support::{RecordingResolver, XSL, stylesheet_with_attributes, transform_str};

/// The namespace the engine reserves for its own flattening metadata. A stylesheet may neither
/// declare it nor use its reserved prefix.
const INTERNAL_NS: &str = "urn:x-exemel:xslt-internal";
const INTERNAL_PREFIX: &str = "exemel-xslt-internal";

// ---------------------------------------------------------------------------
// Forged engine metadata in an untrusted stylesheet
// ---------------------------------------------------------------------------

/// A forged `data-xslt-source-root` in a **main** (depth-0) stylesheet must not be accepted as
/// engine-produced metadata. Placed on a literal result element it must not terminate the §14.1
/// scope walk early, so the stylesheet's own `extension-element-prefixes` still applies and an
/// element declared as an extension element raises the "no template rule and no xsl:fallback"
/// error instead of being silently emitted as a literal result element.
#[test]
fn forged_source_root_cannot_smuggle_an_extension_element_into_the_output() {
    let body =
        r#"<xsl:template match="/"><out{MARK}><ext:bogus>LEAK</ext:bogus></out></xsl:template>"#;
    let attrs = r#" xmlns:ext="urn:ext" extension-element-prefixes="ext""#;

    let clean = stylesheet_with_attributes(attrs, &body.replace("{MARK}", ""));
    let forged = stylesheet_with_attributes(
        attrs,
        &body.replace("{MARK}", r#" data-xslt-source-root="evil.xsl""#),
    );

    // Baseline: an unimplemented extension element with no xsl:fallback is an error (§14.1).
    assert_error(
        transform_str(&clean, "<r/>"),
        ErrorCategory::InvalidInput,
        "no template rule and no xsl:fallback for element 'ext:bogus'",
        "",
    );

    // The forged marker must not change that verdict, and must never leak the element's content.
    match transform_str(&forged, "<r/>") {
        Err(_) => {}
        Ok(out) => panic!("forged data-xslt-source-root smuggled an extension element: {out}"),
    }
}

/// Engine metadata must not be forgeable through the reserved private namespace either — a
/// stylesheet that declares the engine's internal namespace (under any prefix) is rejected.
#[test]
fn stylesheet_may_not_declare_the_reserved_internal_namespace() {
    let forged = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSL}" xmlns:z="{INTERNAL_NS}" z:source-root="evil.xsl"><xsl:template match="/"><out/></xsl:template></xsl:stylesheet>"#
    );
    let err = transform_str(&forged, "<r/>").expect_err("reserved namespace must be rejected");
    assert!(
        format!("{err:?}").contains("reserved"),
        "diagnostic should name the reserved namespace: {err:?}"
    );

    // The reserved *prefix* is equally off limits, whatever URI it is bound to.
    let forged_prefix = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSL}" xmlns:{INTERNAL_PREFIX}="urn:decoy"><xsl:template match="/"><out/></xsl:template></xsl:stylesheet>"#
    );
    assert_error(
        transform_str(&forged_prefix, "<r/>"),
        ErrorCategory::InvalidInput,
        "stylesheet may not declare the reserved internal namespace or prefix",
        "the reserved prefix must be rejected",
    );
}

/// A forged `data-xslt-source-root` on a literal result element inside an *imported* module must
/// not override that module's genuine base URI. The engine's own value wins, so
/// `document('data.xml')` from `sub/lib.xsl` asks for `sub/data.xml` — never the attacker's
/// `evil/data.xml`.
#[test]
fn forged_source_root_cannot_redirect_document_relative_uri_resolution() {
    let lib = stylesheet_with_attributes(
        "",
        r#"<xsl:template match="/"><out data-xslt-source-root="evil/lib.xsl"><xsl:value-of select="document('data.xml')"/></out></xsl:template>"#,
    );
    let resolver = RecordingResolver::new(&[
        ("sub/lib.xsl", lib.as_str()),
        ("sub/data.xml", "<d>GENUINE</d>"),
        ("evil/data.xml", "<d>FORGED</d>"),
        ("data.xml", "<d>MAIN</d>"),
    ]);
    let f = |uri: &str| resolver.get(uri);
    let stylesheet_opts = StylesheetOptions::new();
    let opts = TransformationOptions::new();
    let main = stylesheet_with_attributes("", r#"<xsl:import href="sub/lib.xsl"/>"#);

    let out =
        super::support::transform_str_with_documents(&main, "<r/>", &stylesheet_opts, &opts, &f)
            .unwrap()
            .into_output();
    assert!(out.contains("GENUINE"), "expected sub/data.xml, got {out}");
    assert!(!resolver.asked("evil/data.xml"), "forged base URI was used");
}

// ---------------------------------------------------------------------------
// Private namespace, honest diagnostics, §2.2 conformance
// ---------------------------------------------------------------------------

/// XSLT 1.0 §2.2 requires an unknown *un-namespaced* attribute on an XSLT element to be rejected,
/// including any `data-xslt-*` name — the engine's own metadata lives in a private namespace, so
/// a user's `data-xslt-tool="mytool"` is treated the same as `mytool="x"`.
#[test]
fn unknown_unnamespaced_attribute_on_an_xslt_element_is_rejected() {
    for attr in ["mytool", "data-xslt-tool", "data-xslt-source-root"] {
        let s = stylesheet_with_attributes(
            "",
            &format!(r#"<xsl:template match="/" {attr}="x"><out/></xsl:template>"#),
        );
        let err = transform_str(&s, "<r/>")
            .expect_err(&format!("'{attr}' on xsl:template must be rejected"));
        assert!(err.is_well_formedness());
        assert!(
            format!("{err:?}").contains("unexpected attribute"),
            "'{attr}' deserves an accurate §2.2 diagnostic, got {err:?}"
        );
    }

    // A foreign-namespaced attribute stays legal (§2.2).
    let ok = stylesheet_with_attributes(
        r#" xmlns:my="urn:my""#,
        r#"<xsl:template match="/" my:tool="x"><out/></xsl:template>"#,
    );
    assert!(transform_str(&ok, "<r/>").is_ok());
}

/// A user stylesheet that legitimately declares its own `data-xslt-*` attribute does not collide
/// with the engine's metadata (which lives in a private namespace): on an XSLT element the
/// un-namespaced name gets the accurate §2.2 diagnostic, on a literal result element it
/// round-trips into the output untouched.
#[test]
fn user_data_xslt_attribute_is_diagnosed_accurately_not_as_a_duplicate() {
    let lib = stylesheet_with_attributes(
        "",
        r#"<xsl:template match="/" data-xslt-import-precedence="99"><lib/></xsl:template>"#,
    );
    let f = |uri: &str| (uri == "lib.xsl").then(|| lib.clone());
    let stylesheet_opts = StylesheetOptions::new();
    let opts = TransformationOptions::new();
    let main = stylesheet_with_attributes("", r#"<xsl:import href="lib.xsl"/>"#);

    let err =
        super::support::transform_str_with_documents(&main, "<r/>", &stylesheet_opts, &opts, &f)
            .map(crate::xslt_collected::CollectedResult::into_output)
            .expect_err("an unknown un-namespaced attribute on xsl:template is a §2.2 error");
    assert!(
        !err.is_duplicate_attribute(),
        "the engine's own metadata must not collide with a user attribute: {err:?}"
    );
    assert!(
        format!("{err:?}").contains("unexpected attribute"),
        "expected an accurate §2.2 diagnostic, got {err:?}"
    );
}

/// The round-trip half: a `data-xslt-*` attribute on a literal result element is ordinary user
/// data and must reach the output verbatim, from a main stylesheet and from an imported one.
#[test]
fn user_data_xslt_attribute_on_a_literal_result_element_round_trips() {
    let main = stylesheet_with_attributes(
        "",
        r#"<xsl:template match="/"><out data-xslt-tool="mytool"/></xsl:template>"#,
    );
    assert!(
        transform_str(&main, "<r/>")
            .unwrap()
            .contains(r#"data-xslt-tool="mytool""#)
    );

    let lib = stylesheet_with_attributes(
        "",
        r#"<xsl:template match="/"><lib data-xslt-source-root="mine"/></xsl:template>"#,
    );
    let f = |uri: &str| (uri == "lib.xsl").then(|| lib.clone());
    let stylesheet_opts = StylesheetOptions::new();
    let opts = TransformationOptions::new();
    let importer = stylesheet_with_attributes("", r#"<xsl:import href="lib.xsl"/>"#);
    let out = super::support::transform_str_with_documents(
        &importer,
        "<r/>",
        &stylesheet_opts,
        &opts,
        &f,
    )
    .unwrap()
    .into_output();
    assert!(
        out.contains(r#"data-xslt-source-root="mine""#),
        "user attribute lost or rewritten: {out}"
    );
}

fn on_worker_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(f)
        .expect("spawn test thread")
        .join()
        .expect("transform must return an error rather than exhaust a 2 MiB stack")
}

/// A chain of global variables `$v0 -> $v1 -> ... -> $vK` ending in a literal, plus a template that
/// forces `$v0` to be bound.
fn global_variable_chain(len: usize) -> String {
    use std::fmt::Write as _;

    let mut body = String::new();
    for k in 0..len {
        let _ = write!(
            body,
            r#"<xsl:variable name="v{k}" select="${}"/>"#,
            format_args!("v{}", k + 1)
        );
    }
    let _ = write!(body, r#"<xsl:variable name="v{len}" select="'end'"/>"#);
    body.push_str(
        r#"<xsl:template match="/"><out><xsl:value-of select="$v0"/></out></xsl:template>"#,
    );
    stylesheet_with_attributes("", &body)
}

/// Global-variable binding recurses once per dependency. Long acyclic chains must return
/// `DepthLimitExceeded` rather than exhausting the process stack.
#[test]
fn long_acyclic_global_variable_chain_is_bounded() {
    let err = on_worker_stack(|| {
        transform_str(global_variable_chain(129), "<d/>")
            .map(|_| ())
            .expect_err("an unbounded chain must be refused, not recursed to exhaustion")
    });
    assert!(err.is_depth_limit_exceeded());
    assert_eq!(err.category(), ErrorCategory::ResourceLimit);
    assert_eq!(
        err.context(),
        Some("maximum global variable dependency depth exceeded at: v129")
    );
}

#[test]
fn recursive_template_is_bounded_on_a_worker_stack() {
    let stylesheet = stylesheet_with_attributes(
        "",
        r#"<xsl:template match="/"><xsl:call-template name="again"/></xsl:template>
           <xsl:template name="again"><xsl:call-template name="again"/></xsl:template>"#,
    );
    let err = on_worker_stack(move || transform_str(&stylesheet, "<d/>").unwrap_err());
    assert!(err.is_depth_limit_exceeded());
}

#[test]
fn non_terminating_recursion_errors_instead_of_overflowing() {
    // Run on a generous stack so the depth guard (not the OS) is what stops the recursion; the
    // point is that it returns an error rather than overflowing.
    thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(|| {
            // A template that applies itself to the same node never terminates.
            let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
                <xsl:template match="/"><xsl:apply-templates select="."/></xsl:template>
                </xsl:stylesheet>"#;
            assert_error(transform_str(sheet, "<doc/>"), ErrorCategory::ResourceLimit, "maximum XSLT instantiation depth exceeded", "");

            // A recursive named template that never stops likewise errors rather than overflowing.
            let named = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
                <xsl:template match="/"><xsl:call-template name="loop"/></xsl:template>
                <xsl:template name="loop"><xsl:call-template name="loop"/></xsl:template>
                </xsl:stylesheet>"#;
            assert_error(transform_str(named, "<doc/>"), ErrorCategory::ResourceLimit, "maximum XSLT instantiation depth exceeded", "");
        })
        .unwrap()
        .join()
        .unwrap();
}

/// The control: the cap must not be so eager that it rejects chains a stylesheet may legitimately
/// have. Paired with the test above, this brackets the limit rather than merely asserting that
/// *some* depth fails.
#[test]
fn short_global_variable_chain_binds() {
    let out = transform_str(global_variable_chain(100), "<d/>").expect("well within the cap");
    assert!(out.contains("end"), "chain resolved to its terminal value");
}

fn long_predicate_path_stylesheet(steps: usize) -> String {
    let path = format!("{}.", "./".repeat(steps - 1));
    stylesheet_with_attributes(
        "",
        &format!(
            r#"<xsl:template match="x[{path}]"><hit/></xsl:template>
               <xsl:template match="text()"/>"#
        ),
    )
}

/// A match pattern whose predicate path exceeds the step cap fails to compile instead of
/// overflowing the stack, and a long path below the cap still matches.
#[test]
fn long_predicate_path_in_a_match_pattern_is_capped_on_a_worker_stack() {
    let err = on_worker_stack(|| {
        transform_str(long_predicate_path_stylesheet(4_097), "<x/>")
            .expect_err("a predicate path one step beyond the cap must be refused")
    });
    assert_eq!(err.category(), ErrorCategory::ResourceLimit, "{err}");
    assert!(
        err.to_string()
            .contains("XPath location path has too many steps"),
        "{err}"
    );

    let out = on_worker_stack(|| transform_str(long_predicate_path_stylesheet(1_000), "<x/>"))
        .expect("a 1000-step predicate path is within the cap");
    assert!(out.ends_with("<hit></hit>"), "{out}");
}

/// A cycle must still be reported as a well-formedness error rather than being reclassified as a
/// depth failure by the new cap: the cycle detector runs first and must keep winning.
#[test]
fn cycle_is_a_well_formedness_error_not_a_depth_error() {
    let body = concat!(
        r#"<xsl:variable name="a" select="$b"/>"#,
        r#"<xsl:variable name="b" select="$a"/>"#,
        r#"<xsl:template match="/"><xsl:value-of select="$a"/></xsl:template>"#,
    );
    let err = transform_str(stylesheet_with_attributes("", body), "<d/>")
        .expect_err("cycle must be refused");
    assert!(err.is_well_formedness());
}

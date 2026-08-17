//! Robustness tests for Schematron: `<extends>` cycle and depth guards, `<include>` and
//! expansion-work bounds during compilation, and linear-time claimed-node tracking during
//! validation.
//!
//! The `<extends rule="…">` cases exhaust the native stack during schema *compilation* if
//! unguarded, which aborts the process rather than unwinding, so they cannot be caught with
//! `catch_unwind`. They run on a thread with a deliberately small stack, so an unbounded chain
//! either exhausts that stack (a bug) or compilation returns a clean `Err` (the required
//! behavior).
#![expect(clippy::unwrap_used, reason = "test code")]

use core::cell::Cell;
use std::fmt::Write as _;
use std::thread::Builder;

use exemel::schematron::{CompilationError, CompilationResource};

use crate::schematron_collected::CollectValidation;
use crate::support::{self, SCH, compile_schema};
use exemel::dom::ReadOnlyDocument;
use exemel::schematron::SchematronForStreaming;
use exemel::stream::adapters::StringEventReader;

/// A 1 MiB stack: ample for the bounded compiler, far too small for recursion driven by an
/// attacker-chosen `<extends>` chain.
const SMALL_STACK: usize = 1 << 20;

fn on_small_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    Builder::new()
        .stack_size(SMALL_STACK)
        .spawn(f)
        .unwrap()
        .join()
        .unwrap()
}

fn compile_err_on_small_stack(schema: String) -> String {
    on_small_stack(move || {
        support::compile_schema(&schema, |_| None)
            .map(|_| ())
            .map_err(|e| e.to_string())
    })
    .expect_err("an unbounded <extends> chain must be rejected at compile time")
}

#[test]
fn self_referential_extends_is_rejected() {
    let schema = format!(
        r#"<schema xmlns="{SCH}"><pattern>
             <rule id="loop" abstract="true"><extends rule="loop"/></rule>
             <rule context="*"><extends rule="loop"/></rule>
           </pattern></schema>"#
    );
    let err = compile_err_on_small_stack(schema);
    assert!(err.contains("<extends>"), "unexpected error: {err}");
}

#[test]
fn mutually_recursive_extends_is_rejected() {
    let schema = format!(
        r#"<schema xmlns="{SCH}"><pattern>
             <rule id="a" abstract="true"><extends rule="b"/></rule>
             <rule id="b" abstract="true"><extends rule="a"/></rule>
             <rule context="*"><extends rule="a"/></rule>
           </pattern></schema>"#
    );
    let err = compile_err_on_small_stack(schema);
    assert!(err.contains("<extends>"), "unexpected error: {err}");
}

#[test]
fn deep_acyclic_extends_chain_is_rejected() {
    // The operation-wide work limit may reject this graph before its depth is checked.
    const LEVELS: usize = 20_000;
    let mut schema = format!(r#"<schema xmlns="{SCH}"><pattern>"#);
    for level in 0..LEVELS {
        let _ = write!(schema, r#"<rule id="r{level}" abstract="true">"#);
        if level + 1 < LEVELS {
            let _ = write!(schema, r#"<extends rule="r{}"/>"#, level + 1);
        } else {
            schema.push_str(r#"<assert test="true()">deep</assert>"#);
        }
        schema.push_str("</rule>");
    }
    schema.push_str(r#"<rule context="*"><extends rule="r0"/></rule></pattern></schema>"#);
    let err = compile_err_on_small_stack(schema);
    assert!(
        err.contains("expansion work limit exceeded"),
        "unexpected error: {err}"
    );
    assert!(err.contains("ExpansionWork, maximum 100000"), "{err}");
}

#[test]
fn external_extends_depth_is_bounded() {
    let schema = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <pattern><rule context="doc"><extends href="r1.sch"/></rule></pattern>
    </schema>"#;
    let resolver = |href: &str| -> Option<String> {
        let n: u32 = href.strip_prefix('r')?.strip_suffix(".sch")?.parse().ok()?;
        Some(format!(
            r#"<rule xmlns="http://purl.oclc.org/dsdl/schematron" context="doc"><extends href="r{}.sch"/></rule>"#,
            n + 1
        ))
    };
    assert!(matches!(
        support::compile_schema(schema, resolver),
        Err(CompilationError::ResourceLimit {
            resource: CompilationResource::ReferenceDepth,
            ..
        })
    ));
}

#[test]
fn abstract_rule_doubling_is_bounded_below_the_depth_limit() {
    let mut source = String::from(
        "<schema><pattern><rule abstract='true' id='r0'><assert test='false()'>repeated</assert></rule>",
    );
    for level in 1..18 {
        write!(
            source,
            "<rule abstract='true' id='r{level}'><extends rule='r{}'/><extends rule='r{}'/></rule>",
            level - 1,
            level - 1
        )
        .unwrap();
    }
    source.push_str("<rule context='item'><extends rule='r17'/></rule></pattern></schema>");
    assert!(matches!(
        compile_schema(&source, |_| None),
        Err(CompilationError::ResourceLimit {
            resource: CompilationResource::ExpansionWork | CompilationResource::ExpansionBytes,
            ..
        })
    ));
    assert!(matches!(
        SchematronForStreaming::compile(
            ReadOnlyDocument::parse(StringEventReader::from_str(&source)).unwrap()
        ),
        Err(CompilationError::ResourceLimit {
            resource: CompilationResource::ExpansionWork | CompilationResource::ExpansionBytes,
            ..
        })
    ));
}

#[test]
fn deeply_nested_includes_are_rejected_before_infinite_expansion() {
    // Each <include> level must increment the depth counter so a runaway chain is bounded. A chain
    // deeper than MAX_INCLUDE_DEPTH (16) must be rejected rather than expanded without limit.
    let resolver = |href: &str| -> Option<String> {
        let n: u32 = href.strip_prefix('l')?.parse().ok()?;
        if n < 40 {
            Some(format!(
                r#"<include xmlns="http://purl.oclc.org/dsdl/schematron" href="l{}"/>"#,
                n + 1
            ))
        } else {
            Some(
                r#"<pattern xmlns="http://purl.oclc.org/dsdl/schematron"><rule context="/*"><assert test="true()">ok</assert></rule></pattern>"#
                    .to_string(),
            )
        }
    };
    let top =
        r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron"><include href="l1"/></schema>"#;
    assert!(matches!(
        support::compile_schema(top, resolver),
        Err(CompilationError::ResourceLimit {
            resource: CompilationResource::ReferenceDepth,
            ..
        })
    ));
}

#[test]
fn cached_include_fanout_is_bounded_below_the_depth_limit() {
    let source = "<schema><include href='0.sch'/></schema>";
    let result = compile_schema(source, |href| {
        let level: usize = href.strip_suffix(".sch").unwrap().parse().unwrap();
        Some(if level == 14 {
            "<schema><pattern><rule context='item'><assert test='false()'>leaf</assert></rule></pattern></schema>".into()
        } else {
            format!(
                "<schema><include href='{}.sch'/><include href='{}.sch'/></schema>",
                level + 1,
                level + 1
            )
        })
    });
    assert!(matches!(
        result,
        Err(CompilationError::ResourceLimit {
            resource: CompilationResource::ExpansionWork | CompilationResource::ExpansionBytes,
            ..
        })
    ));
}

#[test]
fn retained_fragment_include_fanout_is_bounded_before_validation() {
    let source = "<schema><let name='data'><include href='0.sch'/></let>\
        <pattern><rule context='doc'><assert test='count($data//leaf) = 4'>\
        fragment contents</assert></rule></pattern></schema>";
    let document = ReadOnlyDocument::parse(StringEventReader::from_str("<doc/>")).unwrap();
    for last_level in [2, 15] {
        let requests = Cell::new(0);
        let compiled = compile_schema(source, |href| {
            let level: usize = href.strip_suffix(".sch").unwrap().parse().unwrap();
            requests.set(requests.get() + 1);
            Some(if level == last_level {
                "<schema><leaf/></schema>".into()
            } else {
                format!(
                    "<schema><group><include href='{}.sch'/><include href='{}.sch'/>\
                     </group></schema>",
                    level + 1,
                    level + 1
                )
            })
        });
        assert_eq!(requests.get(), last_level + 1);
        if last_level == 2 {
            assert!(
                compiled
                    .unwrap()
                    .collect_validation(&document)
                    .unwrap()
                    .is_valid()
            );
        } else {
            assert!(matches!(
                compiled,
                Err(CompilationError::ResourceLimit {
                    resource: CompilationResource::ExpansionWork,
                    limit: 100_000,
                    ..
                })
            ));
        }
        assert_eq!(requests.get(), last_level + 1);
    }
}

fn wide_document(n: usize) -> String {
    let mut xml = String::with_capacity(n * 12 + 16);
    xml.push_str("<doc>");
    for _ in 0..n {
        xml.push_str(r#"<item id="x"/>"#);
    }
    xml.push_str("</doc>");
    xml
}

#[test]
fn validation_accepts_a_wide_document() {
    let schema = format!(
        r#"<schema xmlns="{SCH}"><pattern>
             <rule context="*"><assert test="true()">ok</assert></rule>
           </pattern></schema>"#
    );
    let sch = support::compile_schema(&schema, |_| None).unwrap();
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(&wide_document(50_000))).unwrap();
    assert!(sch.collect_validation(&doc).unwrap().is_valid());
}

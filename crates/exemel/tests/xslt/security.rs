//! Known-XML-exploit regression suite for the XSLT processor.
//!
//! XSLT can dereference URIs through `document()`, `xsl:include`, and `xsl:import`. Without an
//! explicitly supplied resolver the engine must never read a local file or make a network request,
//! so an untrusted stylesheet cannot exfiltrate resources. These tests pin the no-fetch default.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::format_push_string,
    clippy::assertions_on_result_states,
    clippy::single_match,
    reason = "test code"
)]

use super::support::{transform_str, transform_str_with_options};
use crate::xslt_collected::memory;

use crate::xslt_collected::CollectTransform as _;
use exemel::ErrorCategory;
use exemel::dom::Document;
use exemel::dom::DocumentLoadOptions;
use exemel::dom::DocumentOptions;
use exemel::stream::ReaderOptions;
use exemel::stream::adapters::StringEventReader;
use exemel::xslt::CompilationError;
use exemel::xslt::CompilationResource;
use exemel::xslt::Stylesheet;
use exemel::xslt::TransformationItem;
use exemel::xslt::{StylesheetOptions, TransformationOptions};
use exemel::{Error, Position};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::thread;

#[test]
fn include_fanout_and_bytes_are_bounded_before_flattening() {
    let main = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}"><xsl:include href="child"/></xsl:stylesheet>"#
    );
    let calls = AtomicUsize::new(0);
    let resolver = |_: &str| {
        calls.fetch_add(1, Ordering::Relaxed);
        Some(format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}"><xsl:include href="child"/><xsl:include href="child"/></xsl:stylesheet>"#
        ))
    };
    let owned_resolver = super::support::resolver(&resolver);
    let options = StylesheetOptions::new().with_max_stylesheet_requests(3);
    let error = super::support::compile_with_loader(&main, &options, &owned_resolver).unwrap_err();
    assert!(error.to_string().contains("StylesheetRequests"));
    assert_eq!(calls.load(Ordering::Relaxed), 3);

    let options = StylesheetOptions::new().with_max_stylesheet_tree_bytes(main.len() + 1);
    let error = super::support::compile_with_loader(&main, &options, &owned_resolver).unwrap_err();
    assert!(error.to_string().contains("StylesheetTreeBytes"));
}

#[test]
fn secondary_requests_ignore_comments_and_obey_cumulative_limits_on_both_paths() {
    let sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}">
        <xsl:output method="xml"/>
        <!-- document('comment.xml') -->
        <xsl:template match="/">
          <literal escaped="{{{{document('escaped.xml')}}}}"><xsl:text>document('text.xml')</xsl:text></literal>
          <xsl:value-of select="document('a.xml')/r"/>
          <xsl:value-of select="document('b.xml')/r"/>
        </xsl:template></xsl:stylesheet>"#
    );
    let sheet = super::support::compile(sheet).unwrap();
    let calls = AtomicUsize::new(0);
    let resolver = |_: &str| {
        calls.fetch_add(1, Ordering::Relaxed);
        Some("<r>value</r>".to_owned())
    };
    let options = TransformationOptions::new().with_max_secondary_documents(1);
    let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    let error = sheet
        .collect_transform_with_documents(&source, &options, &resolver)
        .unwrap_err();
    assert!(
        error.to_string().contains("secondary document count limit"),
        "{error:?}"
    );
    assert_eq!(
        calls.load(Ordering::Relaxed),
        1,
        "XML comments must never trigger a request"
    );
    let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    let mut borrowed = sheet.transform_with_options(&source, options, memory());
    let error = loop {
        match borrowed.next().transpose() {
            Ok(Some(TransformationItem::Output(_) | TransformationItem::Message(_))) => {}
            Ok(Some(TransformationItem::Document(request))) => {
                let xml = resolver(request.location()).unwrap();
                request
                    .provide(Document::parse(StringEventReader::from_str(&xml)).unwrap())
                    .unwrap();
            }
            Ok(None) => panic!("count limit was lost"),
            Err(error) => break error,
        }
    };
    assert!(
        error.to_string().contains("secondary document count limit"),
        "{error:?}"
    );
    assert_eq!(calls.load(Ordering::Relaxed), 2);

    let options = TransformationOptions::new().with_max_secondary_tree_bytes(1);
    assert!(
        sheet
            .collect_transform_with_documents(
                &Document::parse(StringEventReader::from_str("<r/>")).unwrap(),
                &options,
                &resolver
            )
            .unwrap_err()
            .to_string()
            .contains("secondary document byte limit")
    );

    let remaining = AtomicU64::new(2);
    let meter = |units: u64| {
        remaining.store(
            remaining
                .load(Ordering::Relaxed)
                .checked_sub(units)
                .ok_or_else(|| {
                    Error::depth_limit_exceeded(Position::START)
                        .with_context("preload meter exhausted")
                })?,
            Ordering::Relaxed,
        );
        Ok(())
    };
    let options = TransformationOptions::new().with_work_meter(&meter);
    assert!(
        sheet
            .collect_transform_with_documents(
                &Document::parse(StringEventReader::from_str("<r/>")).unwrap(),
                &options,
                &resolver
            )
            .unwrap_err()
            .to_string()
            .contains("preload meter exhausted")
    );
}

#[test]
fn stylesheet_self_document_counts_toward_secondary_bytes() {
    let sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}">
        <xsl:template match="/"><xsl:value-of select="document('')/*/@version"/></xsl:template>
        </xsl:stylesheet>"#
    );
    let compiled = super::support::compile(&sheet).unwrap();
    let doc = Document::parse(StringEventReader::from_str(&sheet)).unwrap();
    let fits = |limit| match Stylesheet::compile_with_options(
        doc.clone_deep().unwrap(),
        StylesheetOptions::new().with_max_stylesheet_tree_bytes(limit),
    ) {
        Ok(_) => true,
        Err(error) => {
            assert!(
                matches!(error, CompilationError::ResourceLimit {
                resource: CompilationResource::StylesheetTreeBytes,
                limit: configured,
                ..
            } if configured == limit),
                "{error}"
            );
            false
        }
    };
    let mut upper = sheet.len();
    while !fits(upper) {
        upper *= 2;
    }
    let mut lower = 0;
    while lower < upper {
        let middle = lower + (upper - lower) / 2;
        if fits(middle) {
            upper = middle;
        } else {
            lower = middle + 1;
        }
    }
    assert!(lower > 0);
    let options = TransformationOptions::new().with_max_secondary_tree_bytes(lower - 1);
    assert!(
        compiled
            .collect_transform_with_options(
                &Document::parse(StringEventReader::from_str("<r/>")).unwrap(),
                &options
            )
            .unwrap_err()
            .to_string()
            .contains("secondary document byte limit")
    );
    let options = TransformationOptions::new().with_max_secondary_tree_bytes(lower);
    assert!(
        compiled
            .collect_transform_with_options(
                &Document::parse(StringEventReader::from_str("<r/>")).unwrap(),
                &options
            )
            .is_ok()
    );
}

const XSLT: &str = "http://www.w3.org/1999/XSL/Transform";

#[test]
fn wide_decimal_pictures_and_number_tokens_preserve_all_padding() {
    let sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}">
        <xsl:output method="text"/>
        <xsl:param name="picture"/><xsl:param name="token"/>
        <xsl:template match="/">
          <xsl:value-of select="format-number(7, $picture)"/>
          <xsl:text>|</xsl:text>
          <xsl:value-of select="format-number(-7, $picture)"/>
          <xsl:text>|</xsl:text>
          <xsl:number value="7" format="{{$token}}"/>
          <xsl:text>|</xsl:text>
          <xsl:number value="18446744073709551616" format="{{$token}}"/>
        </xsl:template></xsl:stylesheet>"#
    );
    let zeros = "0".repeat(31);
    let options = TransformationOptions::new()
        .without_work_limit()
        .with_param("picture", format!("{zeros}0"))
        .with_param("token", format!("{zeros}1"));
    assert_eq!(
        transform_str_with_options(&sheet, "<r/>", &StylesheetOptions::new(), &options)
            .unwrap()
            .output,
        format!(
            "{zeros}7|-{zeros}7|{zeros}7|{}18446744073709551616",
            "0".repeat(32 - 20)
        )
    );
}

#[test]
fn work_meter_errors_propagate_at_every_nested_template_and_attribute_set_boundary() {
    let stylesheet = super::support::compile(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
          <xsl:output omit-xml-declaration="yes"/>
          <xsl:attribute-set name="base"><xsl:attribute name="code">
            <xsl:value-of select="@code"/>
          </xsl:attribute></xsl:attribute-set>
          <xsl:attribute-set name="derived" use-attribute-sets="base">
            <xsl:attribute name="kind">row</xsl:attribute>
          </xsl:attribute-set>
          <xsl:template match="/"><result><xsl:apply-templates select="/root/item">
            <xsl:with-param name="suffix" select="'!'"/>
          </xsl:apply-templates></result></xsl:template>
          <xsl:template match="item"><xsl:param name="suffix"/>
            <xsl:element name="entry" use-attribute-sets="derived">
              <xsl:copy use-attribute-sets="derived"><xsl:attribute name="copied">yes</xsl:attribute>
                <xsl:value-of select="."/>
              </xsl:copy>
              <xsl:copy-of select="'copied'"/>
              <xsl:call-template name="label"><xsl:with-param name="value" select="$suffix"/></xsl:call-template>
            </xsl:element>
          </xsl:template>
          <xsl:template name="label"><xsl:param name="value"/>
            <xsl:if test="string-length($value) &gt; 0"><xsl:value-of select="$value"/></xsl:if>
          </xsl:template>
        </xsl:stylesheet>"#,
    )
    .unwrap();
    let source = Document::parse(StringEventReader::from_str(
        "<root><item code='a'>one</item></root>",
    ))
    .unwrap();
    let calls = AtomicUsize::new(0);
    let meter = |_units| {
        calls.fetch_add(1, Ordering::Relaxed);
        Ok(())
    };
    let options = TransformationOptions::new().with_work_meter(&meter);
    let expected = stylesheet
        .collect_transform_with_options(&source, &options)
        .unwrap();
    assert_eq!(
        expected.output(),
        "<result><entry code=\"a\" kind=\"row\"><item code=\"a\" kind=\"row\" copied=\"yes\">one</item>copied!</entry></result>"
    );
    let total = calls.load(Ordering::Relaxed);
    assert!(total > 0);
    let failure =
        Error::depth_limit_exceeded(Position::START).with_context("injected work failure");
    for fail_at in 1..=total {
        let calls = AtomicUsize::new(0);
        let meter = |_units| {
            calls.fetch_add(1, Ordering::Relaxed);
            if calls.load(Ordering::Relaxed) == fail_at {
                Err(failure.clone())
            } else {
                Ok(())
            }
        };
        let options = TransformationOptions::new().with_work_meter(&meter);
        assert_eq!(
            stylesheet
                .collect_transform_with_options(&source, &options)
                .unwrap_err(),
            failure,
            "work callback {fail_at} of {total}"
        );
    }
    assert_eq!(stylesheet.collect_transform(&source).unwrap(), expected);
}

#[test]
fn every_instruction_kind_charges_at_least_one_unit_per_execution() {
    const COPIES: usize = 32;
    // Operands such as `false()` and `/..` charge no XPath work, so each copy of those
    // instructions is metered only by the instruction's own charge.
    let kinds = [
        ("value-of", r#"<xsl:value-of select="''"/>"#),
        ("text", "<xsl:text>t</xsl:text>"),
        ("comment", "<xsl:comment/>"),
        (
            "processing-instruction",
            r#"<xsl:processing-instruction name="p"/>"#,
        ),
        ("number", r#"<xsl:number value="1"/>"#),
        ("if", r#"<xsl:if test="false()"/>"#),
        (
            "choose",
            r#"<xsl:choose><xsl:when test="false()"/></xsl:choose>"#,
        ),
        ("call-template", r#"<xsl:call-template name="empty"/>"#),
        ("for-each", r#"<xsl:for-each select="/.."/>"#),
        ("apply-templates", r#"<xsl:apply-templates select="/.."/>"#),
        ("copy-of", r#"<xsl:copy-of select="/.."/>"#),
        ("element", r#"<xsl:element name="e"/>"#),
        ("copy", "<xsl:copy/>"),
        ("literal result element", "<e/>"),
        ("variable", r#"<xsl:variable name="v{i}"/>"#),
        ("attribute", r#"<xsl:attribute name="a{i}"/>"#),
        ("message", "<xsl:message/>"),
        ("fallback", "<xsl:fallback/>"),
    ];
    let source = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
    let units = |body: &str, copies: usize| {
        let content: String = (0..copies)
            .map(|copy| body.replace("{i}", &copy.to_string()))
            .collect();
        let stylesheet = super::support::compile(format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}">
              <xsl:template match="/"><out>{content}</out></xsl:template>
              <xsl:template name="empty"/>
            </xsl:stylesheet>"#
        ))
        .unwrap();
        crate::work_budget::summed_work(|meter| {
            let options = TransformationOptions::new().with_work_meter(meter);
            stylesheet
                .collect_transform_with_options(&source, &options)
                .unwrap();
        })
    };
    let baseline = units("", 0);
    for (kind, body) in kinds {
        let charged = units(body, COPIES) - baseline;
        assert!(
            charged >= COPIES as u64,
            "{COPIES} executions of {kind} charged only {charged} work units"
        );
    }
}

#[test]
fn work_meter_stops_zero_output_loops_and_propagates_its_error() {
    let sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}">
             <xsl:output method="text"/>
             <xsl:template match="/"><xsl:for-each select="/root/item"><xsl:if test="false()"><xsl:text>unreachable</xsl:text></xsl:if></xsl:for-each></xsl:template>
           </xsl:stylesheet>"#
    );
    let source = format!("<root>{}</root>", "<item/>".repeat(4));
    assert_work_boundary(&sheet, &source, "");
}

#[test]
fn work_meter_rejects_output_before_serialization() {
    let sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}">
             <xsl:template match="/"><xsl:value-of select="string(/root)"/></xsl:template>
           </xsl:stylesheet>"#
    );
    let source = format!("<root>{}</root>", "x".repeat(32));
    let failure =
        Error::depth_limit_exceeded(Position::START).with_context("work meter rejected output");
    let meter = |units| {
        if units > 16 {
            Err(failure.clone())
        } else {
            Ok(())
        }
    };
    let options = TransformationOptions::new().with_work_meter(&meter);
    let error = transform_str_with_options(&sheet, &source, &StylesheetOptions::new(), &options)
        .unwrap_err();
    assert_eq!(error, failure);
    assert_work_boundary(
        &sheet,
        &source,
        &format!("<?xml version=\"1.0\"?>{}", "x".repeat(32)),
    );
}

#[test]
fn template_match_alternatives_are_deduplicated_without_extra_transform_work() {
    let sheet = |alternatives: &str| {
        format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}"><xsl:output method="text"/>
              <xsl:template match="/"><xsl:apply-templates select="r/x"/></xsl:template>
              <xsl:template match="{alternatives}">x</xsl:template></xsl:stylesheet>"#
        )
    };
    let source = format!("<r>{}</r>", "<x/>".repeat(4));

    // Below the budget, duplicates collapse into one template and add no transform work.
    let work = |alternatives: &str| {
        let charged = AtomicU64::new(0);
        let meter = |units| {
            charged.fetch_add(units, Ordering::Relaxed);
            Ok(())
        };
        let output = transform_str_with_options(
            sheet(alternatives),
            &source,
            &StylesheetOptions::new(),
            &TransformationOptions::new().with_work_meter(&meter),
        )
        .unwrap();
        assert_eq!(output.output(), "x".repeat(4));
        charged.load(Ordering::Relaxed)
    };
    assert_eq!(work(&("x | ".repeat(3) + "x")), work("x"));
}

#[test]
fn template_index_entries_charge_work() {
    let work = |pattern: &str, global: &str, select: &str, name: &str| {
        let sheet = format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}"><xsl:output method="text"/>
              <xsl:key name="k" match="x" use="'v'"/><xsl:variable name="g" select="{global}"/>
              <xsl:template match="/"><xsl:value-of select="count({select}) + count($g)"/></xsl:template>
              <xsl:template match="{pattern}"/></xsl:stylesheet>"#
        );
        let charged = AtomicU64::new(0);
        let meter = |units| {
            charged.fetch_add(units, Ordering::Relaxed);
            Ok(())
        };
        let xml = format!("<r>{}</r>", format!("<{name}/>").repeat(4));
        super::support::transform_str_with_documents(
            &sheet,
            &xml,
            &StylesheetOptions::new(),
            &TransformationOptions::new().with_work_meter(&meter),
            &|_| Some(xml.clone()),
        )
        .unwrap();
        charged.load(Ordering::Relaxed)
    };
    // Each of the four matched nodes in a tree costs one unit when indexed as a template entry;
    // a key() match additionally charges one unit per returned node in lookup_key_value (4 + 4).
    assert_eq!(
        work("r/x", "/r", "/r", "x") - work("r/x", "/r", "/r", "z"),
        4
    );
    assert_eq!(
        work("key('k', 'v')", "/r", "/r", "x") - work("key('k', 'none')", "/r", "/r", "x"),
        8
    );
    let folded = "document('d.xml')/r/*";
    for (global, select) in [(folded, "/r"), ("/r", folded)] {
        assert_eq!(
            work("r/x", global, select, "x") - work("r/x", global, select, "z"),
            8
        );
    }
}

/// The total units that `sheet` charges to a caller-supplied meter while it transforms `source`.
fn metered_work(sheet: &str, source: &str) -> u64 {
    let charged = AtomicU64::new(0);
    let meter = |units| {
        charged.fetch_add(units, Ordering::Relaxed);
        Ok(())
    };
    transform_str_with_options(
        sheet,
        source,
        &StylesheetOptions::new(),
        &TransformationOptions::new().with_work_meter(&meter),
    )
    .unwrap();
    charged.load(Ordering::Relaxed)
}

#[track_caller]
fn assert_work_boundary(sheet: &str, source: &str, expected: &str) {
    let total = metered_work(sheet, source);
    assert!(total > 0);
    let failure = Error::depth_limit_exceeded(Position::START)
        .with_context("compact XSLT work limit exceeded");
    for limit in [total - 1, total] {
        let remaining = AtomicU64::new(limit);
        let meter = |units| {
            let left = remaining
                .load(Ordering::Relaxed)
                .checked_sub(units)
                .ok_or_else(|| failure.clone())?;
            remaining.store(left, Ordering::Relaxed);
            Ok(())
        };
        let result = transform_str_with_options(
            sheet,
            source,
            &StylesheetOptions::new(),
            &TransformationOptions::new().with_work_meter(&meter),
        );
        if limit == total {
            assert_eq!(result.unwrap().output(), expected);
            assert_eq!(remaining.load(Ordering::Relaxed), 0);
        } else {
            let error = result.unwrap_err();
            assert_eq!(error.category(), ErrorCategory::ResourceLimit);
            assert_eq!(error.context(), failure.context());
            assert_eq!(error, failure);
        }
    }
    assert_eq!(transform_str(sheet, source).unwrap(), expected);
}

#[test]
fn work_meter_rejects_nested_iteration_without_output() {
    let mut sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}"><xsl:output method="text"/><xsl:template match="/">"#
    );
    for _ in 0..6 {
        sheet.push_str(r#"<xsl:for-each select="/root/item">"#);
    }
    sheet.push_str(r#"<xsl:if test="false()"><xsl:text>unused</xsl:text></xsl:if>"#);
    for _ in 0..6 {
        sheet.push_str("</xsl:for-each>");
    }
    sheet.push_str("</xsl:template></xsl:stylesheet>");
    assert_work_boundary(&sheet, "<root><item/><item/></root>", "");
}

#[test]
fn work_is_shared_with_nested_xpath_traversal() {
    let sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}"><xsl:output method="text"/>
          <xsl:template match="/"><xsl:for-each select="/r/item">
            <xsl:if test="count(/r/item[count(/r/item) > 0]) = 0"><unexpected/></xsl:if>
          </xsl:for-each></xsl:template></xsl:stylesheet>"#
    );
    assert_work_boundary(&sheet, "<r><item/><item/><item/><item/></r>", "");
}

#[test]
fn template_dispatch_charges_every_candidate_template() {
    let sheet = |templates: usize| {
        let mut sheet = format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}"><xsl:output method="text"/>
              <xsl:template match="/"><xsl:for-each select="r/y">
                <xsl:apply-templates select="/r/x" mode="m"/>
              </xsl:for-each></xsl:template>"#
        );
        for priority in 0..templates {
            sheet.push_str(&format!(
                r#"<xsl:template match="x" mode="m" priority="{priority}">x</xsl:template>"#
            ));
        }
        sheet.push_str("</xsl:stylesheet>");
        sheet
    };
    let source = |calls| format!("<r><x/>{}</r>", "<y/>".repeat(calls));
    let work = |templates, calls| metered_work(&sheet(templates), &source(calls));
    // Preparation charges cancel, leaving three extra candidates at three extra dispatches.
    assert_eq!((work(11, 5) - work(11, 2)) - (work(8, 5) - work(8, 2)), 9);
    assert_work_boundary(&sheet(11), &source(5), "xxxxx");
}

#[test]
fn global_dispatch_charges_templates_in_other_modes() {
    let sheet = |templates, dispatch| {
        let body = if dispatch {
            r#"<xsl:apply-templates select="//n"/>"#
        } else {
            r#"<xsl:for-each select="//n">a</xsl:for-each>"#
        };
        let mut sheet = format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}"><xsl:output method="text"/>
              <xsl:variable name="g">{body}</xsl:variable>
              <xsl:template match="/"><xsl:value-of select="$g"/></xsl:template>
              <xsl:template match="n">a</xsl:template>"#
        );
        for priority in 0..templates {
            sheet.push_str(&format!(
                r#"<xsl:template match="absent" mode="unused" priority="{priority}"/>"#
            ));
        }
        sheet.push_str("</xsl:stylesheet>");
        sheet
    };
    let source = "<r><n/><n/><n/><n/></r>";
    let work = |templates, dispatch| metered_work(&sheet(templates, dispatch), source);
    // Both paths prepare the same indexes; only global dispatch visits the unused templates.
    assert_eq!(
        (work(11, true) - work(8, true)) - (work(11, false) - work(8, false)),
        12
    );
    assert_work_boundary(&sheet(11, true), source, "aaaa");
}

#[test]
fn number_walks_over_attributes_charge_work_in_a_fragment_loop() {
    let sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}"><xsl:output method="text"/>
          <xsl:template match="/"><xsl:for-each select="//@a">
            <xsl:variable name="f"><xsl:copy-of select=".."/></xsl:variable>
            <xsl:number level="any"/></xsl:for-each></xsl:template></xsl:stylesheet>"#
    );
    let source = format!("<r>{}</r>", r#"<x a="1"/>"#.repeat(4));
    let baseline = sheet.replace(r#"<xsl:number level="any"/>"#, "<xsl:text>1</xsl:text>");
    assert!(metered_work(&sheet, &source) - metered_work(&baseline, &source) >= 6);
    assert_work_boundary(&sheet, &source, "1111");
}

#[test]
fn number_walks_over_node_set_fragments_charge_work() {
    let sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}"
            xmlns:exsl="http://exslt.org/common"><xsl:output method="text"/>
          <xsl:template match="/"><xsl:variable name="f"><xsl:copy-of select="//x"/></xsl:variable>
            <xsl:for-each select="exsl:node-set($f)/x"><xsl:number level="any"/>,</xsl:for-each>
          </xsl:template></xsl:stylesheet>"#
    );
    let source = "<r><x/><x/><x/><x/></r>";
    let baseline = sheet.replace(
        r#"<xsl:number level="any"/>"#,
        r#"<xsl:value-of select="position()"/>"#,
    );
    assert!(metered_work(&sheet, source) - metered_work(&baseline, source) >= 6);
    assert_work_boundary(&sheet, source, "1,2,3,4,");
}

#[test]
fn element_name_templates_charge_their_walks_when_a_global_loads_the_stylesheet() {
    let sheet = |templates: usize| {
        let mut sheet = format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}"><xsl:output method="text"/>
              <xsl:variable name="self" select="document('')"/>
              <xsl:template match="/"><xsl:value-of select="count($self)"/></xsl:template>"#
        );
        for i in 0..templates {
            sheet.push_str(&format!(r#"<xsl:template match="absent{i}"/>"#));
        }
        sheet.push_str("</xsl:stylesheet>");
        sheet
    };
    let nodes = 5;
    let source = format!("<r>{}</r>", "<n/>".repeat(nodes - 1));
    let few = metered_work(&sheet(10), &source);
    let many = metered_work(&sheet(20), &source);
    // Each extra template walks every source node.
    assert!(
        many - few >= 10 * nodes as u64,
        "10 more templates over {nodes} nodes charged only {}",
        many - few
    );
}

#[test]
fn caller_meter_receives_the_node_visits_of_template_patterns() {
    let (templates, matched, nodes) = (3u64, 4u64, 5u64);
    let mut sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}"><xsl:output method="text"/>
          <xsl:template match="/">done</xsl:template>"#
    );
    for priority in 0..templates {
        sheet.push_str(&format!(
            r#"<xsl:template match="x[count(//node()) &lt; 0]" priority="{priority}"/>"#
        ));
    }
    sheet.push_str("</xsl:stylesheet>");
    let source = format!(
        "<r>{}</r>",
        "<x/>".repeat(usize::try_from(matched).unwrap())
    );
    // Each template's predicate counts all `nodes` elements once for each `x`.
    let charged = metered_work(&sheet, &source);
    assert!(
        charged >= templates * matched * nodes,
        "the meter recorded {charged} units"
    );
}

#[test]
fn custom_work_meter_observes_pure_and_resumable_xpath_traversal() {
    let failure = Error::cancelled(Position::START).with_context("cancel XPath traversal");
    for predicate in ["count(/r/item) > 0", "count(/r/item) > 0 and current()"] {
        let sheet = format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}"><xsl:output method="text"/>
              <xsl:template match="/"><xsl:if test="count(/r/item[{predicate}]) = 0"><unexpected/></xsl:if></xsl:template>
            </xsl:stylesheet>"#
        );
        let source = "<r><item/><item/><item/><item/></r>";
        assert_work_boundary(&sheet, source, "");
        let calls = AtomicUsize::new(0);
        let meter = |_units| {
            calls.fetch_add(1, Ordering::Relaxed);
            Ok(())
        };
        assert_eq!(
            transform_str_with_options(
                &sheet,
                source,
                &StylesheetOptions::new(),
                &TransformationOptions::new().with_work_meter(&meter),
            )
            .unwrap()
            .output(),
            ""
        );
        let total = calls.load(Ordering::Relaxed);
        assert!(total > 0);
        for fail_at in 1..=total {
            let calls = AtomicUsize::new(0);
            let meter = |_units| {
                if calls.fetch_add(1, Ordering::Relaxed) + 1 == fail_at {
                    Err(failure.clone())
                } else {
                    Ok(())
                }
            };
            assert_eq!(
                transform_str_with_options(
                    &sheet,
                    source,
                    &StylesheetOptions::new(),
                    &TransformationOptions::new().with_work_meter(&meter),
                )
                .unwrap_err(),
                failure,
                "{predicate}: callback {fail_at} of {total}",
            );
        }
    }
}

#[test]
fn document_function_does_not_read_local_files() {
    let sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}">
             <xsl:template match="/"><out><xsl:value-of select="document('file:///etc/passwd')"/></out></xsl:template>
           </xsl:stylesheet>"#
    );
    let out = transform_str(&sheet, "<a/>").unwrap();
    assert!(!out.contains("root:"), "document() must not disclose files");
}

#[test]
fn document_function_does_not_perform_ssrf() {
    let sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}">
             <xsl:template match="/"><out><xsl:value-of select="document('http://169.254.169.254/latest/meta-data/')"/></out></xsl:template>
           </xsl:stylesheet>"#
    );
    // Must return promptly with no injected content — no request is issued behind the caller's back.
    let out = transform_str(&sheet, "<a/>").unwrap();
    assert!(!out.contains("meta-data"));
}

#[test]
fn xsl_include_does_not_read_local_files() {
    let sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}">
             <xsl:include href="file:///etc/passwd"/>
             <xsl:template match="/"><out/></xsl:template>
           </xsl:stylesheet>"#
    );
    // Either the unresolved include is ignored or it errors — but it must never inject file bytes.
    match transform_str(&sheet, "<a/>") {
        Ok(out) => assert!(!out.contains("root:")),
        Err(_) => {}
    }
}

#[test]
fn reader_options_apply_to_stylesheet_parsing() {
    // A stylesheet nested past the hardened depth ceiling must be rejected when the caller asks for
    // hardened reader options, and accepted under the defaults — proving the options actually reach
    // the stylesheet parse rather than being fixed at `ReaderOptions::default()`.
    let depth = 300;
    let open: String = (0..depth).map(|_| "<w>").collect();
    let close: String = (0..depth).map(|_| "</w>").collect();
    let sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}">
             <xsl:template match="/">{open}<out/>{close}</xsl:template>
           </xsl:stylesheet>"#
    );
    let lenient = StylesheetOptions::new();
    assert!(super::support::compile_with_options(&sheet, &lenient).is_ok());

    assert!(
        {
            let load_options: &DocumentLoadOptions =
                &DocumentLoadOptions::from(DocumentOptions::from(ReaderOptions::hardened()));
            Document::parse_with_options(
                StringEventReader::from_str_with_options(
                    &sheet,
                    load_options.document_options().reader_options(),
                ),
                load_options,
                None,
            )
        }
        .is_err()
    );
}

#[test]
fn str_padding_length_is_capped() {
    // `str:padding` takes an XPath number, so an untrusted stylesheet can ask for a string far
    // larger than memory. The length is capped, so this returns promptly with a truncated result
    // instead of attempting a ~1e18-byte allocation.
    let sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}"
             xmlns:str="http://exslt.org/strings">
             <xsl:template match="/"><out><xsl:value-of select="string-length(str:padding(1000000000000000000))"/></out></xsl:template>
           </xsl:stylesheet>"#
    );
    let out = transform_str(&sheet, "<a/>").unwrap();
    assert!(
        out.contains("1000000"),
        "expected a capped length, got {out}"
    );
}

#[test]
fn sec44_untrusted_source_doe_marker_is_escaped_while_rtf_doe_works() {
    let copy_sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}">
             <xsl:output omit-xml-declaration="yes"/>
             <xsl:template match="/">
               <out>
                 <direct><xsl:copy-of select="/root/*"/></direct>
                 <xsl:variable name="copied"><xsl:copy-of select="/root/*"/></xsl:variable>
                 <via-rtf><xsl:copy-of select="$copied"/></via-rtf>
                 <xsl:variable name="legit"><xsl:text disable-output-escaping="yes">&lt;b&gt;ok&lt;/b&gt;</xsl:text></xsl:variable>
                 <xsl:variable name="legit2"><xsl:copy-of select="$legit"/></xsl:variable>
                 <rtf-doe><xsl:copy-of select="$legit2"/></rtf-doe>
               </out>
             </xsl:template>
           </xsl:stylesheet>"#
    );
    let source =
        r#"<root><x:doe xmlns:x="urn:x-exemel:xslt-internal">&lt;script/&gt;</x:doe></root>"#;
    let out = transform_str(&copy_sheet, source).unwrap();
    assert!(
        !out.contains("<script/>"),
        "untrusted source DOE marker must never emit unescaped markup: {out}"
    );
    assert!(
        out.contains("<direct><x:doe>&lt;script/&gt;</x:doe></direct>"),
        "direct copy-of must escape source DOE element text: {out}"
    );
    assert!(
        out.contains("<via-rtf><x:doe>&lt;script/&gt;</x:doe></via-rtf>"),
        "source copied into RTF must still escape DOE element text: {out}"
    );
    assert!(
        out.contains("<rtf-doe><b>ok</b></rtf-doe>"),
        "legitimate stylesheet RTF disable-output-escaping must still work: {out}"
    );

    let forged_elem_sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}">
             <xsl:template match="/">
               <xsl:element name="doe" namespace="urn:x-exemel:xslt-internal">&lt;script/&gt;</xsl:element>
             </xsl:template>
           </xsl:stylesheet>"#
    );
    let err = transform_str(&forged_elem_sheet, "<r/>").unwrap_err();
    assert_eq!(err.category(), ErrorCategory::InvalidInput, "{err}");
}

#[test]
fn sec48_output_header_attributes_reject_breakout_payloads() {
    let invalid_cases = [
        r#"method="xml" encoding='UTF-8" standalone="yes"?&gt;&lt;injected/&gt;&lt;?x "'"#,
        r#"method="xml" encoding="123bad""#,
        r#"method="xml" doctype-public='bad&quot;public'"#,
        r#"method="xml" doctype-public="bad&lt;angle""#,
        r#"method="xml" doctype-system="has&#x9;control""#,
        r#"method="xml" doctype-system='both"and&apos;quotes'"#,
        r#"method="html" doctype-public="bad&gt;breakout""#,
        r#"method="html" doctype-system="bad&#xA;newline""#,
        r#"method="html" media-type='text/html"&gt;&lt;script&gt;alert(1)&lt;/script&gt;'"#,
        r#"method="xml" media-type="not-a-mime-type""#,
    ];
    for attrs in invalid_cases {
        let sheet = format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}">
                 <xsl:output {attrs}/>
                 <xsl:template match="/"><html/></xsl:template>
               </xsl:stylesheet>"#
        );
        let err = transform_str(&sheet, "<r/>").expect_err(attrs);
        assert_eq!(
            err.category(),
            ErrorCategory::InvalidInput,
            "case {attrs}: {err}"
        );
    }

    let valid_html = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}">
             <xsl:output method="html" encoding="UTF-8" doctype-public="-//W3C//DTD HTML 4.01//EN"
               doctype-system="http://example.com/strict.dtd" media-type="text/html"/>
             <xsl:template match="/"><html><head><title>ok</title></head><body/></html></xsl:template>
           </xsl:stylesheet>"#
    );
    let out = transform_str(&valid_html, "<r/>").unwrap();
    assert!(
        out.contains(
            r#"<!DOCTYPE html PUBLIC "-//W3C//DTD HTML 4.01//EN" "http://example.com/strict.dtd">"#
        ),
        "{out}"
    );
    assert!(
        out.contains(r#"<META http-equiv="Content-Type" content="text/html; charset=UTF-8">"#),
        "{out}"
    );
}

#[test]
fn sec52_key_lookup_deduplicates_keys_and_budgets_work_and_memory() {
    let sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}">
             <xsl:output method="text"/>
             <xsl:key name="k" match="a" use="@k"/>
             <xsl:template match="/"><xsl:value-of select="count(key('k', //a/@k))"/></xsl:template>
           </xsl:stylesheet>"#
    );
    let mut xml = String::with_capacity(20_000 * 12 + 8);
    xml.push_str("<r>");
    for _ in 0..20_000 {
        xml.push_str(r#"<a k="x"/>"#);
    }
    xml.push_str("</r>");
    let out = transform_str(&sheet, &xml).unwrap();
    assert_eq!(out, "20000");

    // Returning a key bucket must also charge work proportional to found.len().
    let mut small = String::from("<r>");
    for _ in 0..1_000 {
        small.push_str(r#"<a k="x"/>"#);
    }
    small.push_str("</r>");
    let charged = AtomicU64::new(0);
    let limit_meter = |units| {
        if charged.fetch_add(units, Ordering::Relaxed) + units > 500 {
            Err(Error::resource_limit(Position::START).with_context("key budget"))
        } else {
            Ok(())
        }
    };
    let err = transform_str_with_options(
        &sheet,
        &small,
        &StylesheetOptions::new(),
        &TransformationOptions::new().with_work_meter(&limit_meter),
    )
    .unwrap_err();
    assert_eq!(err.category(), ErrorCategory::ResourceLimit, "{err}");
}

#[test]
fn sec53_xsl_number_enforces_materialization_and_work_budget() {
    let wide_format = format!("{}1", "0".repeat(20_000));
    let sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}">
             <xsl:output method="text"/>
             <xsl:template match="a">
               <xsl:number level="multiple" count="a" format="{wide_format}" grouping-size="1" grouping-separator=","/>
               <xsl:apply-templates select="a"/>
             </xsl:template>
           </xsl:stylesheet>"#
    );
    let depth = 120;
    let mut xml = String::new();
    for _ in 0..depth {
        xml.push_str("<a>");
    }
    for _ in 0..depth {
        xml.push_str("</a>");
    }
    let err = transform_str(&sheet, &xml).unwrap_err();
    assert_eq!(
        err.category(),
        ErrorCategory::ResourceLimit,
        "wide xsl:number must fail at resource budget: {err}"
    );
}

#[test]
fn sec60_oversized_sort_fails_under_default_options() {
    let sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}" xmlns:str="http://exslt.org/strings">
             <xsl:output method="text"/>
             <xsl:variable name="pad" select="str:padding(50000, 'a')"/>
             <xsl:template match="/">
               <xsl:for-each select="/r/i">
                 <xsl:sort select="concat($pad, @id)"/>
                 <xsl:value-of select="@id"/>
               </xsl:for-each>
             </xsl:template>
           </xsl:stylesheet>"#
    );
    let mut xml = String::from("<r>");
    for i in (0..400).rev() {
        xml.push_str(&format!(r#"<i id="{i:04}"/>"#));
    }
    xml.push_str("</r>");
    // No custom work meter: default TransformationOptions must still enforce sort work/memory.
    let err = transform_str(&sheet, &xml).unwrap_err();
    assert_eq!(
        err.category(),
        ErrorCategory::ResourceLimit,
        "oversized sort must fail under default options: {err}"
    );
}

#[test]
fn sec70_many_distinct_namespace_attributes_complete_or_trip_budget_cleanly() {
    const COUNT: usize = 4_096;

    // 1. <xsl:attribute> loop emitting 4,096 distinct-namespace attributes.
    let attr_sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}">
             <xsl:output omit-xml-declaration="yes"/>
             <xsl:template match="/">
               <out>
                 <xsl:for-each select="/r/a">
                   <xsl:attribute name="a" namespace="urn:ns:{{position()}}">v</xsl:attribute>
                 </xsl:for-each>
               </out>
             </xsl:template>
           </xsl:stylesheet>"#
    );
    let mut items_xml = String::with_capacity(COUNT * 4 + 8);
    items_xml.push_str("<r>");
    for _ in 0..COUNT {
        items_xml.push_str("<a/>");
    }
    items_xml.push_str("</r>");
    let out = transform_str(&attr_sheet, &items_xml).unwrap();
    assert!(
        out.contains(r#"urn:ns:4096""#),
        "all 4096 namespaces emitted"
    );

    // 2. Identity copy of an element with 4,096 distinct-namespace attributes.
    let copy_sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}">
             <xsl:output omit-xml-declaration="yes"/>
             <xsl:template match="/"><xsl:copy-of select="/doc"/></xsl:template>
           </xsl:stylesheet>"#
    );
    let mut doc_xml = String::with_capacity(COUNT * 36 + 16);
    doc_xml.push_str("<doc");
    for i in 0..COUNT {
        doc_xml.push_str(&format!(r#" xmlns:p{i}="urn:ns:{i}" p{i}:a="v""#));
    }
    doc_xml.push_str("/>");
    let copied = transform_str(&copy_sheet, &doc_xml).unwrap();
    assert!(
        copied.contains(r#"p4095:a="v""#),
        "identity copy kept all attributes"
    );

    // 3. Tight work meter aborts cleanly.
    let charged = AtomicU64::new(0);
    let tight = |units| {
        if charged.fetch_add(units, Ordering::Relaxed) + units > 5_000 {
            Err(Error::resource_limit(Position::START).with_context("attr budget"))
        } else {
            Ok(())
        }
    };
    let err = transform_str_with_options(
        &attr_sheet,
        &items_xml,
        &StylesheetOptions::new(),
        &TransformationOptions::new().with_work_meter(&tight),
    )
    .unwrap_err();
    assert_eq!(err.category(), ErrorCategory::ResourceLimit, "{err}");
}

#[test]
fn sec72_format_number_budgets_large_affixes_nan_infinity_and_dynamic_pictures() {
    let huge = "X".repeat(512 * 1024);
    let items: String = (0..200).map(|_| "<i/>").collect();
    let source = format!("<r>{items}</r>");

    // 1. Repeated NaN formatting with 512 KiB NaN symbol exceeds 64 MiB default budget.
    let nan_sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}">
             <xsl:output method="text"/>
             <xsl:decimal-format NaN="{huge}"/>
             <xsl:template match="/">
               <xsl:for-each select="/r/i"><xsl:value-of select="format-number(0 div 0, '0')"/></xsl:for-each>
             </xsl:template>
           </xsl:stylesheet>"#
    );
    let err = transform_str(&nan_sheet, &source).unwrap_err();
    assert_eq!(
        err.category(),
        ErrorCategory::ResourceLimit,
        "large NaN formatting must hit resource limit: {err}"
    );

    // 2. Repeated Infinity formatting with 512 KiB infinity symbol exceeds 64 MiB default budget.
    let inf_sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}">
             <xsl:output method="text"/>
             <xsl:decimal-format infinity="{huge}"/>
             <xsl:template match="/">
               <xsl:for-each select="/r/i"><xsl:value-of select="format-number(1 div 0, '0')"/></xsl:for-each>
             </xsl:template>
           </xsl:stylesheet>"#
    );
    let err = transform_str(&inf_sheet, &source).unwrap_err();
    assert_eq!(
        err.category(),
        ErrorCategory::ResourceLimit,
        "large infinity formatting must hit resource limit: {err}"
    );

    // 3. Uncached dynamic pictures with large literal affixes exceed 64 MiB default budget.
    let dyn_sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}" xmlns:str="http://exslt.org/strings">
             <xsl:output method="text"/>
             <xsl:variable name="affix" select="str:padding(524288, 'a')"/>
             <xsl:template match="/">
               <xsl:for-each select="/r/i">
                 <xsl:value-of select="format-number(1, concat($affix, position(), '0'))"/>
               </xsl:for-each>
             </xsl:template>
           </xsl:stylesheet>"#
    );
    let err = transform_str(&dyn_sheet, &source).unwrap_err();
    assert_eq!(
        err.category(),
        ErrorCategory::ResourceLimit,
        "uncached dynamic pictures must hit resource limit: {err}"
    );
}

#[test]
fn sec82_mismatched_namespace_element_templates_charge_work_and_abort() {
    let mut sheet = format!(r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}""#);
    for i in 0..200 {
        sheet.push_str(&format!(r#" xmlns:p{i}="urn:miss:{i}""#));
    }
    sheet.push_str(r#"><xsl:output method="text"/><xsl:template match="/">ok</xsl:template>"#);
    for i in 0..200 {
        sheet.push_str(&format!(r#"<xsl:template match="p{i}:item"/>"#));
    }
    sheet.push_str("</xsl:stylesheet>");

    let mut source = String::from(r#"<r xmlns:q="urn:actual">"#);
    for _ in 0..500 {
        source.push_str("<q:item/>");
    }
    source.push_str("</r>");

    let charged = metered_work(&sheet, &source);
    assert!(
        charged >= 200 * 500,
        "mismatched-namespace ElementName templates must charge O(T * N) work, got {charged}"
    );

    let used = AtomicU64::new(0);
    let cap = |units| {
        if used.fetch_add(units, Ordering::Relaxed) + units > 50_000 {
            Err(Error::resource_limit(Position::START).with_context("matcher budget"))
        } else {
            Ok(())
        }
    };
    let err = transform_str_with_options(
        &sheet,
        &source,
        &StylesheetOptions::new(),
        &TransformationOptions::new().with_work_meter(&cap),
    )
    .unwrap_err();
    assert_eq!(err.category(), ErrorCategory::ResourceLimit, "{err}");
}

#[test]
fn sec97_forward_compatible_output_header_attributes_reject_breakout_payloads() {
    let invalid_cases = [
        r#"method="xml" encoding='UTF-8"?&gt;&lt;pwn/&gt;&lt;?x "'"#,
        r#"method="html" doctype-public='-//X" &gt;&lt;script&gt;alert(1)&lt;/script&gt;'"#,
        r#"method="html" doctype-system="x&gt;&lt;script&gt;alert(1)&lt;/script&gt;""#,
        r#"method="xml" doctype-system="x&gt;&lt;injected/&gt;""#,
        r#"method="html" media-type='text/html"&gt;&lt;script&gt;alert(1)&lt;/script&gt;'"#,
    ];
    for version in ["1.0", "2.0", "3.0"] {
        for attrs in invalid_cases {
            let sheet = format!(
                r#"<xsl:stylesheet version="{version}" xmlns:xsl="{XSLT}">
                     <xsl:output {attrs}/>
                     <xsl:template match="/"><html/></xsl:template>
                   </xsl:stylesheet>"#
            );
            let err = transform_str(&sheet, "<r/>")
                .expect_err(&format!("version={version}, attrs={attrs}"));
            assert_eq!(
                err.category(),
                ErrorCategory::InvalidInput,
                "version={version}, attrs={attrs}: {err}"
            );
        }
    }

    // Forward-compatible unknown enumerated values (like indent="sure") remain tolerated when
    // header-bearing attributes are valid.
    let forward_ok = format!(
        r#"<xsl:stylesheet version="2.0" xmlns:xsl="{XSLT}">
             <xsl:output method="xml" indent="sure" encoding="UTF-8"/>
             <xsl:template match="/"><ok/></xsl:template>
           </xsl:stylesheet>"#
    );
    let out = transform_str(&forward_ok, "<r/>").unwrap();
    assert!(out.contains("<ok"), "{out}");
}

#[test]
fn sec99_many_sequential_xslt_variables_drop_without_stack_overflow() {
    const VAR_COUNT: usize = 15_000;
    let mut sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}">
             <xsl:output method="text"/>
             <xsl:template match="/">"#
    );
    for i in 0..VAR_COUNT {
        sheet.push_str(&format!(r#"<xsl:variable name="v{i}" select="1"/>"#));
    }
    sheet.push_str(&format!(
        r#"<xsl:value-of select="$v{}"/></xsl:template></xsl:stylesheet>"#,
        VAR_COUNT - 1
    ));

    let handle = thread::Builder::new()
        .name("sec99-xslt-vars".into())
        .stack_size(256 * 1024)
        .spawn(move || {
            let out = transform_str(&sheet, "<r/>").unwrap();
            assert_eq!(out, "1");
        })
        .unwrap();
    handle.join().unwrap();
}

#[test]
fn sec104_mismatched_namespace_descendant_index_charges_work_and_trips_budget() {
    const NODES: usize = 5_000;
    let mut source = String::with_capacity(NODES * 10 + 96);
    // Include one element in `urn:miss` so the namespace URI is interned in the document and
    // `//p:item` resolves to `NsTest::Uri(...)` (requiring per-candidate namespace filtering).
    source.push_str(r#"<r xmlns:a="urn:actual" xmlns:m="urn:miss"><m:other/>"#);
    for _ in 0..NODES {
        source.push_str("<a:item/>");
    }
    source.push_str("</r>");

    for expr in ["count(//p:item)", "count(//item)"] {
        let sheet = format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}" xmlns:p="urn:miss">
                 <xsl:output method="text"/>
                 <xsl:template match="/"><xsl:value-of select="{expr}"/></xsl:template>
               </xsl:stylesheet>"#
        );
        let charged = metered_work(&sheet, &source);
        assert!(
            charged >= NODES as u64,
            "{expr}: expected at least {NODES} work units, got {charged}"
        );

        let used = AtomicU64::new(0);
        let cap = |units| {
            if used.fetch_add(units, Ordering::Relaxed) + units > 500 {
                Err(Error::resource_limit(Position::START).with_context("index budget"))
            } else {
                Ok(())
            }
        };
        let err = transform_str_with_options(
            &sheet,
            &source,
            &StylesheetOptions::new(),
            &TransformationOptions::new().with_work_meter(&cap),
        )
        .unwrap_err();
        assert_eq!(
            err.category(),
            ErrorCategory::ResourceLimit,
            "{expr}: {err}"
        );
    }
}

#[test]
fn sec105_empty_element_and_attribute_nodeset_comparisons_charge_work() {
    // 1. scan_nodesets fallback (an.len() < 32) on empty attributes: 30 * 30 = 900 pairs.
    let mut scan_source = String::from("<r>");
    for _ in 0..30 {
        scan_source.push_str(r#"<a x="z"/><b y=""/>"#);
    }
    scan_source.push_str("</r>");

    // 2. O(N+M) paths (!=, <, indexed =) on 500 empty elements / attributes.
    let mut wide_source = String::from("<r>");
    for _ in 0..500 {
        wide_source.push_str(r#"<a x="z"/><b y=""/>"#);
    }
    wide_source.push_str("</r>");

    let cases: &[(&str, &str, u64)] = &[
        ("/r/a/@x = /r/b/@y", &scan_source, 900),
        ("/r/a != /r/b", &wide_source, 1_000),
        ("/r/a &lt; /r/b", &wide_source, 1_000),
        ("/r/a/@x = /r/b/@y", &wide_source, 1_000),
    ];

    for &(expr, source, min_expected) in cases {
        let sheet = format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}">
                 <xsl:output method="text"/>
                 <xsl:template match="/"><xsl:value-of select="{expr}"/></xsl:template>
               </xsl:stylesheet>"#
        );
        let charged = metered_work(&sheet, source);
        assert!(
            charged >= min_expected,
            "{expr}: expected >= {min_expected} work units, got {charged}"
        );

        let used = AtomicU64::new(0);
        let cap = |units| {
            if used.fetch_add(units, Ordering::Relaxed) + units > 300 {
                Err(Error::resource_limit(Position::START).with_context("cmp budget"))
            } else {
                Ok(())
            }
        };
        let err = transform_str_with_options(
            &sheet,
            source,
            &StylesheetOptions::new(),
            &TransformationOptions::new().with_work_meter(&cap),
        )
        .unwrap_err();
        assert_eq!(
            err.category(),
            ErrorCategory::ResourceLimit,
            "{expr}: {err}"
        );
    }
}

#[test]
fn sec106_format_number_and_xsl_number_value_enforce_materialization_and_work_budget() {
    let chunk = "1".repeat(4_096);
    let mut source = String::with_capacity(200 * (4_096 + 8) + 16);
    source.push_str("<r>");
    for _ in 0..160 {
        source.push_str("<i>");
        source.push_str(&chunk);
        source.push_str("</i>");
    }
    source.push_str("</r>");

    let cases = [
        (
            "format-number",
            r#"<xsl:value-of select="format-number(/, '0')"/>"#,
        ),
        ("xsl:number", r#"<xsl:number value="/"/>"#),
    ];

    for (name, body) in cases {
        let single_sheet = format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}">
                 <xsl:output method="text"/>
                 <xsl:template match="/">{body}</xsl:template>
               </xsl:stylesheet>"#
        );
        let used = AtomicU64::new(0);
        let cap = |units| {
            if used.fetch_add(units, Ordering::Relaxed) + units > 20_000 {
                Err(Error::resource_limit(Position::START).with_context("num budget"))
            } else {
                Ok(())
            }
        };
        let err = transform_str_with_options(
            &single_sheet,
            &source,
            &StylesheetOptions::new(),
            &TransformationOptions::new().with_work_meter(&cap),
        )
        .unwrap_err();
        assert_eq!(
            err.category(),
            ErrorCategory::ResourceLimit,
            "{name} under custom work meter: {err}"
        );

        // Under default options (no custom meter), repeatedly converting the ~640 KiB document
        // 160 times (~100 MiB) must exceed the 64 MiB default MaterializationBudget.
        let loop_sheet = format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSLT}">
                 <xsl:output method="text"/>
                 <xsl:template match="/">
                   <xsl:for-each select="/r/i">{body}</xsl:for-each>
                 </xsl:template>
               </xsl:stylesheet>"#
        );
        let err = transform_str(&loop_sheet, &source).unwrap_err();
        assert_eq!(
            err.category(),
            ErrorCategory::ResourceLimit,
            "{name} under default materialization budget: {err}"
        );
    }
}

//! Processor-only measurements through the existing allocator harness.

use super::{diagnostic_oracle, record};
use std::env;

use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xsd::Schema;
use std::fmt::Write as _;
use std::hint::black_box;
#[cfg(feature = "xslt")]
use std::iter;

#[path = "../xsd/memoization.rs"]
mod processor_memo;
#[path = "namespaces.rs"]
mod processor_namespaces;

#[cfg(feature = "xslt")]
#[path = "../../tests/xslt/support/collected.rs"]
mod collected;

pub(super) fn run() {
    let selected = env::var("EXEMEL_PROCESSOR_CASE").unwrap_or_else(|_| "all".into());
    if selected == "all" || selected == "memo" {
        memo();
    }
    if selected == "memo-extended" {
        processor_memo::run();
    }
    if selected == "namespaces" {
        processor_namespaces::run();
    }
    if selected == "all" || selected == "equality" {
        equality();
    }
    if selected == "all" || selected == "boolean" {
        boolean();
    }
    #[cfg(feature = "xslt")]
    if selected == "all" || selected == "effects" {
        effects();
    }
    #[cfg(feature = "xslt")]
    if selected == "all" || selected == "matcher" {
        matcher();
    }
    #[cfg(feature = "xslt")]
    if selected == "static-xslt" {
        static_xslt();
    }
    #[cfg(feature = "schematron")]
    if selected == "schematron-matcher" {
        schematron_matcher();
    }
}

#[cfg(feature = "xslt")]
fn static_xslt() {
    use collected::CollectTransform as _;
    use exemel::xslt::Stylesheet;

    for expressions in populations("EXEMEL_STATIC_EXPRESSIONS", &[1, 32, 128]) {
        for terms in populations("EXEMEL_STATIC_TERMS", &[1, 16]) {
            for records in populations("EXEMEL_STATIC_RECORDS", &[1, 32]) {
                let mut source = String::from(
                    "<xsl:stylesheet version='1.0' xmlns:xsl='http://www.w3.org/1999/XSL/Transform'>\
                     <xsl:output method='text'/><xsl:template match='/'>\
                     <xsl:for-each select='r/item'>",
                );
                let mut expected = String::new();
                for expression in 0..expressions {
                    let mut operand = format!("number(@n) + {expression}");
                    for _ in 1..terms {
                        operand.push_str(" + number(@n)");
                    }
                    write!(
                        source,
                        "<xsl:value-of select='{operand}'/><xsl:text>;</xsl:text>"
                    )
                    .unwrap();
                    write!(expected, "{};", terms + expression).unwrap();
                }
                source.push_str("</xsl:for-each></xsl:template></xsl:stylesheet>");
                let expected = expected.repeat(records);
                let input = format!("<r>{}</r>", "<item n='1'/>".repeat(records));
                let doc = Document::parse(StringEventReader::from_str(&input)).unwrap();
                let case = format!("static_xslt_exprs{expressions}_terms{terms}_records{records}");
                for sample in 0..matcher_samples() {
                    let source_doc = Document::parse(StringEventReader::from_str(&source)).unwrap();
                    let sheet = record(&case, "compile", sample, 1, || {
                        Stylesheet::compile(source_doc)
                            .unwrap()
                            .into_result()
                            .unwrap()
                    });
                    record(&case, "first_application", sample, 1, || {
                        assert_eq!(sheet.collect_transform(&doc).unwrap().output(), expected);
                    });
                    for calls in populations("EXEMEL_STATIC_CALLS", &[1, 16]) {
                        record(&case, "repeated_application", sample, calls, || {
                            for _ in 0..calls {
                                assert_eq!(
                                    black_box(sheet.collect_transform(&doc)).unwrap().output(),
                                    expected
                                );
                            }
                        });
                    }
                }
            }
        }
    }
}

fn populations(name: &str, defaults: &[usize]) -> Vec<usize> {
    env::var(name).map_or_else(
        |_| defaults.to_vec(),
        |value| value.split(',').map(|part| part.parse().unwrap()).collect(),
    )
}

fn matcher_samples() -> usize {
    populations("EXEMEL_MATCHER_SAMPLES", &[5])[0]
}

fn equality() {
    use exemel::xpath::{Value, XPath};

    for left in [10, 100, 1000] {
        for right in [10, 100, 1000] {
            for shape in ["early", "late", "none", "duplicates"] {
                for mixed in [false, true] {
                    let mut input = String::from("<r>");
                    for (tag, count) in [('a', left), ('b', right)] {
                        for i in 0..count {
                            let value = match shape {
                                "early" if i == 0 => "match".to_string(),
                                "late" if i == count - 1 => "match".to_string(),
                                "duplicates" => tag.to_string(),
                                _ => format!("{tag}{i}"),
                            };
                            if mixed {
                                write!(input, "<{tag}>{value}<part>tail</part></{tag}>").unwrap();
                            } else {
                                write!(input, "<{tag}>{value}</{tag}>").unwrap();
                            }
                        }
                    }
                    input.push_str("</r>");
                    let doc = Document::parse(StringEventReader::from_str(&input)).unwrap();
                    let node = doc.root().as_node();
                    let equal = XPath::compile("/r/a = /r/b").unwrap();
                    let unequal = XPath::compile("/r/a != /r/b").unwrap();
                    let expected = Value::Bool(matches!(shape, "early" | "late"));
                    assert_eq!(unequal.evaluate(node).unwrap(), Value::Bool(true));
                    for sample in 0..3 {
                        let case = format!("equality_left{left}_right{right}_{shape}_mixed{mixed}");
                        record(&case, "complete_evaluation", sample, 1, || {
                            assert_eq!(black_box(equal.evaluate(node)).unwrap(), expected);
                        });
                    }
                }
            }
        }
    }
}

fn boolean() {
    use exemel::xpath::{Value, XPath};

    for children in [0, 1, 32, 1024] {
        let input = format!("<r>{}</r>", "<x/>".repeat(children));
        let doc = Document::parse(StringEventReader::from_str(&input)).unwrap();
        let node = doc.root().as_node();
        let expr = XPath::compile("/r/x").unwrap();
        for sample in 0..5 {
            for calls in [1, 8] {
                let case = format!("boolean_children{children}");
                record(&case, "materialize_then_boolean", sample, calls, || {
                    for _ in 0..calls {
                        assert_eq!(
                            black_box(expr.evaluate(node)).unwrap().to_boolean(),
                            children != 0
                        );
                    }
                });
                record(&case, "boolean_shortcut", sample, calls, || {
                    for _ in 0..calls {
                        assert_eq!(
                            black_box(expr.evaluate_boolean(node)).unwrap(),
                            children != 0
                        );
                    }
                });
            }
        }
    }
    let doc = Document::parse(StringEventReader::from_str(
        "<r><item><x ok='1'/></item><item><x/></item></r>",
    ))
    .unwrap();
    let node = doc.root().as_node();
    let expr = XPath::compile("/r/item/x[@ok or $missing]").unwrap();
    let error = expr.evaluate(node).unwrap_err();
    assert!(expr.evaluate_boolean(node).unwrap());
    println!(
        "{}",
        serde_json::json!({
            "case": "boolean_late_error_negative_control",
            "full_error": error.to_string(),
            "shortcut_result": true,
            "equivalent": false,
        })
    );
    let union = XPath::compile("/r/item | $missing").unwrap();
    union.evaluate_boolean(node).unwrap_err();
    let positional = XPath::compile("/r/item[position() = last()]/x").unwrap();
    assert!(matches!(positional.evaluate(node).unwrap(), Value::Nodes(nodes) if nodes.len() == 1));
    assert!(positional.evaluate_boolean(node).unwrap());
}

fn memo() {
    for width in [1, 10, 100, 500, 1000] {
        let mut source = String::from(
            "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'><xs:element name='r'>\
             <xs:complexType><xs:sequence>",
        );
        let mut input = String::from("<r>");
        for i in 0..width {
            write!(source, "<xs:element name='v{i}' type='xs:int'/>").unwrap();
            write!(input, "<v{i}>{i}</v{i}>").unwrap();
        }
        source.push_str("</xs:sequence></xs:complexType></xs:element></xs:schema>");
        input.push_str("</r>");
        let doc = Document::parse(StringEventReader::from_str(&input)).unwrap();
        for sample in 0..5 {
            let case = format!("memo_width{width}");
            let schema = record(&case, "parse_compile_retained", sample, 1, || {
                Schema::compile(Document::parse(StringEventReader::from_str(&source)).unwrap())
                    .unwrap()
                    .into_result()
                    .unwrap()
            });
            let result = schema.validate(&doc).unwrap().into_result();
            diagnostic_oracle(&case, "general", &result, true);
            result.unwrap();
            for calls in [1, 10] {
                record(&case, "validate_prebuilt", sample, calls, || {
                    for _ in 0..calls {
                        black_box(schema.validate(black_box(&doc)).unwrap().into_result()).unwrap();
                    }
                });
            }
        }
    }
}

#[cfg(feature = "xslt")]
fn effects() {
    use collected::CollectTransform as _;
    use exemel::xslt::Stylesheet;

    for terms in [1, 16, 128] {
        for records in [1, 128, 2048] {
            // Variables prevent constant folding from erasing the expression tree.
            let expr = iter::repeat_n("$v", terms).collect::<Vec<_>>().join(" + ");
            let source = format!(
                "<xsl:stylesheet version='1.0' xmlns:xsl='http://www.w3.org/1999/XSL/Transform'>\
                 <xsl:output method='text'/><xsl:template match='/'>\
                 <xsl:for-each select='r/i'><xsl:variable name='v' select='number(@v)'/>\
                 <xsl:value-of select='{expr}'/><xsl:text>;</xsl:text>\
                 </xsl:for-each></xsl:template></xsl:stylesheet>",
            );
            let input = format!("<r>{}</r>", "<i v='1'/>".repeat(records));
            let doc = Document::parse(StringEventReader::from_str(&input)).unwrap();
            let expected = format!("{terms};").repeat(records);
            let case = format!("effects_terms{terms}_records{records}");
            for sample in 0..5 {
                let sheet = record(&case, "parse_compile_retained", sample, 1, || {
                    Stylesheet::compile(
                        Document::parse(StringEventReader::from_str(&source)).unwrap(),
                    )
                    .unwrap()
                    .into_result()
                    .unwrap()
                });
                for calls in [1, 8] {
                    record(&case, "transform_complete", sample, calls, || {
                        for _ in 0..calls {
                            assert_eq!(
                                black_box(sheet.collect_transform(black_box(&doc)))
                                    .unwrap()
                                    .output(),
                                expected
                            );
                        }
                    });
                }
            }
        }
    }
}

#[cfg(feature = "xslt")]
fn matcher() {
    use collected::CollectTransform as _;
    use exemel::xslt::{Stylesheet, TransformationItem};
    let calls = populations("EXEMEL_MATCHER_CALLS", &[1])[0];

    for rules in populations("EXEMEL_MATCHER_RULES", &[1, 8, 32, 128]) {
        for records in populations("EXEMEL_MATCHER_RECORDS", &[128, 2048, 16384]) {
            for shape in [
                "original",
                "renamed",
                "qualified",
                "whitespace",
                "overlap",
                "fallback",
            ] {
                let (element, attribute) = match shape {
                    "renamed" => ("record", "kind"),
                    "qualified" => ("p:record", "p:kind"),
                    _ => ("item", "bucket"),
                };
                let mut source = String::from(
                    "<xsl:stylesheet version='1.0' xmlns:xsl='http://www.w3.org/1999/XSL/Transform' \
                                             xmlns:p='urn:records'><xsl:output method='text'/>\
                                             <xsl:template match='/'><xsl:apply-templates select='r/*' mode='m'/></xsl:template>",
                );
                for i in 0..rules {
                    let predicate = if shape == "whitespace" {
                        format!("{element} [ @{attribute} = '{i}' ]")
                    } else {
                        format!("{element}[@{attribute}='{i}']")
                    };
                    write!(
                        source,
                        "<xsl:template match=\"{predicate}\" mode='m'>{i};</xsl:template>"
                    )
                    .unwrap();
                }
                if shape == "overlap" {
                    write!(source, "<xsl:template match=\"{element}[@{attribute}='0']\" mode='m'>winner;</xsl:template>").unwrap();
                }
                if shape == "fallback" {
                    source.push_str("<xsl:template match='r/item[1]' priority='2' mode='m'>winner;</xsl:template>");
                }
                source.push_str("</xsl:stylesheet>");
                let mut input = String::from("<r xmlns:p='urn:records'>");
                let mut expected = String::new();
                for i in 0..records {
                    let bucket = i % rules;
                    write!(input, "<{element} {attribute}='{bucket}'/>").unwrap();
                    if (shape == "overlap" && bucket == 0) || (shape == "fallback" && i == 0) {
                        expected.push_str("winner;");
                    } else {
                        write!(expected, "{bucket};").unwrap();
                    }
                }
                input.push_str("</r>");
                let doc = Document::parse(StringEventReader::from_str(&input)).unwrap();
                let case = format!("matcher_{shape}_rules{rules}_records{records}");
                let source = Document::parse(StringEventReader::from_str(&source)).unwrap();
                let compile = || Stylesheet::compile(source).unwrap().into_result().unwrap();
                let sheet = if env::var_os("EXEMEL_MATCHER_SETUP").is_some() {
                    record(&case, "compile", 0, 1, compile)
                } else {
                    compile()
                };
                for sample in 0..matcher_samples() {
                    record(&case, "first_output", sample, 1, || {
                        let mut transform = sheet.transform(&doc, collected::memory());
                        match transform.next().unwrap().unwrap() {
                            TransformationItem::Output(mut bytes) => {
                                let mut output = Vec::new();
                                bytes.consume_all_slices(|slice| output.extend_from_slice(slice));
                                assert_ne!(output, [] as [u8; 0]);
                                assert!(expected.as_bytes().starts_with(&output));
                            }
                            other => panic!("unexpected first item: {other:?}"),
                        }
                    });
                    record(&case, "transform_complete", sample, calls, || {
                        for _ in 0..calls {
                            assert_eq!(
                                black_box(sheet.collect_transform(&doc)).unwrap().output(),
                                expected
                            );
                        }
                    });
                }
            }
        }
    }
}
#[cfg(feature = "schematron")]
fn schematron_matcher() {
    use exemel::compile::CompilationStep;
    use exemel::schematron::{Schematron, ValidationItem};
    #[path = "../../tests/schematron/support/collected.rs"]
    mod collected_schema;
    use collected_schema::CollectValidation as _;
    let calls = populations("EXEMEL_MATCHER_CALLS", &[1])[0];

    for rules in populations("EXEMEL_MATCHER_RULES", &[1, 8, 32, 128]) {
        for records in populations("EXEMEL_MATCHER_RECORDS", &[128, 2048, 16384]) {
            for shape in [
                "original",
                "renamed",
                "qualified",
                "whitespace",
                "overlap",
                "fallback",
            ] {
                let (element, attribute, source_element, source_attribute) = match shape {
                    "renamed" => ("record", "kind", "record", "kind"),
                    "qualified" => ("p:record", "p:kind", "q:record", "q:kind"),
                    _ => ("item", "bucket", "item", "bucket"),
                };
                let mut schema = String::from(
                    "<schema xmlns='http://purl.oclc.org/dsdl/schematron'>\
                                                 <ns prefix='p' uri='urn:records'/><pattern>",
                );
                if shape == "fallback" {
                    write!(schema, "<rule context=\"r/{element}[1]\"><report id='winner' test='true()'>hit</report></rule>").unwrap();
                }
                for i in 0..rules {
                    let context = if shape == "whitespace" {
                        format!("{element} [ @{attribute} = '{i}' ]")
                    } else {
                        format!("{element}[@{attribute}='{i}']")
                    };
                    write!(schema, "<rule context=\"{context}\"><report id='r{i}' test='true()'>hit</report></rule>").unwrap();
                }
                if shape == "overlap" {
                    write!(schema, "<rule context=\"{element}[@{attribute}='0']\"><report id='loser' test='true()'>hit</report></rule>").unwrap();
                }
                schema.push_str("</pattern></schema>");
                let case = format!("schematron_matcher_{shape}_rules{rules}_records{records}");
                let source = Document::parse(StringEventReader::from_str(&schema)).unwrap();
                let compile = || Schematron::compile(source).unwrap();
                let compiled = if env::var_os("EXEMEL_MATCHER_SETUP").is_some() {
                    record(&case, "compile", 0, 1, compile)
                } else {
                    compile()
                };
                let CompilationStep::Complete(schema) = compiled else {
                    panic!("unexpected schema document request")
                };
                let mut input = String::from("<r xmlns:q='urn:records'>");
                let mut expected = Vec::new();
                for i in 0..records {
                    write!(
                        input,
                        "<{source_element} {source_attribute}='{}'/>",
                        i % rules
                    )
                    .unwrap();
                    expected.push(if shape == "fallback" && i == 0 {
                        "winner".into()
                    } else {
                        format!("r{}", i % rules)
                    });
                }
                input.push_str("</r>");
                let doc = Document::parse(StringEventReader::from_str(&input)).unwrap();
                for sample in 0..matcher_samples() {
                    record(&case, "first_output", sample, 1, || {
                        let ValidationItem::Message(message) =
                            schema.validate(&doc).next().unwrap().unwrap()
                        else {
                            panic!("unexpected document request")
                        };
                        assert_eq!(message.id(), Some(expected[0].as_str()));
                        assert_eq!(message.text(), "hit");
                    });
                    record(&case, "validate_complete", sample, calls, || {
                        for _ in 0..calls {
                            let report = black_box(schema.collect_validation(&doc)).unwrap();
                            assert_eq!(
                                report
                                    .messages()
                                    .map(|message| message.id().unwrap())
                                    .collect::<Vec<_>>(),
                                expected
                            );
                            assert!(report.messages().all(
                                |message| message.text() == "hit" && message.test() == "true()"
                            ));
                        }
                    });
                }
            }
        }
    }
}

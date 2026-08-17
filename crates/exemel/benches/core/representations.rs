//! Private representation comparisons; caller inputs stay mutable in every cell.

use super::{compile, export, measure, measure_prepared, prepare, transform};
use std::iter;

#[cfg(feature = "catalog")]
use exemel::Catalog;
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xslt::Stylesheet;
use std::env;
use std::fmt::Write as _;

pub(super) fn run() {
    #[cfg(feature = "catalog")]
    if env::var("EXEMEL_PRIVATE_REPRESENTATIONS").as_deref() == Ok("catalog") {
        catalog();
        return;
    }
    let representation =
        if env::var_os("EXEMEL_XSLT_REFERENCE_POSITIONS").is_some_and(|value| value == "1") {
            "btree"
        } else {
            "offset"
        };
    let primary = Document::parse(StringEventReader::from_str("<primary/>")).unwrap();
    export("private-primary.xml", "<primary/>");
    for components in [10, 100, 1000] {
        for shape in ["wide", "deep", "text", "namespace"] {
            for target_bytes in [4096_usize, 131_072, 1_048_576] {
                let xml = stylesheet(components, shape, target_bytes);
                let expected = format!("source:{components}:{}", components - 1);
                let input_name =
                    format!("private-stylesheet-{shape}-{target_bytes}-{components}.xsl");
                export(&input_name, &xml);
                let prefix = format!(
                    "kind=private_stylesheet components={components} shape={shape} target_bytes={target_bytes} input_bytes={} input={input_name} representation={representation}",
                    xml.len()
                );
                measure(&format!("{prefix} documents=0 phase=parse"), || {
                    prepare("mutable", &xml)
                });
                measure_prepared(
                    &format!("{prefix} documents=0 phase=compile_prebuilt"),
                    || prepare("mutable", &xml),
                    compile,
                );
                // Retain the compiled representation at the allocation snapshot.
                measure(&format!("{prefix} documents=0 phase=parse_compile"), || {
                    compile(prepare("mutable", &xml))
                });
                let (sheet, _) = compile(prepare("mutable", &xml));
                for documents in [1, 10] {
                    let run = |sheet: &Stylesheet| {
                        transform(sheet, &primary, documents, expected.as_bytes(), 0, || {
                            panic!("unexpected loader request")
                        });
                    };
                    run(&sheet);
                    measure(
                        &format!("{prefix} documents={documents} phase=consume"),
                        || run(&sheet),
                    );
                    measure(
                        &format!("{prefix} documents={documents} phase=parse_compile_consume"),
                        || {
                            let (sheet, _) = compile(prepare("mutable", &xml));
                            run(&sheet);
                            sheet
                        },
                    );
                }
            }
        }
    }
}

#[cfg(feature = "catalog")]
fn catalog() {
    let representation = if env::var_os("EXEMEL_CATALOG_EVENTS").is_none_or(|value| value != "0") {
        "events"
    } else {
        "tree"
    };
    for entries in [10, 100, 1000] {
        for shape in ["wide", "deep", "text", "namespace"] {
            for target_bytes in [4096_usize, 131_072, 1_048_576] {
                let mut xml = String::from("<catalog xml:base='https://example.test/base/'>");
                for i in 0..entries {
                    write!(xml, "<uri name='urn:{i}' uri='{i}.xml'/>").unwrap();
                }
                match shape {
                    "text" => {
                        xml.extend(iter::repeat_n('x', target_bytes.saturating_sub(xml.len())));
                    }
                    "wide" => {
                        while xml.len() < target_bytes {
                            xml.push_str("<ignored a='payload'/>");
                        }
                    }
                    "namespace" => {
                        while xml.len() < target_bytes {
                            xml.push_str(
                                "<p:uri xmlns:p='urn:ignored' xmlns:q='urn:q' q:name='ignored'/>",
                            );
                        }
                    }
                    "deep" => {
                        while xml.len() < target_bytes {
                            for _ in 0..32 {
                                xml.push_str("<group>");
                            }
                            xml.push_str("<ignored/>");
                            for _ in 0..32 {
                                xml.push_str("</group>");
                            }
                        }
                    }
                    _ => unreachable!(),
                }
                xml.push_str("</catalog>");
                let input_name = format!("private-catalog-{shape}-{target_bytes}-{entries}.xml");
                export(&input_name, &xml);
                let prefix = format!(
                    "kind=private_catalog components={entries} shape={shape} target_bytes={target_bytes} input_bytes={} input={input_name} representation={representation}",
                    xml.len()
                );
                let construct = || Catalog::parse(&xml, |_| panic!("unexpected loader")).unwrap();
                let consume = |catalog: &Catalog| {
                    for i in 0..entries {
                        assert_eq!(
                            catalog.resolve_uri(format!("urn:{i}")).as_deref(),
                            Some(format!("https://example.test/base/{i}.xml").as_str())
                        );
                    }
                    assert_eq!(catalog.resolve_uri("missing"), None);
                };
                let catalog = construct();
                consume(&catalog);
                for documents in [1, 10] {
                    measure(
                        &format!("{prefix} documents={documents} phase=construct"),
                        || (0..documents).map(|_| construct()).collect::<Vec<_>>(),
                    );
                    measure(
                        &format!("{prefix} documents={documents} phase=consume"),
                        || {
                            for _ in 0..documents {
                                consume(&catalog);
                            }
                        },
                    );
                    measure(
                        &format!("{prefix} documents={documents} phase=construct_consume"),
                        || {
                            (0..documents)
                                .map(|_| {
                                    let catalog = construct();
                                    consume(&catalog);
                                    catalog
                                })
                                .collect::<Vec<_>>()
                        },
                    );
                }
            }
        }
    }
}

fn stylesheet(components: usize, shape: &str, target_bytes: usize) -> String {
    let mut xml = String::from(
        "<xsl:stylesheet version='1.0' xmlns:xsl='http://www.w3.org/1999/XSL/Transform' \
         xmlns:m='urn:metadata' m:label='source'><xsl:output method='text'/>\
         <xsl:template match='/'>\
         <xsl:value-of select=\"document('')/*/@m:label\"/><xsl:text>:</xsl:text>\
         <xsl:value-of select=\"count(document('')/*/xsl:template[@name])\"/>\
         <xsl:text>:</xsl:text>\
         <xsl:value-of select=\"document('')/*/xsl:template[@name][last()]/@m:index\"/>\
         </xsl:template>",
    );
    for i in 0..components {
        write!(xml, "<xsl:template name='unused{i}' m:index='{i}'/>").unwrap();
    }
    xml.push_str("<m:padding>");
    match shape {
        "text" => xml.extend(iter::repeat_n('x', target_bytes.saturating_sub(xml.len()))),
        "wide" => {
            while xml.len() < target_bytes {
                xml.push_str("<m:item id='record'>payload</m:item>");
            }
        }
        "namespace" => {
            while xml.len() < target_bytes {
                xml.push_str(
                    "<p:item xmlns:p='urn:p' xmlns:q='urn:q' q:id='record'>payload</p:item>",
                );
            }
        }
        "deep" => {
            while xml.len() < target_bytes {
                for _ in 0..32 {
                    xml.push_str("<m:level>");
                }
                xml.push_str("payload");
                for _ in 0..32 {
                    xml.push_str("</m:level>");
                }
            }
        }
        _ => unreachable!(),
    }
    xml.push_str("</m:padding></xsl:stylesheet>");
    xml
}

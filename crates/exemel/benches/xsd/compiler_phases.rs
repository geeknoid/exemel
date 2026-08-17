//! Bounded synthetic compiler and XSD authoring phases.

use super::alloc;
use super::fixture::indexed;
#[cfg(all(feature = "xslt", feature = "schematron"))]
use exemel::compile::CompilationStep;
use exemel::dom::Document;
#[cfg(all(feature = "xslt", feature = "schematron"))]
use exemel::schematron::{Schematron, SchematronForStreaming};
use exemel::stream::adapters::StringEventReader;
use exemel::xsd;
use exemel::xsd::{Schema, SchemaForStreaming};
#[cfg(all(feature = "xslt", feature = "schematron"))]
use exemel::xslt;
#[cfg(all(feature = "xslt", feature = "schematron"))]
use exemel::xslt::TransformationItem;
#[cfg(all(feature = "xslt", feature = "schematron"))]
use exemel::xslt::{Stylesheet, StylesheetForStreaming};
use std::env;
use std::fmt::Write as _;
use std::fs;
use std::hint::black_box;
use std::path::PathBuf;
use std::time::Instant;
#[cfg(all(feature = "xslt", feature = "schematron"))]
use std::{collections::BTreeMap, fmt::Debug};

fn measure<T>(name: &str, components: usize, bytes: usize, mut operation: impl FnMut() -> T) {
    let mut samples = [0; 3];
    for sample in &mut samples {
        let start = Instant::now();
        drop(black_box(operation()));
        *sample = start.elapsed().as_nanos();
    }
    samples.sort_unstable();
    let (artifact, stats) = alloc::measure(|| black_box(operation()));
    drop(artifact);
    println!(
        "compiler phase={name} components={components} input_bytes={bytes} \
         median_ns={} min_ns={} max_ns={} allocations={} total_bytes={} peak_bytes={} retained_bytes={}",
        samples[1], samples[0], samples[2], stats.allocations, stats.total, stats.peak, stats.live,
    );
}

#[expect(
    clippy::too_many_lines,
    reason = "related benchmark phases share their fixture and oracle"
)]
pub(super) fn run() {
    let components =
        env::var("EXEMEL_PHASE_COMPONENTS").map_or(10, |value| value.parse::<usize>().unwrap());
    assert!([10, 100, 1000].contains(&components));
    let children = indexed(components, |xml, i| {
        write!(xml, "<xs:element name='field{i}' type='xs:string'/>")
    });
    let source = format!(
        "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'>\
         <xs:element name='root'><xs:complexType><xs:sequence>{children}</xs:sequence>\
         </xs:complexType></xs:element></xs:schema>"
    );
    let xml = format!(
        "<root>{}</root>",
        indexed(components, |xml, i| write!(
            xml,
            "<field{i}>value</field{i}>"
        )),
    );
    let doc = Document::parse(StringEventReader::from_str(&source)).unwrap();
    let instance = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    let compiled = Schema::compile(doc.clone_deep().unwrap())
        .unwrap()
        .into_result()
        .unwrap();
    compiled
        .validate(&instance)
        .expect("assessment completed")
        .into_result()
        .unwrap();
    let checked = SchemaForStreaming::compile(doc.clone_deep().unwrap())
        .unwrap()
        .into_result()
        .unwrap();
    let mut validator = checked.byte_validator();
    validator.push(xml.as_bytes()).unwrap();
    validator.finish().unwrap().into_result().unwrap();
    let inferred = xsd::infer(&instance).unwrap();
    Schema::compile(Document::parse(StringEventReader::from_str(&inferred)).unwrap())
        .unwrap()
        .into_result()
        .unwrap()
        .validate(&instance)
        .expect("assessment completed")
        .into_result()
        .unwrap();
    let generated = xsd::generate(&doc).unwrap();
    assert!(generated.is_complete());
    assert_ne!(generated.source, "");
    if let Some(directory) = env::var_os("EXEMEL_GENERATED_OUTPUT") {
        let directory = PathBuf::from(directory);
        fs::create_dir_all(&directory).unwrap();
        fs::write(directory.join("generated.rs"), &generated.source).unwrap();
        fs::write(directory.join("input.xml"), &xml).unwrap();
    }

    measure("xml_parse", components, source.len(), || {
        Document::parse(StringEventReader::from_str(&source)).unwrap()
    });
    measure(
        "prebuilt_clone_plus_general_compile",
        components,
        source.len(),
        || {
            Schema::compile(doc.clone_deep().unwrap())
                .unwrap()
                .into_result()
                .unwrap()
        },
    );
    measure(
        "prebuilt_clone_plus_checked_compile",
        components,
        source.len(),
        || {
            SchemaForStreaming::compile(doc.clone_deep().unwrap())
                .unwrap()
                .into_result()
                .unwrap()
        },
    );
    measure(
        "xml_parse_plus_general_compile",
        components,
        source.len(),
        || {
            Schema::compile(Document::parse(StringEventReader::from_str(&source)).unwrap())
                .unwrap()
                .into_result()
                .unwrap()
        },
    );
    measure("infer_prebuilt_instance", components, xml.len(), || {
        xsd::infer(&instance).unwrap()
    });
    measure("generate_prebuilt_schema", components, source.len(), || {
        xsd::generate(&doc).unwrap()
    });
    measure(
        "first_validation_new_byte_session",
        components,
        xml.len(),
        || {
            let mut session = checked.byte_validator();
            session.push(xml.as_bytes()).unwrap();
            session.finish().unwrap().into_result().unwrap();
        },
    );

    measure(
        "ten_validations_new_byte_sessions",
        components,
        xml.len() * 10,
        || {
            for _ in 0..10 {
                let mut session = checked.byte_validator();
                session.push(xml.as_bytes()).unwrap();
                session.finish().unwrap().into_result().unwrap();
            }
        },
    );
    for position in ["early", "late"] {
        let old = if position == "early" {
            "field0".to_string()
        } else {
            format!("field{}", components - 1)
        };
        let unsupported = source.replace(
            &format!("name='{old}' type='xs:string'"),
            &format!("name='{old}' type='xs:date'"),
        );
        let doc = Document::parse(StringEventReader::from_str(&unsupported)).unwrap();
        Schema::compile(doc.clone_deep().unwrap())
            .unwrap()
            .into_result()
            .unwrap();
        let error = SchemaForStreaming::compile(doc.clone_deep().unwrap()).unwrap_err();
        assert!(matches!(error, xsd::CompilationError::Streaming(_)));
        measure(
            &format!("prebuilt_clone_plus_checked_rejection_{position}"),
            components,
            unsupported.len(),
            || SchemaForStreaming::compile(doc.clone_deep().unwrap()).unwrap_err(),
        );
    }
    #[cfg(all(feature = "xslt", feature = "schematron"))]
    other_compilers(components);
}

#[cfg(all(feature = "xslt", feature = "schematron"))]
fn resolve<T, E: Debug>(
    mut step: CompilationStep<T, E>,
    modules: &BTreeMap<String, Document>,
) -> (Result<T, E>, usize) {
    let mut requests = 0;
    loop {
        match step {
            CompilationStep::Complete(program) => return (Ok(program), requests),
            CompilationStep::Document(request) => {
                requests += 1;
                assert!(requests <= 17);
                let document = modules
                    .get(request.location())
                    .unwrap()
                    .clone_deep()
                    .unwrap();
                match request.provide(document) {
                    Ok(next) => step = next,
                    Err(error) => return (Err(error), requests),
                }
            }
        }
    }
}

#[cfg(all(feature = "xslt", feature = "schematron"))]
fn append(items: impl Iterator<Item = exemel::Result<TransformationItem>>, output: &mut Vec<u8>) {
    for item in items {
        match item.unwrap() {
            TransformationItem::Output(mut bytes) => {
                bytes.consume_all_slices(|slice| output.extend_from_slice(slice));
            }
            _ => panic!("unexpected transformation effect"),
        }
    }
}

#[cfg(all(feature = "xslt", feature = "schematron"))]
#[expect(
    clippy::too_many_lines,
    reason = "matched compiler phases share complete fixtures and oracles"
)]
fn other_compilers(components: usize) {
    let fields = indexed(components, |xml, i| {
        write!(xml, "<f{i}><xsl:value-of select='value'/></f{i}>")
    });
    let xslt_body = format!(
        "<xsl:output method='xml' omit-xml-declaration='yes'/><xsl:template match='/'><out><xsl:apply-templates select='r/item'/></out></xsl:template><xsl:template match='item'><row>{fields}</row></xsl:template>"
    );
    let sch_body = format!(
        "<pattern><rule context='item'>{}</rule></pattern>",
        indexed(components, |xml, i| write!(
            xml,
            "<assert test='@id'>finding{i}</assert>"
        ))
    );
    let xslt_wrap = |body: &str| {
        format!(
            "<xsl:stylesheet version='1.0' xmlns:xsl='http://www.w3.org/1999/XSL/Transform'>{body}</xsl:stylesheet>"
        )
    };
    let sch_wrap = |body: &str| format!("<schema>{body}</schema>");
    let input = "<r><item id='ok'><value>value</value></item></r>";
    let xslt_input = "<r><item><value>value</value></item></r>";
    let expected = format!(
        "<out><row>{}</row></out>",
        indexed(components, |xml, i| write!(xml, "<f{i}>value</f{i}>"))
    );
    let xslt_source = xslt_wrap(&xslt_body);
    let sch_source = sch_wrap(&sch_body);
    let xslt_doc = Document::parse(StringEventReader::from_str(&xslt_source)).unwrap();
    let sch_doc = Document::parse(StringEventReader::from_str(&sch_source)).unwrap();
    let sheet = StylesheetForStreaming::compile(xslt_doc.clone_deep().unwrap())
        .unwrap()
        .into_result()
        .unwrap();
    let schema = SchematronForStreaming::compile(sch_doc.clone_deep().unwrap())
        .unwrap()
        .into_result()
        .unwrap();
    let memory = bytesbuf::mem::GlobalPool::new();
    let transform = || {
        let mut session = sheet.transform_bytes(&memory).unwrap();
        let mut output = Vec::new();
        append(session.push(xslt_input.as_bytes()).unwrap(), &mut output);
        append(session.finish().unwrap(), &mut output);
        output
    };
    assert_eq!(transform(), expected.as_bytes());
    let instance = Document::parse(StringEventReader::from_str(xslt_input)).unwrap();
    let general = Stylesheet::compile(xslt_doc.clone_deep().unwrap())
        .unwrap()
        .into_result()
        .unwrap();
    let mut general_output = Vec::new();
    append(general.transform(&instance, &memory), &mut general_output);
    assert_eq!(general_output, expected.as_bytes());
    let validate = || {
        let mut session = schema.byte_validator();
        assert_eq!(session.push(input.as_bytes()).unwrap().count(), 0);
        assert_eq!(session.finish().unwrap().count(), 0);
    };
    validate();
    for (module, source) in [("xslt", &xslt_source), ("schematron", &sch_source)] {
        measure(
            &format!("{module}/xml_parse"),
            components,
            source.len(),
            || Document::parse(StringEventReader::from_str(source)).unwrap(),
        );
    }
    measure(
        "xslt/clone_plus_general_compile",
        components,
        xslt_source.len(),
        || {
            Stylesheet::compile(xslt_doc.clone_deep().unwrap())
                .unwrap()
                .into_result()
                .unwrap()
        },
    );
    measure(
        "xslt/clone_plus_checked_compile",
        components,
        xslt_source.len(),
        || {
            StylesheetForStreaming::compile(xslt_doc.clone_deep().unwrap())
                .unwrap()
                .into_result()
                .unwrap()
        },
    );
    measure(
        "xslt/parse_plus_general_compile",
        components,
        xslt_source.len(),
        || {
            Stylesheet::compile(Document::parse(StringEventReader::from_str(&xslt_source)).unwrap())
                .unwrap()
                .into_result()
                .unwrap()
        },
    );
    for documents in [1, 10] {
        measure(
            &format!("xslt/{documents}-documents/bytes_plus_output_collection"),
            components,
            xslt_input.len() * documents,
            || {
                for _ in 1..documents {
                    drop(transform());
                }
                transform()
            },
        );
    }
    measure(
        "schematron/clone_plus_general_compile",
        components,
        sch_source.len(),
        || {
            Schematron::compile(sch_doc.clone_deep().unwrap())
                .unwrap()
                .into_result()
                .unwrap()
        },
    );
    measure(
        "schematron/clone_plus_checked_compile",
        components,
        sch_source.len(),
        || {
            SchematronForStreaming::compile(sch_doc.clone_deep().unwrap())
                .unwrap()
                .into_result()
                .unwrap()
        },
    );
    measure(
        "schematron/parse_plus_general_compile",
        components,
        sch_source.len(),
        || {
            Schematron::compile(Document::parse(StringEventReader::from_str(&sch_source)).unwrap())
                .unwrap()
                .into_result()
                .unwrap()
        },
    );
    for documents in [1, 10] {
        measure(
            &format!("schematron/{documents}-documents/bytes"),
            components,
            input.len() * documents,
            || {
                for _ in 0..documents {
                    validate();
                }
            },
        );
    }
    for (position, index) in [("early", 0), ("late", components - 1)] {
        let unsupported = xslt_source.replace(
            &format!("<f{index}><xsl:value-of select='value'/></f{index}>"),
            &format!("<f{index}><xsl:value-of select='value'><!--unsupported--></xsl:value-of></f{index}>"),
        );
        let document = Document::parse(StringEventReader::from_str(&unsupported)).unwrap();
        Stylesheet::compile(document.clone_deep().unwrap())
            .unwrap()
            .into_result()
            .unwrap();
        StylesheetForStreaming::compile(document.clone_deep().unwrap()).unwrap_err();
        measure(
            &format!("xslt/clone_plus_checked_rejection_{position}"),
            components,
            unsupported.len(),
            || StylesheetForStreaming::compile(document.clone_deep().unwrap()).unwrap_err(),
        );
        let unsupported = sch_source.replace(
            &format!("<assert test='@id'>finding{index}</assert>"),
            &format!("<assert test='child'>finding{index}</assert>"),
        );
        let document = Document::parse(StringEventReader::from_str(&unsupported)).unwrap();
        Schematron::compile(document.clone_deep().unwrap())
            .unwrap()
            .into_result()
            .unwrap();
        SchematronForStreaming::compile(document.clone_deep().unwrap()).unwrap_err();
        measure(
            &format!("schematron/clone_plus_checked_rejection_{position}"),
            components,
            unsupported.len(),
            || SchematronForStreaming::compile(document.clone_deep().unwrap()).unwrap_err(),
        );
    }
    for topology in ["chain", "fan-in"] {
        let width = 8;
        let mut xslt_modules = BTreeMap::new();
        let mut sch_modules = BTreeMap::new();
        for index in 0..width {
            let child = if topology == "fan-in" {
                Some("shared".to_owned())
            } else if index + 1 < width {
                Some(format!("module{}", index + 1))
            } else {
                None
            };
            xslt_modules.insert(
                format!("module{index}.xml"),
                Document::parse(StringEventReader::from_str(
                    &(xslt_wrap(
                        &child
                            .as_ref()
                            .map(|name| format!("<xsl:import href='{name}.xml'/>"))
                            .unwrap_or_default(),
                    )),
                ))
                .unwrap(),
            );
            sch_modules.insert(
                format!("module{index}.xml"),
                Document::parse(StringEventReader::from_str(
                    &(sch_wrap(
                        &child
                            .as_ref()
                            .map(|name| format!("<include href='{name}.xml'/>"))
                            .unwrap_or_default(),
                    )),
                ))
                .unwrap(),
            );
        }
        xslt_modules.insert(
            "shared.xml".to_owned(),
            Document::parse(StringEventReader::from_str(&(xslt_wrap("")))).unwrap(),
        );
        sch_modules.insert(
            "shared.xml".to_owned(),
            Document::parse(StringEventReader::from_str(&(sch_wrap("")))).unwrap(),
        );
        let roots = if topology == "chain" { 1 } else { width };
        let xslt = Document::parse(StringEventReader::from_str(
            &(xslt_wrap(&format!(
                "{}{xslt_body}",
                indexed(roots, |xml, i| write!(
                    xml,
                    "<xsl:import href='module{i}.xml'/>"
                ))
            ))),
        ))
        .unwrap();
        let sch = Document::parse(StringEventReader::from_str(
            &(sch_wrap(&format!(
                "{}{sch_body}",
                indexed(roots, |xml, i| write!(
                    xml,
                    "<include href='module{i}.xml'/>"
                ))
            ))),
        ))
        .unwrap();
        let (checked_result, x_requests) = resolve(
            StylesheetForStreaming::compile(xslt.clone_deep().unwrap()).unwrap(),
            &xslt_modules,
        );
        assert!(matches!(
            checked_result,
            Err(xslt::CompilationError::Streaming(_))
        ));
        let (resolved, general_requests) = resolve(
            Stylesheet::compile(xslt.clone_deep().unwrap()).unwrap(),
            &xslt_modules,
        );
        assert_eq!(general_requests, x_requests);
        let resolved = resolved.unwrap();
        let mut output = Vec::new();
        append(resolved.transform(&instance, &memory), &mut output);
        assert_eq!(output, expected.as_bytes());
        let (resolved, s_requests) = resolve(
            SchematronForStreaming::compile(sch.clone_deep().unwrap()).unwrap(),
            &sch_modules,
        );
        let resolved = resolved.unwrap();
        let mut session = resolved.byte_validator();
        assert_eq!(session.push(input.as_bytes()).unwrap().count(), 0);
        assert_eq!(session.finish().unwrap().count(), 0);
        assert_eq!(
            x_requests,
            if topology == "chain" {
                width
            } else {
                width * 2
            }
        );
        assert_eq!(
            s_requests,
            if topology == "chain" {
                width
            } else {
                width + 1
            }
        );
        let depth = if topology == "chain" { width } else { 2 };
        println!(
            "compiler_topology kind={topology} components={components} depth_max={depth} xslt_requests={x_requests} schematron_requests={s_requests} distinct_locations={s_requests} xslt_checked=rejected_after_requests schematron_checked=accepted caller_delay_ns=0 payload=empty-reference-modules input_bytes_scope=base-program"
        );
        measure(
            &format!("xslt/{topology}/clone_plus_discovery"),
            components,
            xslt_source.len(),
            || Stylesheet::compile(xslt.clone_deep().unwrap()).unwrap(),
        );
        measure(
            &format!("xslt/{topology}/clone_plus_general_resume"),
            components,
            xslt_source.len(),
            || {
                resolve(
                    Stylesheet::compile(xslt.clone_deep().unwrap()).unwrap(),
                    &xslt_modules,
                )
            },
        );
        measure(
            &format!("xslt/{topology}/clone_plus_checked_resume_rejection"),
            components,
            xslt_source.len(),
            || {
                resolve(
                    StylesheetForStreaming::compile(xslt.clone_deep().unwrap()).unwrap(),
                    &xslt_modules,
                )
            },
        );
        measure(
            &format!("schematron/{topology}/clone_plus_discovery"),
            components,
            sch_source.len(),
            || Schematron::compile(sch.clone_deep().unwrap()).unwrap(),
        );
        measure(
            &format!("schematron/{topology}/clone_plus_general_resume"),
            components,
            sch_source.len(),
            || {
                resolve(
                    Schematron::compile(sch.clone_deep().unwrap()).unwrap(),
                    &sch_modules,
                )
            },
        );
        measure(
            &format!("schematron/{topology}/clone_plus_checked_resume"),
            components,
            sch_source.len(),
            || {
                resolve(
                    SchematronForStreaming::compile(sch.clone_deep().unwrap()).unwrap(),
                    &sch_modules,
                )
            },
        );
    }
}

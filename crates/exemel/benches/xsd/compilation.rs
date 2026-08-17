fn complete_without_references(
    step: CompilationStep<Schema, CompilationError>,
) -> Schema {
    match step {
        CompilationStep::Complete(schema) => schema,
        CompilationStep::Document(request) => {
            panic!(
                "benchmark schema has unexpected reference {:?}",
                request.location()
            )
        }
    }
}

fn schema() -> String {
    let mut s = String::from(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">"#);
    for i in 0..50 {
        s.push_str(&format!(
            r#"<xs:element name="t{i}"><xs:complexType><xs:sequence><xs:element name="f" type="xs:string"/></xs:sequence></xs:complexType></xs:element>"#
        ));
    }
    s.push_str("</xs:schema>");
    s
}

fn compile_and_validate(schema: &str, instance: &str) -> bool {
    Document::parse(StringEventReader::from_str(
        schema,
    ))
    .map_err(CompilationError::from)
    .and_then(Schema::compile)
    .map(complete_without_references)
    .is_ok_and(|compiled| {
        compiled
            .validate(
                &Document::parse(
                    StringEventReader::from_str(instance),
                )
                .expect("instance XML must parse"),
            )
            .expect("assessment completed")
            .into_result()
            .is_ok()
    })
}

// --- Compile-phase-only benchmarks (`exemel::xsd::Schema::compile`) --------------
//
// `exemel::xsd::Schema::compile` isolates schema compilation from instance validation, so these
// benches attribute cost to the compile phase alone. Their execution-only counterparts —
// `validate_precompiled*`, below — reuse a `Schema` across documents, so the pair brackets the
// cost of the `validate_*` benches above, which necessarily re-parse and re-compile the schema on
// every call.

/// A schema with `n` top-level elements, for compile size-scaling.
fn schema_n(n: usize) -> String {
    let mut s = String::from(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">"#);
    for i in 0..n {
        s.push_str(&format!(
            r#"<xs:element name="t{i}"><xs:complexType><xs:sequence><xs:element name="f" type="xs:string"/></xs:sequence></xs:complexType></xs:element>"#
        ));
    }
    s.push_str("</xs:schema>");
    s
}

consuming_benchmark!(
    COMPILE_SCHEMA,
    register_case_compile_schema,
    XSD_GROUP,
    "compile_schema",
    [compile(schema_n(50)),],
    fn compile_schema(xsd: String) -> usize {
        let model = Document::parse(
            StringEventReader::from_str(black_box(&xsd)),
        )
        .map_err(CompilationError::from)
        .and_then(Schema::compile)
        .map(complete_without_references)
        .unwrap();
        black_box(model);
        xsd.len()
    }
);

// Compile-phase size scaling: the same flat schema shape at 1x / 10x / 100x element counts.
consuming_benchmark!(
    COMPILE_SCALE,
    register_case_compile_scale,
    XSD_GROUP,
    "compile_scale",
    [x1(schema_n(10)), x10(schema_n(100)), x100(schema_n(1_000)),],
    fn compile_scale(xsd: String) -> usize {
        let model = Document::parse(
            StringEventReader::from_str(black_box(&xsd)),
        )
        .map_err(CompilationError::from)
        .and_then(Schema::compile)
        .map(complete_without_references)
        .unwrap();
        black_box(model);
        xsd.len()
    }
);

// --- Execution-only benchmarks (validate against an already-compiled schema) --------------------
//
// These are the counterpart of the compile-only benches above: the schema is compiled once in the
// setup function. These legacy owned-fixture cases include fixture destruction. The
// xsd_preparation/warm cases borrow their fixtures and isolate repeated validation.
// `validate` also parses both inputs, so its difference is not compilation cost alone.

/// A compiled schema plus a conforming instance, for the execution-only hot path.
fn precompiled_inputs() -> (Schema, Document) {
    let (schema, inst) = validation_inputs();
    let compiled = Document::parse(
        StringEventReader::from_str(&schema),
    )
    .map_err(CompilationError::from)
    .and_then(Schema::compile)
    .map(complete_without_references)
    .unwrap();
    (
        compiled,
        Document::parse(StringEventReader::from_str(&inst))
            .unwrap(),
    )
}

consuming_benchmark!(
    VALIDATE_PRECOMPILED,
    register_case_validate_precompiled,
    XSD_GROUP,
    "validate_precompiled",
    [validate(precompiled_inputs()),],
    fn validate_precompiled(inputs: (Schema, Document)) -> bool {
        let (compiled, inst) = inputs;
        black_box(&compiled)
            .validate(black_box(&inst))
            .expect("assessment completed")
            .into_result()
            .is_ok()
    }
);

/// A compiled schema plus `n` instances, for measuring amortization across documents.
fn precompiled_many(n: usize) -> (Schema, Vec<Document>) {
    let (compiled, inst) = precompiled_inputs();
    (
        compiled,
        (0..n).map(|_| inst.clone_deep().unwrap()).collect(),
    )
}

// Validating N documents against one compiled schema: cost should scale with N alone, since the
// schema is compiled once regardless.
consuming_benchmark!(
    VALIDATE_PRECOMPILED_SCALE,
    register_case_validate_precompiled_scale,
    XSD_GROUP,
    "validate_precompiled_scale",
    [
        x1(precompiled_many(1)),
        x10(precompiled_many(10)),
        x100(precompiled_many(100)),
        x1000(precompiled_many(1000)),
    ],
    fn validate_precompiled_scale(
        inputs: (Schema, Vec<Document>),
    ) -> usize {
        let (compiled, instances) = inputs;
        instances
            .iter()
            .filter(|inst| {
                black_box(&compiled)
                    .validate(black_box(*inst))
                    .expect("assessment completed")
                    .into_result()
                    .is_ok()
            })
            .count()
    }
);

// Per-element validation cost against document element count.
//
// Why this exists alongside two benchmarks that look similar:
//   * `validate_precompiled` compiles once but is FIXED-WIDTH (a single ~300-item document), so it
//     reports one point and cannot expose scaling.
//   * `validate_scale` varies document size but RECOMPILES the schema on every call, so compilation
//     dominates and swamps the per-element term.
// Neither can show per-element cost. This benchmark compiles ONE schema in the setup function (out
// of the measured region) and validates documents of INCREASING element count, so the per-element
// cost is readable as the slope across the ladder.
//
// The schema deliberately exercises the per-element validation paths:
//   * `item` carries a required attribute of a BUILT-IN simple type and children typed `xs:string`
//     and `xs:nonNegativeInteger` — element/attribute value validation against built-ins.
//   * `catalog` and `item` use `xs:sequence` content models, so each element's children are matched
//     against a compiled content model.
// Element count per item is 3 (`item` + `title` + `qty`) plus one attribute, so the ladder below
// validates roughly 3x that many elements.
fn precompiled_element_ladder(elements: usize) -> (Schema, String) {
    // Compiled ONCE here, in the setup argument — Gungraun does not measure the setup expression,
    // only the benchmark function body, so schema compilation stays out of the measured region.
    let (schema, _) = instance_n(0);
    let compiled = Document::parse(
        StringEventReader::from_str(&schema),
    )
    .map_err(CompilationError::from)
    .and_then(Schema::compile)
    .map(complete_without_references)
    .unwrap();
    let (_, inst) = instance_n(elements);
    (compiled, inst)
}

// Validate documents of increasing item count against ONE precompiled schema. The measured body
// touches only per-element validation, so the instruction/allocation delta across e250 -> e500 ->
// e1000 is the per-element cost.
consuming_benchmark!(
    VALIDATE_PRECOMPILED_ELEMENT_SCALE,
    register_case_validate_precompiled_element_scale,
    XSD_GROUP,
    "validate_precompiled_element_scale",
    [
        e250(precompiled_element_ladder(250)),
        e500(precompiled_element_ladder(500)),
        e1000(precompiled_element_ladder(1_000)),
    ],
    fn validate_precompiled_element_scale(inputs: (Schema, String)) -> bool {
        let (compiled, inst) = inputs;
        let ok = black_box(&compiled)
            .validate(
                &Document::parse(
                    StringEventReader::from_str(black_box(&inst)),
                )
                .expect("instance XML must parse"),
            )
            .expect("assessment completed")
            .into_result()
            .is_ok();
        assert!(ok, "benchmark document must validate successfully");
        ok
    }
);

/// A two-document schema (`xs:import`) exercising the multi-document compile path.
fn import_inputs() -> (String, String) {
    let imported = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:i="urn:imported" targetNamespace="urn:imported" elementFormDefault="qualified">
        <xs:complexType name="Widget"><xs:sequence>
          <xs:element name="label" type="xs:string"/>
        </xs:sequence></xs:complexType></xs:schema>"#,
    );
    let main = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:i="urn:imported" targetNamespace="urn:main" elementFormDefault="qualified">
        <xs:import namespace="urn:imported" schemaLocation="imported.xsd"/>
        <xs:element name="root"><xs:complexType><xs:sequence>
          <xs:element name="w" type="i:Widget" maxOccurs="unbounded"/>
        </xs:sequence></xs:complexType></xs:element></xs:schema>"#,
    );
    (main, imported)
}

consuming_benchmark!(
    COMPILE_IMPORT,
    register_case_compile_import,
    XSD_GROUP,
    "compile_import",
    [import(import_inputs()),],
    fn compile_import(inputs: (String, String)) -> usize {
        let (main, imported) = inputs;
        let mut step = Document::parse(
            StringEventReader::from_str(black_box(&main)),
        )
        .map_err(CompilationError::from)
        .and_then(Schema::compile)
        .unwrap();
        let model = loop {
            let request = match step {
                CompilationStep::Document(request) => request,
                CompilationStep::Complete(schema) => break schema,
            };
            let answer = (request.location() == "imported.xsd")
                .then_some(imported.as_str())
                .map(|xml| {
                    Document::parse(
                        StringEventReader::from_str(xml),
                    )
                })
                .transpose();
            step = match answer {
                Ok(Some(doc)) => request.provide(doc),
                Ok(None) => request.unavailable(),
                Err(error) => request.fail(error),
            }
            .unwrap();
        };
        black_box(model);
        main.len()
    }
);

/// A two-document schema (`xs:include`, same namespace) exercising the include path.
fn include_inputs() -> (String, String) {
    let included = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:complexType name="Widget"><xs:sequence>
          <xs:element name="label" type="xs:string"/>
        </xs:sequence></xs:complexType></xs:schema>"#,
    );
    let main = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:include schemaLocation="included.xsd"/>
        <xs:element name="root"><xs:complexType><xs:sequence>
          <xs:element name="w" type="Widget" maxOccurs="unbounded"/>
        </xs:sequence></xs:complexType></xs:element></xs:schema>"#,
    );
    (main, included)
}

consuming_benchmark!(
    COMPILE_INCLUDE,
    register_case_compile_include,
    XSD_GROUP,
    "compile_include",
    [include(include_inputs()),],
    fn compile_include(inputs: (String, String)) -> usize {
        let (main, included) = inputs;
        let mut step = Document::parse(
            StringEventReader::from_str(black_box(&main)),
        )
        .map_err(CompilationError::from)
        .and_then(Schema::compile)
        .unwrap();
        let model = loop {
            let request = match step {
                CompilationStep::Document(request) => request,
                CompilationStep::Complete(schema) => break schema,
            };
            let answer = (request.location() == "included.xsd")
                .then_some(included.as_str())
                .map(|xml| {
                    Document::parse(
                        StringEventReader::from_str(xml),
                    )
                })
                .transpose();
            step = match answer {
                Ok(Some(doc)) => request.provide(doc),
                Ok(None) => request.unavailable(),
                Err(error) => request.fail(error),
            }
            .unwrap();
        };
        black_box(model);
        main.len()
    }
);

struct SchemaCorpus {
    main: String,
    documents: HashMap<String, String>,
}

fn schema_module(body: &str) -> String {
    format!(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">{body}</xs:schema>"#)
}

fn schema_chain(modules: usize) -> SchemaCorpus {
    assert!(modules >= 2);
    let mut documents = HashMap::with_capacity(modules - 1);
    for index in 1..modules {
        let include = if index + 1 < modules {
            format!(r#"<xs:include schemaLocation="module-{}.xsd"/>"#, index + 1)
        } else {
            String::new()
        };
        documents.insert(
            format!("module-{index}.xsd"),
            schema_module(&format!(
                r#"{include}<xs:simpleType name="T{index}"><xs:restriction base="xs:string"/></xs:simpleType>"#
            )),
        );
    }
    SchemaCorpus {
        main: schema_module(
            r#"<xs:include schemaLocation="module-1.xsd"/><xs:element name="root" type="xs:string"/>"#,
        ),
        documents,
    }
}

fn shared_schema_fan_in(modules: usize) -> SchemaCorpus {
    assert!(modules >= 3);
    let leaves = modules - 2;
    let mut main_body = String::new();
    let mut documents = HashMap::with_capacity(modules - 1);
    for index in 0..leaves {
        main_body.push_str(&format!(
            r#"<xs:include schemaLocation="leaf-{index}.xsd"/>"#
        ));
        documents.insert(
            format!("leaf-{index}.xsd"),
            schema_module(&format!(
                r#"<xs:include schemaLocation="shared.xsd"/><xs:simpleType name="Leaf{index}"><xs:restriction base="xs:string"/></xs:simpleType>"#
            )),
        );
    }
    main_body.push_str(r#"<xs:element name="root" type="xs:string"/>"#);
    documents.insert(
        "shared.xsd".to_string(),
        schema_module(
            r#"<xs:simpleType name="Shared"><xs:restriction base="xs:string"/></xs:simpleType>"#,
        ),
    );
    SchemaCorpus {
        main: schema_module(&main_body),
        documents,
    }
}

fn compile_corpus(corpus: SchemaCorpus) -> usize {
    let SchemaCorpus { main, documents } = corpus;
    let mut step = Document::parse(
        StringEventReader::from_str(black_box(&main)),
    )
    .map_err(CompilationError::from)
    .and_then(Schema::compile)
    .unwrap();
    let model = loop {
        let request = match step {
            CompilationStep::Document(request) => request,
            CompilationStep::Complete(schema) => break schema,
        };
        let answer = documents
            .get(request.location())
            .map(|xml| {
                Document::parse(StringEventReader::from_str(
                    xml.as_ref(),
                ))
            })
            .transpose();
        step = match answer {
            Ok(Some(doc)) => request.provide(doc),
            Ok(None) => request.unavailable(),
            Err(error) => request.fail(error),
        }
        .unwrap();
    };
    black_box(model);
    main.len()
}

consuming_benchmark!(
    COMPILE_SCHEMA_CHAIN_SCALE,
    register_case_compile_schema_chain_scale,
    XSD_GROUP,
    "compile_schema_chain_scale",
    [
        modules10(schema_chain(10)),
        modules30(schema_chain(30)),
        modules100(schema_chain(100)),
    ],
    fn compile_schema_chain_scale(corpus: SchemaCorpus) -> usize {
        compile_corpus(corpus)
    }
);

consuming_benchmark!(
    COMPILE_SHARED_SCHEMA_FAN_IN_SCALE,
    register_case_compile_shared_schema_fan_in_scale,
    XSD_GROUP,
    "compile_shared_schema_fan_in_scale",
    [
        modules10(shared_schema_fan_in(10)),
        modules30(shared_schema_fan_in(30)),
        modules100(shared_schema_fan_in(100)),
    ],
    fn compile_shared_schema_fan_in_scale(corpus: SchemaCorpus) -> usize {
        compile_corpus(corpus)
    }
);

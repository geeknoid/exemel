struct ChunkedSource {
    bytes: Vec<u8>,
    position: usize,
}

impl ChunkedSource {
    fn new(xml: String) -> Self {
        Self {
            bytes: xml.into_bytes(),
            position: 0,
        }
    }
}

impl Read for ChunkedSource {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let remaining = &self.bytes[self.position..];
        let count = remaining.len().min(READER_CHUNK_SIZE).min(buf.len());
        buf[..count].copy_from_slice(&remaining[..count]);
        self.position += count;
        Ok(count)
    }
}

consuming_benchmark!(
    GENERATE,
    register_case_generate,
    XSD_GROUP,
    "generate",
    [codegen(schema()),],
    fn generate(xsd: String) -> usize {
        Document::parse(StringEventReader::from_str(
            black_box(&xsd),
        ))
        .and_then(|doc| xsd::generate(&doc))
        .unwrap()
        .source
        .len()
    }
);

/// A schema + a conforming instance for the validation hot path.
fn validation_inputs() -> (String, String) {
    let schema = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:element name="catalog"><xs:complexType><xs:sequence>
          <xs:element name="item" maxOccurs="unbounded"><xs:complexType><xs:sequence>
            <xs:element name="title" type="xs:string"/>
            <xs:element name="qty" type="xs:nonNegativeInteger"/>
          </xs:sequence><xs:attribute name="sku" type="xs:string" use="required"/></xs:complexType></xs:element>
        </xs:sequence></xs:complexType></xs:element></xs:schema>"#,
    );
    let mut inst = String::from("<catalog>");
    for i in 0..300 {
        inst.push_str(&format!(
            "<item sku=\"S{i}\"><title>Item {i}</title><qty>{i}</qty></item>"
        ));
    }
    inst.push_str("</catalog>");
    (schema, inst)
}

consuming_benchmark!(
    VALIDATE,
    register_case_validate,
    XSD_GROUP,
    "validate",
    [validate(validation_inputs()),],
    fn validate(inputs: (String, String)) -> bool {
        let (schema, inst) = inputs;
        compile_and_validate(black_box(&schema), black_box(&inst))
    }
);

consuming_benchmark!(
    VALIDATE_READER_WITH_RESOLVER,
    register_case_validate_reader,
    XSD_GROUP,
    "validate_reader",
    [reader(int_inputs()),],
    fn validate_reader(inputs: (String, String)) -> bool {
        let (schema, inst) = inputs;
        let compiled = Document::parse(
            StringEventReader::from_str(black_box(&schema)),
        )
        .map_err(CompilationError::from)
        .and_then(Schema::compile)
        .map(complete_without_references)
        .unwrap();
        let mut source = ChunkedSource::new(black_box(inst));
        let mut parser = ByteParser::new().unwrap();
        let mut buffer = [0; READER_CHUNK_SIZE];
        loop {
            let count = source.read(&mut buffer).unwrap();
            if count == 0 {
                break;
            }
            assert!(parser.push(&buffer[..count]).unwrap().next_item().is_none());
        }
        let ParserItem::Complete(document) =
            parser.finish().unwrap().next_item().unwrap().unwrap()
        else {
            panic!("benchmark input has no external resources")
        };
        let result = black_box(&compiled)
            .validate(&document)
            .expect("assessment completed")
            .into_result();
        black_box(result).is_ok()
    }
);

fn builtin_element_cache_inputs(declarations: usize) -> (Schema, String) {
    let mut schema = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="root"><xs:complexType><xs:sequence>"#,
    );
    let mut instance = String::from("<root>");
    for index in 0..declarations {
        schema.push_str(&format!(
            r#"<xs:element name="e{index}" type="xs:string"/>"#
        ));
        instance.push_str(&format!("<e{index}>v</e{index}>"));
    }
    schema.push_str("</xs:sequence></xs:complexType></xs:element></xs:schema>");
    instance.push_str("</root>");
    (
        Document::parse(StringEventReader::from_str(
            &schema,
        ))
        .map_err(CompilationError::from)
        .and_then(Schema::compile)
        .map(complete_without_references)
        .unwrap(),
        instance,
    )
}

consuming_benchmark!(
    VALIDATE_BUILTIN_ELEMENT_CACHE_SCALE,
    register_case_validate_builtin_element_cache_scale,
    XSD_GROUP,
    "validate_builtin_element_cache_scale",
    [
        types10(builtin_element_cache_inputs(10)),
        types100(builtin_element_cache_inputs(100)),
        types500(builtin_element_cache_inputs(500)),
    ],
    fn validate_builtin_element_cache_scale(inputs: (Schema, String)) -> bool {
        let (compiled, instance) = inputs;
        let valid = black_box(&compiled)
            .validate(
                &Document::parse(
                    StringEventReader::from_str(black_box(&instance)),
                )
                .expect("instance XML must parse"),
            )
            .expect("assessment completed")
            .into_result()
            .is_ok();
        assert!(valid, "built-in element cache benchmark must validate");
        valid
    }
);

fn builtin_attribute_cache_inputs(declarations: usize) -> (Schema, String) {
    let mut schema = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="root"><xs:complexType>"#,
    );
    let mut instance = String::from("<root");
    for index in 0..declarations {
        schema.push_str(&format!(
            r#"<xs:attribute name="a{index}" type="xs:string" use="required"/>"#
        ));
        instance.push_str(&format!(r#" a{index}="v""#));
    }
    schema.push_str("</xs:complexType></xs:element></xs:schema>");
    instance.push_str("/>");
    (
        Document::parse(StringEventReader::from_str(
            &schema,
        ))
        .map_err(CompilationError::from)
        .and_then(Schema::compile)
        .map(complete_without_references)
        .unwrap(),
        instance,
    )
}

consuming_benchmark!(
    VALIDATE_BUILTIN_ATTRIBUTE_CACHE_SCALE,
    register_case_validate_builtin_attribute_cache_scale,
    XSD_GROUP,
    "validate_builtin_attribute_cache_scale",
    [
        types10(builtin_attribute_cache_inputs(10)),
        types100(builtin_attribute_cache_inputs(100)),
        types500(builtin_attribute_cache_inputs(500)),
    ],
    fn validate_builtin_attribute_cache_scale(inputs: (Schema, String)) -> bool {
        let (compiled, instance) = inputs;
        let valid = black_box(&compiled)
            .validate(
                &Document::parse(
                    StringEventReader::from_str(black_box(&instance)),
                )
                .expect("instance XML must parse"),
            )
            .expect("assessment completed")
            .into_result()
            .is_ok();
        assert!(valid, "built-in attribute cache benchmark must validate");
        valid
    }
);

fn named_type_lookup_inputs(types: usize) -> (Schema, String) {
    let mut schema = String::from(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">"#);
    schema
        .push_str(r#"<xs:simpleType name="T0"><xs:restriction base="xs:string"/></xs:simpleType>"#);
    for index in 1..types {
        schema.push_str(&format!(
            r#"<xs:simpleType name="T{index}"><xs:restriction base="T0"/></xs:simpleType>"#
        ));
    }
    schema.push_str(
        r#"<xs:element name="rows"><xs:complexType><xs:sequence><xs:element name="row" type="T0" maxOccurs="unbounded"/></xs:sequence></xs:complexType></xs:element></xs:schema>"#,
    );
    let mut instance =
        String::from(r#"<rows xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#);
    for index in 0..types {
        instance.push_str(&format!(r#"<row xsi:type="T{index}">value</row>"#));
    }
    instance.push_str("</rows>");
    (
        Document::parse(StringEventReader::from_str(
            &schema,
        ))
        .map_err(CompilationError::from)
        .and_then(Schema::compile)
        .map(complete_without_references)
        .unwrap(),
        instance,
    )
}

consuming_benchmark!(
    VALIDATE_NAMED_TYPE_LOOKUP_SCALE,
    register_case_validate_named_type_lookup_scale,
    XSD_GROUP,
    "validate_named_type_lookup_scale",
    [
        types10(named_type_lookup_inputs(10)),
        types100(named_type_lookup_inputs(100)),
        types1000(named_type_lookup_inputs(1_000)),
    ],
    fn validate_named_type_lookup_scale(inputs: (Schema, String)) -> bool {
        let (compiled, instance) = inputs;
        let valid = black_box(&compiled)
            .validate(
                &Document::parse(
                    StringEventReader::from_str(black_box(&instance)),
                )
                .expect("instance XML must parse"),
            )
            .expect("assessment completed")
            .into_result()
            .is_ok();
        assert!(valid, "schema name-table benchmark must validate");
        valid
    }
);

fn psvi_inputs(nodes: usize) -> (Schema, Document) {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:element name="rows"><xs:complexType><xs:sequence>
          <xs:element name="row" maxOccurs="unbounded"><xs:complexType>
            <xs:attribute name="value" type="xs:string" use="required"/>
          </xs:complexType></xs:element>
        </xs:sequence></xs:complexType></xs:element></xs:schema>"#;
    let mut instance = String::from("<rows>");
    for index in 0..nodes {
        instance.push_str(&format!(r#"<row value="{index}"/>"#));
    }
    instance.push_str("</rows>");
    (
        Document::parse(StringEventReader::from_str(
            schema,
        ))
        .map_err(CompilationError::from)
        .and_then(Schema::compile)
        .map(complete_without_references)
        .unwrap(),
        Document::parse(StringEventReader::from_str(
            &instance,
        ))
        .unwrap(),
    )
}

consuming_benchmark!(
    VALIDATE_PSVI_SCALE,
    register_case_validate_psvi_scale,
    XSD_GROUP,
    "validate_psvi_scale",
    [
        nodes100(psvi_inputs(100)),
        nodes1000(psvi_inputs(1_000)),
        nodes10000(psvi_inputs(10_000)),
    ],
    fn validate_psvi_scale(inputs: (Schema, Document)) -> usize {
        let (compiled, document) = inputs;
        let psvi = black_box(&compiled)
            .validate_psvi(black_box(&document))
            .expect("assessment completed")
            .into_result()
            .unwrap();
        usize::from(
            black_box(psvi)
                .element_type(document.document_element_handle().unwrap())
                .is_some(),
        )
    }
);

// --- Instance-size scaling ------------------------------------------------------------------------

/// The `validate_inputs`-shaped schema with `n` `<item>` instances, for instance-size scaling.
fn instance_n(n: usize) -> (String, String) {
    let schema = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:element name="catalog"><xs:complexType><xs:sequence>
          <xs:element name="item" maxOccurs="unbounded"><xs:complexType><xs:sequence>
            <xs:element name="title" type="xs:string"/>
            <xs:element name="qty" type="xs:nonNegativeInteger"/>
          </xs:sequence><xs:attribute name="sku" type="xs:string" use="required"/></xs:complexType></xs:element>
        </xs:sequence></xs:complexType></xs:element></xs:schema>"#,
    );
    let mut inst = String::from("<catalog>");
    for i in 0..n {
        inst.push_str(&format!(
            "<item sku=\"S{i}\"><title>Item {i}</title><qty>{i}</qty></item>"
        ));
    }
    inst.push_str("</catalog>");
    (schema, inst)
}

// Instance-size scaling: the same flat catalog shape at 1x / 10x / 100x item counts.
consuming_benchmark!(
    VALIDATE_SCALE,
    register_case_validate_scale,
    XSD_GROUP,
    "validate_scale",
    [
        x1(instance_n(100)),
        x10(instance_n(1_000)),
        x100(instance_n(10_000)),
    ],
    fn validate_scale(inputs: (String, String)) -> bool {
        let (schema, inst) = inputs;
        compile_and_validate(black_box(&schema), black_box(&inst))
    }
);

/// A pattern-facet schema exercising the compiled Thompson-NFA `pattern` engine over many values.
fn pattern_inputs() -> (String, String) {
    let schema = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:element name="codes"><xs:complexType><xs:sequence>
          <xs:element name="c" maxOccurs="unbounded"><xs:simpleType><xs:restriction base="xs:string">
            <xs:pattern value="[A-Z]{2}-[0-9]{3,5}(\.[a-z]+)?"/>
          </xs:restriction></xs:simpleType></xs:element>
        </xs:sequence></xs:complexType></xs:element></xs:schema>"#,
    );
    let mut inst = String::from("<codes>");
    for i in 0..300 {
        inst.push_str(&format!("<c>AB-{i:05}.foo</c>"));
    }
    inst.push_str("</codes>");
    (schema, inst)
}

consuming_benchmark!(
    VALIDATE_PATTERN,
    register_case_validate_pattern,
    XSD_GROUP,
    "validate_pattern",
    [pattern(pattern_inputs()),],
    fn validate_pattern(inputs: (String, String)) -> bool {
        let (schema, inst) = inputs;
        compile_and_validate(black_box(&schema), black_box(&inst))
    }
);

// Non-linear pattern facets (a bounded repeat and an alternation) over a prepared schema, so the
// state-set simulation is measured without schema compilation.
prepared_benchmark!(
    VALIDATE_PREPARED_PATTERN,
    register_case_validate_prepared_pattern,
    XSD_GROUP,
    "validate_prepared_pattern",
    [
        bounded_64(pattern_inputs::PatternInputs::with_values(
            "bounded", 7, "ascii", 64
        )),
        bounded_512(pattern_inputs::PatternInputs::with_values(
            "bounded", 7, "ascii", 512
        )),
        bounded_2048(pattern_inputs::PatternInputs::with_values(
            "bounded", 7, "ascii", 2_048
        )),
        alternation_64(pattern_inputs::PatternInputs::with_values(
            "alternation",
            8,
            "ascii",
            64
        )),
        alternation_512(pattern_inputs::PatternInputs::with_values(
            "alternation",
            8,
            "ascii",
            512
        )),
        alternation_2048(pattern_inputs::PatternInputs::with_values(
            "alternation",
            8,
            "ascii",
            2_048
        )),
    ],
    fn validate_prepared_pattern(input: &pattern_inputs::PatternInputs) -> usize {
        black_box(input.run())
    }
);

// 1,000 one-record documents over one prepared schema and one workspace, with 1, 8, 9, or 16
// distinct non-linear patterns and 1 or 16 values of each pattern in every document. The values
// rotate through the patterns, so per-document and per-pattern matcher state shows in the rows.
prepared_benchmark!(
    VALIDATE_PREPARED_PATTERN_DOCUMENTS,
    register_case_validate_prepared_pattern_documents,
    XSD_GROUP,
    "validate_prepared_pattern_documents",
    [
        k1_v1(PatternDocumentInputs::new(1, 1)),
        k8_v1(PatternDocumentInputs::new(8, 1)),
        k9_v1(PatternDocumentInputs::new(9, 1)),
        k16_v1(PatternDocumentInputs::new(16, 1)),
        k1_v16(PatternDocumentInputs::new(1, 16)),
        k8_v16(PatternDocumentInputs::new(8, 16)),
        k9_v16(PatternDocumentInputs::new(9, 16)),
        k16_v16(PatternDocumentInputs::new(16, 16)),
    ],
    fn validate_prepared_pattern_documents(input: &PatternDocumentInputs) -> usize {
        black_box(input.run())
    }
);

/// A schema and instance dominated by **bounded** integer types.
///
/// `validation_inputs` uses `xs:nonNegativeInteger`, which is a pure byte scan, so it exercises
/// none of the types carrying a range check. Values are spread across each type's range rather
/// than kept small, so a numeric representation that is cheap only for small magnitudes cannot
/// flatter itself here. The allocation counterpart is the `validate_schema`/`ints` row emitted by
/// `exemel`'s `memory` bench, over this same shape.
fn int_inputs() -> (String, String) {
    let schema = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:element name="samples"><xs:complexType><xs:sequence>
          <xs:element name="s" maxOccurs="unbounded"><xs:complexType>
            <xs:attribute name="i" type="xs:int" use="required"/>
            <xs:attribute name="sh" type="xs:short" use="required"/>
            <xs:attribute name="b" type="xs:byte" use="required"/>
            <xs:attribute name="ui" type="xs:unsignedInt" use="required"/>
          </xs:complexType></xs:element>
        </xs:sequence></xs:complexType></xs:element></xs:schema>"#,
    );
    let mut inst = String::from("<samples>");
    for i in 0..2_000i64 {
        inst.push_str(&format!(
            "<s i=\"{}\" sh=\"{}\" b=\"{}\" ui=\"{}\"/>",
            i * 1_000 - 1_000_000,
            i % 32_000 - 16_000,
            i % 127 - 63,
            i * 2
        ));
    }
    inst.push_str("</samples>");
    (schema, inst)
}

consuming_benchmark!(
    VALIDATE_BOUNDED_INTS,
    register_case_validate_bounded_ints,
    XSD_GROUP,
    "validate_bounded_ints",
    [ints(int_inputs()),],
    fn validate_bounded_ints(inputs: (String, String)) -> bool {
        let (schema, inst) = inputs;
        compile_and_validate(black_box(&schema), black_box(&inst))
    }
);

// --- Simple-type variety benchmarks (atomic / list / union) -------------------------------------

/// A `list` simple type (whitespace-separated `xs:integer` tokens) over many instances.
fn list_type_inputs() -> (String, String) {
    let schema = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:simpleType name="IntList"><xs:list itemType="xs:integer"/></xs:simpleType>
        <xs:element name="rows"><xs:complexType><xs:sequence>
          <xs:element name="row" type="IntList" maxOccurs="unbounded"/>
        </xs:sequence></xs:complexType></xs:element></xs:schema>"#,
    );
    let mut inst = String::from("<rows>");
    for i in 0..300 {
        inst.push_str(&format!("<row>{i} {} {}</row>", i + 1, i + 2));
    }
    inst.push_str("</rows>");
    (schema, inst)
}

consuming_benchmark!(
    VALIDATE_LIST_TYPE,
    register_case_validate_list_type,
    XSD_GROUP,
    "validate_list_type",
    [list_type(list_type_inputs()),],
    fn validate_list_type(inputs: (String, String)) -> bool {
        let (schema, inst) = inputs;
        compile_and_validate(black_box(&schema), black_box(&inst))
    }
);

/// A `union` simple type (integer or a restricted token) over many instances.
fn union_type_inputs() -> (String, String) {
    let schema = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:simpleType name="Tag"><xs:restriction base="xs:string">
          <xs:enumeration value="lo"/><xs:enumeration value="hi"/>
        </xs:restriction></xs:simpleType>
        <xs:simpleType name="IntOrTag"><xs:union memberTypes="xs:integer Tag"/></xs:simpleType>
        <xs:element name="rows"><xs:complexType><xs:sequence>
          <xs:element name="row" type="IntOrTag" maxOccurs="unbounded"/>
        </xs:sequence></xs:complexType></xs:element></xs:schema>"#,
    );
    let mut inst = String::from("<rows>");
    for i in 0..300 {
        let v = if i % 2 == 0 {
            i.to_string()
        } else {
            "hi".to_string()
        };
        inst.push_str(&format!("<row>{v}</row>"));
    }
    inst.push_str("</rows>");
    (schema, inst)
}

consuming_benchmark!(
    VALIDATE_UNION_TYPE,
    register_case_validate_union_type,
    XSD_GROUP,
    "validate_union_type",
    [union_type(union_type_inputs()),],
    fn validate_union_type(inputs: (String, String)) -> bool {
        let (schema, inst) = inputs;
        compile_and_validate(black_box(&schema), black_box(&inst))
    }
);

// --- Facet-family benchmarks (length / bounds / whiteSpace / totalDigits) ------------------------

/// `length`/`minLength`/`maxLength` facets over many string instances.
fn length_facet_inputs() -> (String, String) {
    let schema = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:element name="codes"><xs:complexType><xs:sequence>
          <xs:element name="c" maxOccurs="unbounded"><xs:simpleType><xs:restriction base="xs:string">
            <xs:minLength value="4"/><xs:maxLength value="8"/>
          </xs:restriction></xs:simpleType></xs:element>
        </xs:sequence></xs:complexType></xs:element></xs:schema>"#,
    );
    let mut inst = String::from("<codes>");
    for i in 0..300 {
        inst.push_str(&format!("<c>C{i:05}</c>"));
    }
    inst.push_str("</codes>");
    (schema, inst)
}

consuming_benchmark!(
    VALIDATE_LENGTH_FACET,
    register_case_validate_length_facet,
    XSD_GROUP,
    "validate_length_facet",
    [length_facet(length_facet_inputs()),],
    fn validate_length_facet(inputs: (String, String)) -> bool {
        let (schema, inst) = inputs;
        compile_and_validate(black_box(&schema), black_box(&inst))
    }
);

/// `minInclusive`/`maxInclusive` bounds facets over many numeric instances.
fn bounds_facet_inputs() -> (String, String) {
    let schema = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:element name="scores"><xs:complexType><xs:sequence>
          <xs:element name="s" maxOccurs="unbounded"><xs:simpleType><xs:restriction base="xs:integer">
            <xs:minInclusive value="0"/><xs:maxInclusive value="1000"/>
          </xs:restriction></xs:simpleType></xs:element>
        </xs:sequence></xs:complexType></xs:element></xs:schema>"#,
    );
    let mut inst = String::from("<scores>");
    for i in 0..300 {
        inst.push_str(&format!("<s>{}</s>", i % 1000));
    }
    inst.push_str("</scores>");
    (schema, inst)
}

consuming_benchmark!(
    VALIDATE_BOUNDS_FACET,
    register_case_validate_bounds_facet,
    XSD_GROUP,
    "validate_bounds_facet",
    [bounds_facet(bounds_facet_inputs()),],
    fn validate_bounds_facet(inputs: (String, String)) -> bool {
        let (schema, inst) = inputs;
        compile_and_validate(black_box(&schema), black_box(&inst))
    }
);

/// `whiteSpace="collapse"` normalization over many padded-string instances.
fn whitespace_facet_inputs() -> (String, String) {
    let schema = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:element name="rows"><xs:complexType><xs:sequence>
          <xs:element name="r" maxOccurs="unbounded"><xs:simpleType><xs:restriction base="xs:string">
            <xs:whiteSpace value="collapse"/>
          </xs:restriction></xs:simpleType></xs:element>
        </xs:sequence></xs:complexType></xs:element></xs:schema>"#,
    );
    let mut inst = String::from("<rows>");
    for i in 0..300 {
        inst.push_str(&format!("<r>  padded   value {i}   </r>"));
    }
    inst.push_str("</rows>");
    (schema, inst)
}

consuming_benchmark!(
    VALIDATE_WHITESPACE_FACET,
    register_case_validate_whitespace_facet,
    XSD_GROUP,
    "validate_whitespace_facet",
    [whitespace_facet(whitespace_facet_inputs()),],
    fn validate_whitespace_facet(inputs: (String, String)) -> bool {
        let (schema, inst) = inputs;
        compile_and_validate(black_box(&schema), black_box(&inst))
    }
);

/// `totalDigits`/`fractionDigits` facets over many decimal instances.
fn total_digits_facet_inputs() -> (String, String) {
    let schema = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:element name="amounts"><xs:complexType><xs:sequence>
          <xs:element name="a" maxOccurs="unbounded"><xs:simpleType><xs:restriction base="xs:decimal">
            <xs:totalDigits value="6"/><xs:fractionDigits value="2"/>
          </xs:restriction></xs:simpleType></xs:element>
        </xs:sequence></xs:complexType></xs:element></xs:schema>"#,
    );
    let mut inst = String::from("<amounts>");
    for i in 0..300 {
        inst.push_str(&format!("<a>{}.{:02}</a>", i % 1000, i % 100));
    }
    inst.push_str("</amounts>");
    (schema, inst)
}

consuming_benchmark!(
    VALIDATE_TOTAL_DIGITS_FACET,
    register_case_validate_total_digits_facet,
    XSD_GROUP,
    "validate_total_digits_facet",
    [total_digits_facet(total_digits_facet_inputs()),],
    fn validate_total_digits_facet(inputs: (String, String)) -> bool {
        let (schema, inst) = inputs;
        compile_and_validate(black_box(&schema), black_box(&inst))
    }
);

// --- Datatype value parsing and canonicalization -------------------------------------------------

/// Instances exercising `xs:date`, `xs:duration`, `xs:decimal`, and `xs:QName` value-space parsing
/// and canonicalization, all in a single record so one bench covers the datatype family.
fn datatype_inputs() -> (String, String) {
    let schema = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:element name="events"><xs:complexType><xs:sequence>
          <xs:element name="e" maxOccurs="unbounded"><xs:complexType>
            <xs:sequence>
              <xs:element name="when" type="xs:date"/>
              <xs:element name="length" type="xs:duration"/>
              <xs:element name="amount" type="xs:decimal"/>
              <xs:element name="kind" type="xs:QName"/>
            </xs:sequence>
          </xs:complexType></xs:element>
        </xs:sequence></xs:complexType></xs:element></xs:schema>"#,
    );
    let mut inst = String::from(r#"<events xmlns:t="urn:t">"#);
    for i in 0..300 {
        let day = 1 + (i % 28);
        inst.push_str(&format!(
            "<e><when>2024-01-{day:02}</when><length>P{}DT{}H</length><amount>{}.{:02}</amount><kind>t:k{}</kind></e>",
            i % 30,
            i % 24,
            i,
            i % 100,
            i % 5
        ));
    }
    inst.push_str("</events>");
    (schema, inst)
}

consuming_benchmark!(
    VALIDATE_DATATYPES,
    register_case_validate_datatypes,
    XSD_GROUP,
    "validate_datatypes",
    [datatypes(datatype_inputs()),],
    fn validate_datatypes(inputs: (String, String)) -> bool {
        let (schema, inst) = inputs;
        compile_and_validate(black_box(&schema), black_box(&inst))
    }
);

fn nested_union_inputs(depth: usize) -> (Schema, String) {
    let mut schema = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
           <xs:simpleType name="u0"><xs:restriction base="xs:int"/></xs:simpleType>"#,
    );
    for level in 1..=depth {
        schema.push_str(&format!(
            r#"<xs:simpleType name="u{level}"><xs:union memberTypes="u{} u{}"/></xs:simpleType>"#,
            level - 1,
            level - 1
        ));
    }
    schema.push_str(&format!(
        r#"<xs:element name="v" type="u{depth}"/></xs:schema>"#
    ));
    (
        Document::parse(StringEventReader::from_str(
            &schema,
        ))
        .map_err(CompilationError::from)
        .and_then(Schema::compile)
        .map(complete_without_references)
        .unwrap(),
        "<v>not-an-int</v>".to_string(),
    )
}

consuming_benchmark!(
    VALIDATE_NESTED_UNION_MEMO,
    register_case_validate_nested_union_memo,
    XSD_GROUP,
    "validate_nested_union_memo",
    [depth22(nested_union_inputs(22)),],
    fn validate_nested_union_memo(inputs: (Schema, String)) -> bool {
        let (compiled, instance) = inputs;
        let rejected = black_box(&compiled)
            .validate(
                &Document::parse(
                    StringEventReader::from_str(black_box(&instance)),
                )
                .expect("instance XML must parse"),
            )
            .expect("assessment completed")
            .into_result()
            .is_err();
        assert!(rejected, "nested-union benchmark value must be rejected");
        rejected
    }
);

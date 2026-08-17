/// `xs:key` + `xs:keyref` (a foreign-key-style reference) over many instances.
fn keyref_inputs() -> (String, String) {
    let schema = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:element name="doc"><xs:complexType><xs:sequence>
          <xs:element name="departments"><xs:complexType><xs:sequence>
            <xs:element name="dept" maxOccurs="unbounded"><xs:complexType>
              <xs:attribute name="id" type="xs:string"/>
            </xs:complexType></xs:element>
          </xs:sequence></xs:complexType></xs:element>
          <xs:element name="employees"><xs:complexType><xs:sequence>
            <xs:element name="emp" maxOccurs="unbounded"><xs:complexType>
              <xs:attribute name="dept" type="xs:string"/>
            </xs:complexType></xs:element>
          </xs:sequence></xs:complexType></xs:element>
        </xs:sequence></xs:complexType>
        <xs:key name="deptId"><xs:selector xpath="departments/dept"/><xs:field xpath="@id"/></xs:key>
        <xs:keyref name="empDept" refer="deptId">
          <xs:selector xpath="employees/emp"/><xs:field xpath="@dept"/>
        </xs:keyref></xs:element></xs:schema>"#,
    );
    let n = 60;
    let mut inst = String::from("<doc><departments>");
    for i in 0..n {
        inst.push_str(&format!("<dept id=\"D{i}\"/>"));
    }
    inst.push_str("</departments><employees>");
    for i in 0..300 {
        inst.push_str(&format!("<emp dept=\"D{}\"/>", i % n));
    }
    inst.push_str("</employees></doc>");
    (schema, inst)
}

/// A key and a keyref declared on a repeated `group` element, so each of the 200 groups is its own
/// identity-constraint scope with 3 keys and 5 references.
fn keyref_scope_inputs() -> (String, String) {
    let schema = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:element name="doc"><xs:complexType><xs:sequence>
          <xs:element name="group" maxOccurs="unbounded">
            <xs:complexType><xs:sequence>
              <xs:element name="dept" maxOccurs="unbounded"><xs:complexType>
                <xs:attribute name="id" type="xs:string"/>
              </xs:complexType></xs:element>
              <xs:element name="emp" maxOccurs="unbounded"><xs:complexType>
                <xs:attribute name="dept" type="xs:string"/>
              </xs:complexType></xs:element>
            </xs:sequence></xs:complexType>
            <xs:key name="deptId"><xs:selector xpath="dept"/><xs:field xpath="@id"/></xs:key>
            <xs:keyref name="empDept" refer="deptId">
              <xs:selector xpath="emp"/><xs:field xpath="@dept"/>
            </xs:keyref>
          </xs:element>
        </xs:sequence></xs:complexType></xs:element></xs:schema>"#,
    );
    let mut inst = String::from("<doc>");
    for _ in 0..200 {
        inst.push_str("<group>");
        for i in 0..3 {
            inst.push_str(&format!("<dept id=\"D{i}\"/>"));
        }
        for i in 0..5 {
            inst.push_str(&format!("<emp dept=\"D{}\"/>", i % 3));
        }
        inst.push_str("</group>");
    }
    inst.push_str("</doc>");
    (schema, inst)
}

consuming_benchmark!(
    VALIDATE_KEYREF,
    register_case_validate_keyref,
    XSD_GROUP,
    "validate_keyref",
    [keyref(keyref_inputs()), scopes(keyref_scope_inputs()),],
    fn validate_keyref(inputs: (String, String)) -> bool {
        let (schema, inst) = inputs;
        compile_and_validate(black_box(&schema), black_box(&inst))
    }
);

/// `xs:unique` over many instances (no duplicate-value violation).
fn unique_inputs() -> (String, String) {
    let schema = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:element name="users"><xs:complexType><xs:sequence>
          <xs:element name="user" maxOccurs="unbounded"><xs:complexType>
            <xs:attribute name="email" type="xs:string"/>
          </xs:complexType></xs:element>
        </xs:sequence></xs:complexType>
        <xs:unique name="uniqueEmail"><xs:selector xpath="user"/><xs:field xpath="@email"/></xs:unique>
        </xs:element></xs:schema>"#,
    );
    let mut inst = String::from("<users>");
    for i in 0..300 {
        inst.push_str(&format!("<user email=\"u{i}@example.com\"/>"));
    }
    inst.push_str("</users>");
    (schema, inst)
}

consuming_benchmark!(
    VALIDATE_UNIQUE,
    register_case_validate_unique,
    XSD_GROUP,
    "validate_unique",
    [unique(unique_inputs()),],
    fn validate_unique(inputs: (String, String)) -> bool {
        let (schema, inst) = inputs;
        compile_and_validate(black_box(&schema), black_box(&inst))
    }
);

/// A schema + instance for scaling the number of `xs:key` fields matched per element (not the
/// number of keys, but the per-record field width the key/unique matcher must compare).
fn key_fields_n(n: usize) -> (String, String) {
    let mut schema = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="recs"><xs:complexType><xs:sequence><xs:element name="rec" maxOccurs="unbounded"><xs:complexType>"#,
    );
    for i in 0..n {
        schema.push_str(&format!(r#"<xs:attribute name="k{i}" type="xs:string"/>"#));
    }
    schema.push_str("</xs:complexType></xs:element></xs:sequence></xs:complexType>");
    schema.push_str(r#"<xs:key name="composite"><xs:selector xpath="rec"/>"#);
    for i in 0..n {
        schema.push_str(&format!(r#"<xs:field xpath="@k{i}"/>"#));
    }
    schema.push_str("</xs:key></xs:element></xs:schema>");

    let mut inst = String::from("<recs>");
    for r in 0..150 {
        inst.push_str("<rec");
        for i in 0..n {
            inst.push_str(&format!(" k{i}=\"{r}-{i}\""));
        }
        inst.push_str("/>");
    }
    inst.push_str("</recs>");
    (schema, inst)
}

// Identity-constraint field-count size scaling: 1x / 10x / 20x key fields per record (kept modest
// since the schema itself grows with `n`, unlike the instance-count scaling benches).
consuming_benchmark!(
    VALIDATE_KEY_FIELDS_SCALE,
    register_case_validate_key_fields_scale,
    XSD_GROUP,
    "validate_key_fields_scale",
    [
        x1(key_fields_n(1)),
        x10(key_fields_n(10)),
        x20(key_fields_n(20)),
    ],
    fn validate_key_fields_scale(inputs: (String, String)) -> bool {
        let (schema, inst) = inputs;
        compile_and_validate(black_box(&schema), black_box(&inst))
    }
);

#[derive(Clone, Copy)]
enum IdentityFieldShape {
    Plain,
    Typed,
    QName,
}

fn identity_field_inputs(
    shape: IdentityFieldShape,
    nodes: usize,
) -> (Schema, Document) {
    let (field_decl, namespaces) = match shape {
        IdentityFieldShape::Plain => (
            r#"<xs:attribute name="value" type="xs:string" use="required"/>"#,
            "",
        ),
        IdentityFieldShape::Typed => (
            r#"<xs:sequence><xs:element name="value" type="xs:decimal"/></xs:sequence>"#,
            "",
        ),
        IdentityFieldShape::QName => (
            r#"<xs:sequence><xs:element name="value" type="xs:QName"/></xs:sequence>"#,
            r#" xmlns:q="urn:value""#,
        ),
    };
    let field_xpath = if matches!(shape, IdentityFieldShape::Plain) {
        "@value"
    } else {
        "value"
    };
    let schema = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:element name="document"><xs:complexType><xs:sequence>
          <xs:element name="keys"><xs:complexType><xs:sequence>
            <xs:element name="entry" maxOccurs="unbounded"><xs:complexType>{field_decl}</xs:complexType></xs:element>
          </xs:sequence></xs:complexType></xs:element>
          <xs:element name="references"><xs:complexType><xs:sequence>
            <xs:element name="entry" maxOccurs="unbounded"><xs:complexType>{field_decl}</xs:complexType></xs:element>
          </xs:sequence></xs:complexType></xs:element>
        </xs:sequence></xs:complexType>
        <xs:key name="values"><xs:selector xpath="keys/entry"/><xs:field xpath="{field_xpath}"/></xs:key>
        <xs:keyref name="references" refer="values"><xs:selector xpath="references/entry"/><xs:field xpath="{field_xpath}"/></xs:keyref>
        </xs:element></xs:schema>"#
    );
    let mut instance = format!("<document{namespaces}><keys>");
    for index in 0..nodes {
        match shape {
            IdentityFieldShape::Plain => {
                instance.push_str(&format!(r#"<entry value="value-{index}"/>"#));
            }
            IdentityFieldShape::Typed => {
                instance.push_str(&format!("<entry><value>{index}.0</value></entry>"));
            }
            IdentityFieldShape::QName => {
                instance.push_str(&format!("<entry><value>q:value-{index}</value></entry>"));
            }
        }
    }
    instance.push_str("</keys><references>");
    for index in 0..nodes {
        match shape {
            IdentityFieldShape::Plain => {
                instance.push_str(&format!(r#"<entry value="value-{index}"/>"#));
            }
            IdentityFieldShape::Typed => {
                instance.push_str(&format!("<entry><value>{index}</value></entry>"));
            }
            IdentityFieldShape::QName => {
                instance.push_str(&format!("<entry><value>q:value-{index}</value></entry>"));
            }
        }
    }
    instance.push_str("</references></document>");
    (
        Document::parse(StringEventReader::from_str(
            &schema,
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
    VALIDATE_IDENTITY_FIELD_MATERIALIZATION,
    register_case_validate_identity_field_materialization,
    XSD_GROUP,
    "validate_identity_field_materialization",
    [
        plain50(identity_field_inputs(IdentityFieldShape::Plain, 50)),
        plain250(identity_field_inputs(IdentityFieldShape::Plain, 250)),
        plain1000(identity_field_inputs(IdentityFieldShape::Plain, 1_000)),
        typed50(identity_field_inputs(IdentityFieldShape::Typed, 50)),
        typed250(identity_field_inputs(IdentityFieldShape::Typed, 250)),
        typed1000(identity_field_inputs(IdentityFieldShape::Typed, 1_000)),
        qname50(identity_field_inputs(IdentityFieldShape::QName, 50)),
        qname250(identity_field_inputs(IdentityFieldShape::QName, 250)),
        qname1000(identity_field_inputs(IdentityFieldShape::QName, 1_000)),
    ],
    fn validate_identity_field_materialization(
        inputs: (Schema, Document),
    ) -> bool {
        let (compiled, document) = inputs;
        let valid = black_box(&compiled)
            .validate(black_box(&document))
            .expect("assessment completed")
            .into_result()
            .is_ok();
        assert!(valid, "identity-field benchmark must validate");
        valid
    }
);

/// `count` elements with an `xs:ID` attribute followed by `count` elements whose `xs:IDREF`
/// attribute refers to one of them, over a prepared schema.
fn id_reference_inputs(count: usize) -> (Schema, Document) {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:element name="doc"><xs:complexType><xs:sequence>
          <xs:element name="item" maxOccurs="unbounded"><xs:complexType>
            <xs:attribute name="id" type="xs:ID" use="required"/>
          </xs:complexType></xs:element>
          <xs:element name="ref" maxOccurs="unbounded"><xs:complexType>
            <xs:attribute name="to" type="xs:IDREF" use="required"/>
          </xs:complexType></xs:element>
        </xs:sequence></xs:complexType></xs:element></xs:schema>"#;
    let mut inst = String::from("<doc>");
    for i in 0..count {
        inst.push_str(&format!("<item id=\"i{i}\"/>"));
    }
    for i in 0..count {
        inst.push_str(&format!("<ref to=\"i{}\"/>", (i * 7) % count));
    }
    inst.push_str("</doc>");
    let schema = Schema::compile(
        Document::parse(StringEventReader::from_str(
            schema,
        ))
        .expect("schema XML must parse"),
    )
    .expect("schema must compile")
    .into_result()
    .expect("schema must compile");
    let document =
        Document::parse(StringEventReader::from_str(&inst))
            .expect("instance XML must parse");
    (schema, document)
}

prepared_benchmark!(
    VALIDATE_ID_REFERENCES,
    register_case_validate_id_references,
    XSD_GROUP,
    "validate_id_references",
    [
        ids1k(id_reference_inputs(1_000)),
        ids10k(id_reference_inputs(10_000)),
    ],
    fn validate_id_references(input: &(Schema, Document)) -> bool {
        let valid = input
            .0
            .validate(black_box(&input.1))
            .expect("assessment completed")
            .into_result()
            .is_ok();
        assert!(valid, "every IDREF must resolve");
        valid
    }
);

use streaming_identity_inputs::StreamingIdentityInput;

// Streaming key, unique, and keyref constraints with one field over selected elements carrying
// 1, 8, 9, or 16 attributes, so the cost of the attributes no field reads is visible.
prepared_benchmark!(
    VALIDATE_STREAMING_IDENTITY,
    register_case_validate_streaming_identity,
    XSD_GROUP,
    "validate_streaming_identity",
    [
        key_w1_1k(StreamingIdentityInput::new("key", 1, 1_000)),
        key_w1_10k(StreamingIdentityInput::new("key", 1, 10_000)),
        key_w1_100k(StreamingIdentityInput::new("key", 1, 100_000)),
        key_w8_1k(StreamingIdentityInput::new("key", 8, 1_000)),
        key_w8_10k(StreamingIdentityInput::new("key", 8, 10_000)),
        key_w8_100k(StreamingIdentityInput::new("key", 8, 100_000)),
        key_w9_1k(StreamingIdentityInput::new("key", 9, 1_000)),
        key_w9_10k(StreamingIdentityInput::new("key", 9, 10_000)),
        key_w9_100k(StreamingIdentityInput::new("key", 9, 100_000)),
        key_w16_1k(StreamingIdentityInput::new("key", 16, 1_000)),
        key_w16_10k(StreamingIdentityInput::new("key", 16, 10_000)),
        key_w16_100k(StreamingIdentityInput::new("key", 16, 100_000)),
        unique_w1_1k(StreamingIdentityInput::new("unique", 1, 1_000)),
        unique_w1_10k(StreamingIdentityInput::new("unique", 1, 10_000)),
        unique_w1_100k(StreamingIdentityInput::new("unique", 1, 100_000)),
        unique_w8_1k(StreamingIdentityInput::new("unique", 8, 1_000)),
        unique_w8_10k(StreamingIdentityInput::new("unique", 8, 10_000)),
        unique_w8_100k(StreamingIdentityInput::new("unique", 8, 100_000)),
        unique_w9_1k(StreamingIdentityInput::new("unique", 9, 1_000)),
        unique_w9_10k(StreamingIdentityInput::new("unique", 9, 10_000)),
        unique_w9_100k(StreamingIdentityInput::new("unique", 9, 100_000)),
        unique_w16_1k(StreamingIdentityInput::new("unique", 16, 1_000)),
        unique_w16_10k(StreamingIdentityInput::new("unique", 16, 10_000)),
        unique_w16_100k(StreamingIdentityInput::new("unique", 16, 100_000)),
        keyref_w1_1k(StreamingIdentityInput::new("keyref", 1, 1_000)),
        keyref_w1_10k(StreamingIdentityInput::new("keyref", 1, 10_000)),
        keyref_w1_100k(StreamingIdentityInput::new("keyref", 1, 100_000)),
        keyref_w8_1k(StreamingIdentityInput::new("keyref", 8, 1_000)),
        keyref_w8_10k(StreamingIdentityInput::new("keyref", 8, 10_000)),
        keyref_w8_100k(StreamingIdentityInput::new("keyref", 8, 100_000)),
        keyref_w9_1k(StreamingIdentityInput::new("keyref", 9, 1_000)),
        keyref_w9_10k(StreamingIdentityInput::new("keyref", 9, 10_000)),
        keyref_w9_100k(StreamingIdentityInput::new("keyref", 9, 100_000)),
        keyref_w16_1k(StreamingIdentityInput::new("keyref", 16, 1_000)),
        keyref_w16_10k(StreamingIdentityInput::new("keyref", 16, 10_000)),
        keyref_w16_100k(StreamingIdentityInput::new("keyref", 16, 100_000)),
    ],
    fn validate_streaming_identity(input: &StreamingIdentityInput) -> bool {
        black_box(input.run())
    }
);

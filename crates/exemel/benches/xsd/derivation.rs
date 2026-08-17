// --- Complex-type derivation chains (extension / restriction) ------------------------------------

/// A 3-level `xs:extension` chain (`Base` -> `Mid` -> `Leaf`) validated over many instances.
fn extension_chain_inputs() -> (String, String) {
    let schema = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:complexType name="Base"><xs:sequence>
          <xs:element name="id" type="xs:string"/>
        </xs:sequence></xs:complexType>
        <xs:complexType name="Mid"><xs:complexContent><xs:extension base="Base"><xs:sequence>
          <xs:element name="mid" type="xs:string"/>
        </xs:sequence></xs:extension></xs:complexContent></xs:complexType>
        <xs:complexType name="Leaf"><xs:complexContent><xs:extension base="Mid"><xs:sequence>
          <xs:element name="leaf" type="xs:string"/>
        </xs:sequence></xs:extension></xs:complexContent></xs:complexType>
        <xs:element name="items"><xs:complexType><xs:sequence>
          <xs:element name="item" type="Leaf" maxOccurs="unbounded"/>
        </xs:sequence></xs:complexType></xs:element></xs:schema>"#,
    );
    let mut inst = String::from("<items>");
    for i in 0..200 {
        inst.push_str(&format!(
            "<item><id>{i}</id><mid>m{i}</mid><leaf>l{i}</leaf></item>"
        ));
    }
    inst.push_str("</items>");
    (schema, inst)
}

consuming_benchmark!(
    VALIDATE_EXTENSION_CHAIN,
    register_case_validate_extension_chain,
    XSD_GROUP,
    "validate_extension_chain",
    [extension_chain(extension_chain_inputs()),],
    fn validate_extension_chain(inputs: (String, String)) -> bool {
        let (schema, inst) = inputs;
        compile_and_validate(black_box(&schema), black_box(&inst))
    }
);

/// A schema + instance for a derivation-chain-depth scaling benchmark: `n` levels of
/// `xs:extension`, each adding one required element, validated over a fixed number of instances.
fn extension_depth_n(n: usize) -> (String, String) {
    let mut schema = String::from(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">"#);
    schema.push_str(r#"<xs:complexType name="L0"><xs:sequence><xs:element name="f0" type="xs:string"/></xs:sequence></xs:complexType>"#);
    for i in 1..n {
        schema.push_str(&format!(
            r#"<xs:complexType name="L{i}"><xs:complexContent><xs:extension base="L{prev}"><xs:sequence><xs:element name="f{i}" type="xs:string"/></xs:sequence></xs:extension></xs:complexContent></xs:complexType>"#,
            prev = i - 1
        ));
    }
    schema.push_str(&format!(
        r#"<xs:element name="items"><xs:complexType><xs:sequence><xs:element name="item" type="L{}" maxOccurs="unbounded"/></xs:sequence></xs:complexType></xs:element>"#,
        n - 1
    ));
    schema.push_str("</xs:schema>");

    let mut inst = String::from("<items>");
    for _ in 0..50 {
        inst.push('<');
        inst.push_str("item>");
        for i in 0..n {
            inst.push_str(&format!("<f{i}>v</f{i}>"));
        }
        inst.push_str("</item>");
    }
    inst.push_str("</items>");
    (schema, inst)
}

// Derivation-chain-depth size scaling: 1x / 10x / 100x extension levels, over a fixed instance
// count, so a linear-vs-quadratic cost in chain depth shows up as a shape change.
consuming_benchmark!(
    VALIDATE_EXTENSION_DEPTH_SCALE,
    register_case_validate_extension_depth_scale,
    XSD_GROUP,
    "validate_extension_depth_scale",
    [
        x1(extension_depth_n(2)),
        x10(extension_depth_n(20)),
        x100(extension_depth_n(200)),
    ],
    fn validate_extension_depth_scale(inputs: (String, String)) -> bool {
        let (schema, inst) = inputs;
        compile_and_validate(black_box(&schema), black_box(&inst))
    }
);

/// A restriction of a complex type narrowing an unbounded sequence to a bounded one.
fn restriction_chain_inputs() -> (String, String) {
    let schema = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:complexType name="Wide"><xs:sequence>
          <xs:element name="n" type="xs:string" minOccurs="0" maxOccurs="unbounded"/>
        </xs:sequence></xs:complexType>
        <xs:complexType name="Narrow"><xs:complexContent><xs:restriction base="Wide"><xs:sequence>
          <xs:element name="n" type="xs:string" minOccurs="1" maxOccurs="3"/>
        </xs:sequence></xs:restriction></xs:complexContent></xs:complexType>
        <xs:element name="items"><xs:complexType><xs:sequence>
          <xs:element name="item" type="Narrow" maxOccurs="unbounded"/>
        </xs:sequence></xs:complexType></xs:element></xs:schema>"#,
    );
    let mut inst = String::from("<items>");
    for _ in 0..200 {
        inst.push_str("<item><n>a</n><n>b</n></item>");
    }
    inst.push_str("</items>");
    (schema, inst)
}

consuming_benchmark!(
    VALIDATE_RESTRICTION_CHAIN,
    register_case_validate_restriction_chain,
    XSD_GROUP,
    "validate_restriction_chain",
    [restriction_chain(restriction_chain_inputs()),],
    fn validate_restriction_chain(inputs: (String, String)) -> bool {
        let (schema, inst) = inputs;
        compile_and_validate(black_box(&schema), black_box(&inst))
    }
);

/// `xsi:type` resolution: instances declare a more-derived type than their element's declared type.
fn xsi_type_inputs() -> (String, String) {
    let schema = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:complexType name="Base"><xs:sequence>
          <xs:element name="id" type="xs:string"/>
        </xs:sequence></xs:complexType>
        <xs:complexType name="Derived"><xs:complexContent><xs:extension base="Base"><xs:sequence>
          <xs:element name="extra" type="xs:string"/>
        </xs:sequence></xs:extension></xs:complexContent></xs:complexType>
        <xs:element name="items"><xs:complexType><xs:sequence>
          <xs:element name="item" type="Base" maxOccurs="unbounded"/>
        </xs:sequence></xs:complexType></xs:element></xs:schema>"#,
    );
    let mut inst = String::from(r#"<items xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#);
    for i in 0..300 {
        inst.push_str(&format!(
            "<item xsi:type=\"Derived\"><id>{i}</id><extra>e{i}</extra></item>"
        ));
    }
    inst.push_str("</items>");
    (schema, inst)
}

consuming_benchmark!(
    VALIDATE_XSI_TYPE,
    register_case_validate_xsi_type,
    XSD_GROUP,
    "validate_xsi_type",
    [xsi_type(xsi_type_inputs()),],
    fn validate_xsi_type(inputs: (String, String)) -> bool {
        let (schema, inst) = inputs;
        compile_and_validate(black_box(&schema), black_box(&inst))
    }
);

const SAML_LIKE_NAMESPACES: &str = concat!(
    r#" xmlns:samlp="urn:oasis:names:tc:SAML:2.0:protocol""#,
    r#" xmlns:saml="urn:oasis:names:tc:SAML:2.0:assertion""#,
    r#" xmlns:ds="http://www.w3.org/2000/09/xmldsig#""#,
    r#" xmlns:xs="http://www.w3.org/2001/XMLSchema""#,
    r#" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance""#,
    r#" xmlns:md="urn:oasis:names:tc:SAML:2.0:metadata""#,
);

/// A SAML-like response with six namespace declarations on the root and about 1,000 elements in
/// a chain of `depth` nested groups. The group at half depth carries `ID="mid"`.
fn deep_namespaced_xml(depth: usize) -> String {
    let attributes_per_level = (1_000 - depth) / (2 * depth);
    let mut xml = format!("<samlp:Response{SAML_LIKE_NAMESPACES}>");
    for level in 0..depth {
        if level == depth / 2 {
            xml.push_str(&format!("<saml:Group ID=\"mid\" Level=\"{level}\">"));
        } else {
            xml.push_str(&format!("<saml:Group Level=\"{level}\">"));
        }
        for i in 0..attributes_per_level {
            xml.push_str(&format!(
                "<saml:Attribute Name=\"a{level}-{i}\"><saml:AttributeValue xsi:type=\"xs:string\">value {i}</saml:AttributeValue></saml:Attribute>"
            ));
        }
    }
    xml.push_str(&"</saml:Group>".repeat(depth));
    xml.push_str("</samlp:Response>");
    xml
}

/// Sign the document with exclusive C14N: an enveloped reference for `URI=""`, or a detached
/// reference for `#mid`, with the signature as the last child of the root.
fn deep_namespaced_document(depth: usize, uri: &str) -> Document {
    let xml = deep_namespaced_xml(depth);
    let source =
        Document::parse(StringEventReader::from_str(&xml))
            .unwrap();
    let options = SigningOptions::default()
        .with_canonicalization_method(CanonicalizationMethod::Exclusive)
        .with_signature_method(SignatureMethod::from_uri("urn:test:sig"))
        .with_references(vec![
            SignReference::new(uri, DigestMethod::from_uri("urn:test:dig"))
                .with_enveloped(uri.is_empty())
                .with_canonicalization_method(CanonicalizationMethod::Exclusive),
        ])
        .with_signature_parent(
            source
                .document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        );
    let signature = sign(&source, &options, &Fnv).unwrap();
    Document::parse(StringEventReader::from_str(
        &xml.replace("</samlp:Response>", &format!("{signature}</samlp:Response>")),
    ))
    .unwrap()
}

// DOM verification cost as nesting depth grows while the element count and the root's in-scope
// namespaces stay fixed: the whole document under an enveloped reference, then a mid-depth `#id`.
consuming_benchmark!(
    BENCH_VERIFY_DEEP_NAMESPACED,
    register_case_bench_verify_deep_namespaced,
    DSIG_GROUP,
    "bench_verify_deep_namespaced",
    [
        enveloped_depth_8(deep_namespaced_document(8, "")),
        enveloped_depth_32(deep_namespaced_document(32, "")),
        enveloped_depth_128(deep_namespaced_document(128, "")),
        id_depth_8(deep_namespaced_document(8, "#mid")),
        id_depth_32(deep_namespaced_document(32, "#mid")),
        id_depth_128(deep_namespaced_document(128, "#mid")),
    ],
    fn bench_verify_deep_namespaced(doc: Document) -> bool {
        checked_verification(black_box(&doc))
    }
);

const DEEP_PARENT_DEPTH: usize = 12;

/// A SAML-like response whose signature parent is the innermost of 11 nested groups, at depth 12
/// under six namespace declarations, with `xml:lang` and `xml:base` on the ancestor chain. The
/// parent holds `references` assertions with the `ID`s `a0`, `a1`, and so on.
fn deep_parent_xml(references: usize) -> String {
    let mut xml = format!("<samlp:Response{SAML_LIKE_NAMESPACES}>");
    for level in 1..DEEP_PARENT_DEPTH {
        match level {
            2 => xml.push_str(&format!("<saml:Group Level=\"{level}\" xml:lang=\"en\">")),
            6 => xml.push_str(&format!(
                "<saml:Group Level=\"{level}\" xml:base=\"https://idp.example/saml/\">"
            )),
            _ => xml.push_str(&format!("<saml:Group Level=\"{level}\">")),
        }
    }
    for i in 0..references {
        xml.push_str(&format!(
            "<saml:Assertion ID=\"a{i}\"><saml:Issuer>https://idp.example/</saml:Issuer><saml:Subject><saml:NameID>user {i}</saml:NameID></saml:Subject></saml:Assertion>"
        ));
    }
    xml.push_str(&"</saml:Group>".repeat(DEEP_PARENT_DEPTH - 1));
    xml.push_str("</samlp:Response>");
    xml
}

/// The source and options that sign `references` assertions with a signature placed in the deep
/// parent, using `method` for `SignedInfo` and for every reference.
fn deep_parent_case(
    method: CanonicalizationMethod,
    references: usize,
) -> (Document, SigningOptions) {
    let source = Document::parse(StringEventReader::from_str(
        &deep_parent_xml(references),
    ))
    .unwrap();
    let mut parent = source.document_element().unwrap();
    for _ in 1..DEEP_PARENT_DEPTH {
        parent = parent.as_node().child_elements().next().unwrap();
    }
    let parent = parent.as_node().handle();
    let options = SigningOptions::default()
        .with_canonicalization_method(method)
        .with_signature_method(SignatureMethod::from_uri("urn:test:sig"))
        .with_references(
            (0..references)
                .map(|i| {
                    SignReference::new(format!("#a{i}"), DigestMethod::from_uri("urn:test:dig"))
                        .with_canonicalization_method(method)
                }),
        )
        .with_signature_parent(parent);
    (source, options)
}

// Signing in context under a deep parent, where `SignedInfo` and each inclusive reference inherit
// the ancestors' namespaces and `xml:*` attributes. Exclusive C14N is the control.
consuming_benchmark!(
    BENCH_SIGN_DEEP_PARENT,
    register_case_bench_sign_deep_parent,
    DSIG_GROUP,
    "bench_sign_deep_parent",
    [
        c14n10_r1(deep_parent_case(CanonicalizationMethod::C14n10, 1)),
        c14n10_r50(deep_parent_case(CanonicalizationMethod::C14n10, 50)),
        c14n10_r200(deep_parent_case(CanonicalizationMethod::C14n10, 200)),
        c14n11_r1(deep_parent_case(CanonicalizationMethod::C14n11, 1)),
        c14n11_r50(deep_parent_case(CanonicalizationMethod::C14n11, 50)),
        c14n11_r200(deep_parent_case(CanonicalizationMethod::C14n11, 200)),
        exclusive_r1(deep_parent_case(CanonicalizationMethod::Exclusive, 1)),
        exclusive_r50(deep_parent_case(CanonicalizationMethod::Exclusive, 50)),
        exclusive_r200(deep_parent_case(CanonicalizationMethod::Exclusive, 200)),
    ],
    fn bench_sign_deep_parent(input: (Document, SigningOptions)) -> usize {
        let (source, options) = input;
        checked_sign(black_box(&source), &options)
    }
);

fn manifest_document_xml(n: usize) -> String {
    manifest_document_xml_with_format(n, str::to_owned)
}

fn manifest_document_xml_with_format(n: usize, format_digest: fn(&str) -> String) -> String {
    let mut body = String::new();
    for i in 0..n {
        body.push_str(&format!("<payload id=\"p{i}\">value {i}</payload>"));
    }

    let mut references = String::new();
    for i in 0..n {
        references.push_str(&format!(
            "<ds:Reference URI=\"#p{i}\"><ds:DigestMethod Algorithm=\"urn:test:dig\"></ds:DigestMethod><ds:DigestValue></ds:DigestValue></ds:Reference>"
        ));
    }
    let draft_xml = format!(
        "<doc xmlns:ds=\"http://www.w3.org/2000/09/xmldsig#\">{body}<ds:Manifest id=\"manifest\">{references}</ds:Manifest></doc>"
    );
    let draft = Document::parse(
        StringEventReader::from_str(&draft_xml),
    )
    .unwrap();

    let mut references = String::new();
    for i in 0..n {
        let payload = element_with_id(&draft, &format!("p{i}"));
        let octets = CanonicalizationEngine::builder()
            .build()
            .collect_subtree(payload)
            .into_bytes();
        let digest = format_digest(&STANDARD.encode(fnv1a(&octets)));
        references.push_str(&format!(
            "<ds:Reference URI=\"#p{i}\"><ds:DigestMethod Algorithm=\"urn:test:dig\"></ds:DigestMethod><ds:DigestValue>{digest}</ds:DigestValue></ds:Reference>"
        ));
    }
    let xml = format!(
        "<doc xmlns:ds=\"http://www.w3.org/2000/09/xmldsig#\">{body}<ds:Manifest id=\"manifest\">{references}</ds:Manifest></doc>"
    );
    let source =
        Document::parse(StringEventReader::from_str(&xml))
            .unwrap();
    let options = SigningOptions::default()
        .with_canonicalization_method(CanonicalizationMethod::C14n10)
        .with_signature_method(SignatureMethod::from_uri("urn:test:sig"))
        .with_references(vec![SignReference::new(
            "#manifest",
            DigestMethod::from_uri("urn:test:dig"),
        )])
        .with_signature_parent(
            source
                .document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        );
    let signature = sign(&source, &options, &Fnv).unwrap();
    let signature = rewrite_base64_element_values(&signature, "DigestValue", format_digest);
    xml.replace("</doc>", &format!("{signature}</doc>"))
}

fn manifest_document(n: usize) -> (Document, Verification, NodeHandle, usize) {
    let document = Document::parse(
        StringEventReader::from_str(&manifest_document_xml(n)),
    )
    .unwrap();
    let verification = verify_first(&document, &Fnv).unwrap();
    let manifest = element_with_id(&document, "manifest").handle();
    (document, verification, manifest, n)
}

fn whitespace_manifest_document(n: usize) -> Document {
    formatted_signature_document(&manifest_document_xml_with_format(n, format_base64_lines))
}

// Manifest verification has its own 5 / 50 / 500 reference ladder, matching core verification.
consuming_benchmark!(
    BENCH_VERIFY_MANIFEST_REFERENCE_COUNT_SCALE,
    register_case_bench_verify_manifest_reference_count_scale,
    DSIG_GROUP,
    "bench_verify_manifest_reference_count_scale",
    [
        x1(manifest_document(5)),
        x10(manifest_document(50)),
        x100(manifest_document(500)),
    ],
    fn bench_verify_manifest_reference_count_scale(
        input: (Document, Verification, NodeHandle, usize),
    ) -> usize {
        let (document, verification, manifest, expected) = input;
        let result = verification
            .verify_manifest_with_crypto(black_box(&document), manifest, &Fnv)
            .unwrap();
        assert_eq!(result.references().len(), expected);
        assert!(result.all_matched());
        result.references().len()
    }
);

consuming_benchmark!(
    BENCH_VERIFY_MANIFEST_BASE64_FORMAT,
    register_case_bench_verify_manifest_base64_format,
    DSIG_GROUP,
    "bench_verify_manifest_base64_format",
    [
        compact(
            Document::parse(StringEventReader::from_str(
                &manifest_document_xml(500)
            ))
            .unwrap()
        ),
        whitespace(whitespace_manifest_document(500)),
    ],
    fn bench_verify_manifest_base64_format(document: Document) -> usize {
        let verification = verify_first(black_box(&document), &Fnv).unwrap();
        assert!(verification.is_valid(), "Base64 fixture must verify");
        let manifest = element_with_id(&document, "manifest").handle();
        let result = verification
            .verify_manifest_with_crypto(black_box(&document), manifest, &Fnv)
            .unwrap();
        assert!(result.all_matched(), "Base64 fixture must verify");
        let references = result.references().len();
        black_box((verification, result));
        references
    }
);

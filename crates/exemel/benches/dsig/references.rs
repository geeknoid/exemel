fn unrelated_content_document(n: usize) -> Document {
    let mut xml = String::from(r#"<doc><target id="target"><value>fixed</value></target>"#);
    for i in 0..n {
        xml.push_str(&format!("<unrelated n=\"{i}\">noise {i}</unrelated>"));
    }
    xml.push_str("</doc>");
    let source =
        Document::parse(StringEventReader::from_str(&xml))
            .unwrap();
    let options = SigningOptions::default()
        .with_canonicalization_method(CanonicalizationMethod::C14n10)
        .with_signature_method(SignatureMethod::from_uri("urn:test:sig"))
        .with_references(vec![SignReference::new(
            "#target",
            DigestMethod::from_uri("urn:test:dig"),
        )])
        .with_signature_parent(
            source
                .document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        );
    let signature = sign(&source, &options, &Fnv).unwrap();
    Document::parse(StringEventReader::from_str(
        &(xml.replace("</doc>", &format!("{signature}</doc>"))),
    ))
    .unwrap()
}

// The signed target and Signature stay fixed while unrelated sibling content grows 10x per step.
consuming_benchmark!(
    BENCH_VERIFY_UNRELATED_CONTENT_SCALE,
    register_case_bench_verify_unrelated_content_scale,
    DSIG_GROUP,
    "bench_verify_unrelated_content_scale",
    [
        x1(unrelated_content_document(100)),
        x10(unrelated_content_document(1_000)),
        x100(unrelated_content_document(10_000)),
    ],
    fn bench_verify_unrelated_content_scale(doc: Document) -> bool {
        checked_verification(black_box(&doc))
    }
);

/// A root `<doc>` with `n` independently-`id`'d `<item>` children (each referenced by its own
/// `ds:Reference`), so the embedded `<Signature>` (appended as the last child of `<doc>`) sits
/// outside every referenced subtree — no enveloped transform is needed for these references.
fn multi_ref_source_xml(n: usize) -> String {
    let mut s = String::from("<doc>");
    for i in 0..n {
        s.push_str(&format!("<item id=\"i{i}\">value {i}</item>"));
    }
    s.push_str("</doc>");
    s
}

fn multi_ref_options(n: usize, parent: NodeHandle) -> SigningOptions {
    SigningOptions::default()
        .with_canonicalization_method(CanonicalizationMethod::C14n10)
        .with_signature_method(SignatureMethod::from_uri("urn:test:sig"))
        .with_references(
            (0..n)
                .map(|i| {
                    SignReference::new(format!("#i{i}"), DigestMethod::from_uri("urn:test:dig"))
                }),
        )
        .with_signature_parent(parent)
}

fn multi_ref_source(n: usize) -> Document {
    Document::parse(StringEventReader::from_str(
        &multi_ref_source_xml(n),
    ))
    .unwrap()
}

fn multi_ref_signed_document(n: usize) -> Document {
    let xml = multi_ref_source_xml(n);
    let src =
        Document::parse(StringEventReader::from_str(&xml))
            .unwrap();
    let sig = sign(
        &src,
        &multi_ref_options(
            n,
            src.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        ),
        &Fnv,
    )
    .unwrap();
    let signed = xml.replace("</doc>", &format!("{sig}</doc>"));
    Document::parse(StringEventReader::from_str(
        &signed,
    ))
    .unwrap()
}

// Reference-resolution scaling: signing/verifying 5 / 50 / 500 independent references (each
// dereferenced, transformed, canonicalized, and digested individually), so per-reference
// resolution cost is visible as a change of shape rather than one larger number.
consuming_benchmark!(
    BENCH_SIGN_REFERENCE_COUNT_SCALE,
    register_case_bench_sign_reference_count_scale,
    DSIG_GROUP,
    "bench_sign_reference_count_scale",
    [
        x1(multi_ref_source(5)),
        x10(multi_ref_source(50)),
        x100(multi_ref_source(500)),
    ],
    fn bench_sign_reference_count_scale(src: Document) -> usize {
        let n = src.document_element().unwrap().as_node().child_elements().count();
        let parent = src
            .document_element_handle()
            .map(ElementHandle::as_node)
            .unwrap();
        checked_sign(black_box(&src), &multi_ref_options(n, parent))
    }
);

consuming_benchmark!(
    BENCH_VERIFY_REFERENCE_COUNT_SCALE,
    register_case_bench_verify_reference_count_scale,
    DSIG_GROUP,
    "bench_verify_reference_count_scale",
    [
        x1(multi_ref_signed_document(5)),
        x10(multi_ref_signed_document(50)),
        x100(multi_ref_signed_document(500)),
    ],
    fn bench_verify_reference_count_scale(doc: Document) -> bool {
        checked_verification(black_box(&doc))
    }
);

fn element_with_id<'a>(doc: &'a Document, id: &str) -> NodeRef<'a, Document> {
    doc.root()
        .as_node()
        .descendants()
        .filter_map(NodeRef::as_element)
        .find(|element| {
            element.attribute("id").as_deref() == Some(id)
                || element.attribute("Id").as_deref() == Some(id)
        })
        .unwrap()
        .as_node()
}

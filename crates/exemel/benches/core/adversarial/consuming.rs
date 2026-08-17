consuming_benchmark!(
    CONSUMING_BENCH_CORE_RELATIVE_BASE_CHAIN,
    register_case_core_relative_base_chain,
    WORST_CASE_GROUP,
    "core_relative_base_chain",
    [
        n16(worst_cases::core_bases(16)),
        n128(worst_cases::core_bases(128)),
        n1024(worst_cases::core_bases(1_024)),
    ],
    fn core_relative_base_chain(bases: Vec<String>) -> usize {
        black_box(worst_cases::core_combine_bases(black_box(&bases))).len()
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_SIMD_FIND_BYTE,
    register_case_simd_find_byte,
    WORST_CASE_GROUP,
    "simd_find_byte",
    [miss_64k(worst_cases::simd_full_miss()),],
    fn simd_find_byte(haystack: Vec<u8>) -> Option<usize> {
        black_box(worst_cases::simd_find_byte(black_box(&haystack)))
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_SCALAR_FIND_BYTE,
    register_case_scalar_find_byte,
    WORST_CASE_GROUP,
    "scalar_find_byte",
    [miss_64k(worst_cases::simd_full_miss()),],
    fn scalar_find_byte(haystack: Vec<u8>) -> Option<usize> {
        black_box(worst_cases::scalar_find_byte(black_box(&haystack)))
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_SIMD_FIND_BYTE2,
    register_case_simd_find_byte2,
    WORST_CASE_GROUP,
    "simd_find_byte2",
    [miss_64k(worst_cases::simd_full_miss()),],
    fn simd_find_byte2(haystack: Vec<u8>) -> Option<usize> {
        black_box(worst_cases::simd_find_byte2(black_box(&haystack)))
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_SCALAR_FIND_BYTE2,
    register_case_scalar_find_byte2,
    WORST_CASE_GROUP,
    "scalar_find_byte2",
    [miss_64k(worst_cases::simd_full_miss()),],
    fn scalar_find_byte2(haystack: Vec<u8>) -> Option<usize> {
        black_box(worst_cases::scalar_find_byte2(black_box(&haystack)))
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_SIMD_FIND_BYTE3,
    register_case_simd_find_byte3,
    WORST_CASE_GROUP,
    "simd_find_byte3",
    [miss_64k(worst_cases::simd_full_miss()),],
    fn simd_find_byte3(haystack: Vec<u8>) -> Option<usize> {
        black_box(worst_cases::simd_find_byte3(black_box(&haystack)))
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_SCALAR_FIND_BYTE3,
    register_case_scalar_find_byte3,
    WORST_CASE_GROUP,
    "scalar_find_byte3",
    [miss_64k(worst_cases::simd_full_miss()),],
    fn scalar_find_byte3(haystack: Vec<u8>) -> Option<usize> {
        black_box(worst_cases::scalar_find_byte3(black_box(&haystack)))
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_SIMD_FIRST_ATTR_ESCAPE,
    register_case_simd_first_attr_escape,
    WORST_CASE_GROUP,
    "simd_first_attr_escape",
    [miss_64k(worst_cases::simd_full_miss()),],
    fn simd_first_attr_escape(haystack: Vec<u8>) -> Option<usize> {
        black_box(worst_cases::simd_first_attr_escape(black_box(&haystack)))
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_SCALAR_FIRST_ATTR_ESCAPE,
    register_case_scalar_first_attr_escape,
    WORST_CASE_GROUP,
    "scalar_first_attr_escape",
    [miss_64k(worst_cases::simd_full_miss()),],
    fn scalar_first_attr_escape(haystack: Vec<u8>) -> Option<usize> {
        black_box(worst_cases::scalar_first_attr_escape(black_box(&haystack)))
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_READER_DTD_EXEMEL,
    register_case_reader_dtd_exemel,
    WORST_CASE_GROUP,
    "reader_dtd_exemel",
    [
        d16(worst_cases::dtd_case(16)),
        d128(worst_cases::dtd_case(128)),
        d512(worst_cases::dtd_case(512)),
    ],
    fn reader_dtd_exemel(case: worst_cases::DtdCase) -> bool {
        black_box(worst_cases::dtd_exemel(black_box(&case)))
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_READER_DTD_OXIXML,
    register_case_reader_dtd_oxixml,
    WORST_CASE_GROUP,
    "reader_dtd_oxixml",
    [
        d16(worst_cases::dtd_case(16)),
        d128(worst_cases::dtd_case(128)),
        d512(worst_cases::dtd_case(512)),
    ],
    fn reader_dtd_oxixml(case: worst_cases::DtdCase) -> bool {
        black_box(worst_cases::dtd_oxixml(black_box(&case)))
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_READER_NAMESPACES_EXEMEL,
    register_case_reader_namespaces_exemel,
    WORST_CASE_GROUP,
    "reader_namespaces_exemel",
    [
        b16(worst_cases::namespace_case(16)),
        b128(worst_cases::namespace_case(128)),
        b512(worst_cases::namespace_case(512)),
    ],
    fn reader_namespaces_exemel(case: worst_cases::NamespaceCase) -> u64 {
        black_box(worst_cases::reader_namespaces_exemel(black_box(&case)))
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_READER_NAMESPACES_EXEMEL_COOKED,
    register_case_reader_namespaces_exemel_cooked,
    WORST_CASE_GROUP,
    "reader_namespaces_exemel_cooked",
    [
        b16(worst_cases::namespace_case(16)),
        b128(worst_cases::namespace_case(128)),
        b512(worst_cases::namespace_case(512)),
    ],
    fn reader_namespaces_exemel_cooked(case: worst_cases::NamespaceCase) -> u64 {
        black_box(worst_cases::reader_namespaces_exemel_cooked(black_box(
            &case,
        )))
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_READER_NAMESPACES_QUICK_XML,
    register_case_reader_namespaces_quick_xml,
    WORST_CASE_GROUP,
    "reader_namespaces_quick_xml",
    [
        b16(worst_cases::namespace_case(16)),
        b128(worst_cases::namespace_case(128)),
        b512(worst_cases::namespace_case(512)),
    ],
    fn reader_namespaces_quick_xml(case: worst_cases::NamespaceCase) -> u64 {
        black_box(worst_cases::reader_namespaces_quick_xml(black_box(&case)))
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_READER_NAMESPACES_XML_RS,
    register_case_reader_namespaces_xml_rs,
    WORST_CASE_GROUP,
    "reader_namespaces_xml_rs",
    [
        b16(worst_cases::namespace_case(16)),
        b128(worst_cases::namespace_case(128)),
        b512(worst_cases::namespace_case(512)),
    ],
    fn reader_namespaces_xml_rs(case: worst_cases::NamespaceCase) -> u64 {
        black_box(worst_cases::reader_namespaces_xml_rs(black_box(&case)))
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_READER_ATTRIBUTES_EXEMEL,
    register_case_reader_attributes_exemel,
    WORST_CASE_GROUP,
    "reader_attributes_exemel",
    [b512(worst_cases::namespace_case(512)),],
    fn reader_attributes_exemel(case: worst_cases::NamespaceCase) -> u64 {
        black_box(worst_cases::reader_attributes_exemel(black_box(&case)))
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_READER_ATTRIBUTES_EXEMEL_COOKED,
    register_case_reader_attributes_exemel_cooked,
    WORST_CASE_GROUP,
    "reader_attributes_exemel_cooked",
    [b512(worst_cases::namespace_case(512)),],
    fn reader_attributes_exemel_cooked(case: worst_cases::NamespaceCase) -> u64 {
        black_box(worst_cases::reader_attributes_exemel_cooked(black_box(
            &case,
        )))
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_READER_ATTRIBUTES_QUICK_XML,
    register_case_reader_attributes_quick_xml,
    WORST_CASE_GROUP,
    "reader_attributes_quick_xml",
    [b512(worst_cases::namespace_case(512)),],
    fn reader_attributes_quick_xml(case: worst_cases::NamespaceCase) -> u64 {
        black_box(worst_cases::reader_attributes_quick_xml(black_box(&case)))
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_READER_ATTRIBUTES_XML_RS,
    register_case_reader_attributes_xml_rs,
    WORST_CASE_GROUP,
    "reader_attributes_xml_rs",
    [b512(worst_cases::namespace_case(512)),],
    fn reader_attributes_xml_rs(case: worst_cases::NamespaceCase) -> u64 {
        black_box(worst_cases::reader_attributes_xml_rs(black_box(&case)))
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_WRITER_EXEMEL,
    register_case_writer_exemel,
    WORST_CASE_GROUP,
    "writer_exemel",
    [
        b16(worst_cases::writer_case(16)),
        b512(worst_cases::writer_case(512)),
    ],
    fn writer_exemel(case: worst_cases::WriterCase) -> usize {
        black_box(worst_cases::writer_exemel(black_box(&case))).len()
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_WRITER_QUICK_XML,
    register_case_writer_quick_xml,
    WORST_CASE_GROUP,
    "writer_quick_xml",
    [
        b16(worst_cases::writer_case(16)),
        b512(worst_cases::writer_case(512)),
    ],
    fn writer_quick_xml(case: worst_cases::WriterCase) -> usize {
        black_box(worst_cases::writer_quick_xml(black_box(&case))).len()
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_WRITER_XML_RS,
    register_case_writer_xml_rs,
    WORST_CASE_GROUP,
    "writer_xml_rs",
    [
        b16(worst_cases::writer_case(16)),
        b512(worst_cases::writer_case(512)),
    ],
    fn writer_xml_rs(case: worst_cases::WriterCase) -> usize {
        black_box(worst_cases::writer_xml_rs(black_box(&case))).len()
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_DOM_MUTABLE,
    register_case_dom_mutable,
    WORST_CASE_GROUP,
    "dom_mutable",
    [
        wide128(worst_cases::dom_case(worst_cases::DomShape::WideOwned, 128)),
        wide1024(worst_cases::dom_case(
            worst_cases::DomShape::WideOwned,
            1_024
        )),
        deep16(worst_cases::dom_case(worst_cases::DomShape::DeepOwned, 16)),
        deep32(worst_cases::dom_case(worst_cases::DomShape::DeepOwned, 32)),
        deep64(worst_cases::dom_case(worst_cases::DomShape::DeepOwned, 64)),
    ],
    fn dom_mutable(case: worst_cases::DomCase) -> u64 {
        black_box(worst_cases::dom_mutable(black_box(&case)))
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_DOM_READ_ONLY,
    register_case_dom_read_only,
    WORST_CASE_GROUP,
    "dom_read_only",
    [
        wide128(worst_cases::dom_case(worst_cases::DomShape::WideOwned, 128)),
        wide1024(worst_cases::dom_case(
            worst_cases::DomShape::WideOwned,
            1_024
        )),
        deep16(worst_cases::dom_case(worst_cases::DomShape::DeepOwned, 16)),
        deep32(worst_cases::dom_case(worst_cases::DomShape::DeepOwned, 32)),
        deep64(worst_cases::dom_case(worst_cases::DomShape::DeepOwned, 64)),
    ],
    fn dom_read_only(case: worst_cases::DomCase) -> u64 {
        black_box(worst_cases::dom_read_only(black_box(&case)))
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_DOM_ROXMLTREE,
    register_case_dom_roxmltree,
    WORST_CASE_GROUP,
    "dom_roxmltree",
    [
        wide128(worst_cases::dom_case(worst_cases::DomShape::WideOwned, 128)),
        wide1024(worst_cases::dom_case(
            worst_cases::DomShape::WideOwned,
            1_024
        )),
        deep16(worst_cases::dom_case(worst_cases::DomShape::DeepOwned, 16)),
        deep32(worst_cases::dom_case(worst_cases::DomShape::DeepOwned, 32)),
        deep64(worst_cases::dom_case(worst_cases::DomShape::DeepOwned, 64)),
    ],
    fn dom_roxmltree(case: worst_cases::DomCase) -> u64 {
        black_box(worst_cases::dom_roxmltree(black_box(&case)))
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_DERIVE_FROM_XML,
    register_case_derive_from_xml_element,
    WORST_CASE_GROUP,
    "derive_from_xml_element",
    [
        f1(worst_cases::derive_case(1)),
        f8(worst_cases::derive_case(8)),
        f32(worst_cases::derive_case(32)),
        f64(worst_cases::derive_case(64)),
    ],
    fn derive_from_xml_element(case: worst_cases::DeriveCase) -> u64 {
        black_box(worst_cases::derive_from_xml_element(black_box(&case)))
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_DERIVE_IMPL_EXPAND,
    register_case_derive_impl_expand,
    WORST_CASE_GROUP,
    "derive_impl_expand",
    [
        f8(worst_cases::derive_expansion_case(8)),
        f32(worst_cases::derive_expansion_case(32)),
        f64(worst_cases::derive_expansion_case(64)),
    ],
    fn derive_impl_expand(case: worst_cases::DeriveExpansionCase) -> usize {
        black_box(worst_cases::derive_expand(black_box(case)))
            .into_iter()
            .count()
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_XPATH_EXEMEL,
    register_case_xpath_exemel,
    WORST_CASE_GROUP,
    "xpath_exemel",
    // Dense rungs below 64 show any change in cost with the number of sibling contexts.
    [
        n2(worst_cases::xpath_exemel_case(2)),
        n8(worst_cases::xpath_exemel_case(8)),
        n16(worst_cases::xpath_exemel_case(16)),
        n24(worst_cases::xpath_exemel_case(24)),
        n31(worst_cases::xpath_exemel_case(31)),
        n32(worst_cases::xpath_exemel_case(32)),
        n48(worst_cases::xpath_exemel_case(48)),
        n64(worst_cases::xpath_exemel_case(64)),
        n128(worst_cases::xpath_exemel_case(128)),
    ],
    fn xpath_exemel(case: worst_cases::XPathExemelCase) -> usize {
        black_box(worst_cases::xpath_exemel(black_box(&case)))
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_XPATH_FASTXML,
    register_case_xpath_fastxml,
    WORST_CASE_GROUP,
    "xpath_fastxml",
    [
        n2(worst_cases::xpath_fastxml_case(2)),
        n8(worst_cases::xpath_fastxml_case(8)),
        n16(worst_cases::xpath_fastxml_case(16)),
        n24(worst_cases::xpath_fastxml_case(24)),
        n31(worst_cases::xpath_fastxml_case(31)),
        n32(worst_cases::xpath_fastxml_case(32)),
        n48(worst_cases::xpath_fastxml_case(48)),
        n64(worst_cases::xpath_fastxml_case(64)),
        n128(worst_cases::xpath_fastxml_case(128)),
    ],
    fn xpath_fastxml(case: worst_cases::XPathFastxmlCase) -> usize {
        black_box(worst_cases::xpath_fastxml(black_box(&case)))
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_XPATH_XRUST,
    register_case_xpath_xrust,
    WORST_CASE_GROUP,
    "xpath_xrust",
    [
        n2(worst_cases::xpath_xrust_case(2)),
        n8(worst_cases::xpath_xrust_case(8)),
        n16(worst_cases::xpath_xrust_case(16)),
        n24(worst_cases::xpath_xrust_case(24)),
        n31(worst_cases::xpath_xrust_case(31)),
        n32(worst_cases::xpath_xrust_case(32)),
        n48(worst_cases::xpath_xrust_case(48)),
        n64(worst_cases::xpath_xrust_case(64)),
        n128(worst_cases::xpath_xrust_case(128)),
    ],
    fn xpath_xrust(case: worst_cases::XPathXrustCase) -> usize {
        black_box(worst_cases::xpath_xrust(black_box(&case)))
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_XPATH_SXD,
    register_case_xpath_sxd,
    WORST_CASE_GROUP,
    "xpath_sxd",
    [
        n2(worst_cases::xpath_sxd_case(2)),
        n8(worst_cases::xpath_sxd_case(8)),
        n16(worst_cases::xpath_sxd_case(16)),
        n24(worst_cases::xpath_sxd_case(24)),
        n31(worst_cases::xpath_sxd_case(31)),
        n32(worst_cases::xpath_sxd_case(32)),
        n48(worst_cases::xpath_sxd_case(48)),
        n64(worst_cases::xpath_sxd_case(64)),
        n128(worst_cases::xpath_sxd_case(128)),
    ],
    fn xpath_sxd(case: worst_cases::XPathSxdCase) -> usize {
        black_box(worst_cases::xpath_sxd(black_box(&case)))
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_XSLT_EXEMEL,
    register_case_xslt_exemel,
    WORST_CASE_GROUP,
    "xslt_exemel",
    [
        d16(worst_cases::xslt_exemel_case(16)),
        d32(worst_cases::xslt_exemel_case(32)),
        d64(worst_cases::xslt_exemel_case(64)),
    ],
    fn xslt_exemel(case: worst_cases::XsltExemelCase) -> usize {
        black_box(worst_cases::xslt_exemel(black_box(&case))).len()
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_XSLT_XRUST,
    register_case_xslt_xrust,
    WORST_CASE_GROUP,
    "xslt_xrust",
    [
        d16(worst_cases::xslt_xrust_case(16)),
        d32(worst_cases::xslt_xrust_case(32)),
        d64(worst_cases::xslt_xrust_case(64)),
    ],
    fn xslt_xrust(case: worst_cases::XsltXrustCase) -> usize {
        black_box(worst_cases::xslt_xrust(black_box(&case))).len()
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_SCHEMATRON_OWNED,
    register_case_schematron_owned,
    WORST_CASE_GROUP,
    "schematron_owned",
    [
        r8(worst_cases::schematron_case(8)),
        r32(worst_cases::schematron_case(32)),
        r128(worst_cases::schematron_case(128)),
    ],
    fn schematron_owned(case: worst_cases::SchematronCase) -> u64 {
        black_box(worst_cases::schematron_run(black_box(case)))
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_C14N_DEEP_SUBSET,
    register_case_c14n_deep_subset,
    WORST_CASE_GROUP,
    "c14n_deep_subset",
    [
        d16(worst_cases::c14n_case(16)),
        d32(worst_cases::c14n_case(32)),
        d64(worst_cases::c14n_case(64)),
    ],
    fn c14n_deep_subset(case: worst_cases::C14nCase) -> u64 {
        black_box(worst_cases::c14n_run(black_box(&case)))
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_DSIG_MANIFEST,
    register_case_dsig_manifest,
    WORST_CASE_GROUP,
    "dsig_manifest",
    [
        r8(worst_cases::manifest_case(8)),
        r64(worst_cases::manifest_case(64)),
        r256(worst_cases::manifest_case(256)),
    ],
    fn dsig_manifest(case: worst_cases::ManifestCase) -> usize {
        black_box(worst_cases::manifest_run(black_box(&case)))
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_DSIG_XPATH_TRANSFORMS,
    register_case_dsig_xpath_transforms,
    WORST_CASE_GROUP,
    "dsig_xpath_transforms",
    [
        r4(worst_cases::signature_xpath_case(4)),
        r16(worst_cases::signature_xpath_case(16)),
        r64(worst_cases::signature_xpath_case(64)),
    ],
    fn dsig_xpath_transforms(case: worst_cases::SignatureXPathCase) -> usize {
        black_box(worst_cases::signature_xpath_run(black_box(&case)))
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_XSD_EXEMEL,
    register_case_xsd_exemel,
    WORST_CASE_GROUP,
    "xsd_exemel",
    [
        n64(worst_cases::xsd_exemel_case(64)),
        n512(worst_cases::xsd_exemel_case(512)),
        n2048(worst_cases::xsd_exemel_case(2_048)),
    ],
    fn xsd_exemel(case: worst_cases::XsdExemelCase) -> bool {
        black_box(worst_cases::xsd_exemel(black_box(&case)))
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_XSD_FASTXML,
    register_case_xsd_fastxml,
    WORST_CASE_GROUP,
    "xsd_fastxml",
    [
        n64(worst_cases::xsd_fastxml_case(64)),
        n512(worst_cases::xsd_fastxml_case(512)),
        n2048(worst_cases::xsd_fastxml_case(2_048)),
    ],
    fn xsd_fastxml(case: worst_cases::XsdFastxmlCase) -> bool {
        black_box(worst_cases::xsd_fastxml(black_box(&case)))
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_XSD_ASSERTIONS,
    register_case_xsd_assertions,
    WORST_CASE_GROUP,
    "xsd_assertions",
    [
        n64(worst_cases::xsd_assertion_case(64)),
        n256(worst_cases::xsd_assertion_case(256)),
        n1024(worst_cases::xsd_assertion_case(1_024)),
    ],
    fn xsd_assertions(case: worst_cases::XsdAssertionCase) -> bool {
        black_box(worst_cases::xsd_assertions(black_box(&case)))
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_FACADE_PIPELINE,
    register_case_facade_pipeline,
    WORST_CASE_GROUP,
    "facade_pipeline",
    [
        n16(worst_cases::facade_case(16)),
        n128(worst_cases::facade_case(128)),
    ],
    fn facade_pipeline(case: worst_cases::FacadeCase) -> u64 {
        black_box(worst_cases::facade_run(black_box(&case)))
    }
);

const WORST_CASE_GROUP: &str = "adversarial/consuming";

fn register_consuming(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group(WORST_CASE_GROUP);
    register_case_core_relative_base_chain(&mut group);
    register_case_simd_find_byte(&mut group);
    register_case_scalar_find_byte(&mut group);
    register_case_simd_find_byte2(&mut group);
    register_case_scalar_find_byte2(&mut group);
    register_case_simd_find_byte3(&mut group);
    register_case_scalar_find_byte3(&mut group);
    register_case_simd_first_attr_escape(&mut group);
    register_case_scalar_first_attr_escape(&mut group);
    register_case_reader_dtd_exemel(&mut group);
    register_case_reader_dtd_oxixml(&mut group);
    register_case_reader_namespaces_exemel(&mut group);
    register_case_reader_namespaces_exemel_cooked(&mut group);
    register_case_reader_namespaces_quick_xml(&mut group);
    register_case_reader_namespaces_xml_rs(&mut group);
    register_case_reader_attributes_exemel(&mut group);
    register_case_reader_attributes_exemel_cooked(&mut group);
    register_case_reader_attributes_quick_xml(&mut group);
    register_case_reader_attributes_xml_rs(&mut group);
    register_case_writer_exemel(&mut group);
    register_case_writer_quick_xml(&mut group);
    register_case_writer_xml_rs(&mut group);
    register_case_dom_mutable(&mut group);
    register_case_dom_read_only(&mut group);
    register_case_dom_roxmltree(&mut group);
    register_case_derive_from_xml_element(&mut group);
    register_case_derive_impl_expand(&mut group);
    register_case_xpath_exemel(&mut group);
    register_case_xpath_fastxml(&mut group);
    register_case_xpath_xrust(&mut group);
    register_case_xpath_sxd(&mut group);
    register_case_xslt_exemel(&mut group);
    register_case_xslt_xrust(&mut group);
    register_case_schematron_owned(&mut group);
    register_case_c14n_deep_subset(&mut group);
    register_case_dsig_manifest(&mut group);
    register_case_dsig_xpath_transforms(&mut group);
    register_case_xsd_exemel(&mut group);
    register_case_xsd_fastxml(&mut group);
    register_case_xsd_assertions(&mut group);
    register_case_facade_pipeline(&mut group);
    group.finish();
}

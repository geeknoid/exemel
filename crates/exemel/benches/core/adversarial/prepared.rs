fn core_and_simd(c: &mut Criterion) {
    let mut core = c.benchmark_group("adversarial/prepared/core/all_relative_combine_bases");
    core.sample_size(10)
        .warm_up_time(Duration::from_millis(100))
        .measurement_time(Duration::from_millis(250));
    for size in [16, 128] {
        let bases = worst_cases::core_bases(size);
        let run = if size == 16 {
            bench_core_combine_bases_16
        } else {
            bench_core_combine_bases_128
        };
        core.bench_with_input(
            BenchmarkId::new("exemel", format!("{size}/default")),
            &bases,
            |b, bases| {
                b.iter(|| black_box(run(black_box(bases))));
            },
        );
    }
    core.finish();

    let haystack = worst_cases::simd_full_miss();
    let scans: [(&str, fn(&[u8]) -> Option<usize>); 8] = [
        ("exemel/find_byte", bench_simd_find_byte),
        ("scalar/find_byte", bench_scalar_find_byte),
        ("exemel/find_byte2", bench_simd_find_byte2),
        ("scalar/find_byte2", bench_scalar_find_byte2),
        ("exemel/find_byte3", bench_simd_find_byte3),
        ("scalar/find_byte3", bench_scalar_find_byte3),
        ("exemel/first_attr_escape", bench_simd_first_attr_escape),
        ("scalar/first_attr_escape", bench_scalar_first_attr_escape),
    ];
    let mut simd = c.benchmark_group("adversarial/prepared/simd/full_miss_64k");
    simd.sample_size(10)
        .warm_up_time(Duration::from_millis(100))
        .measurement_time(Duration::from_millis(250));
    for (name, scan) in scans {
        simd.bench_function(format!("{name}/default"), |b| {
            b.iter(|| black_box(scan(black_box(&haystack))));
        });
    }
    simd.finish();
}

fn reader_and_writer(c: &mut Criterion) {
    let dtd = worst_cases::dtd_case(64);
    let mut group = c.benchmark_group("adversarial/prepared/reader/dtd_defaults");
    group
        .sample_size(10)
        .warm_up_time(Duration::from_millis(100))
        .measurement_time(Duration::from_millis(250));
    group.bench_function("exemel/64/default", |b| {
        b.iter(|| black_box(bench_dtd_exemel(black_box(&dtd))));
    });
    group.bench_function("oxixml-dtd/64/default", |b| {
        b.iter(|| black_box(bench_dtd_oxixml(black_box(&dtd))));
    });
    group.finish();

    let namespace = worst_cases::namespace_case(64);
    let mut group = c.benchmark_group("adversarial/prepared/reader/oldest_prefix");
    group
        .sample_size(10)
        .warm_up_time(Duration::from_millis(100))
        .measurement_time(Duration::from_millis(250));
    for (name, run) in [
        (
            "exemel/namespaces",
            bench_reader_namespaces_exemel as fn(&worst_cases::NamespaceCase) -> u64,
        ),
        (
            "exemel-cooked/namespaces",
            bench_reader_namespaces_exemel_cooked,
        ),
        ("quick-xml/namespaces", bench_reader_namespaces_quick_xml),
        ("xml-rs/namespaces", bench_reader_namespaces_xml_rs),
        ("exemel/attributes", bench_reader_attributes_exemel),
        (
            "exemel-cooked/attributes",
            bench_reader_attributes_exemel_cooked,
        ),
        ("quick-xml/attributes", bench_reader_attributes_quick_xml),
        ("xml-rs/attributes", bench_reader_attributes_xml_rs),
    ] {
        group.bench_function(format!("{name}/default"), |b| {
            b.iter(|| black_box(run(black_box(&namespace))));
        });
    }
    group.finish();

    let mut group = c.benchmark_group("adversarial/prepared/writer/prevalidated_wide_bindings");
    group
        .sample_size(10)
        .warm_up_time(Duration::from_millis(100))
        .measurement_time(Duration::from_millis(250));
    for width in [16, 128] {
        let case = worst_cases::writer_case(width);
        for (name, run) in [
            (
                "exemel",
                (if width == 16 {
                    bench_writer_exemel_16
                } else {
                    bench_writer_exemel_128
                }) as fn(&worst_cases::WriterCase) -> String,
            ),
            (
                "quick-xml",
                (if width == 16 {
                    bench_writer_quick_xml_16
                } else {
                    bench_writer_quick_xml_128
                }),
            ),
            (
                "xml-rs",
                (if width == 16 {
                    bench_writer_xml_rs_16
                } else {
                    bench_writer_xml_rs_128
                }),
            ),
        ] {
            group.bench_with_input(
                BenchmarkId::new(name, format!("{width}/default")),
                &case,
                |b, case| {
                    b.iter(|| black_box(run(black_box(case))));
                },
            );
        }
    }
    group.finish();
}

fn dom(c: &mut Criterion) {
    let mut group = c.benchmark_group("adversarial/prepared/dom/owned_shapes");
    group
        .sample_size(10)
        .warm_up_time(Duration::from_millis(100))
        .measurement_time(Duration::from_millis(250));
    for (shape, size) in [
        (worst_cases::DomShape::WideOwned, 256),
        (worst_cases::DomShape::DeepOwned, 16),
        (worst_cases::DomShape::DeepOwned, 32),
        (worst_cases::DomShape::DeepOwned, 64),
    ] {
        let case = worst_cases::dom_case(shape, size);
        for (name, run) in [
            (
                "exemel-mutable",
                (if size == 256 {
                    bench_dom_mutable_wide_owned_256
                } else {
                    bench_dom_mutable_deep_owned
                }) as fn(&worst_cases::DomCase) -> u64,
            ),
            (
                "exemel-read-only",
                (if size == 256 {
                    bench_dom_read_only_wide_owned_256
                } else {
                    bench_dom_read_only_deep_owned
                }),
            ),
            (
                "roxmltree",
                (if size == 256 {
                    bench_dom_roxmltree_wide_owned_256
                } else {
                    bench_dom_roxmltree_deep_owned
                }),
            ),
        ] {
            group.bench_with_input(
                BenchmarkId::new(
                    name,
                    if size == 256 {
                        format!("{}-{size}/default", shape.name())
                    } else {
                        format!("{}/d{size}", shape.name())
                    },
                ),
                &case,
                |b, case| b.iter(|| black_box(run(black_box(case)))),
            );
        }
    }
    group.finish();
}

fn derive_and_compile(c: &mut Criterion) {
    let mut group = c.benchmark_group("adversarial/prepared/derive/field_dispatch");
    group
        .sample_size(10)
        .warm_up_time(Duration::from_millis(100))
        .measurement_time(Duration::from_millis(250));
    for fields in [1, 8, 32, 64] {
        let case = worst_cases::derive_case(fields);
        let run = match fields {
            1 => bench_derive_from_xml_1,
            8 => bench_derive_from_xml_8,
            32 => bench_derive_from_xml_32,
            _ => bench_derive_from_xml_64,
        };
        group.bench_with_input(
            BenchmarkId::new("exemel", format!("{fields}/default")),
            &case,
            |b, case| {
                b.iter(|| black_box(run(black_box(case))));
            },
        );
    }
    group.finish();

    let mut group = c.benchmark_group("adversarial/prepared/derive_impl/expansion");
    group
        .sample_size(10)
        .warm_up_time(Duration::from_millis(100))
        .measurement_time(Duration::from_millis(250));
    for fields in [8, 32, 64] {
        let case = worst_cases::derive_expansion_case(fields);
        let run = match fields {
            8 => bench_derive_expand_8,
            32 => bench_derive_expand_32,
            _ => bench_derive_expand_64,
        };
        group.bench_with_input(
            BenchmarkId::new("exemel", format!("{fields}/default")),
            &case,
            |b, case| {
                b.iter_batched(
                    || case.clone(),
                    |case| black_box(run(black_box(case))),
                    BatchSize::SmallInput,
                );
            },
        );
    }
    group.finish();
}

fn xpath_and_xslt(c: &mut Criterion) {
    let exemel = worst_cases::xpath_exemel_case(32);
    let fastxml = worst_cases::xpath_fastxml_case(32);
    let xrust = worst_cases::xpath_xrust_case(32);
    let sxd = worst_cases::xpath_sxd_case(32);
    let mut group = c.benchmark_group("adversarial/prepared/xpath/reverse_nodeset");
    group
        .sample_size(10)
        .warm_up_time(Duration::from_millis(100))
        .measurement_time(Duration::from_millis(250));
    group.bench_function("exemel/32/default", |b| {
        b.iter(|| black_box(bench_xpath_exemel(black_box(&exemel))));
    });
    group.bench_function("fastxml/32/default", |b| {
        b.iter(|| black_box(bench_xpath_fastxml(black_box(&fastxml))));
    });
    group.bench_function("xrust/32/default", |b| {
        b.iter(|| black_box(bench_xpath_xrust(black_box(&xrust))));
    });
    group.bench_function("sxd-xpath/32/default", |b| {
        b.iter(|| black_box(bench_xpath_sxd(black_box(&sxd))));
    });
    group.finish();

    let exemel = worst_cases::xslt_exemel_case(32);
    let xrust = worst_cases::xslt_xrust_case(32);
    let mut group = c.benchmark_group("adversarial/prepared/xslt/nested_sibling_number");
    group
        .sample_size(10)
        .warm_up_time(Duration::from_millis(100))
        .measurement_time(Duration::from_millis(250));
    group.bench_function("exemel/32/default", |b| {
        b.iter(|| black_box(bench_xslt_exemel(black_box(&exemel))));
    });
    group.bench_function("xrust/32/default", |b| {
        b.iter(|| black_box(bench_xslt_xrust(black_box(&xrust))));
    });
    group.finish();
}

fn internal_capabilities(c: &mut Criterion) {
    let mut group = c.benchmark_group("adversarial/prepared/schematron/rules_lets_owned");
    group
        .sample_size(10)
        .warm_up_time(Duration::from_millis(100))
        .measurement_time(Duration::from_millis(250));
    group.bench_function("exemel/16/default", |b| {
        b.iter_batched(
            || worst_cases::schematron_case(16),
            |case| black_box(bench_schematron_run(black_box(case))),
            BatchSize::SmallInput,
        );
    });
    group.finish();

    let c14n = worst_cases::c14n_case(64);
    let mut group = c.benchmark_group("adversarial/prepared/c14n/deep_subset");
    group
        .sample_size(10)
        .warm_up_time(Duration::from_millis(100))
        .measurement_time(Duration::from_millis(250));
    group.bench_function("exemel/64/default", |b| {
        b.iter(|| black_box(bench_c14n_run(black_box(&c14n))));
    });
    group.finish();

    let manifest = worst_cases::manifest_case(16);
    let xpath = worst_cases::signature_xpath_case(8);
    let mut group = c.benchmark_group("adversarial/prepared/dsig/references");
    group
        .sample_size(10)
        .warm_up_time(Duration::from_millis(100))
        .measurement_time(Duration::from_millis(250));
    group.bench_function("manifest/16/default", |b| {
        b.iter(|| black_box(bench_manifest_run(black_box(&manifest))));
    });
    group.bench_function("xpath-transforms/8/default", |b| {
        b.iter(|| black_box(bench_signature_xpath_run(black_box(&xpath))));
    });
    group.finish();
}

fn xsd_and_facade(c: &mut Criterion) {
    let exemel = worst_cases::xsd_exemel_case(128);
    let fastxml = worst_cases::xsd_fastxml_case(128);
    let mut group = c.benchmark_group("adversarial/prepared/xsd/precompiled_pattern");
    group
        .sample_size(10)
        .warm_up_time(Duration::from_millis(100))
        .measurement_time(Duration::from_millis(250));
    group.bench_function("exemel/128/default", |b| {
        b.iter(|| black_box(bench_xsd_exemel(black_box(&exemel))));
    });
    group.bench_function("fastxml/128/default", |b| {
        b.iter(|| black_box(bench_xsd_fastxml(black_box(&fastxml))));
    });
    group.finish();

    let assertions = worst_cases::xsd_assertion_case(64);
    let mut group = c.benchmark_group("adversarial/prepared/xsd/xsd11_assertions");
    group
        .sample_size(10)
        .warm_up_time(Duration::from_millis(100))
        .measurement_time(Duration::from_millis(250));
    group.bench_function("exemel/64/default", |b| {
        b.iter(|| black_box(bench_xsd_assertions(black_box(&assertions))));
    });
    group.finish();

    let facade = worst_cases::facade_case(16);
    let mut group = c.benchmark_group("adversarial/prepared/exemel/full_pipeline");
    group
        .sample_size(10)
        .warm_up_time(Duration::from_millis(100))
        .measurement_time(Duration::from_millis(250));
    group.bench_function("exemel/16/default", |b| {
        b.iter(|| black_box(bench_facade_run(black_box(&facade))));
    });
    group.finish();
}

// Native cases borrow prepared inputs for the lifetime of the short-lived benchmark process.
fn fixture<T: 'static>(input: T) -> &'static T {
    Box::leak(Box::new(input))
}

macro_rules! borrowed_benchmark {
    ($id:ident, $function:ident, $group:literal, $name:literal, $type:ty, $output:ty, $run:path, [$($case:ident => $input:expr),+ $(,)?]) => {
        #[metabench::benchmark($id, $group, $name)]
        $(#[bench::$case(fixture($input))])+
        fn $function(input: &$type) -> $output { $run(input) }
    };
}

borrowed_benchmark!(PREPARED_BENCH_CORE_COMBINE_BASES_16, bench_core_combine_bases_16, "adversarial/prepared/core/all_relative_combine_bases", "exemel/16", [String], String, worst_cases::core_combine_bases, [
    default => worst_cases::core_bases(16),
]);

borrowed_benchmark!(PREPARED_BENCH_CORE_COMBINE_BASES_128, bench_core_combine_bases_128, "adversarial/prepared/core/all_relative_combine_bases", "exemel/128", [String], String, worst_cases::core_combine_bases, [
    default => worst_cases::core_bases(128),
]);

borrowed_benchmark!(PREPARED_BENCH_SIMD_FIND_BYTE, bench_simd_find_byte, "adversarial/prepared/simd/full_miss_64k", "exemel/find_byte", [u8], Option<usize>, worst_cases::simd_find_byte, [
    default => worst_cases::simd_full_miss(),
]);

borrowed_benchmark!(PREPARED_BENCH_SIMD_FIND_BYTE2, bench_simd_find_byte2, "adversarial/prepared/simd/full_miss_64k", "exemel/find_byte2", [u8], Option<usize>, worst_cases::simd_find_byte2, [
    default => worst_cases::simd_full_miss(),
]);

borrowed_benchmark!(PREPARED_BENCH_SIMD_FIND_BYTE3, bench_simd_find_byte3, "adversarial/prepared/simd/full_miss_64k", "exemel/find_byte3", [u8], Option<usize>, worst_cases::simd_find_byte3, [
    default => worst_cases::simd_full_miss(),
]);

borrowed_benchmark!(PREPARED_BENCH_SIMD_FIRST_ATTR_ESCAPE, bench_simd_first_attr_escape, "adversarial/prepared/simd/full_miss_64k", "exemel/first_attr_escape", [u8], Option<usize>, worst_cases::simd_first_attr_escape, [
    default => worst_cases::simd_full_miss(),
]);

borrowed_benchmark!(PREPARED_BENCH_SCALAR_FIND_BYTE, bench_scalar_find_byte, "adversarial/prepared/simd/full_miss_64k", "scalar/find_byte", [u8], Option<usize>, worst_cases::scalar_find_byte, [
    default => worst_cases::simd_full_miss(),
]);

borrowed_benchmark!(PREPARED_BENCH_SCALAR_FIND_BYTE2, bench_scalar_find_byte2, "adversarial/prepared/simd/full_miss_64k", "scalar/find_byte2", [u8], Option<usize>, worst_cases::scalar_find_byte2, [
    default => worst_cases::simd_full_miss(),
]);

borrowed_benchmark!(PREPARED_BENCH_SCALAR_FIND_BYTE3, bench_scalar_find_byte3, "adversarial/prepared/simd/full_miss_64k", "scalar/find_byte3", [u8], Option<usize>, worst_cases::scalar_find_byte3, [
    default => worst_cases::simd_full_miss(),
]);

borrowed_benchmark!(PREPARED_BENCH_SCALAR_FIRST_ATTR_ESCAPE, bench_scalar_first_attr_escape, "adversarial/prepared/simd/full_miss_64k", "scalar/first_attr_escape", [u8], Option<usize>, worst_cases::scalar_first_attr_escape, [
    default => worst_cases::simd_full_miss(),
]);

borrowed_benchmark!(PREPARED_BENCH_DTD_EXEMEL, bench_dtd_exemel, "adversarial/prepared/reader/dtd_defaults", "exemel/64", worst_cases::DtdCase, bool, worst_cases::dtd_exemel, [
    default => worst_cases::dtd_case(64),
]);

borrowed_benchmark!(PREPARED_BENCH_DTD_OXIXML, bench_dtd_oxixml, "adversarial/prepared/reader/dtd_defaults", "oxixml-dtd/64", worst_cases::DtdCase, bool, worst_cases::dtd_oxixml, [
    default => worst_cases::dtd_case(64),
]);

borrowed_benchmark!(PREPARED_BENCH_READER_NAMESPACES_EXEMEL, bench_reader_namespaces_exemel, "adversarial/prepared/reader/oldest_prefix", "exemel/namespaces", worst_cases::NamespaceCase, u64, worst_cases::reader_namespaces_exemel, [
    default => worst_cases::namespace_case(64),
]);

borrowed_benchmark!(PREPARED_BENCH_READER_NAMESPACES_EXEMEL_COOKED, bench_reader_namespaces_exemel_cooked, "adversarial/prepared/reader/oldest_prefix", "exemel-cooked/namespaces", worst_cases::NamespaceCase, u64, worst_cases::reader_namespaces_exemel_cooked, [
    default => worst_cases::namespace_case(64),
]);

borrowed_benchmark!(PREPARED_BENCH_READER_NAMESPACES_QUICK_XML, bench_reader_namespaces_quick_xml, "adversarial/prepared/reader/oldest_prefix", "quick-xml/namespaces", worst_cases::NamespaceCase, u64, worst_cases::reader_namespaces_quick_xml, [
    default => worst_cases::namespace_case(64),
]);

borrowed_benchmark!(PREPARED_BENCH_READER_NAMESPACES_XML_RS, bench_reader_namespaces_xml_rs, "adversarial/prepared/reader/oldest_prefix", "xml-rs/namespaces", worst_cases::NamespaceCase, u64, worst_cases::reader_namespaces_xml_rs, [
    default => worst_cases::namespace_case(64),
]);

borrowed_benchmark!(PREPARED_BENCH_READER_ATTRIBUTES_EXEMEL, bench_reader_attributes_exemel, "adversarial/prepared/reader/oldest_prefix", "exemel/attributes", worst_cases::NamespaceCase, u64, worst_cases::reader_attributes_exemel, [
    default => worst_cases::namespace_case(64),
]);

borrowed_benchmark!(PREPARED_BENCH_READER_ATTRIBUTES_EXEMEL_COOKED, bench_reader_attributes_exemel_cooked, "adversarial/prepared/reader/oldest_prefix", "exemel-cooked/attributes", worst_cases::NamespaceCase, u64, worst_cases::reader_attributes_exemel_cooked, [
    default => worst_cases::namespace_case(64),
]);

borrowed_benchmark!(PREPARED_BENCH_READER_ATTRIBUTES_QUICK_XML, bench_reader_attributes_quick_xml, "adversarial/prepared/reader/oldest_prefix", "quick-xml/attributes", worst_cases::NamespaceCase, u64, worst_cases::reader_attributes_quick_xml, [
    default => worst_cases::namespace_case(64),
]);

borrowed_benchmark!(PREPARED_BENCH_READER_ATTRIBUTES_XML_RS, bench_reader_attributes_xml_rs, "adversarial/prepared/reader/oldest_prefix", "xml-rs/attributes", worst_cases::NamespaceCase, u64, worst_cases::reader_attributes_xml_rs, [
    default => worst_cases::namespace_case(64),
]);

borrowed_benchmark!(PREPARED_BENCH_WRITER_EXEMEL_16, bench_writer_exemel_16, "adversarial/prepared/writer/prevalidated_wide_bindings", "exemel/16", worst_cases::WriterCase, String, worst_cases::writer_exemel, [
    default => worst_cases::writer_case(16),
]);

borrowed_benchmark!(PREPARED_BENCH_WRITER_EXEMEL_128, bench_writer_exemel_128, "adversarial/prepared/writer/prevalidated_wide_bindings", "exemel/128", worst_cases::WriterCase, String, worst_cases::writer_exemel, [
    default => worst_cases::writer_case(128),
]);

borrowed_benchmark!(PREPARED_BENCH_WRITER_QUICK_XML_16, bench_writer_quick_xml_16, "adversarial/prepared/writer/prevalidated_wide_bindings", "quick-xml/16", worst_cases::WriterCase, String, worst_cases::writer_quick_xml, [
    default => worst_cases::writer_case(16),
]);

borrowed_benchmark!(PREPARED_BENCH_WRITER_QUICK_XML_128, bench_writer_quick_xml_128, "adversarial/prepared/writer/prevalidated_wide_bindings", "quick-xml/128", worst_cases::WriterCase, String, worst_cases::writer_quick_xml, [
    default => worst_cases::writer_case(128),
]);

borrowed_benchmark!(PREPARED_BENCH_WRITER_XML_RS_16, bench_writer_xml_rs_16, "adversarial/prepared/writer/prevalidated_wide_bindings", "xml-rs/16", worst_cases::WriterCase, String, worst_cases::writer_xml_rs, [
    default => worst_cases::writer_case(16),
]);

borrowed_benchmark!(PREPARED_BENCH_WRITER_XML_RS_128, bench_writer_xml_rs_128, "adversarial/prepared/writer/prevalidated_wide_bindings", "xml-rs/128", worst_cases::WriterCase, String, worst_cases::writer_xml_rs, [
    default => worst_cases::writer_case(128),
]);

borrowed_benchmark!(PREPARED_BENCH_DOM_MUTABLE_WIDE_OWNED_256, bench_dom_mutable_wide_owned_256, "adversarial/prepared/dom/owned_shapes", "exemel-mutable/wide-owned-256", worst_cases::DomCase, u64, worst_cases::dom_mutable, [
    default => worst_cases::dom_case(worst_cases::DomShape::WideOwned, 256),
]);

borrowed_benchmark!(PREPARED_BENCH_DOM_MUTABLE_DEEP_OWNED, bench_dom_mutable_deep_owned, "adversarial/prepared/dom/owned_shapes", "exemel-mutable/deep-owned", worst_cases::DomCase, u64, worst_cases::dom_mutable, [
    d16 => worst_cases::dom_case(worst_cases::DomShape::DeepOwned, 16),
    d32 => worst_cases::dom_case(worst_cases::DomShape::DeepOwned, 32),
    d64 => worst_cases::dom_case(worst_cases::DomShape::DeepOwned, 64),
]);

borrowed_benchmark!(PREPARED_BENCH_DOM_READ_ONLY_WIDE_OWNED_256, bench_dom_read_only_wide_owned_256, "adversarial/prepared/dom/owned_shapes", "exemel-read-only/wide-owned-256", worst_cases::DomCase, u64, worst_cases::dom_read_only, [
    default => worst_cases::dom_case(worst_cases::DomShape::WideOwned, 256),
]);

borrowed_benchmark!(PREPARED_BENCH_DOM_READ_ONLY_DEEP_OWNED, bench_dom_read_only_deep_owned, "adversarial/prepared/dom/owned_shapes", "exemel-read-only/deep-owned", worst_cases::DomCase, u64, worst_cases::dom_read_only, [
    d16 => worst_cases::dom_case(worst_cases::DomShape::DeepOwned, 16),
    d32 => worst_cases::dom_case(worst_cases::DomShape::DeepOwned, 32),
    d64 => worst_cases::dom_case(worst_cases::DomShape::DeepOwned, 64),
]);

borrowed_benchmark!(PREPARED_BENCH_DOM_ROXMLTREE_WIDE_OWNED_256, bench_dom_roxmltree_wide_owned_256, "adversarial/prepared/dom/owned_shapes", "roxmltree/wide-owned-256", worst_cases::DomCase, u64, worst_cases::dom_roxmltree, [
    default => worst_cases::dom_case(worst_cases::DomShape::WideOwned, 256),
]);

borrowed_benchmark!(PREPARED_BENCH_DOM_ROXMLTREE_DEEP_OWNED, bench_dom_roxmltree_deep_owned, "adversarial/prepared/dom/owned_shapes", "roxmltree/deep-owned", worst_cases::DomCase, u64, worst_cases::dom_roxmltree, [
    d16 => worst_cases::dom_case(worst_cases::DomShape::DeepOwned, 16),
    d32 => worst_cases::dom_case(worst_cases::DomShape::DeepOwned, 32),
    d64 => worst_cases::dom_case(worst_cases::DomShape::DeepOwned, 64),
]);

borrowed_benchmark!(PREPARED_BENCH_DERIVE_FROM_XML_1, bench_derive_from_xml_1, "adversarial/prepared/derive/field_dispatch", "exemel/1", worst_cases::DeriveCase, u64, worst_cases::derive_from_xml_element, [
    default => worst_cases::derive_case(1),
]);

borrowed_benchmark!(PREPARED_BENCH_DERIVE_FROM_XML_8, bench_derive_from_xml_8, "adversarial/prepared/derive/field_dispatch", "exemel/8", worst_cases::DeriveCase, u64, worst_cases::derive_from_xml_element, [
    default => worst_cases::derive_case(8),
]);

borrowed_benchmark!(PREPARED_BENCH_DERIVE_FROM_XML_32, bench_derive_from_xml_32, "adversarial/prepared/derive/field_dispatch", "exemel/32", worst_cases::DeriveCase, u64, worst_cases::derive_from_xml_element, [
    default => worst_cases::derive_case(32),
]);

borrowed_benchmark!(PREPARED_BENCH_DERIVE_FROM_XML_64, bench_derive_from_xml_64, "adversarial/prepared/derive/field_dispatch", "exemel/64", worst_cases::DeriveCase, u64, worst_cases::derive_from_xml_element, [
    default => worst_cases::derive_case(64),
]);

borrowed_benchmark!(PREPARED_BENCH_XPATH_EXEMEL, bench_xpath_exemel, "adversarial/prepared/xpath/reverse_nodeset", "exemel/32", worst_cases::XPathExemelCase, usize, worst_cases::xpath_exemel, [
    default => worst_cases::xpath_exemel_case(32),
]);

borrowed_benchmark!(PREPARED_BENCH_XPATH_FASTXML, bench_xpath_fastxml, "adversarial/prepared/xpath/reverse_nodeset", "fastxml/32", worst_cases::XPathFastxmlCase, usize, worst_cases::xpath_fastxml, [
    default => worst_cases::xpath_fastxml_case(32),
]);

borrowed_benchmark!(PREPARED_BENCH_XPATH_XRUST, bench_xpath_xrust, "adversarial/prepared/xpath/reverse_nodeset", "xrust/32", worst_cases::XPathXrustCase, usize, worst_cases::xpath_xrust, [
    default => worst_cases::xpath_xrust_case(32),
]);

borrowed_benchmark!(PREPARED_BENCH_XPATH_SXD, bench_xpath_sxd, "adversarial/prepared/xpath/reverse_nodeset", "sxd-xpath/32", worst_cases::XPathSxdCase, usize, worst_cases::xpath_sxd, [
    default => worst_cases::xpath_sxd_case(32),
]);

borrowed_benchmark!(PREPARED_BENCH_XSLT_EXEMEL, bench_xslt_exemel, "adversarial/prepared/xslt/nested_sibling_number", "exemel/32", worst_cases::XsltExemelCase, String, worst_cases::xslt_exemel, [
    default => worst_cases::xslt_exemel_case(32),
]);

borrowed_benchmark!(PREPARED_BENCH_XSLT_XRUST, bench_xslt_xrust, "adversarial/prepared/xslt/nested_sibling_number", "xrust/32", worst_cases::XsltXrustCase, String, worst_cases::xslt_xrust, [
    default => worst_cases::xslt_xrust_case(32),
]);

borrowed_benchmark!(PREPARED_BENCH_C14N_RUN, bench_c14n_run, "adversarial/prepared/c14n/deep_subset", "exemel/64", worst_cases::C14nCase, u64, worst_cases::c14n_run, [
    default => worst_cases::c14n_case(64),
]);

borrowed_benchmark!(PREPARED_BENCH_MANIFEST_RUN, bench_manifest_run, "adversarial/prepared/dsig/references", "manifest/16", worst_cases::ManifestCase, usize, worst_cases::manifest_run, [
    default => worst_cases::manifest_case(16),
]);

borrowed_benchmark!(PREPARED_BENCH_SIGNATURE_XPATH_RUN, bench_signature_xpath_run, "adversarial/prepared/dsig/references", "xpath-transforms/8", worst_cases::SignatureXPathCase, usize, worst_cases::signature_xpath_run, [
    default => worst_cases::signature_xpath_case(8),
]);

borrowed_benchmark!(PREPARED_BENCH_XSD_EXEMEL, bench_xsd_exemel, "adversarial/prepared/xsd/precompiled_pattern", "exemel/128", worst_cases::XsdExemelCase, bool, worst_cases::xsd_exemel, [
    default => worst_cases::xsd_exemel_case(128),
]);

borrowed_benchmark!(PREPARED_BENCH_XSD_FASTXML, bench_xsd_fastxml, "adversarial/prepared/xsd/precompiled_pattern", "fastxml/128", worst_cases::XsdFastxmlCase, bool, worst_cases::xsd_fastxml, [
    default => worst_cases::xsd_fastxml_case(128),
]);

borrowed_benchmark!(PREPARED_BENCH_XSD_ASSERTIONS, bench_xsd_assertions, "adversarial/prepared/xsd/xsd11_assertions", "exemel/64", worst_cases::XsdAssertionCase, bool, worst_cases::xsd_assertions, [
    default => worst_cases::xsd_assertion_case(64),
]);

borrowed_benchmark!(PREPARED_BENCH_FACADE_RUN, bench_facade_run, "adversarial/prepared/exemel/full_pipeline", "exemel/16", worst_cases::FacadeCase, u64, worst_cases::facade_run, [
    default => worst_cases::facade_case(16),
]);

#[metabench::benchmark(
    PREPARED_BENCH_DERIVE_EXPAND_8,
    "adversarial/prepared/derive_impl/expansion",
    "exemel/8"
)]
#[bench::default(worst_cases::derive_expansion_case(8))]
fn bench_derive_expand_8(case: worst_cases::DeriveExpansionCase) -> TokenStream {
    worst_cases::derive_expand(case)
}

#[metabench::benchmark(
    PREPARED_BENCH_DERIVE_EXPAND_32,
    "adversarial/prepared/derive_impl/expansion",
    "exemel/32"
)]
#[bench::default(worst_cases::derive_expansion_case(32))]
fn bench_derive_expand_32(case: worst_cases::DeriveExpansionCase) -> TokenStream {
    worst_cases::derive_expand(case)
}

#[metabench::benchmark(
    PREPARED_BENCH_DERIVE_EXPAND_64,
    "adversarial/prepared/derive_impl/expansion",
    "exemel/64"
)]
#[bench::default(worst_cases::derive_expansion_case(64))]
fn bench_derive_expand_64(case: worst_cases::DeriveExpansionCase) -> TokenStream {
    worst_cases::derive_expand(case)
}

#[metabench::benchmark(
    PREPARED_BENCH_SCHEMATRON_RUN,
    "adversarial/prepared/schematron/rules_lets_owned",
    "exemel/16"
)]
#[bench::default(worst_cases::schematron_case(16))]
fn bench_schematron_run(case: worst_cases::SchematronCase) -> u64 {
    worst_cases::schematron_run(case)
}

fn register_prepared(c: &mut Criterion) {
    core_and_simd(c);
    reader_and_writer(c);
    dom(c);
    derive_and_compile(c);
    xpath_and_xslt(c);
    internal_capabilities(c);
    xsd_and_facade(c);
}

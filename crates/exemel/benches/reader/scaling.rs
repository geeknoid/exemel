/// A flat document with `n` `<item>` elements (~35 bytes each), for size-scaling benches.
fn doc_n(n: usize) -> String {
    let mut s = String::from("<root>");
    for i in 0..n {
        s.push_str(&format!("<item id=\"{i}\">value {i}</item>"));
    }
    s.push_str("</root>");
    s
}

/// A deeply nested document parameterized by depth, for depth-scaling benches.
fn nested_n(depth: usize) -> String {
    let mut s = String::new();
    for _ in 0..depth {
        s.push_str("<a>");
    }
    s.push_str("leaf");
    for _ in 0..depth {
        s.push_str("</a>");
    }
    s
}

// Size scaling: the same flat shape at 1x / 10x / 100x so scaling behaviour (not just a fixed
// instruction count) is visible. The 100x case is a multi-megabyte document (~3.5 MB).
consuming_benchmark!(
    PARSE_SCALE,
    register_case_parse_scale,
    READER_GROUP,
    "parse_scale",
    [x1(doc_n(500)), x10(doc_n(5_000)), x100(doc_n(100_000)),],
    fn parse_scale(xml: String) -> usize {
        let mut r = StringEventReader::from_str(black_box(&xml));
        let mut n = 0;
        while let Some(ev) = r.next_event() {
            if matches!(ev.unwrap().kind(), XmlEvent::StartElement { .. }) {
                n += 1;
            }
        }
        n
    }
);

// Depth scaling: nesting depth 16 / 32 / 64 (recursion / ancestor-stack cost).
consuming_benchmark!(
    PARSE_DEPTH_SCALE,
    register_case_parse_depth_scale,
    READER_GROUP,
    "parse_depth_scale",
    [d16(nested_n(16)), d32(nested_n(32)), d64(nested_n(64)),],
    fn parse_depth_scale(xml: String) -> usize {
        let mut r = StringEventReader::from_str_with_options(
            black_box(&xml),
            &ReaderOptions::default().with_max_depth(2_000),
        );
        let mut n = 0;
        while let Some(ev) = r.next_event() {
            if matches!(ev.unwrap().kind(), XmlEvent::StartElement { .. }) {
                n += 1;
            }
        }
        n
    }
);

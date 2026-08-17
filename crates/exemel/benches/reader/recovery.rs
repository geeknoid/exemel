/// Well-formedness errors that are fatal even in recovery mode, to exercise the error-reporting
/// path itself (position tracking, message construction) rather than only the success path.
fn invalid_document() -> String {
    let mut s = String::from("<root>");
    for i in 0..500 {
        s.push_str(&format!("<item id=\"{i}\">v</item>"));
    }
    // A raw, unescaped `<` inside text content is never well-formed, recovery or not.
    s.push_str("<bad>a < b</bad></root>");
    s
}

// Lenient recovery mode over malformed input (auto-close / drop-stray-end-tag paths).
consuming_benchmark!(
    PARSE_RECOVERY,
    register_case_parse_recovery,
    READER_GROUP,
    "parse_recovery",
    [recover(messy_document()),],
    fn parse_recovery(xml: String) -> usize {
        let mut r = StringEventReader::from_str_with_options(
            black_box(&xml),
            &ReaderOptions::default().with_recover(true),
        );
        let mut n = 0;
        while let Some(ev) = r.next_event() {
            match ev {
                Ok(event) => {
                    n += usize::from(matches!(event.kind(), XmlEvent::StartElement { .. }));
                }
                Err(_) => break,
            }
        }
        n
    }
);

// The error-reporting path itself: strict mode over input containing a genuine well-formedness
// violation, so the walk terminates via `Err` (position tracking + message construction) rather
// than running to `None`.
consuming_benchmark!(
    PARSE_ERROR_PATH,
    register_case_parse_error_path,
    READER_GROUP,
    "parse_error_path",
    [fatal(invalid_document()),],
    fn parse_error_path(xml: String) -> bool {
        let mut r = StringEventReader::from_str(black_box(&xml));
        loop {
            match r.next_event() {
                Some(Ok(_)) => {}
                Some(Err(_)) => return true,
                None => return false,
            }
        }
    }
);

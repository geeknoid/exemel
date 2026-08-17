//! Panic freedom over arbitrary input.

use exemel::stream::adapters::StringEventReader;

#[test]
fn does_not_panic_on_arbitrary_prefixes() {
    // Fuzz-like smoke test: a batch of odd inputs must never panic.
    for s in [
        "",
        "<",
        "<a",
        "<a>",
        "</a>",
        "<a b>",
        "<a b=>",
        "<?",
        "<!--",
        "<![CDATA[",
        "<a>&;</a>",
        "<a>&#zz;</a>",
        "<:a/>",
        "<a::b/>",
        "<a/></a>",
        "&",
        "<a>\u{0}</a>",
    ] {
        let mut r = StringEventReader::from_str(s);
        while let Some(ev) = r.next_event() {
            if ev.is_err() {
                break;
            }
        }
    }
}

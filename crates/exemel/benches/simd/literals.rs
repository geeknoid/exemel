/// A character that stops the plain-literal scanner: its UTF-8 lead byte `0xC2` needs the
/// version table.
const LITERAL_STOP: &str = "©";

fn plain_literal(size: usize) -> Vec<u8> {
    "plain text, ".bytes().cycle().take(size).collect()
}

/// 4 KiB of plain text with a stop character at the end of every `spacing` bytes.
fn literal_with_stops(spacing: usize) -> Vec<u8> {
    let mut text = Vec::with_capacity(4096);
    while text.len() < 4096 {
        text.extend(plain_literal(spacing - LITERAL_STOP.len()));
        text.extend_from_slice(LITERAL_STOP.as_bytes());
    }
    text
}

fn multibyte_literal(size: usize) -> Vec<u8> {
    let text = "héllo wörld ☃ ";
    let mut bytes: Vec<u8> = text.bytes().cycle().take(size).collect();
    while str::from_utf8(&bytes).is_err() {
        bytes.pop();
    }
    bytes
}

// The literal-character check of whole documents and of checked writer text. The sizes sit at and
// beside the scanner's 4-byte and 64-byte thresholds, with short and long tails both on the padded
// path of inputs shorter than a block and on the in-place last block of longer inputs. The `stops`
// inputs resume the scan after each stop character, as its callers do.
consuming_benchmark!(
    PLAIN_LITERAL_RUN,
    register_case_plain_literal_run,
    SIMD_GROUP,
    "plain_literal_run",
    [
        plain_1(plain_literal(1)),
        plain_3(plain_literal(3)),
        plain_4(plain_literal(4)),
        plain_8(plain_literal(8)),
        plain_15(plain_literal(15)),
        plain_16(plain_literal(16)),
        plain_17(plain_literal(17)),
        plain_63(plain_literal(63)),
        plain_64(plain_literal(64)),
        plain_65(plain_literal(65)),
        plain_100(plain_literal(100)),
        plain_127(plain_literal(127)),
        plain_4096(plain_literal(4096)),
        stops_8(literal_with_stops(8)),
        stops_64(literal_with_stops(64)),
        stops_1024(literal_with_stops(1024)),
        multibyte_4096(multibyte_literal(4096)),
    ],
    fn plain_literal_run(text: Vec<u8>) -> usize {
        let text = black_box(text.as_slice());
        let mut offset = 0;
        let mut stops = 0;
        loop {
            offset += bench_simd::plain_literal_run(&text[offset..]);
            if offset == text.len() {
                break black_box(stops);
            }
            stops += 1;
            offset += LITERAL_STOP.len();
        }
    }
);

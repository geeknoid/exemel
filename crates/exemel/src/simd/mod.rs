//! Byte scanners used by the reader, writer, and transforms.

#[cfg(any(test, feature = "internal-bench"))]
pub mod scalar;
mod scan;

#[cfg(any(feature = "internal-bench", test))]
pub use scan::find_byte2;
#[cfg(any(feature = "internal-bench", test))]
pub use scan::find_byte3;
#[cfg(any(test, feature = "internal-bench"))]
pub use scan::{classify_name_run, first_text_escape, validate_utf8};
pub(crate) use scan::{escape_lanes, first_text_or_cr_escape};
#[doc(inline)]
pub use scan::{find_byte, first_attr_escape};

#[cfg(test)]
mod tests {
    #![expect(clippy::cast_possible_truncation, reason = "test code")]
    //! Scanner tests: differential against the scalar reference.

    use super::{
        classify_name_run, find_byte, find_byte2, find_byte3, first_attr_escape, first_text_escape,
        scalar, validate_utf8,
    };
    use alloc::vec;
    use alloc::vec::Vec;
    use core::str::from_utf8;

    /// A tiny deterministic PRNG (xorshift64) so tests need no external crates.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }
        fn byte(&mut self, alphabet: &[u8]) -> u8 {
            alphabet[(self.next() as usize) % alphabet.len()]
        }
    }

    #[test]
    fn find_byte_matches_scalar_across_lengths() {
        let mut rng = Rng(0x1234_5678_9abc_def0);
        // Small alphabet so needles occur frequently, including in the SIMD tail.
        let alphabet = b"ab<&> xyz";
        for len in 0..200usize {
            let mut buf = Vec::with_capacity(len);
            for _ in 0..len {
                buf.push(rng.byte(alphabet));
            }
            for &needle in b"<&>z!" {
                assert_eq!(
                    find_byte(&buf, needle),
                    scalar::find_byte(&buf, needle),
                    "find_byte mismatch len={len} needle={needle}"
                );
            }
            assert_eq!(
                find_byte2(&buf, b'<', b'&'),
                scalar::find_byte2(&buf, b'<', b'&')
            );
            assert_eq!(
                find_byte3(&buf, b'<', b'&', b'>'),
                scalar::find_byte3(&buf, b'<', b'&', b'>')
            );
        }
    }

    #[test]
    fn matches_at_every_position() {
        for len in 1..80usize {
            for pos in 0..len {
                let mut buf = vec![b'.'; len];
                buf[pos] = b'<';
                assert_eq!(find_byte(&buf, b'<'), Some(pos));
                assert_eq!(first_text_escape(&buf), Some(pos));
            }
        }
    }

    #[test]
    fn no_match_returns_none() {
        let buf = vec![b'.'; 100];
        assert_eq!(find_byte(&buf, b'<'), None);
        assert_eq!(first_text_escape(&buf), None);
    }

    #[test]
    fn scanner_finds_xml_delimiters() {
        let haystack = b"hello<world";
        assert_eq!(
            find_byte(haystack, b'<'),
            haystack.iter().position(|&b| b == b'<')
        );
    }

    #[test]
    fn byte_search_public_api_edges() {
        assert_eq!(find_byte(b"", b'x'), None);
        assert_eq!(find_byte(b"abc", b'x'), None);
        assert_eq!(find_byte(b"xabc", b'x'), Some(0));
        assert_eq!(find_byte(b"abcx", b'x'), Some(3));

        assert_eq!(find_byte2(b"", b'x', b'y'), None);
        assert_eq!(find_byte2(b"abc", b'x', b'y'), None);
        assert_eq!(find_byte2(b"xabc", b'x', b'y'), Some(0));
        assert_eq!(find_byte2(b"abcy", b'x', b'y'), Some(3));
        assert_eq!(find_byte2(b"aycx", b'x', b'y'), Some(1));

        assert_eq!(find_byte3(b"", b'x', b'y', b'z'), None);
        assert_eq!(find_byte3(b"abc", b'x', b'y', b'z'), None);
        assert_eq!(find_byte3(b"xabc", b'x', b'y', b'z'), Some(0));
        assert_eq!(find_byte3(b"abcz", b'x', b'y', b'z'), Some(3));
        assert_eq!(find_byte3(b"aycz", b'x', b'y', b'z'), Some(1));
    }

    #[test]
    fn text_escape_public_api_edges() {
        assert_eq!(first_text_escape(b""), None);
        assert_eq!(first_text_escape(b"plain text"), None);
        assert_eq!(first_text_escape(b"&plain"), Some(0));
        assert_eq!(first_text_escape(b"plain<"), Some(5));
        assert_eq!(first_text_escape(b"safe>"), Some(4));
        assert_eq!(first_text_escape(b"ab>cd&ef<"), Some(2));
    }

    #[test]
    fn first_attr_escape_matches_scalar() {
        let mut rng = Rng(0xdead_beef_cafe_1234);
        let alphabet = b"ab&<>\"\t\n\r xyz.";
        for len in 0..200usize {
            let mut buf = Vec::with_capacity(len);
            for _ in 0..len {
                buf.push(rng.byte(alphabet));
            }
            assert_eq!(
                first_attr_escape(&buf),
                scalar::first_attr_escape(&buf),
                "first_attr_escape mismatch len={len}"
            );
        }
        for len in 1..80usize {
            for pos in 0..len {
                let mut buf = vec![b'.'; len];
                buf[pos] = b'"';
                assert_eq!(first_attr_escape(&buf), Some(pos));
            }
        }
    }

    #[test]
    fn first_attr_escape_public_api_edges_and_boundaries() {
        let word = size_of::<usize>();

        assert_eq!(first_attr_escape(b""), None);
        assert_eq!(first_attr_escape(b"plain text"), None);
        assert_eq!(first_attr_escape(b"&plain"), Some(0));
        assert_eq!(first_attr_escape(b"plain\r"), Some(5));
        assert_eq!(first_attr_escape(b"ab\ncd&ef<"), Some(2));

        for &escape in b"&<>\"\t\n\r" {
            let mut at_start = vec![b'a'; word + 3];
            at_start[0] = escape;
            assert_eq!(first_attr_escape(&at_start), Some(0));

            let mut at_end = vec![b'a'; word + 3];
            let last = at_end.len() - 1;
            at_end[last] = escape;
            assert_eq!(first_attr_escape(&at_end), Some(last));
        }

        let mut no_match = vec![b'a'; word * 3 + 2];
        assert_eq!(first_attr_escape(&no_match), None);

        for &pos in &[
            word - 1,
            word,
            word + 1,
            word * 2 - 1,
            word * 2,
            no_match.len() - 1,
        ] {
            no_match.fill(b'a');
            no_match[pos] = b'"';
            assert_eq!(first_attr_escape(&no_match), Some(pos));
        }
    }

    #[test]
    fn validate_utf8_matches_std() {
        let mut rng = Rng(0x0f0f_0f0f_1234_5678);
        for len in 0..300usize {
            // Mostly ASCII with occasional high bytes to exercise both paths (and invalid seqs).
            let mut buf = Vec::with_capacity(len);
            for _ in 0..len {
                let r = rng.next();
                buf.push(if r.is_multiple_of(5) {
                    (r >> 8) as u8 | 0x80
                } else {
                    (r % 0x60 + 0x20) as u8
                });
            }
            assert_eq!(
                validate_utf8(&buf),
                from_utf8(&buf).is_ok(),
                "validate_utf8 mismatch len={len}"
            );
        }
        assert!(validate_utf8("héllo — 😀 mixed".as_bytes()));
        assert!(!validate_utf8(b"ok\x80bad"));
    }

    #[test]
    fn validate_utf8_public_api_edges() {
        assert!(validate_utf8(b""));
        assert!(validate_utf8(b"ascii"));
        assert!(validate_utf8("é".as_bytes()));
        assert!(validate_utf8(&[0xF0, 0x9F, 0x98, 0x80]));
        assert!(!validate_utf8(&[0x80]));
        assert!(!validate_utf8(&[0xC3]));
    }

    #[test]
    fn classify_name_run_stops_at_non_name() {
        assert_eq!(classify_name_run(b"book-1 rest"), 6); // stops at the space
        assert_eq!(classify_name_run(b"ns:local="), 8); // stops at '='
        assert_eq!(classify_name_run(b"plain"), 5);
        assert_eq!(classify_name_run(b" leading"), 0);
        let mut buf = b"name".to_vec();
        buf.push(0xC3);
        assert_eq!(classify_name_run(&buf), 4);
    }

    #[test]
    fn classify_name_run_public_api_edges() {
        assert_eq!(classify_name_run(b""), 0);
        assert_eq!(classify_name_run(b"AZaz09_:.-"), 10);
        assert_eq!(classify_name_run(b"?name"), 0);
        assert_eq!(classify_name_run(b"name?"), 4);
        assert_eq!(classify_name_run(&[0xC3, b'n', b'a', b'm', b'e']), 0);
    }

    #[test]
    fn scalar_public_api_edges() {
        assert_eq!(scalar::find_byte(b"", b'x'), None);
        assert_eq!(scalar::find_byte(b"abc", b'x'), None);
        assert_eq!(scalar::find_byte(b"xabc", b'x'), Some(0));
        assert_eq!(scalar::find_byte(b"abcx", b'x'), Some(3));

        assert_eq!(scalar::find_byte2(b"", b'x', b'y'), None);
        assert_eq!(scalar::find_byte2(b"abc", b'x', b'y'), None);
        assert_eq!(scalar::find_byte2(b"xabc", b'x', b'y'), Some(0));
        assert_eq!(scalar::find_byte2(b"abcy", b'x', b'y'), Some(3));
        assert_eq!(scalar::find_byte2(b"aycx", b'x', b'y'), Some(1));

        assert_eq!(scalar::find_byte3(b"", b'x', b'y', b'z'), None);
        assert_eq!(scalar::find_byte3(b"abc", b'x', b'y', b'z'), None);
        assert_eq!(scalar::find_byte3(b"xabc", b'x', b'y', b'z'), Some(0));
        assert_eq!(scalar::find_byte3(b"abcz", b'x', b'y', b'z'), Some(3));
        assert_eq!(scalar::find_byte3(b"aycz", b'x', b'y', b'z'), Some(1));

        assert_eq!(scalar::first_attr_escape(b""), None);
        assert_eq!(scalar::first_attr_escape(b"plain"), None);
        assert_eq!(scalar::first_attr_escape(b"&plain"), Some(0));
        assert_eq!(scalar::first_attr_escape(b"plain\r"), Some(5));
        assert_eq!(scalar::first_attr_escape(b"ab\ncd&ef<"), Some(2));
    }
}

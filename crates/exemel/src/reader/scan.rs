//! Low-level structural boundary-finding — the single source of the coarse XML scanning shared by
//! the lean [`RawReader`](crate::reader::RawReader) and the strict cooked [`StringEventReader`](crate::stream::adapters::StringEventReader).
//!
//! These helpers locate token *boundaries* only. They perform no validation, entity/attribute
//! cooking, namespace resolution, or position tracking — each reader layers its own semantics on
//! top. Centralizing them here means the tricky quote-/bracket-aware scans (the genuinely
//! complicated code) exist exactly once, so a fix to, say, the DOCTYPE-extent logic benefits both
//! readers. Everything is a pure function of the input bytes and a start offset; every returned
//! offset is *relative to that start offset*.

use crate::reader::chars;
use crate::reader::helpers::{add, advance};
use memchr::{memchr, memchr2, memchr3, memmem};

/// Offset of the next `<` in `bytes[from..]` (the end of a character-data run), or `None` if the
/// input has no further `<`.
#[inline]
// #[gamma::skip(parameter.default_shadow, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
pub(super) fn next_lt(bytes: &[u8], from: usize) -> Option<usize> {
    // #[gamma::skip(expr.increment, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
    find_byte(b'<', &bytes[from..])
}

const LANES: usize = size_of::<u64>();
const LOW_BITS: u64 = u64::MAX / 0xFF;
const HIGH_BITS: u64 = LOW_BITS << 7;
/// Words checked inline before a longer search pays for `memchr`'s indirect vector dispatch.
const INLINE_WORDS: usize = 4;
/// Candidate first-byte matches [`find`] checks itself before it hands off to `memmem`.
const FIND_PROBES: usize = 8;

/// Sets the high bit of the lowest lane equal to `needle`. Higher lanes can carry false
/// positives from the subtraction borrow, so callers use only the lowest set bit.
#[expect(
    clippy::inline_always,
    reason = "SWAR scan step on the hot tokenizer path"
)]
#[inline(always)]
const fn lanes_equal(word: u64, needle: u8) -> u64 {
    let x = word ^ (LOW_BITS * needle as u64);
    x.wrapping_sub(LOW_BITS) & !x & HIGH_BITS
}

/// Sets the high bit of the lowest lane below `bound`, which must not exceed `0x80`. As with
/// [`lanes_equal`], only the lowest set bit is exact.
#[expect(
    clippy::inline_always,
    reason = "SWAR scan step on the hot tokenizer path"
)]
#[inline(always)]
const fn lanes_below(word: u64, bound: u8) -> u64 {
    word.wrapping_sub(LOW_BITS * bound as u64) & !word & HIGH_BITS
}

#[expect(
    clippy::inline_always,
    reason = "SWAR scan step on the hot tokenizer path"
)]
#[inline(always)]
const fn first_lane(mask: u64) -> usize {
    (mask.trailing_zeros() / 8) as usize
}

/// [`memchr`] with the short distances typical of markup resolved inline.
#[expect(
    clippy::inline_always,
    reason = "SWAR scan step on the hot tokenizer path"
)]
#[inline(always)]
pub(super) fn find_byte(needle: u8, haystack: &[u8]) -> Option<usize> {
    let (words, remainder) = haystack.as_chunks::<LANES>();
    if
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "An empty word prefix falls through to memchr over the identical whole remainder.")]
    words.is_empty() {
        return remainder.iter().position(|&byte| byte == needle);
    }
    for (index, word) in words
        .iter()
        .take(
            // #[gamma::skip(expr.increment, tag = "equivalent", reason = "The extra inline word overlaps the unchanged memchr fallback; the first match is unchanged.")]
            INLINE_WORDS,
        )
        .enumerate()
    {
        let mask = lanes_equal(u64::from_le_bytes(*word), needle);
        if mask != 0 {
            return Some(index * LANES + first_lane(mask));
        }
    }
    let skipped =
        // #[gamma::skip(arith.mul_to_div, tag = "equivalent", reason = "An earlier fallback only repeats already searched nonmatching bytes.")]
        words.len().min(
            // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "An earlier fallback only repeats already searched nonmatching words.")]
            INLINE_WORDS) * LANES;
    memchr(needle, &haystack[skipped..]).map(|found| skipped + found)
}

/// Whether `bytes` holds `first` immediately followed by `second`. A two-byte `str::contains`
/// builds a generic substring searcher per call, which costs far more on short text.
pub(super) fn contains_pair(bytes: &[u8], first: u8, second: u8) -> bool {
    let mut from = 0;
    while let Some(rel) = find_byte(first, &bytes[from..]) {
        // #[gamma::skip(arith.add_to_mul, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
        let at = from + rel;
        if bytes.get(at + 1) == Some(&second) {
            return true;
        }
        // #[gamma::skip(arith.add_to_mul, literal.int_decrement, stmt.delete_assign, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
        from = at + 1;
    }
    false
}

/// Offset (relative to `from`) of the first byte of `bytes[from..]` that is XML whitespace,
/// `stop`, or `other_stop`, or the remaining length when there is none. The word scan stops at
/// any byte up to a space; the scalar finish steps past a control byte matched there and covers
/// the bytes after the last whole word.
#[expect(
    clippy::inline_always,
    reason = "SWAR scan step on the hot tokenizer path"
)]
#[inline(always)]
fn token_end(bytes: &[u8], from: usize, stop: u8, other_stop: u8) -> usize {
    let rest = &bytes[from..];
    let (words, _) = rest.as_chunks::<LANES>();
    let mut i = 0;
    for word in words {
        let word = u64::from_le_bytes(*word);
        let mask = lanes_below(
            word,
            // #[gamma::skip(literal.byte_to_distinct, tag = "equivalent", reason = "Raising the conservative threshold adds ordinary candidates; the scalar finish still tests exact whitespace and delimiters.")]
            b' ' +
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "An extra threshold byte only adds conservative candidates for the unchanged scalar finish.")]
                1,
        ) | lanes_equal(word, stop)
            | lanes_equal(word, other_stop);
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "With a zero mask first_lane returns eight, consuming one trigger-free word before the same scalar finish.")]
        mask !=
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Lane masks are zero or have a high lane bit, never one; the extra zero-mask branch skips one trigger-free word.")]
                0
        {
            // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "The unchanged consuming scalar finish searches from an earlier cursor and returns the same first delimiter.")]
            i +=
                // #[gamma::skip(call.replace_with_default, call_result.default, tag = "equivalent", reason = "A zero candidate offset only begins the exact scalar finish earlier.")]
                first_lane(mask);
            break;
        }
        // #[gamma::skip(assign.add_to_mul, stmt.delete_assign, tag = "equivalent", reason = "The word loop is finite; leaving its cursor at zero only makes the exact consuming scalar finish search the whole token.")]
        i += LANES;
    }
    while i < rest.len() && !is_ws(rest[i]) && rest[i] != stop && rest[i] != other_stop {
        // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "The scalar token scanner must consume each non-delimiter.")]
        advance(
            &mut i,
            // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "A zero token stride repeats the same non-delimiter.")]
            1,
        );
    }
    i
}

/// Locate the closing `quote` of an attribute value that starts at `from`. Returns the quote's
/// offset relative to `from`, and whether the value holds a byte that value normalization must
/// rewrite: `&`, `<`, tab, line feed, carriage return, or any non-ASCII byte when `non_ascii` is
/// set. Returns `None` when the input ends before the quote.
#[inline]
pub(super) fn quoted_value(
    bytes: &[u8],
    from: usize,
    quote: u8,
    non_ascii: bool,
) -> Option<(usize, bool)> {
    let high = if
    // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Conservatively stopping the word scan at non-ASCII bytes changes no result: the scalar finish still uses the actual non_ascii flag and advances every unchanged byte.")]
    non_ascii {
        HIGH_BITS
    } else {
        // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "An extra low mask bit only stops word skipping earlier; scalar decoding still recognizes the same actual triggers and consumes uninteresting bytes.")]
        0
    };
    let rest = &bytes[from..];
    let mut i = 0;
    loop {
        // Skip whole words free of the quote, a rewritten byte, and any other control byte.
        while let Some(word) = rest[i..].first_chunk::<LANES>() {
            let word = u64::from_le_bytes(*word);
            let mask = lanes_equal(word, quote)
                | lanes_equal(word, b'&')
                | lanes_equal(word, b'<')
                | lanes_below(
                    word,
                    // #[gamma::skip(literal.byte_to_distinct, tag = "equivalent", reason = "The replacement raises the conservative word threshold, adding printable bytes that the unchanged scalar finish simply consumes.")]
                    b' ',
                )
                | (
                    // #[gamma::skip(bitwise.and_to_or, tag = "equivalent", reason = "OR only adds candidate lanes; the scalar finish retains the real trigger predicates and advances when a conservative candidate is ordinary.")]
                    word & high
                );
            if
            // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "A zero word mask has no real trigger and first_lane(0) advances exactly one whole word; leaving the word loop there resumes the same scalar/word scan.")]
            mask !=
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Actual lane masks are zero or have a high lane bit, never one; the extra zero-mask branch advances one known trigger-free word via first_lane(0).")]
                0
            {
                // #[gamma::skip(assign.add_to_mul, tag = "timeout", reason = "Multiplying a zero cursor cannot reach the matched lane and repeats the scan.")]
                // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "Beginning the scalar finish before the matched lane cannot skip a trigger; its mandatory byte stride reaches the same quote and decode flag.")]
                i +=
                    // #[gamma::skip(call.replace_with_default, call_result.default, tag = "equivalent", reason = "A zero candidate offset only scans earlier bytes through the unchanged scalar finish, which advances until the same first real trigger.")]
                    first_lane(mask);
                // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "The matched word must leave the word loop before the scalar finish.")]
                break;
            }
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Without a word stride the same uninteresting word is scanned forever.")]
            i += LANES;
        }
        let byte = *rest.get(i)?;
        if byte == quote {
            return Some((i, false));
        }
        if matches!(byte, b'&' | b'<' | b'\t' | b'\n' | b'\r') || (non_ascii && byte >= 0x80) {
            let close = find_byte(quote, &rest[i + 1..])?;
            return Some((i + 1 + close, true));
        }
        // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The scalar attribute scanner must consume a byte on every iteration.")]
        i +=
            // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "A zero scalar stride leaves the attribute scanner on the same byte.")]
            1;
    }
}

/// [`memchr2`] with the short distances typical of markup resolved inline.
#[expect(
    clippy::inline_always,
    reason = "SWAR scan step on the hot text-decoding path"
)]
#[inline(always)]
pub(super) fn find_byte2(first: u8, second: u8, haystack: &[u8]) -> Option<usize> {
    let (words, remainder) = haystack.as_chunks::<LANES>();
    if
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "An empty word prefix falls through to memchr2 over the same remainder.")]
    words.is_empty() {
        return remainder
            .iter()
            .position(|&byte| byte == first || byte == second);
    }
    for (index, word) in words
        .iter()
        .take(
            // #[gamma::skip(expr.increment, tag = "equivalent", reason = "The extra inline word overlaps the unchanged memchr2 fallback.")]
            INLINE_WORDS,
        )
        .enumerate()
    {
        let word = u64::from_le_bytes(*word);
        let mask = lanes_equal(word, first) | lanes_equal(word, second);
        if mask != 0 {
            return Some(index * LANES + first_lane(mask));
        }
    }
    let skipped =
        // #[gamma::skip(arith.mul_to_div, tag = "equivalent", reason = "An earlier fallback repeats only bytes already found nonmatching.")]
        words.len().min(
            // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "An earlier fallback repeats only words already found nonmatching.")]
            INLINE_WORDS) * LANES;
    memchr2(first, second, &haystack[skipped..]).map(|found| skipped + found)
}

/// [`memchr3`] with the short distances typical of markup resolved inline.
#[expect(
    clippy::inline_always,
    reason = "SWAR scan step on the hot tokenizer path"
)]
#[inline(always)]
pub(super) fn find_byte3(first: u8, second: u8, third: u8, haystack: &[u8]) -> Option<usize> {
    let (words, remainder) = haystack.as_chunks::<LANES>();
    if
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "An empty word prefix falls through to memchr3 over the same remainder.")]
    words.is_empty() {
        return remainder
            .iter()
            .position(|&byte| byte == first || byte == second || byte == third);
    }
    for (index, word) in words
        .iter()
        .take(
            // #[gamma::skip(expr.increment, tag = "equivalent", reason = "The extra inline word overlaps the unchanged memchr3 fallback.")]
            INLINE_WORDS,
        )
        .enumerate()
    {
        let word = u64::from_le_bytes(*word);
        let mask = lanes_equal(word, first) | lanes_equal(word, second) | lanes_equal(word, third);
        if mask != 0 {
            return Some(index * LANES + first_lane(mask));
        }
    }
    let skipped =
        // #[gamma::skip(arith.mul_to_div, tag = "equivalent", reason = "An earlier fallback repeats only bytes already found nonmatching.")]
        words.len().min(
            // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "An earlier fallback repeats only words already found nonmatching.")]
            INLINE_WORDS) * LANES;
    memchr3(first, second, third, &haystack[skipped..]).map(|found| skipped + found)
}

/// Offset of the first occurrence of `needle` in `bytes[from..]`, or `None`. Used to find the
/// closing delimiter of comments (`-->`), CDATA (`]]>`), processing instructions / declarations
/// (`?>`), and single-byte terminators such as an end tag's `>`.
///
/// Delimiters are short and their first byte is rare in markup, so a few byte probes beat
/// building a one-shot substring searcher. Text dense in the first byte hands the remainder
/// to `memmem`, which keeps the worst case linear with a small constant.
#[inline]
pub(super) fn find(bytes: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    let haystack = &bytes[from..];
    let Some((&first, tail)) = needle.split_first() else {
        return Some(0);
    };
    let mut at = 0;
    #[expect(
        clippy::needless_parens_on_range_literals,
        reason = "Keep the probe range's lower literal isolated from its range mutation scope"
    )]
    for _ in
        // #[gamma::skip(range.exclusive_to_inclusive, tag = "equivalent", reason = "One extra candidate probe searches the same candidates as the fallback.")]
        (
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "The loop index is unused; one fewer probe transfers earlier to the same substring search.")]
            0
        )..
            // #[gamma::skip(expr.decrement, expr.increment, tag = "equivalent", reason = "Changing probe count only transfers to the same memmem search earlier or later.")]
            FIND_PROBES
    {
        at += find_byte(first, &haystack[at..])?;
        if haystack[at + 1..].starts_with(tail) {
            return Some(at);
        }
        // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "The bounded probe loop may recheck the same failed candidate; the unchanged memmem fallback still searches from that candidate and finds the same first full delimiter. Campaign: 1d180f840f67.")]
        at +=
        // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "The bounded probe loop may recheck the same failed candidate; the unchanged memmem fallback still searches from that candidate and finds the same first full delimiter. Campaign: 69624830ce7d.")]
        1;
    }
    memmem::find(&haystack[at..], needle).map(|found| at + found)
}

/// End of a `<!DOCTYPE ...>` region: the offset (relative to `from`) of the top-level `>` that
/// closes it, or `None` if the region is unterminated. `from` must point just past the leading
/// `<!`. An internal subset `[ ... ]` may itself contain `>`, and quoted literals may contain
/// `>`, `[`, or `]`; both are handled so a bracketed or quoted terminator cannot end the region
/// (or the subset) early.
pub(super) fn doctype_extent(bytes: &[u8], from: usize) -> Option<usize> {
    let mut i = from;
    let mut depth = 0_usize;
    loop {
        i += doctype_delimiter(bytes.get(i..)?)?;
        match bytes[i] {
            quote @ (b'"' | b'\'') => {
                // #[gamma::skip(assign.add_to_sub, tag = "timeout", reason = "Retreating instead of consuming a quoted DTD literal loses scanner progress.")]
                i += 1 + find_byte(quote, &bytes[i + 1..])?;
            }
            b'<' => {
                if bytes[i..].starts_with(b"<!--") {
                    let rel = memmem::find(&bytes[i + 4..], b"-->")?;
                    // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "The DTD scanner must consume a completed comment before revisiting the input.")]
                    advance(&mut i, add(add(4, rel), 3));
                    continue;
                }
                if bytes[i..].starts_with(b"<?") {
                    let rel = memmem::find(&bytes[i + 2..], b"?>")?;
                    // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "The DTD scanner must consume a completed processing instruction.")]
                    advance(&mut i, add(add(2, rel), 2));
                    continue;
                }
            }
            b'[' => depth += 1,
            b']' => depth = depth.saturating_sub(1),
            b'>' if depth == 0 => return Some(i - from),
            _ => {}
        }
        advance(&mut i, 1);
    }
}

/// Offset of the first byte in `rest` that [`doctype_extent`] must look at: a quote, a bracket,
/// or an angle bracket.
#[inline]
fn doctype_delimiter(rest: &[u8]) -> Option<usize> {
    let (words, tail) = rest.as_chunks::<LANES>();
    for (index, word) in words.iter().enumerate() {
        let word = u64::from_le_bytes(*word);
        let mask = lanes_equal(word, b'<')
            | lanes_equal(word, b'>')
            | lanes_equal(word, b'"')
            | lanes_equal(word, b'\'')
            | lanes_equal(word, b'[')
            | lanes_equal(word, b']');
        if mask != 0 {
            return Some(index * LANES + first_lane(mask));
        }
    }
    tail.iter()
        .position(|&byte| matches!(byte, b'<' | b'>' | b'"' | b'\'' | b'[' | b']'))
        .map(|at| words.len() * LANES + at)
}

/// The result of scanning a start (or empty-element) tag's structural extent with [`start_tag`].
pub(super) struct StartTagScan {
    /// Offset just past the element name, which is also the first byte of the attribute region.
    pub(super) name_end: usize,
    /// Offset just past the last byte of the attribute region (excludes an empty tag's `/`).
    pub(super) attrs_end: usize,
    /// Offset just past the closing `>`.
    pub(super) tag_end: usize,
    /// Whether this was an empty-element tag (`<name .../>`).
    pub(super) empty: bool,
}

/// Locate the structural pieces of a start tag whose `<` is at `from`. Splits the element name
/// (up to whitespace, `>`, or `/`) from the attribute region and scans to the tag-closing `>`,
/// skipping any `>` inside a quoted attribute value. Returns `None` if the tag is unterminated.
///
/// This finds *boundaries* only: it neither validates the name nor parses attributes. The lean
/// [`RawReader`](crate::reader::RawReader) exposes the attribute region lazily; the strict cooked reader
/// re-scans it with full well-formedness checks. Per the grammar
/// (`EmptyElemTag ::= '<' Name (S Attribute)* S? '/>'`) the `/` of an empty tag must be
/// immediately before `>`, so whitespace between `/` and `>` does not make an empty tag.
#[inline]
pub(super) fn start_tag(bytes: &[u8], from: usize) -> Option<StartTagScan> {
    let name_start =
        // #[gamma::skip(arith.add_to_mul, tag = "equivalent", reason = "Starting token_end at the verified less-than opener includes one ordinary non-delimiter byte and yields the same absolute name_end and tag boundaries.")]
        from +
            // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "The less-than opener is not token_end whitespace, slash or greater-than; including it leaves the absolute end of the name unchanged.")]
            1;
    let mut i = name_start + token_end(bytes, name_start, b'>', b'/');
    let name_end = i;
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Declining the immediate-terminator shortcut lets the general scanner find the same unquoted greater-than.")]
    if bytes.get(
        // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "The preceding name byte is not greater-than; declining this shortcut yields the same general scan.")]
        i,
    ) == Some(&b'>')
    {
        return Some(StartTagScan {
            name_end,
            attrs_end: i,
            tag_end: i + 1,
            empty: false,
        });
    }
    if
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Declining the immediate-empty-tag shortcut lets the general scanner find the same slash and terminator.")]
    bytes.get(
        // #[gamma::skip(range.exclusive_to_inclusive, tag = "equivalent", reason = "A three-byte slice cannot equal the two-byte marker; the general scanner returns the same boundaries.")]
        // #[gamma::skip(expr.decrement, expr.increment, tag = "equivalent", reason = "Only an immediate-terminator shortcut changes. The general quote-aware loop still finds the same tag terminator and slash; the byte preceding name_end is part of the name, never a slash. Campaign: b056dd0f849e dde256981da9.")]
        (
                i
            )..
                // #[gamma::skip(arith.add_to_mul, expr.decrement, expr.increment, tag = "equivalent", reason = "An altered marker slice declines the shortcut; the general scanner returns the same empty-tag boundaries.")]
                (i +
                    // #[gamma::skip(literal.int_decrement, literal.int_increment, literal.int_to_zero, tag = "equivalent", reason = "A non-two-byte slice declines this shortcut; the general scanner returns the same boundaries.")]
                    2),
    ) == Some(b"/>")
    {
        return Some(StartTagScan {
            name_end,
            attrs_end: i,
            tag_end: i + 2,
            empty: true,
        });
    }
    // Scan to the tag-closing `>`, jumping with `memchr` between the only bytes that matter — a
    // quote (which opens a value whose `>`/quote bytes must be skipped) or the terminating `>`.
    loop {
        let rel = find_byte3(b'"', b'\'', b'>', &bytes[i..])?;
        i += rel;
        if bytes[i] == b'>' {
            // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
            break;
        }
        let quote = bytes[i];
        let close = find_byte(quote, &bytes[i + 1..])?;
        // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
        advance(&mut i, add(add(1, close), 1));
        // A quoted value usually closes the tag, which spares the next three-needle scan.
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Only an immediate-terminator shortcut changes. The general quote-aware loop still finds the same tag terminator and slash; the byte preceding name_end is part of the name, never a slash. Campaign: 454eae27546a.")]
        bytes.get(
            // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "Only an immediate-terminator shortcut changes. The general quote-aware loop still finds the same tag terminator and slash; the byte preceding name_end is part of the name, never a slash. Campaign: ce7e48a4eb3f.")]
            i,
        ) == Some(&b'>')
        {
            // #[gamma::skip(loop.break_to_continue, loop.delete_break, tag = "equivalent", reason = "Only an immediate-terminator shortcut changes. The general quote-aware loop still finds the same tag terminator and slash; the byte preceding name_end is part of the name, never a slash. Campaign: 393ed3360368 2d903a49465e.")]
            break;
        }
    }
    let empty =
    // #[gamma::skip(logical.and_remove_left, relational.gt_to_ge, tag = "equivalent", reason = "Only an immediate-terminator shortcut changes. The general quote-aware loop still finds the same tag terminator and slash; the byte preceding name_end is part of the name, never a slash. Campaign: 5afb0fb587a1 32e0dfb9cdcf.")]
    i > name_end && bytes[i - 1] == b'/';
    let attrs_end = if empty { i - 1 } else { i };
    Some(StartTagScan {
        name_end,
        attrs_end,
        tag_end: i + 1,
        empty,
    })
}

/// Whether `b` is XML structural whitespace (`S`).
#[inline]
pub(super) const fn is_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n')
}

/// Length of the leading run of ASCII XML `NameChar` bytes.
#[inline]
pub(super) fn ascii_name_run(name: &[u8]) -> usize {
    table_run(name, &chars::NAME_CHAR_ASCII)
}

/// Length of the leading run of ASCII XML `NameChar` bytes other than `:`. Most names are short,
/// so the first word is scanned byte by byte before whole words are classified.
#[inline]
pub(super) fn ascii_ncname_run(name: &[u8]) -> usize {
    let head = name
        .iter()
        .take(
            // #[gamma::skip(expr.increment, tag = "equivalent", reason = "The block/head scan only establishes an accepted prefix; an earlier fallback or a zero block count rechecks those same bytes with the unchanged per-byte acceptance table. Campaign: a56415ad6e16.")]
            LANES,
        )
        .take_while(|&&b| NCNAME_CHAR_ASCII[usize::from(b)])
        .count();
    if
    // #[gamma::skip(cond.always_false, relational.lt_to_gt, tag = "equivalent", reason = "The block/head scan only establishes an accepted prefix; an earlier fallback or a zero block count rechecks those same bytes with the unchanged per-byte acceptance table. Campaign: 6b7aa87501a9 04844dd01d0a.")]
    head < LANES {
        return head;
    }
    head + table_run(&name[head..], &NCNAME_CHAR_ASCII)
}

/// ASCII `NameChar` bytes other than `:`; bytes `>= 0x80` map to `false`.
static NCNAME_CHAR_ASCII: [bool; 256] = const {
    let mut table = [false; 256];
    let mut b = 0u8;
    while b < 0x80 {
        table[b as usize] = b != b':' && chars::is_ascii_name_char(b);
        b += 1;
    }
    table
};

/// Length of the leading run of bytes that `table` accepts. Whole words fold their lookups
/// without a branch per byte; the first rejected word and the tail fall back to a byte scan.
fn table_run(bytes: &[u8], table: &[bool; 256]) -> usize {
    let mut run = 0;
    for chunk in bytes.as_chunks::<LANES>().0 {
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "The block/head scan only establishes an accepted prefix; an earlier fallback or a zero block count rechecks those same bytes with the unchanged per-byte acceptance table. Campaign: e0c45fc45866.")]
        !chunk.iter().fold(
            // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "The block/head scan only establishes an accepted prefix; an earlier fallback or a zero block count rechecks those same bytes with the unchanged per-byte acceptance table. Campaign: 2f3e317f504d.")]
            true,
            |all, &b| all & table[usize::from(b)],
        ) {
            break;
        }
        // #[gamma::skip(assign.add_to_mul, stmt.delete_assign, tag = "equivalent", reason = "The block/head scan only establishes an accepted prefix; an earlier fallback or a zero block count rechecks those same bytes with the unchanged per-byte acceptance table. Campaign: 48da36839bb6 fcb298336327.")]
        run += LANES;
    }
    run + bytes[run..]
        .iter()
        .take_while(|&&b| table[usize::from(b)])
        .count()
}

#[cfg(test)]
mod name_run_tests {
    use super::{
        ascii_name_run, ascii_ncname_run, contains_pair, doctype_extent, find, find_byte,
        find_byte2, find_byte3, is_ws, quoted_value, start_tag, token_end,
    };
    use alloc::vec;
    use alloc::vec::Vec;
    use core::str;
    use memchr::memmem;
    use memchr::{memchr, memchr3};

    #[test]
    fn campaign_multi_needle_scans_match_bytewise_oracles_at_every_lane() {
        for length in [1, 7, 8, 24, 32, 33, 39, 40, 41, 65] {
            for position in 0..length {
                for needle in *b"!?#" {
                    let mut bytes = vec![b'a'; length];
                    bytes[position] = needle;
                    assert_eq!(
                        find_byte2(b'!', b'?', &bytes),
                        bytes.iter().position(|&byte| byte == b'!' || byte == b'?'),
                        "length {length}, position {position}, needle {needle}"
                    );
                    assert_eq!(
                        find_byte3(b'!', b'?', b'#', &bytes),
                        bytes
                            .iter()
                            .position(|&byte| matches!(byte, b'!' | b'?' | b'#')),
                        "length {length}, position {position}, needle {needle}"
                    );
                }
            }
        }
    }

    #[test]
    fn campaign_doctype_delimiters_report_exact_word_and_tail_offsets() {
        for length in [1, 7, 8, 9, 16, 17, 33] {
            for position in 0..length {
                for delimiter in *b"<>\"'[]" {
                    let mut bytes = vec![b'a'; length];
                    bytes[position] = delimiter;
                    assert_eq!(super::doctype_delimiter(&bytes), Some(position));
                }
            }
        }
    }

    #[test]
    fn find_matches_memmem() {
        let dense: Vec<u8> = b"-a".repeat(20).into_iter().chain(*b"-->").collect();
        for input in [
            &b""[..],
            b"-",
            b"->",
            b"a->b-->",
            b"--->",
            b"- - - - - - - - - - -->",
            b"]]]>",
            b"]] ]]>",
            b"x?y?>",
            b"?",
            dense.as_slice(),
        ] {
            for needle in [&b"-->"[..], b"]]>", b"?>", b">", b""] {
                for from in 0..=input.len().min(3) {
                    assert_eq!(
                        find(input, from, needle),
                        memmem::find(&input[from..], needle),
                        "{input:?} {from} {needle:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn contains_pair_matches_window_search() {
        for input in [
            &b""[..],
            b"-",
            b"a-",
            b"--",
            b"a-b-c",
            b"a-b-c--",
            b"---",
            b"-a-a-a-a-a-a-a-a-a-a-a-a-a-a-a-a--",
            b"&&#",
            b"&a&b#",
        ] {
            for (first, second) in [(b'-', b'-'), (b'&', b'#')] {
                let expected = input.windows(2).any(|w| w == [first, second]);
                assert_eq!(
                    contains_pair(input, first, second),
                    expected,
                    "{input:?} {first} {second}"
                );
            }
        }
    }

    #[test]
    fn quoted_value_matches_scalar_for_every_byte_and_lane() {
        let filler = [b'a', b'!', b'%', b'\'', b'=', b'0', 0x7F, b';'];
        for byte in 0..=u8::MAX {
            for at in 0..20 {
                for non_ascii in [false, true] {
                    for close in [None, Some(at + 1), Some(19)] {
                        let mut input: Vec<u8> =
                            (0..20).map(|i| filler[i % filler.len()]).collect();
                        input[at] = byte;
                        if let Some(close) = close
                            && close > at
                            && close < input.len()
                        {
                            input[close] = b'"';
                        }
                        for from in [0, 1, 3] {
                            let Some(rest) = input.get(from..) else {
                                continue;
                            };
                            let expected = rest.iter().position(|&b| b == b'"').map(|end| {
                                let decode = rest[..end].iter().any(|&b| {
                                    matches!(b, b'&' | b'<' | b'\t' | b'\n' | b'\r')
                                        || (non_ascii && b >= 0x80)
                                });
                                (end, decode)
                            });
                            assert_eq!(
                                quoted_value(&input, from, b'"', non_ascii),
                                expected,
                                "{input:?} {from} {non_ascii}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn token_end_matches_scalar_for_every_byte_and_lane() {
        // Neighbours of the word-scan bounds and needles catch borrow, carry, and sign errors.
        let filler = [b'a', b'!', 0xFF, 0x80, b'?', b'=' + 1, b'0', 0x7F];
        for byte in 0..=u8::MAX {
            for at in 0..20 {
                for control in [None, Some(0x01), Some(0x1F)] {
                    let mut input: Vec<u8> = (0..20).map(|i| filler[i % filler.len()]).collect();
                    input[at] = byte;
                    if let Some(control) = control
                        && at > 2
                    {
                        input[at - 2] = control;
                    }
                    for from in [0, 1, 3] {
                        let expected = input[from..]
                            .iter()
                            .position(|&b| is_ws(b) || b == b'>' || b == b'/')
                            .unwrap_or(input.len() - from);
                        assert_eq!(
                            token_end(&input, from, b'>', b'/'),
                            expected,
                            "{input:?} {from}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn find_byte_matches_memchr_for_every_length_and_position() {
        for len in 0..48 {
            for first in 0..=len {
                for second in [first + 1, first + 7, first + 8, len] {
                    let mut input = vec![b'x'; len];
                    for (index, byte) in input.iter_mut().enumerate() {
                        // Bytes one above and below the needle catch borrow and carry errors.
                        *byte = if index % 2 == 0 { b'<' - 1 } else { b'<' + 1 };
                    }
                    for at in [first, second] {
                        if let Some(byte) = input.get_mut(at) {
                            *byte = b'<';
                        }
                    }
                    assert_eq!(find_byte(b'<', &input), memchr(b'<', &input), "{input:?}");
                    let mut three = input.clone();
                    if let Some(byte) = three.get_mut(first) {
                        *byte = b'"';
                    }
                    assert_eq!(
                        find_byte3(b'"', b'<', b'&', &three),
                        memchr3(b'"', b'<', b'&', &three),
                        "{three:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn find_byte_reports_matches_past_the_inline_words() {
        for len in 30..80 {
            let mut input = vec![0_u8; len];
            input[len - 1] = 0x80;
            assert_eq!(find_byte(0x80, &input), Some(len - 1));
            assert_eq!(find_byte3(0x80, 0xFF, 0x7F, &input), Some(len - 1));
            assert_eq!(find_byte(0xFF, &input), None);
            assert_eq!(find_byte3(0x01, 0xFF, 0x7F, &input), None);
        }
    }

    #[test]
    fn word_path_matches_scalar_classification_for_every_byte_and_lane() {
        let word = super::LANES;
        for byte in 0..=u8::MAX {
            for base in [0, word] {
                for lane in 0..word {
                    let mut input = [b'n'; super::LANES * 3];
                    input[base + lane] = byte;
                    let name_char = |b: u8| b < 0x80 && crate::chars::is_ascii_name_char(b);
                    let expected = input.iter().take_while(|&&b| name_char(b)).count();
                    assert_eq!(
                        ascii_name_run(&input),
                        expected,
                        "byte {byte:#04x} at {}",
                        base + lane
                    );
                    let expected = input
                        .iter()
                        .take_while(|&&b| b != b':' && name_char(b))
                        .count();
                    assert_eq!(
                        ascii_ncname_run(&input),
                        expected,
                        "ncname byte {byte:#04x} at {}",
                        base + lane
                    );
                }
            }
        }
    }

    #[test]
    fn reader_support_doctype_extent_skips_nested_delimiters_exactly() {
        for input in [
            "xx<!DOCTYPE r [<!ELEMENT r (#PCDATA)>]>",
            "xx<!DOCTYPE r [<!-- fake > ] --><?pi fake > ?>] >",
            "xx<!DOCTYPE r <!-- fake > --> >",
            "xx<!DOCTYPE r <?pi fake > ?> >",
            "xx<!DOCTYPE r SYSTEM 'a>[b]'>",
            "xx<!DOCTYPE r [[[]]]>",
            "xx<!DOCTYPE r [[x] > ]>",
        ] {
            let from = 4;
            assert_eq!(
                doctype_extent(input.as_bytes(), from),
                Some(input.len() - 1 - from),
                "{input:?}"
            );
        }
        assert_eq!(doctype_extent(b"xx<!DOCTYPE r [", 4), None);
        assert_eq!(doctype_extent(b"xx<!DOCTYPE r [<!--", 4), None);
        assert_eq!(doctype_extent(b"xx<!DOCTYPE r [<?pi", 4), None);
        let comment_bracket = b"<!DOCTYPE r [<!-- ] > -->] >";
        assert_eq!(
            doctype_extent(comment_bracket, 2),
            Some(comment_bracket.len() - 3)
        );
        let pi_bracket = b"<!DOCTYPE r [<?pi ] > ?>] >";
        assert_eq!(doctype_extent(pi_bracket, 2), Some(pi_bracket.len() - 3));
    }

    /// Byte-at-a-time reference implementation of `doctype_extent` for differential testing.
    fn doctype_extent_scalar(bytes: &[u8], from: usize) -> Option<usize> {
        let mut i = from;
        let mut depth = 0_usize;
        let mut quote = 0_u8;
        loop {
            let &b = bytes.get(i)?;
            if quote != 0 {
                if b == quote {
                    quote = 0;
                }
            } else if bytes[i..].starts_with(b"<!--") {
                i += 4 + memmem::find(&bytes[i + 4..], b"-->")? + 3;
                continue;
            } else if bytes[i..].starts_with(b"<?") {
                i += 2 + memmem::find(&bytes[i + 2..], b"?>")? + 2;
                continue;
            } else {
                match b {
                    b'"' | b'\'' => quote = b,
                    b'[' => depth += 1,
                    b']' => depth = depth.saturating_sub(1),
                    b'>' if depth == 0 => return Some(i - from),
                    _ => {}
                }
            }
            i += 1;
        }
    }

    #[test]
    fn doctype_extent_matches_scalar_on_generated_subsets() {
        let tokens: [&[u8]; 14] = [
            b"a",
            b"bcdefghij",
            b"\"",
            b"'",
            b"[",
            b"]",
            b">",
            b"<",
            b"<!--",
            b"-->",
            b"<?",
            b"?>",
            b" ",
            b"<!ELEMENT e (#PCDATA)>",
        ];
        let mut seed = 0x2545_f491_u32;
        for _ in 0..20_000 {
            let mut input = b"<!DOCTYPE".to_vec();
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            for _ in 0..(seed >> 16) % 24 {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                input.extend_from_slice(tokens[(seed >> 16) as usize % tokens.len()]);
            }
            for from in [2, 3, input.len() + 1] {
                assert_eq!(
                    doctype_extent(&input, from),
                    doctype_extent_scalar(&input, from),
                    "{:?} from {from}",
                    str::from_utf8(&input)
                );
            }
        }
    }

    #[test]
    fn reader_support_start_tag_offsets_cover_every_structural_path() {
        let plain = start_tag(b"xx<n>", 2).expect("plain tag");
        assert_eq!(plain.name_end, 4);
        assert_eq!(plain.attrs_end, 4);
        assert_eq!(plain.tag_end, 5);
        assert!(!plain.empty);

        let empty = start_tag(b"xx<n/>", 2).expect("empty tag");
        assert_eq!(empty.name_end, 4);
        assert_eq!(empty.attrs_end, 4);
        assert_eq!(empty.tag_end, 6);
        assert!(empty.empty);

        let attributed = br#"xx<n a=">" b='v'/>tail"#;
        let scan = start_tag(attributed, 2).expect("attributed empty tag");
        assert_eq!(&attributed[3..scan.name_end], b"n");
        assert_eq!(
            &attributed[scan.name_end..scan.attrs_end],
            br#" a=">" b='v'"#
        );
        assert_eq!(&attributed[scan.tag_end..], b"tail");
        assert!(scan.empty);

        assert!(start_tag(br#"xx<n a="unterminated"#, 2).is_none());
    }

    #[test]
    fn reader_support_ascii_name_run_pins_word_and_remainder_boundaries() {
        let word = super::LANES;
        for len in 0..=(word * 3 + 2) {
            let valid = vec![b'a'; len];
            assert_eq!(ascii_name_run(&valid), len, "valid length {len}");

            if len > 0 {
                let mut invalid = valid;
                invalid[len - 1] = b'/';
                assert_eq!(ascii_name_run(&invalid), len - 1, "invalid length {len}");
            }
        }
    }
}

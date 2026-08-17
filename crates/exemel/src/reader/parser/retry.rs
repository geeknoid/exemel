//! Monotonic lookahead for a lexical scan that suspended the parser.
//!
//! Retry state survives rollback. With initial credit B and N new decoded bytes, charged
//! incomplete work cannot exceed B + 8N. Semantic retries still charge their whole prefix;
//! merely discounting old bytes while replaying the parser would not give this CPU bound.

use super::Parser;
use crate::Error;
use crate::decode_predefined_entity;
use crate::reader::chars;

/// Rescanning work credited per newly supplied byte. 8 allows several retries over short pushes;
/// a lower value rejects legitimate chunked input sooner, a higher one allows more rescanning.
const WORK_PER_INPUT_BYTE: usize = 8;

#[cfg(test)]
mod interrupted_campaign_tests {
    use super::*;
    use crate::stream::ReaderOptions;

    #[test]
    fn parser_compaction_preserves_retry_progress_and_credits_only_new_bytes() {
        let input = "<r>abc";
        let mut parser = Parser::new(ReaderOptions::default());
        parser.credit_incremental_input(input);
        parser.incremental_work_remaining = 0;
        parser.pos = 3;
        parser.wait_for_scan(input, 3, ScanKind::Name);
        parser.compact(input, 3);
        let scan = parser
            .retry_scan
            .get()
            .expect("campaign fixture must succeed");
        assert_eq!((scan.start, scan.checked), (0, 3));
        parser.credit_incremental_input("abcd");
        assert_eq!(parser.incremental_work_remaining, 8);
    }

    #[test]
    fn compaction_rebases_an_incomplete_reference() {
        let mut scan = RetryScan {
            start: 10,
            checked: 20,
            kind: ScanKind::Text {
                reference: Some(15),
            },
            coalesced: Some(CoalescedScan {
                payload_to: 18,
                remaining: 7,
            }),
        };
        scan.compact(4);
        assert_eq!((scan.start, scan.checked), (6, 16));
        assert!(matches!(
            scan.kind,
            ScanKind::Text {
                reference: Some(11)
            }
        ));
        let coalesced = scan.coalesced.expect("campaign fixture must succeed");
        assert_eq!((coalesced.payload_to, coalesced.remaining), (14, 7));
    }

    #[test]
    fn only_fresh_input_credits_exactly_eight_work_units_per_byte() {
        let mut parser = Parser::new(ReaderOptions::default());
        parser.incremental_work_remaining = 0;
        parser.credit_incremental_input("abc");
        assert_eq!(parser.incremental_work_remaining, 24);
        parser.credit_incremental_input("abc");
        assert_eq!(parser.incremental_work_remaining, 24);
        parser.credit_incremental_input("abcde");
        assert_eq!(parser.incremental_work_remaining, 40);
    }

    #[test]
    #[expect(
        clippy::panic,
        reason = "an unexpected continuation variant must fail the fixture"
    )]
    fn initial_start_tag_continuation_has_not_counted_an_attribute() {
        let mut parser = Parser::new(ReaderOptions::default());
        parser.retry_tag_start = Some(3);
        parser.wait_for_start_tag();
        let scan = parser
            .retry_scan
            .get()
            .expect("campaign fixture must succeed");
        let ScanKind::StartTag(tag) = scan.kind else {
            panic!("tag continuation");
        };
        assert_eq!(
            (scan.start, scan.checked, tag.name_start, tag.attributes),
            (3, 4, 4, 0)
        );
        assert!(parser.retry_tag_start.is_none());
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) enum ScanKind {
    Delimited {
        needle: &'static str,
        text_limit: bool,
    },
    Name,
    Text {
        reference: Option<usize>,
    },
    Reference,
    Whitespace,
    CdataOpener,
    StartTag(TagScan),
}

#[derive(Clone, Copy, Debug)]
pub(super) struct TagScan {
    state: TagState,
    name_start: usize,
    attributes: usize,
}

#[derive(Clone, Copy, Debug)]
enum TagState {
    Name { attribute: bool },
    Between { whitespace: bool },
    Equals,
    Quote,
    Value(u8),
    EmptyClose,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct RetryScan {
    start: usize,
    checked: usize,
    kind: ScanKind,
    coalesced: Option<CoalescedScan>,
}

#[derive(Clone, Copy, Debug)]
struct CoalescedScan {
    payload_to: usize,
    remaining: usize,
}

impl CoalescedScan {
    /// Count the payload up to `end` against the remaining budget, or return `true` when it may
    /// not fit.
    fn needs_parse(&mut self, end: usize) -> bool {
        // Raw payload bounds normalized/decoded output from above. Ignore CDATA syntax, and
        // re-enter the semantic parser only when normalization could affect the length decision.
        let added = end - self.payload_to;
        if added > self.remaining {
            return true;
        }
        self.remaining -= added;
        self.payload_to = end;
        false
    }
}

impl RetryScan {
    pub(super) fn compact(&mut self, n: usize) {
        self.start -= n;
        self.checked -= n;
        if let Some(coalesced) = &mut self.coalesced {
            coalesced.payload_to -= n;
        }
        if let ScanKind::Text {
            reference: Some(at),
        } = &mut self.kind
        {
            *at -= n;
        }
        if let ScanKind::StartTag(tag) = &mut self.kind {
            tag.name_start -= n;
        }
    }
}

impl Parser {
    #[inline]
    pub(super) fn check_lexical_len(&self, len: usize) -> Result<(), Error> {
        if len > self.options.max_lexical_len() {
            return Err(self.lexical_limit_err());
        }
        Ok(())
    }

    #[cold]
    #[inline(never)]
    fn lexical_limit_err(&self) -> Error {
        self.err_ctx(Error::resource_limit, "lexical scan limit exceeded")
    }

    #[cold]
    #[inline(never)]
    pub(super) fn check_start_tag_length(&self, input: &str, start: usize) -> Result<(), Error> {
        let bytes = &input.as_bytes()[start..];
        let limit = self.options.max_lexical_len();
        if bytes.len() <= limit {
            return Ok(());
        }
        let mut quote = None;
        for &byte in &bytes[..limit] {
            match (quote, byte) {
                // #[gamma::skip(match_guard.always_false, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
                (Some(expected), actual) if expected == actual => quote = None,
                (None, b'\'' | b'"') => quote = Some(byte),
                (None, b'>') => return Ok(()),
                _ => {}
            }
        }
        self.check_lexical_len(limit.saturating_add(
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "The early return for bytes.len() <= limit guarantees limit < usize::MAX, so both limit.saturating_add(1) and limit.saturating_add(2) exceed limit and return the identical lexical_limit_err().")]
            1,
        ))
    }

    pub(super) fn credit_incremental_input(&mut self, input: &str) {
        let fresh = input.len().saturating_sub(self.incremental_credited_to);
        self.incremental_credited_to = input.len();
        self.incremental_work_remaining = self
            .incremental_work_remaining
            .saturating_add(fresh.saturating_mul(WORK_PER_INPUT_BYTE))
            .min(self.options.max_incremental_work());
    }

    pub(super) fn wait_for_scan(&self, input: &str, start: usize, kind: ScanKind) {
        self.retry_scan.set(Some(RetryScan {
            start,
            checked: input.len(),
            kind,
            coalesced: None,
        }));
    }

    pub(super) fn wait_for_start_tag(&mut self) {
        let Some(start) = self.retry_tag_start.take() else {
            return;
        };
        // On the first suspension only, scan the existing tag prefix once more. Subsequent
        // refills retain the quote/name/attribute state rather than replaying earlier values.
        self.retry_scan.set(Some(RetryScan {
            start,
            checked: start + 1,
            kind: ScanKind::StartTag(TagScan {
                state: TagState::Name { attribute: false },
                name_start: start + 1,
                attributes: 0,
            }),
            coalesced: None,
        }));
    }

    /// Bound the scan that coalesced text has just suspended on by the text budget left after
    /// `output_len` bytes of output.
    pub(super) fn limit_coalesced_retry(&self, input: &str, output_len: usize) {
        let mut scan = self
            .retry_scan
            .get()
            .expect("coalesced text suspends only after waiting for a scan");
        let partial = match scan.kind {
            ScanKind::Delimited { needle, .. } => (
                // #[gamma::skip(literal.int_decrement, range.exclusive_to_inclusive, tag = "equivalent", reason = "An empty delimiter prefix always matches but produces zero, exactly the unchanged unwrap_or(0) fallback. Campaign: 46d2d4f74b9a af0752765c14.")]
                1..needle.len()
            )
                .rev()
                .find(|&n| input.as_bytes()[scan.start..].ends_with(&needle.as_bytes()[..n]))
                .unwrap_or(0),
            _ => 0,
        };
        scan.coalesced = Some(CoalescedScan {
            payload_to: input.len() - partial,
            remaining: self.options.max_text_len().saturating_sub(output_len),
        });
        self.retry_scan.set(Some(scan));
    }

    /// Return `None` when the semantic parser may resume, or the actual bytes inspected while
    /// proving that the blocking scan is still incomplete. Parser replay is charged separately.
    #[expect(clippy::too_many_lines, reason = "coupled lexical continuation states")]
    fn resume_scan(&mut self, input: &str) -> Result<Option<usize>, Error> {
        let Some(mut scan) = self.retry_scan.take() else {
            return Ok(None);
        };
        if input.len() == scan.checked {
            self.retry_scan.set(Some(scan));
            return Ok(Some(0));
        }
        let bytes = input.as_bytes();
        let mut from = scan.checked;
        let mut work = input.len() - from;
        let limit = 'scan: loop {
            match scan.kind {
                ScanKind::Delimited { needle, text_limit } => {
                    let overlap = from.saturating_sub(needle.len() - 1).max(scan.start);
                    work = work.saturating_add(from - overlap);
                    if let Some(end) = crate::reader::scan::find(bytes, overlap, needle.as_bytes())
                    {
                        let Some(coalesced) = &mut scan.coalesced else {
                            return Ok(None);
                        };
                        let end = overlap + end;
                        if end - scan.start > self.options.max_text_len()
                            || coalesced.needs_parse(end)
                        {
                            return Ok(None);
                        }
                        scan.start = end + needle.len();
                        scan.kind = ScanKind::Text { reference: None };
                        coalesced.payload_to = scan.start;
                        from = scan.start;
                        continue;
                    }
                    if text_limit {
                        let partial = (
                            // #[gamma::skip(range.exclusive_to_inclusive, tag = "equivalent", reason = "A complete suffix delimiter would have been found by the preceding overlap search; the added full-length candidate cannot match here.")]
                            // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "Including an empty delimiter prefix only replaces the existing unwrap_or(0) fallback with the same zero.")]
                            1..needle.len()
                        )
                            .rev()
                            .find(|&n| bytes[scan.start..].ends_with(&needle.as_bytes()[..n]))
                            .unwrap_or(0);
                        let confirmed = input.len() - partial;
                        if Self::coalesced_payload_needs_parse(&mut scan, confirmed) {
                            return Ok(None);
                        }
                        break Some((confirmed - scan.start, "text length limit exceeded"));
                    }
                    break Some((input.len() - scan.start, "lexical scan limit exceeded"));
                }
                ScanKind::Name => {
                    if input[from..].chars().any(|c| !chars::is_name_char(c)) {
                        return Ok(None);
                    }
                    break Some((input.len() - scan.start, "name length limit exceeded"));
                }
                ScanKind::Reference => {
                    if memchr::memchr2(b';', b'<', &bytes[from..]).is_some() {
                        return Ok(None);
                    }
                    break Some((input.len() - scan.start, "text length limit exceeded"));
                }
                ScanKind::Text { mut reference } => {
                    let mut at = from;
                    loop {
                        if let Some(begin) = reference {
                            let Some(end) = memchr::memchr2(b';', b'<', &bytes[at..]) else {
                                // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "An incomplete reference has no terminator; continuing repeats the same search without advancing.")]
                                break;
                            };
                            at += end;
                            if bytes[at] == b'<' {
                                return Ok(None);
                            }
                            let name = &input[begin + 1..at];
                            if let Some(number) = name.strip_prefix('#') {
                                if chars::decode_numeric_char_ref(number, self.doc_is_11).is_none()
                                {
                                    return Ok(None);
                                }
                            } else if decode_predefined_entity(name).is_none() {
                                return Ok(None);
                            }
                            reference = None;
                        } else {
                            let Some(end) = memchr::memchr2(b'<', b'&', &bytes[at..]) else {
                                // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "Without a text delimiter the retry must yield instead of searching the same suffix forever.")]
                                break;
                            };
                            at += end;
                            if bytes[at] == b'<' {
                                if scan.coalesced.is_none()
                                    || at - scan.start > self.options.max_text_len()
                                    || Self::coalesced_payload_needs_parse(&mut scan, at)
                                {
                                    return Ok(None);
                                }
                                scan.start = at;
                                // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The CDATA opener needs a new scan state; retaining Text revisits the same less-than byte.")]
                                scan.kind = ScanKind::CdataOpener;
                                from = at;
                                continue 'scan;
                            }
                            reference = Some(at);
                        }
                        // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "After '&' the reference search ignores '&'; after ';' the text search ignores ';'. Each next search reaches the same boundary without this stride.")]
                        at +=
                            // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "A zero stride leaves '&' or ';' for the next state, whose delimiter search ignores that byte and reaches the same next boundary.")]
                            1;
                    }
                    scan.kind = ScanKind::Text { reference };
                    if Self::coalesced_payload_needs_parse(&mut scan, input.len()) {
                        return Ok(None);
                    }
                    break Some((input.len() - scan.start, "text length limit exceeded"));
                }
                ScanKind::Whitespace => {
                    let mut at = from;
                    while at < input.len() {
                        let len = self.ws_len_at(input, at);
                        if
                        // #[gamma::skip(cond.always_false, cond.negate, relational.eq_to_ne, tag = "timeout", reason = "Zero whitespace length must exit; otherwise the cursor advances by zero forever.")]
                        len ==
                            // #[gamma::skip(literal.int_increment, tag = "timeout", reason = "Testing for one instead of zero fails to exit at non-whitespace and repeats a zero stride.")]
                            0
                        {
                            return Ok(None);
                        }
                        // #[gamma::skip(assign.add_to_mul, stmt.delete_assign, tag = "timeout", reason = "The whitespace retry must consume each nonzero run, not repeat it.")]
                        at += len;
                    }
                    break Some((input.len() - scan.start, "lexical scan limit exceeded"));
                }
                ScanKind::CdataOpener => {
                    work = work.saturating_add(from - scan.start);
                    let rest = &bytes[scan.start..];
                    if rest.starts_with(b"<![CDATA[")
                        && let Some(coalesced) = &mut scan.coalesced
                    {
                        scan.start += 9;
                        scan.kind = ScanKind::Delimited {
                            needle: "]]>",
                            text_limit: true,
                        };
                        coalesced.payload_to = scan.start;
                        from = scan.start;
                        continue;
                    }
                    if
                    // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "CdataOpener always retains a coalesced budget: a matching full opener is consumed above, while every other full-length rest fails the prefix test.")]
                    // #[gamma::skip(relational.ge_to_gt, tag = "equivalent", reason = "At exactly nine bytes a matching opener is consumed above; a mismatching opener is already rejected by the other disjunct.")]
                    rest.len() >=
                        // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Moving the threshold to ten affects only a full nine-byte opener, which is either consumed above or rejected by the other disjunct.")]
                        9
                        || !b"<![CDATA[".starts_with(rest)
                    {
                        return Ok(None);
                    }
                    break
                        // #[gamma::skip(loop.break_value_default, tag = "equivalent", reason = "This break value is an Option and its default is already None.")]
                        None;
                }
                ScanKind::StartTag(mut tag) => {
                    self.check_start_tag_length(input, scan.start)?;
                    let mut at = from;
                    if self.resume_start_tag(input, &mut at, &mut tag)? {
                        return Ok(None);
                    }
                    scan.kind = ScanKind::StartTag(tag);
                    break
                        // #[gamma::skip(loop.break_value_default, tag = "equivalent", reason = "This break value is an Option and its default is already None.")]
                        None;
                }
            }
        };
        if let Some((len, context)) = limit {
            let max = match scan.kind {
                ScanKind::Name => self.options.max_name_len(),
                ScanKind::Delimited {
                    text_limit: false, ..
                }
                | ScanKind::Whitespace => self.options.max_lexical_len(),
                _ => self.options.max_text_len(),
            };
            if len > max {
                self.pos = scan.start;
                return Err(self.err_ctx(Error::resource_limit, context));
            }
        }
        scan.checked = input.len();
        self.retry_scan.set(Some(scan));
        Ok(Some(work))
    }

    fn coalesced_payload_needs_parse(scan: &mut RetryScan, end: usize) -> bool {
        scan.coalesced
            .as_mut()
            .is_some_and(|coalesced| coalesced.needs_parse(end))
    }

    fn resume_start_tag(
        &mut self,
        input: &str,
        at: &mut usize,
        tag: &mut TagScan,
    ) -> Result<bool, Error> {
        let bytes = input.as_bytes();
        while *at < bytes.len() {
            match tag.state {
                TagState::Name { attribute } => {
                    let c = input[*at..]
                        .chars()
                        .next()
                        .expect("available UTF-8 character");
                    if *at == tag.name_start && !chars::is_name_start(c) {
                        return Ok(true);
                    }
                    if chars::is_name_char(c) {
                        // #[gamma::skip(assign.add_to_mul, stmt.delete_assign, tag = "timeout", reason = "The name retry must consume each character; multiplication or omission leaves a stationary cursor.")]
                        *at += c.len_utf8();
                        if *at - tag.name_start > self.options.max_name_len() {
                            self.pos = tag.name_start;
                            return Err(
                                self.err_ctx(Error::resource_limit, "name length limit exceeded")
                            );
                        }
                    } else {
                        // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "A completed name must transition to equals or between-attributes; retaining Name revisits its delimiter.")]
                        tag.state = if attribute {
                            TagState::Equals
                        } else {
                            TagState::Between { whitespace:
                                // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "A delimiter ending the element name cannot start an attribute name. With no whitespace both flag values request semantic parsing; whitespace sets the flag true in either case.")]
                                false }
                        };
                    }
                }
                TagState::Between { mut whitespace } => {
                    let len = self.ws_len_at(input, *at);
                    if
                    // #[gamma::skip(cond.negate, relational.ne_to_eq, cond.always_true, tag = "timeout", reason = "Only nonzero whitespace runs may take the advancing branch; zero repeats this state forever.")]
                    len !=
                        // #[gamma::skip(literal.int_increment, tag = "timeout", reason = "A one-byte sentinel admits a zero stride and prevents reaching the next tag token.")]
                        0
                    {
                        // #[gamma::skip(assign.add_to_mul, stmt.delete_assign, tag = "timeout", reason = "Between attributes a nonzero whitespace run must be consumed.")]
                        *at += len;
                        whitespace = true;
                        tag.state = TagState::Between { whitespace };
                    } else {
                        match bytes[*at] {
                            b'>' => return Ok(true),
                            b'/' => {
                                *at += 1;
                                tag.state = TagState::EmptyClose;
                            }
                            _ if !whitespace
                                || tag.attributes >= self.options.max_attributes_per_element() =>
                            {
                                return Ok(true);
                            }
                            _ => {
                                tag.name_start = *at;
                                // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The next attribute must enter Name; keeping Between revisits the same initial byte.")]
                                tag.state = TagState::Name { attribute: true };
                            }
                        }
                    }
                }
                TagState::Equals | TagState::Quote => {
                    let len = self.ws_len_at(input, *at);
                    if
                    // #[gamma::skip(cond.always_true, cond.negate, relational.ne_to_eq, tag = "timeout", reason = "A zero whitespace run must fall through to the equals or quote token rather than continue.")]
                    len !=
                        // #[gamma::skip(literal.int_increment, tag = "timeout", reason = "A one-byte sentinel admits a zero stride in the equals/quote retry.")]
                        0
                    {
                        // #[gamma::skip(assign.add_to_mul, stmt.delete_assign, tag = "timeout", reason = "The equals/quote retry must consume each whitespace run before continuing.")]
                        *at += len;
                        continue;
                    }
                    match (tag.state, bytes[*at]) {
                        (TagState::Equals, b'=') => tag.state = TagState::Quote,
                        (TagState::Quote, quote @ (b'\'' | b'"')) => {
                            tag.state = TagState::Value(quote);
                        }
                        _ => return Ok(true),
                    }
                    *at += 1;
                }
                TagState::Value(quote) => {
                    let Some(end) = memchr::memchr(quote, &bytes[*at..]) else {
                        *at = bytes.len();
                        return Ok(false);
                    };
                    *at += end + 1;
                    tag.attributes += 1;
                    tag.state = TagState::Between { whitespace: false };
                }
                TagState::EmptyClose => return Ok(true),
            }
        }
        Ok(false)
    }

    #[cfg_attr(
        test,
        expect(
            clippy::semicolon_outside_block,
            reason = "cfg must guard the assignment with a block on stable Rust"
        )
    )]
    pub(super) fn charge_incremental_work(&mut self, bytes: usize) -> Result<(), Error> {
        let Some(remaining) = self.incremental_work_remaining.checked_sub(bytes) else {
            return Err(self.err_ctx(
                Error::resource_limit,
                "incremental parsing work limit exceeded",
            ));
        };
        self.incremental_work_remaining = remaining;
        #[cfg(test)]
        {
            self.incremental_work_charged = self.incremental_work_charged.saturating_add(bytes);
        }
        Ok(())
    }

    pub(super) fn suspend_scan(&mut self, input: &str) -> Result<bool, Error> {
        match self.resume_scan(input)? {
            Some(bytes) => {
                self.charge_incremental_work(bytes)?;
                Ok(true)
            }
            None => Ok(false),
        }
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::unwrap_used,
        clippy::panic,
        reason = "retry-state regression assertions"
    )]

    use super::*;
    use crate::stream::ReaderOptions;
    use alloc::format;

    #[test]
    fn replay_quoted_attribute_suspensions_exist_only_for_incomplete_input() {
        for quote in ["\"", "'"] {
            let input = format!("{quote}value");
            let mut parser = Parser::new(ReaderOptions::default());
            assert!(matches!(
                parser.read_attr_value_scanned(&input, false),
                Err(crate::reader::parse_failure::ParseFailure::NeedMore)
            ));
            let scan = parser
                .retry_scan
                .get()
                .expect("an unfinished quote records a delimiter checkpoint");
            assert_eq!(scan.start, 1);
            assert!(
                matches!(scan.kind, ScanKind::Delimited { needle, text_limit: false } if needle == quote)
            );
            let mut parser = Parser::new(ReaderOptions::default());
            assert!(matches!(
                parser.read_attr_value_scanned(&input, true),
                Err(crate::reader::parse_failure::ParseFailure::Error(error)) if error.is_unexpected_eof()
            ));
            assert!(parser.retry_scan.get().is_none());
        }
    }

    #[test]
    fn replay_coalescing_suspensions_charge_the_normalized_accumulated_output() {
        for (input, output_len, partial) in [
            ("", 0, 0),
            ("<![CDATA[abc", 3, 0),
            ("<![CDATA[abc]]", 3, 2),
            ("a<![CDATA[b", 2, 0),
            ("a<![CDATA[b]]>", 2, 0),
            ("ab", 2, 0),
            ("\r\n", 1, 0),
            ("a<![C", 1, 0),
        ] {
            let mut parser = Parser::new(
                ReaderOptions::default()
                    .with_coalesce_character_data(true)
                    .with_max_text_len(10),
            );
            assert!(
                matches!(
                    parser.parse_coalesced_text(input, false),
                    Err(crate::reader::parse_failure::ParseFailure::NeedMore)
                ),
                "{input:?}"
            );
            let scan = parser
                .retry_scan
                .get()
                .expect("a suspension keeps its lexical checkpoint");
            let budget = scan
                .coalesced
                .expect("every coalescing suspension keeps its output budget");
            assert_eq!(budget.remaining, 10 - output_len, "{input:?}");
            assert_eq!(budget.payload_to, input.len() - partial, "{input:?}");
        }
    }

    #[test]
    fn replay_outside_root_whitespace_has_no_text_limit_and_waits_only_without_markup() {
        let mut parser = Parser::new(ReaderOptions::default().with_max_text_len(0));
        parser.phase = crate::reader::phase::Phase::Content;
        assert!(matches!(
            parser.parse_content("\t ", false),
            Err(crate::reader::parse_failure::ParseFailure::NeedMore)
        ));
        let scan = parser
            .retry_scan
            .get()
            .expect("outside-root whitespace records a delimiter scan");
        assert!(matches!(
            scan.kind,
            ScanKind::Delimited {
                needle: "<",
                text_limit: false
            }
        ));
        assert!(
            parser
                .resume_scan("\t  ")
                .expect("whitespace is not a text event")
                .is_some()
        );
        assert!(
            parser
                .resume_scan("\t  <r>")
                .expect("markup ends the whitespace scan")
                .is_none()
        );

        let mut parser = Parser::new(ReaderOptions::default());
        parser.phase = crate::reader::phase::Phase::Content;
        assert!(matches!(
            parser.parse_content("\t <r>", false),
            Ok(Some(crate::XmlEvent::StartElement { .. }))
        ));
    }

    fn pending(kind: ScanKind, start: usize, checked: usize, max: usize) -> Parser {
        let parser = Parser::new(
            ReaderOptions::default()
                .with_max_name_len(max)
                .with_max_text_len(max),
        );
        parser.retry_scan.set(Some(RetryScan {
            start,
            checked,
            kind,
            coalesced: None,
        }));
        parser
    }

    #[test]
    fn replay_completed_cdata_resumes_after_its_delimiter_and_interprets_only_following_references()
    {
        let mut parser = pending(
            ScanKind::Delimited {
                needle: "]]>",
                text_limit: true,
            },
            0,
            1,
            50,
        );
        let mut scan = parser.retry_scan.get().unwrap();
        scan.coalesced = Some(CoalescedScan {
            payload_to: 1,
            remaining: 49,
        });
        parser.retry_scan.set(Some(scan));
        let input = "x&unknown;]]>y";
        assert_eq!(parser.resume_scan(input).unwrap(), Some(14));
        let scan = parser.retry_scan.get().unwrap();
        assert!(matches!(scan.kind, ScanKind::Text { reference: None }));
        assert_eq!(scan.start, 13);
        assert_eq!(scan.checked, input.len());
        assert_eq!(scan.coalesced.unwrap().payload_to, input.len());
        assert_eq!(scan.coalesced.unwrap().remaining, 39);

        for input in ["x]]>&unknown;", "x]]><r/>"] {
            let mut parser = pending(
                ScanKind::Delimited {
                    needle: "]]>",
                    text_limit: true,
                },
                0,
                1,
                50,
            );
            let mut scan = parser.retry_scan.get().unwrap();
            scan.coalesced = Some(CoalescedScan {
                payload_to: 1,
                remaining: 49,
            });
            parser.retry_scan.set(Some(scan));
            assert_eq!(parser.resume_scan(input).unwrap(), None, "{input}");
            assert!(parser.retry_scan.get().is_none());
        }
    }

    #[test]
    fn replay_coalesced_raw_limits_distinguish_offsets_remaining_output_and_exact_boundaries() {
        for (input, start, checked, payload_to, remaining, expected) in [
            ("abcd<![C", 0, 2, 2, 2, Some((6, 4, 0))),
            ("xxx\r\na<![C", 3, 5, 5, 3, Some((5, 6, 2))),
            ("\r\n\r\na<![C", 0, 4, 4, 2, None),
        ] {
            let mut parser = pending(ScanKind::Text { reference: None }, start, checked, 4);
            let mut scan = parser.retry_scan.get().unwrap();
            scan.coalesced = Some(CoalescedScan {
                payload_to,
                remaining,
            });
            parser.retry_scan.set(Some(scan));
            let result = parser.resume_scan(input).unwrap();
            assert_eq!(result, expected.map(|(work, _, _)| work), "{input:?}");
            if let Some((_, next_start, left)) = expected {
                let scan = parser.retry_scan.get().unwrap();
                assert!(matches!(scan.kind, ScanKind::CdataOpener));
                assert_eq!(scan.start, next_start);
                assert_eq!(scan.coalesced.unwrap().payload_to, next_start);
                assert_eq!(scan.coalesced.unwrap().remaining, left);
            } else {
                assert!(parser.retry_scan.get().is_none());
            }
        }
    }

    #[test]
    fn replay_pending_delimiters_keep_attribute_and_remaining_coalesced_limits_distinct() {
        let mut parser = pending(
            ScanKind::Delimited {
                needle: "'",
                text_limit: false,
            },
            0,
            1,
            1,
        );
        assert_eq!(parser.resume_scan("abcdef").unwrap(), Some(5));
        assert_eq!(parser.retry_scan.get().unwrap().checked, 6);

        let mut parser = pending(ScanKind::CdataOpener, 0, 4, 6);
        let mut scan = parser.retry_scan.get().unwrap();
        scan.coalesced = Some(CoalescedScan {
            payload_to: 4,
            remaining: 4,
        });
        parser.retry_scan.set(Some(scan));
        assert_eq!(parser.resume_scan("<![CDATA[abcde").unwrap(), None);
        assert!(parser.retry_scan.get().is_none());
    }

    #[test]
    fn replay_a_less_than_after_a_valid_reference_name_requires_semantic_parsing() {
        for input in ["a&amp<tail", "a&#65<tail", "a&#x41<tail"] {
            let mut parser = pending(ScanKind::Text { reference: Some(1) }, 0, 4, 100);
            assert_eq!(parser.resume_scan(input).unwrap(), None, "{input}");
            assert!(parser.retry_scan.get().is_none());
        }
    }

    #[test]
    fn replay_whitespace_continuations_charge_exact_bytes_and_scan_the_remaining_tag_suffix() {
        for (input, xml11, work) in [("xx  \t", false, 2), ("xx \u{85}\u{2028}", true, 5)] {
            let mut parser = pending(ScanKind::Whitespace, 2, 3, 100);
            parser.doc_is_11 = xml11;
            assert_eq!(parser.resume_scan(input).unwrap(), Some(work));
            assert_eq!(parser.retry_scan.get().unwrap().checked, input.len());
            assert_eq!(parser.resume_scan(input).unwrap(), Some(0));
        }

        let mut parser = Parser::new(ReaderOptions::default());
        let mut tag = TagScan {
            state: TagState::Equals,
            name_start: 3,
            attributes: 0,
        };
        let mut at = 4;
        let input = "<r a = 'v' b='w'";
        assert!(!parser.resume_start_tag(input, &mut at, &mut tag).unwrap());
        assert_eq!(at, input.len());
        assert_eq!(tag.attributes, 2);
        assert!(matches!(tag.state, TagState::Between { whitespace: false }));
        let complete = "<r a = 'v' b='w' >";
        assert!(
            parser
                .resume_start_tag(complete, &mut at, &mut tag)
                .unwrap()
        );
        assert_eq!(at, complete.len() - 1);
        assert_eq!(tag.attributes, 2);
        assert_eq!(tag.name_start, 11);
        assert!(matches!(tag.state, TagState::Between { whitespace: true }));
    }

    #[test]
    fn replay_partial_cdata_openers_charge_previously_checked_overlap_once_per_refill() {
        let mut parser = pending(ScanKind::CdataOpener, 2, 4, 100);
        let mut scan = parser.retry_scan.get().unwrap();
        scan.coalesced = Some(CoalescedScan {
            payload_to: 4,
            remaining: 100,
        });
        parser.retry_scan.set(Some(scan));
        assert_eq!(parser.resume_scan("xx<![C").unwrap(), Some(4));
        assert_eq!(parser.resume_scan("xx<![C").unwrap(), Some(0));
        assert_eq!(parser.resume_scan("xx<![CD").unwrap(), Some(5));
        let scan = parser.retry_scan.get().unwrap();
        assert_eq!(scan.start, 2);
        assert_eq!(scan.checked, 7);
        assert_eq!(scan.coalesced.unwrap().remaining, 100);
    }

    #[test]
    fn replay_name_scan_uses_the_name_budget_not_the_independent_text_budget() {
        for (name_max, text_max, accepted) in [(2, 10, false), (10, 2, true)] {
            let mut parser = Parser::new(
                ReaderOptions::default()
                    .with_max_name_len(name_max)
                    .with_max_text_len(text_max),
            );
            parser.retry_scan.set(Some(RetryScan {
                start: 2,
                checked: 4,
                kind: ScanKind::Name,
                coalesced: None,
            }));
            let result = parser.resume_scan("xxabcd");
            if accepted {
                assert_eq!(result.unwrap(), Some(2));
                assert_eq!(parser.retry_scan.get().unwrap().checked, 6);
            } else {
                let error = result.unwrap_err();
                assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
                assert_eq!(error.context(), Some("name length limit exceeded"));
                assert_eq!(error.position().byte_offset, 2);
                assert_eq!(parser.pos, 2);
            }
        }
    }

    #[test]
    fn campaign_retry_name_reference_and_delimited_limits_preserve_error_positions() {
        for (kind, input, start, checked, context) in [
            (
                ScanKind::Name,
                "xxabcdef",
                2,
                4,
                "name length limit exceeded",
            ),
            (
                ScanKind::Reference,
                "xx&abcdef",
                2,
                4,
                "text length limit exceeded",
            ),
            (
                ScanKind::Text { reference: None },
                "xxabcdef",
                2,
                4,
                "text length limit exceeded",
            ),
            (
                ScanKind::Delimited {
                    needle: "-->",
                    text_limit: true,
                },
                "xxabcdef",
                2,
                4,
                "text length limit exceeded",
            ),
        ] {
            let mut parser = pending(kind, start, checked, 4);
            let error = parser.resume_scan(input).unwrap_err();
            assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
            assert_eq!(error.context(), Some(context));
            assert_eq!(error.position().byte_offset, start);
            assert_eq!(parser.pos, start);
            assert!(parser.retry_scan.get().is_none());
        }
        for (kind, input) in [
            (ScanKind::Name, "abcd"),
            (ScanKind::Reference, "abcd"),
            (ScanKind::Text { reference: None }, "abcd"),
            (
                ScanKind::Delimited {
                    needle: "-->",
                    text_limit: true,
                },
                "abcd",
            ),
        ] {
            let mut parser = pending(kind, 0, 0, 4);
            assert!(parser.resume_scan(input).unwrap().is_some(), "{kind:?}");
            assert_eq!(parser.retry_scan.get().unwrap().checked, input.len());
            assert_eq!(parser.resume_scan(input).unwrap(), Some(0));
        }
        for (kind, input) in [
            (ScanKind::Name, "abcd!"),
            (ScanKind::Name, "λ!"),
            (ScanKind::Reference, "abcd;"),
            (ScanKind::Reference, "abcd<"),
            (
                ScanKind::Delimited {
                    needle: "-->",
                    text_limit: false,
                },
                "abcd-->tail",
            ),
            (ScanKind::Whitespace, " \t\r\nx"),
        ] {
            let mut parser = pending(kind, 0, 0, 4);
            assert_eq!(parser.resume_scan(input).unwrap(), None, "{kind:?} {input}");
            assert!(parser.retry_scan.get().is_none());
        }
    }

    #[test]
    fn campaign_retry_numeric_predefined_and_general_reference_boundaries() {
        for (input, semantic_retry) in [
            ("a&amp;b", false),
            ("a&lt;b&gt;c&apos;d&quot;e", false),
            ("a&#65;b", false),
            ("a&#x41;b", false),
            ("a&#x85;b", false),
            ("a&general;b", true),
            ("a&#0;b", true),
            ("a&#x110000;b", true),
            ("a&#x4g;b", true),
            ("a&bad<b", true),
            ("a<b", true),
            ("a&", false),
            ("a&#", false),
            ("a&#x", false),
        ] {
            let mut parser = pending(ScanKind::Text { reference: None }, 0, 0, 100);
            let result = parser.resume_scan(input).unwrap();
            assert_eq!(result.is_none(), semantic_retry, "{input}");
            if !semantic_retry {
                let scan = parser.retry_scan.get().unwrap();
                let ScanKind::Text { reference } = scan.kind else {
                    panic!("wrong scan kind: {:?}", scan.kind);
                };
                assert_eq!(
                    reference,
                    input.rfind('&').filter(|&at| !input[at..].contains(';')),
                    "{input}"
                );
                assert_eq!(scan.checked, input.len());
            }
        }
        let mut parser = pending(ScanKind::Text { reference: Some(1) }, 0, 4, 100);
        assert!(parser.resume_scan("a&#65").unwrap().is_some());
        assert_eq!(parser.resume_scan("a&#65;b").unwrap(), Some(2));
        assert!(matches!(
            parser.retry_scan.get().unwrap().kind,
            ScanKind::Text { reference: None }
        ));
        assert_eq!(parser.resume_scan("a&#65;b<").unwrap(), None);
    }

    #[test]
    fn campaign_retry_coalesced_cdata_tracks_payload_not_markup_and_resumes_text() {
        let input = "a<![CDATA[bc]]>d";
        let mut parser = pending(ScanKind::Text { reference: None }, 0, 0, 50);
        let mut scan = parser.retry_scan.get().unwrap();
        scan.coalesced = Some(CoalescedScan {
            payload_to: 0,
            remaining: 50,
        });
        parser.retry_scan.set(Some(scan));
        assert!(parser.resume_scan(input).unwrap().is_some());
        let scan = parser.retry_scan.get().unwrap();
        assert!(matches!(scan.kind, ScanKind::Text { reference: None }));
        assert_eq!(scan.start, input.len() - 1);
        assert_eq!(scan.checked, input.len());
        assert_eq!(scan.coalesced.unwrap().payload_to, input.len());
        assert_eq!(scan.coalesced.unwrap().remaining, 46);
        assert_eq!(parser.resume_scan(input).unwrap(), Some(0));
        assert_eq!(parser.resume_scan("a<![CDATA[bc]]>d<r>").unwrap(), None);

        for (input, payload) in [("abc]", 3), ("abc]]", 3), ("abc", 3)] {
            let mut parser = pending(
                ScanKind::Delimited {
                    needle: "]]>",
                    text_limit: true,
                },
                0,
                0,
                4,
            );
            let mut scan = parser.retry_scan.get().unwrap();
            scan.coalesced = Some(CoalescedScan {
                payload_to: 0,
                remaining: 4,
            });
            parser.retry_scan.set(Some(scan));
            assert!(parser.resume_scan(input).unwrap().is_some(), "{input}");
            let coalesced = parser.retry_scan.get().unwrap().coalesced.unwrap();
            assert_eq!(coalesced.payload_to, payload, "{input}");
            assert_eq!(coalesced.remaining, 4 - payload, "{input}");
        }
        for input in ["<!", "<![C", "<![CDATA"] {
            let mut parser = pending(ScanKind::CdataOpener, 0, 1, 50);
            assert!(parser.resume_scan(input).unwrap().is_some(), "{input}");
            assert!(matches!(
                parser.retry_scan.get().unwrap().kind,
                ScanKind::CdataOpener
            ));
        }
        for input in ["<![BOGUS[", "<![CDATA[x"] {
            let mut parser = pending(ScanKind::CdataOpener, 0, 1, 50);
            assert_eq!(parser.resume_scan(input).unwrap(), None, "{input}");
        }
    }

    #[test]
    fn campaign_retry_start_tag_transitions_and_limit_delegation_are_monotonic() {
        for state in [TagState::Equals, TagState::Quote] {
            let mut parser = Parser::new(ReaderOptions::default());
            let mut tag = TagScan {
                state,
                name_start: 3,
                attributes: 1,
            };
            let mut at = 5;
            assert!(
                parser
                    .resume_start_tag("<r a !", &mut at, &mut tag)
                    .unwrap()
            );
            assert_eq!(at, 5);
        }
        let mut parser = Parser::new(ReaderOptions::default());
        let mut tag = TagScan {
            state: TagState::Name { attribute: false },
            name_start: 1,
            attributes: 0,
        };
        let mut at = 1;
        for (input, expected_at) in [
            ("<r", 2),
            ("<r ", 3),
            ("<r a", 4),
            ("<r a ", 5),
            ("<r a =", 6),
            ("<r a = ", 7),
            ("<r a = '", 8),
            ("<r a = 'v", 9),
            ("<r a = 'v'", 10),
        ] {
            assert!(
                !parser.resume_start_tag(input, &mut at, &mut tag).unwrap(),
                "{input}"
            );
            assert_eq!(at, expected_at, "{input}");
        }
        assert_eq!(tag.attributes, 1);
        assert!(matches!(tag.state, TagState::Between { whitespace: false }));
        assert!(
            parser
                .resume_start_tag("<r a = 'v'/>", &mut at, &mut tag)
                .unwrap()
        );
        assert_eq!(at, 11);
        assert!(matches!(tag.state, TagState::EmptyClose));

        for (input, max_attributes, semantic_retry) in [
            ("<r a='1' b", 1, true),
            ("<r a='1' b", 2, false),
            ("<r a='1'b", 2, true),
            ("<1bad", 2, true),
            ("<r>", 2, true),
        ] {
            let mut parser = Parser::new(
                ReaderOptions::default().with_max_attributes_per_element(max_attributes),
            );
            let mut tag = TagScan {
                state: TagState::Name { attribute: false },
                name_start: 1,
                attributes: 0,
            };
            let mut at = 1;
            assert_eq!(
                parser.resume_start_tag(input, &mut at, &mut tag).unwrap(),
                semantic_retry,
                "{input}"
            );
            if !semantic_retry {
                assert_eq!(at, input.len());
                assert!(matches!(tag.state, TagState::Name { attribute: true }));
                assert_eq!(tag.name_start, input.len() - 1);
            }
        }
        let mut parser = Parser::new(ReaderOptions::default().with_max_name_len(3));
        let mut tag = TagScan {
            state: TagState::Name { attribute: false },
            name_start: 1,
            attributes: 0,
        };
        let mut at = 1;
        let error = parser
            .resume_start_tag("<long", &mut at, &mut tag)
            .unwrap_err();
        assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
        assert_eq!(error.context(), Some("name length limit exceeded"));
        assert_eq!(error.position().byte_offset, 1);
        assert_eq!(parser.pos, 1);
    }

    #[test]
    fn incomplete_delimited_scan_charges_fresh_and_overlap_bytes() {
        let mut parser = Parser::new(ReaderOptions::default());
        parser.wait_for_scan(
            "<!--abc",
            4,
            ScanKind::Delimited {
                needle: "-->",
                text_limit: false,
            },
        );
        assert_eq!(
            parser.resume_scan("<!--abcde").expect("scan succeeds"),
            Some(4)
        );
        assert_eq!(
            parser.resume_scan("<!--abcde").expect("scan succeeds"),
            Some(0)
        );
        assert_eq!(
            parser.resume_scan("<!--abcde-->").expect("scan succeeds"),
            None
        );
    }

    #[test]
    fn completed_coalesced_cdata_respects_raw_and_remaining_text_limits() {
        for (start, remaining, input, resumes) in [
            (0, 4, "abcd]]>tail", true),
            (0, 5, "abcd]]>tail", true),
            (0, 3, "abcd]]>tail", true),
            (3, 10, "xxxab]]>", false),
            (3, 10, "xxxabcd]]>", false),
            (3, 10, "xxxabcde]]>", true),
        ] {
            let mut parser = Parser::new(ReaderOptions::default().with_max_text_len(4));
            parser.retry_scan.set(Some(RetryScan {
                start,
                checked: start + 1,
                kind: ScanKind::Delimited {
                    needle: "]]>",
                    text_limit: true,
                },
                coalesced: Some(CoalescedScan {
                    payload_to: start,
                    remaining,
                }),
            }));
            let result = parser.resume_scan(input).expect("lookahead succeeds");
            assert_eq!(result.is_none(), resumes, "{start}, {remaining}, {input}");
            if !resumes {
                let scan = parser.retry_scan.get().expect("text scan remains pending");
                assert!(matches!(scan.kind, ScanKind::Text { reference: None }));
                assert_eq!(scan.start, input.len());
            }
        }
    }

    #[test]
    fn lexical_len_and_start_tag_length_boundaries_and_quotes() {
        let parser = Parser::new(ReaderOptions::default().with_max_lexical_len(10));
        parser.check_lexical_len(10).unwrap();
        let error = parser.check_lexical_len(11).unwrap_err();
        assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
        assert_eq!(error.context(), Some("lexical scan limit exceeded"));

        parser
            .check_start_tag_length("<!--1234567890--><a/>0123456789", 17)
            .unwrap();
        parser.check_start_tag_length("<a b=\"1234", 0).unwrap();
        parser
            .check_start_tag_length("<a b=\"\">0123456789</a>", 0)
            .unwrap();
        parser
            .check_start_tag_length("<a b=\"x\">0123456789</a>", 0)
            .unwrap();

        let quoted = Parser::new(ReaderOptions::default().with_max_lexical_len(12));
        for input in ["<a b=\"1>23456789\"/>", "<a b='1>23456789'/>"] {
            let error = quoted.check_start_tag_length(input, 0).unwrap_err();
            assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
            assert_eq!(error.context(), Some("lexical scan limit exceeded"));
        }
    }

    #[test]
    fn delimited_lexical_and_whitespace_scans_enforce_exact_lexical_limit() {
        let options = ReaderOptions::default()
            .with_max_lexical_len(4)
            .with_max_text_len(100);
        for kind in [
            ScanKind::Delimited {
                needle: "<",
                text_limit: false,
            },
            ScanKind::Whitespace,
        ] {
            let mut within = Parser::new(options);
            within.retry_scan.set(Some(RetryScan {
                start: 4,
                checked: 5,
                kind,
                coalesced: None,
            }));
            assert!(
                within.resume_scan("xxxx    ").unwrap().is_some(),
                "{kind:?} at exact lexical limit"
            );

            let mut over = Parser::new(options);
            over.retry_scan.set(Some(RetryScan {
                start: 4,
                checked: 5,
                kind,
                coalesced: None,
            }));
            let error = over.resume_scan("xxxx     ").unwrap_err();
            assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
            assert_eq!(error.context(), Some("lexical scan limit exceeded"));
        }
    }
}

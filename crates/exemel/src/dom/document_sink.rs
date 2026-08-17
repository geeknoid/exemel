//! Event-sink [`DocumentSink`] that materializes a [`Document`] from parser events.

#[cfg(feature = "readwrite-dom")]
use crate::reader::{RawAttr, RawAttrs, RawEvent, RawReader};
#[cfg(feature = "readwrite-dom")]
use core::iter;

#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
use crate::Interner;
use crate::sink::SinkNs;
#[cfg(feature = "readwrite-dom")]
use crate::sink::{Sink, SinkAttr};
use crate::{Atom, XML_NS_URI};
#[cfg(feature = "readwrite-dom")]
use crate::{
    Attribute, Declaration, ExpandedName, NamespaceBinding, QName, XMLNS_NS_URI, XmlEvent,
};
#[cfg(feature = "readwrite-dom")]
use alloc::string::String;
#[cfg(feature = "readwrite-dom")]
use alloc::vec::Vec;
#[cfg(feature = "readwrite-dom")]
use compact_str::CompactString;
#[cfg(feature = "readwrite-dom")]
use memchr::memchr3;

#[cfg(feature = "readwrite-dom")]
use crate::dom::NodeAccessError;
#[cfg(feature = "readwrite-dom")]
use crate::dom::atom_imports::AtomImports;
use crate::dom::namespace_scope::NamespaceScope;
#[cfg(feature = "readwrite-dom")]
use crate::dom::node_data::NodeData;
#[cfg(feature = "readwrite-dom")]
use crate::dom::{Document, NodeHandle};

/// Fast-path ceiling on raw element and attribute name byte lengths before falling back to the
/// general parser, keeping interner lookups and stack scans bounded.
#[cfg(feature = "readwrite-dom")]
pub(super) const MAX_RAW_NAME_LEN: usize = 1024;
/// Fast-path ceiling on element nesting depth matching the default parser depth limit so deeply
/// nested inputs fall back to the general parser's limit enforcement.
#[cfg(feature = "readwrite-dom")]
const MAX_RAW_DEPTH: usize = 512;
/// Fast-path ceiling (16 MiB) on a single raw text chunk before falling back to the general
/// parser's streaming limits.
#[cfg(feature = "readwrite-dom")]
const MAX_RAW_TEXT_LEN: usize = 16 * 1024 * 1024;
/// Fast-path ceiling (16 MiB) on a single raw lexical construct (tag or outer whitespace) matching
/// the default `ReaderOptions::max_lexical_len` limit before falling back to the general parser.
#[cfg(feature = "readwrite-dom")]
const MAX_RAW_LEXICAL_LEN: usize = 16 * 1024 * 1024;
/// Fast-path ceiling on attributes per element, keeping the O(n) linear duplicate-name check cheap.
#[cfg(feature = "readwrite-dom")]
const MAX_RAW_ATTRIBUTES: usize = 16;
/// Fast-path ceiling on simultaneously active namespace bindings, keeping the linear scope lookup
/// cheap before falling back to the general parser.
#[cfg(feature = "readwrite-dom")]
const MAX_RAW_NAMESPACE_BINDINGS: usize = 16;
/// Lowest printable ASCII byte (0x20, space) accepted in raw namespace URIs without falling back
/// for control-character validation or whitespace normalization.
#[cfg(feature = "readwrite-dom")]
const MIN_RAW_URI_BYTE: u8 = 0x20;
/// Exclusive upper bound (0x80) restricting raw namespace URIs to single-byte ASCII so non-ASCII
/// UTF-8 validation is handled by the general parser.
#[cfg(feature = "readwrite-dom")]
const MAX_RAW_URI_BYTE_EXCLUSIVE: u8 = 0x80;
/// Lowest printable ASCII byte (0x20, space) accepted in raw attribute values so XML 1.0
/// whitespace normalization of tabs, line feeds, and carriage returns falls back to the general
/// parser.
#[cfg(feature = "readwrite-dom")]
const MIN_RAW_ATTR_VALUE_BYTE: u8 = 0x20;
/// Exclusive upper bound (0x80) restricting raw attribute values to single-byte ASCII so non-ASCII
/// character validation falls back to the general parser.
#[cfg(feature = "readwrite-dom")]
const MAX_RAW_ATTR_VALUE_BYTE_EXCLUSIVE: u8 = 0x80;

#[cfg(feature = "readwrite-dom")]
const fn raw_name_len_is_valid(len: usize) -> bool {
    len <= MAX_RAW_NAME_LEN
}

#[cfg(feature = "readwrite-dom")]
const fn raw_depth_allows_child(depth: usize) -> bool {
    depth < MAX_RAW_DEPTH
}

#[cfg(feature = "readwrite-dom")]
const fn raw_text_len_is_valid(len: usize) -> bool {
    len <= MAX_RAW_TEXT_LEN
}

#[cfg(feature = "readwrite-dom")]
const fn raw_lexical_len_is_valid(len: usize) -> bool {
    len <= MAX_RAW_LEXICAL_LEN
}

#[cfg(feature = "readwrite-dom")]
pub(super) trait SimpleRawSink: Sink {
    fn start_simple_element(
        &mut self,
        local: &str,
        attributes: &[SinkAttr<'_>],
    ) -> Result<(), Self::Error> {
        self.start_element(None, local, attributes, &[])
    }

    fn end_simple_element(&mut self, local: &str) -> Result<(), Self::Error> {
        self.end_element(None, local)
    }

    fn simple_text(&mut self, text: &str) -> Result<(), Self::Error> {
        self.text(text)
    }
}

/// Storage predictions for the validated simple-XML fast path.
#[derive(Clone, Copy, Debug)]
#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
pub(super) struct SimpleRawCapacityHints {
    pub(crate) nodes: usize,
    #[cfg_attr(
        not(feature = "readwrite-dom"),
        expect(
            dead_code,
            reason = "only mutable Document reserves a separate text-value table"
        )
    )]
    pub(super) text_values: usize,
    pub(crate) text_bytes: usize,
    pub(crate) max_depth: usize,
}

/// Estimate simple-XML storage from source density without a second full parser pass.
#[cfg(any(test, feature = "readwrite-dom"))]
pub(super) fn simple_raw_capacity_hints(input: &str) -> SimpleRawCapacityHints {
    // Caps the node reservation that the size estimate may request, so a sparse input does not
    // reserve far more slots than it fills.
    const MAX_NODE_HINT: usize = 64 * 1024;
    // Caps the depth reservation from the estimate; deeper documents grow the stack on demand.
    const MAX_DEPTH: usize = 512;
    let len = input.len();
    let sample = &input.as_bytes()[..len.min(256)];
    let deep_prefix = !sample.windows(2).any(|window| window == b"</");
    // A scalar or large first text run has at most two tags in its first 64 bytes. The
    // source-length node heuristic would reserve thousands of arena slots for
    // `<r>...16 KiB of text...</r>`, making its transient allocation peak much larger than the
    // parsed tree. Complete small documents allow up to six tags; dense wide/deep inputs exceed
    // their bound immediately and retain their measured capacity estimates.
    let tag_sample = if sample.len() == 256 {
        &sample[..64]
    } else {
        sample
    };
    let mut tag_count = 0;
    for &byte in tag_sample {
        if byte == b'<' {
            tag_count += 1;
            if
            // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Dec13 ede3f4018c88: Stopping after seven tags only bounds sampling work; any count above six selects the same dense-prefix estimates.")]
            tag_count ==
                    // #[gamma::skip(literal.int_increment, literal.int_to_zero, tag = "equivalent", reason = "Dec13 209ff21392a0, f6fffc4186e5: Stopping after seven tags only bounds sampling work; any count above six selects the same dense-prefix estimates.")]
                    7
            {
                // #[gamma::skip(loop.break_to_continue, loop.delete_break, tag = "equivalent", reason = "Dec13 55cbec7dbda5, cbd299d2c595: Stopping after seven tags only bounds sampling work; any count above six selects the same dense-prefix estimates.")]
                break;
            }
        }
    }
    let sparse_prefix = if sample.len() == 256 {
        tag_count <= 2
    } else {
        tag_count <= 6
    };
    let nodes = if sparse_prefix {
        match tag_count {
            0..=2 => 4,
            3..=4 => 5,
            _ => 8,
        }
    } else {
        // Element-dense XML such as `<f00>0</f00>` per line needs a node every five or six
        // bytes, so the length heuristic alone makes larger inputs regrow the arena twice.
        let sampled = if len > SAMPLED_NODE_HINT_MIN_LEN {
            proportional_hint(len, sampled_node_count(sample), sample.len())
        } else {
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec13 6f2dbbc3dfd3: The sampled estimate is maxed with the density estimate and then clamped to at least two; zero versus one cannot change the result.")]
            0
        };
        proportional_hint(len, 2, 29)
            .saturating_add(if deep_prefix { 0 } else { 32 })
            .max(sampled)
            .clamp(
                // #[gamma::skip(literal.int_decrement, literal.int_increment, literal.int_to_zero, tag = "equivalent", reason = "Dec13 2e38cc0e31ba, fdc357db4d29, fea32740db29: This is only the lower bound of a reservation hint; arena growth and checked storage limits are independent of the estimate.")]
                2,
                MAX_NODE_HINT,
            )
    };
    SimpleRawCapacityHints {
        // The wide, attribute-rich representation needs roughly one node per fourteen source
        // bytes. Dense XML can grow beyond this estimate, where ordinary Vec growth takes over.
        nodes,
        text_values: if sparse_prefix {
            usize::from(tag_count >= 6).saturating_add(1)
        } else {
            (len / 18).min(MAX_NODE_HINT)
        },
        text_bytes: if sparse_prefix {
            len
        } else if deep_prefix {
            proportional_hint(len, 13, 36)
        } else {
            proportional_hint(len, 5, 12)
        },
        max_depth: if deep_prefix {
            (len / 24).clamp(1, MAX_DEPTH)
        } else {
            2
        },
    }
}

#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
#[expect(
    clippy::too_many_lines,
    reason = "single-pass capacity hint estimator with documented gamma suppressions"
)]
pub(super) fn loading_capacity_hints(input: &str) -> SimpleRawCapacityHints {
    const MAX_NODE_HINT: usize = 64 * 1024;
    const TAG_LIMIT: usize = 64;
    let len = input.len();
    if len < SAMPLED_NODE_HINT_MIN_LEN {
        let nodes = (len / 14).clamp(
            4,
            // #[gamma::skip(literal.int_decrement, literal.int_increment, tag = "equivalent", reason = "len < 1024 implies len / 14 <= 73, so the upper clamp 96 is never reached.")]
            96,
        );
        // #[gamma::skip(relational.le_to_ge, literal.int_to_zero, tag = "timeout", reason = "Mutating the small-document capacity hint threshold timed out during mutation testing.")]
        let small = nodes <= 8;
        return SimpleRawCapacityHints {
            nodes,
            text_values: if small { 0 } else { len / 18 },
            text_bytes: if small { 0 } else { len / 2 },
            max_depth: (len / 16).clamp(1, 32),
        };
    }
    let sample = &input.as_bytes()[..256];
    let mut has_close_tag = false;
    let mut tag_count = 0_usize;
    let mut sampled_nodes = 0_u16;
    let mut depth = 0_usize;
    let mut max_depth = 1_usize;
    let mut has_xmlns_prefix = false;
    let (&tail_byte, prefix) = sample.split_last().expect("256-byte sample is non-empty");
    for (idx, &byte) in prefix.iter().enumerate() {
        let next = sample[idx + 1];
        if byte == b'<' {
            if
            // #[gamma::skip(cond.always_false, tag = "timeout", reason = "Disabling tag-count sampling in the capacity hint timed out during mutation testing.")]
            // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "tag_count is only tested against <= 2 (sparse_prefix), so capping at 7 versus counting up to 64 produces the same result.")]
            idx < TAG_LIMIT
                &&
                // #[gamma::skip(relational.lt_to_le, tag = "equivalent", reason = "tag_count is only tested against <= 2 (sparse_prefix), so capping at 7 versus 8 produces the same result.")]
                (tag_count
                    <
                    // #[gamma::skip(literal.int_decrement, literal.int_increment, tag = "equivalent", reason = "tag_count is only tested against <= 2 (sparse_prefix), so capping at 6, 7, or 8 produces the same result.")]
                    7)
            {
                tag_count += 1;
            }
            if next == b'/' {
                has_close_tag = true;
                depth = depth.saturating_sub(1);
            } else {
                sampled_nodes += 1;
                if !matches!(next, b'!' | b'?') {
                    depth += 1;
                    max_depth = max_depth.max(depth);
                }
            }
        } else if byte == b'/' {
            if next == b'>' {
                depth = depth.saturating_sub(1);
            }
        } else if byte == b'>' {
            if
            // #[gamma::skip(cond.negate, tag = "timeout", reason = "Inverting sampled text-node counting in the capacity hint timed out during mutation testing.")]
            next != b'<' {
                sampled_nodes += 1;
            }
        } else if byte == b'=' {
            sampled_nodes += 1;
        } else if byte == b':' && idx >= 5 && &sample[idx - 5..idx] == b"xmlns" {
            // #[gamma::skip(assign_value.default, tag = "timeout", reason = "Suppressing xmlns detection in the capacity hint timed out during mutation testing.")]
            has_xmlns_prefix = true;
        }
    }
    let last = prefix.len();
    if tail_byte == b':' && &sample[last - 5..last] == b"xmlns" {
        has_xmlns_prefix = true;
    }
    let deep_prefix = !has_close_tag;
    let sparse_prefix = tag_count <= 2;
    let mut nodes = if sparse_prefix {
        4
    } else {
        let sampled = if len > SAMPLED_NODE_HINT_MIN_LEN {
            proportional_hint(len, usize::from(sampled_nodes), sample.len())
        } else {
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "For len >= 1024, proportional_hint(len, 2, 29) >= 70, so max(0) equals max(1).")]
            0
        };
        proportional_hint(len, 2, 29)
            .saturating_add(if deep_prefix { 0 } else { 32 })
            .max(sampled)
            .clamp(
                // #[gamma::skip(literal.int_decrement, literal.int_increment, literal.int_to_zero, tag = "equivalent", reason = "For len >= 1024, proportional_hint(len, 2, 29) >= 70, so the lower clamp 2 is never active.")]
                2,
                MAX_NODE_HINT,
            )
    };
    let mut text_values = if
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "When sparse_prefix holds, nodes == 4 <= 8, so text_values is unconditionally overwritten by either the xmlns branch or the nodes <= 8 branch.")]
    sparse_prefix {
        // #[gamma::skip(relational.ge_to_gt, relational.ge_to_le, literal.int_decrement, literal.int_increment, literal.int_to_one, literal.int_to_zero, tag = "equivalent", reason = "When sparse_prefix holds, nodes == 4 <= 8, so text_values is unconditionally overwritten before return.")]
        usize::from(tag_count >= 6).saturating_add(1)
    } else {
        (len / 18).min(MAX_NODE_HINT)
    };
    let mut text_bytes = if
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "When sparse_prefix holds, nodes == 4 <= 8, so text_bytes is unconditionally overwritten by either the xmlns branch or the nodes <= 8 branch.")]
    sparse_prefix {
        len
    } else if deep_prefix {
        proportional_hint(
            len,
            // #[gamma::skip(literal.int_to_zero, tag = "timeout", reason = "Zeroing the deep-prefix text-bytes numerator in the capacity hint timed out during mutation testing.")]
            13,
            // #[gamma::skip(literal.int_to_one, tag = "timeout", reason = "Reducing the deep-prefix text-bytes denominator to 1 in the capacity hint timed out during mutation testing.")]
            36,
        )
    } else {
        proportional_hint(len, 5, 12)
    };
    if has_xmlns_prefix {
        nodes = (len / 14).min(128 * 1024);
        text_values = (len / 32).min(64 * 1024);
        text_bytes = len / 8;
    } else if
    // #[gamma::skip(relational.le_to_lt, tag = "timeout", reason = "Narrowing the small-document text-reservation threshold in the capacity hint timed out during mutation testing.")]
    nodes
        <=
        // #[gamma::skip(literal.int_decrement, literal.int_increment, tag = "equivalent", reason = "For len >= 1024 without xmlns, nodes is either 4 (sparse) or >= 70 (dense), so thresholds 7, 8, and 9 are identical.")]
        8
    {
        // The reader may decode a large scalar into a much shorter text run.
        // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "Default::default() for usize is identically 0.")]
        text_values = 0;
        // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "Default::default() for usize is identically 0.")]
        text_bytes = 0;
    }
    SimpleRawCapacityHints {
        nodes,
        text_values,
        text_bytes,
        max_depth: max_depth.min(64),
    }
}

/// Below this length a low node estimate costs only a few small arena regrowths, which is less
/// than sampling the prefix.
#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
const SAMPLED_NODE_HINT_MIN_LEN: usize = 1024;

/// Count the nodes the simple fast path creates for `sample`: start tags, attributes, and text
/// runs. A tag or text run cut off at the end of the sample is not counted.
#[cfg(any(test, feature = "readwrite-dom"))]
fn sampled_node_count(sample: &[u8]) -> usize {
    let Some(tail) = sample.get(1..) else {
        return 0;
    };
    // Each byte position adds at most one, and a sample has at most 256 bytes.
    let mut nodes = 0_u16;
    for (&byte, &next) in sample.iter().zip(tail) {
        nodes += u16::from(byte == b'<' && next != b'/')
            + u16::from(byte == b'>' && next != b'<')
            + u16::from(byte == b'=');
    }
    usize::from(nodes)
}

#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
const fn proportional_hint(value: usize, numerator: usize, denominator: usize) -> usize {
    value / denominator * numerator + value % denominator * numerator / denominator
}

#[cfg(feature = "readwrite-dom")]
fn is_simple_ncname(name: &str) -> bool {
    let bytes = name.as_bytes();
    bytes
        .first()
        .is_some_and(|&byte| crate::chars::is_ascii_name_start(byte) && byte != b':')
        // A name-start byte is necessarily also a name-char byte, so rechecking it is equivalent.
        && bytes[
        // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "Dec13 63fb285216a0: The first byte has already passed the name-start check, which also implies the name-char check.")]
        1..]
            .iter()
            .all(|&byte| crate::chars::NAME_CHAR_ASCII[byte as usize] && byte != b':')
}

#[cfg(feature = "readwrite-dom")]
fn valid_simple_text(text: &str) -> bool {
    ({
        // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "Dec13 068123eac4dc: The final contains check rejects exactly the forbidden CDATA terminator; the preceding short-string and closing-bracket checks are only shortcuts.")]
        (
            // #[gamma::skip(logical.or_remove_left, logical.or_remove_right, logical.or_to_and, tag = "equivalent", reason = "Dec13 017ad299db11, 5e97d0d2ae7d, f04c438f6291: The final contains check rejects exactly the forbidden CDATA terminator; the preceding short-string and closing-bracket checks are only shortcuts.")]
            text.len() <
                // #[gamma::skip(literal.int_decrement, literal.int_to_one, literal.int_to_zero, tag = "equivalent", reason = "Dec13 0e6e141601ab, aa12b94882a0, addf3b44dcf9: The final contains check rejects exactly the forbidden CDATA terminator; the preceding short-string and closing-bracket checks are only shortcuts.")]
                3
                || memchr::memchr(b']', text.as_bytes()).is_none()
        ) || !text.contains("]]>")
    }) && !text.as_bytes().iter().any(|&byte| {
        // #[gamma::skip(relational.ge_to_gt, tag = "equivalent", reason = "Dec13 2d1cccc42b86: In valid UTF-8 a non-ASCII string necessarily contains a leading byte of at least 0xC2; accepting the isolated continuation byte 0x80 still rejects the string.")]
        byte >=
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec13 4e3a08257ee7: In valid UTF-8 a non-ASCII string necessarily contains a leading byte of at least 0xC2; accepting the isolated continuation byte 0x80 still rejects the string.")]
            0x80
            || (byte < 0x20 && !matches!(byte, b'\n' | b'\t'))
    })
}

#[cfg(feature = "readwrite-dom")]
pub(super) fn is_simple_raw_candidate(input: &str) -> bool {
    memchr3(b'&', b'\r', b':', input.as_bytes()).is_none()
}

#[cfg(feature = "readwrite-dom")]
pub(super) fn is_namespaced_raw_candidate(input: &str) -> bool {
    memchr::memchr2(b'&', b'\r', input.as_bytes()).is_none()
        && memchr::memchr(b':', input.as_bytes()).is_some()
}

#[expect(
    clippy::expect_used,
    reason = "RawAttrs is only constructed after RawReader finds every closing quote"
)]
#[cfg(all(test, feature = "readonly-dom"))]
#[cfg(feature = "readwrite-dom")]
pub(super) fn parse_simple_attributes<'a>(
    raw: RawAttrs<'a>,
    attributes: &mut Vec<SinkAttr<'a>>,
) -> bool {
    let text = raw.as_raw();
    let bytes = text.as_bytes();
    let mut cursor = 0;
    while cursor < bytes.len() {
        while cursor < bytes.len() && matches!(bytes[cursor], b' ' | b'\n' | b'\t') {
            cursor += 1;
        }
        debug_assert!(
            cursor < bytes.len(),
            "RawReader trims trailing tag whitespace"
        );
        let name_start = cursor;
        while cursor < bytes.len() && !matches!(bytes[cursor], b' ' | b'\n' | b'\t' | b'=') {
            cursor += 1;
        }
        let name = &text[name_start..cursor];
        if name == "xmlns"
            || !raw_name_len_is_valid(name.len())
            || !is_simple_ncname(name)
            || attributes.len() >= MAX_RAW_ATTRIBUTES
            || attributes.iter().any(|attribute| attribute.local == name)
        {
            return false;
        }
        let quote;
        if bytes.get(cursor) == Some(&b'=')
            && let Some(&next @ (b'"' | b'\'')) = bytes.get(cursor + 1)
        {
            quote = next;
            cursor += 2;
        } else {
            while cursor < bytes.len() && matches!(bytes[cursor], b' ' | b'\n' | b'\t') {
                cursor += 1;
            }
            if bytes.get(cursor) != Some(&b'=') {
                return false;
            }
            cursor += 1;
            while cursor < bytes.len() && matches!(bytes[cursor], b' ' | b'\n' | b'\t') {
                cursor += 1;
            }
            let Some(&next @ (b'"' | b'\'')) = bytes.get(cursor) else {
                return false;
            };
            quote = next;
            cursor += 1;
        }
        let value_start = cursor;
        let value_end = value_start
            + memchr::memchr(quote, &bytes[value_start..])
                .expect("RawReader yielded a terminated attribute value");
        let checked_start = value_start;
        let checked_end = value_end;
        if bytes[checked_start..checked_end].iter().any(|&byte| {
            byte == b'<'
                || !(MIN_RAW_ATTR_VALUE_BYTE..MAX_RAW_ATTR_VALUE_BYTE_EXCLUSIVE).contains(&byte)
        }) {
            return false;
        }
        let value = &text[value_start..value_end];
        if !raw_text_len_is_valid(value.len()) {
            return false;
        }
        cursor = value_end + 1;
        if cursor < bytes.len() && !matches!(bytes[cursor], b' ' | b'\n' | b'\t') {
            return false;
        }
        attributes.push(SinkAttr {
            prefix: None,
            local: name,
            value,
        });
    }
    true
}

#[expect(
    clippy::inline_always,
    reason = "measured raw parse path; specialization removes generic sink result handling"
)]
#[inline(always)]
#[cfg(feature = "readwrite-dom")]
pub(super) fn drive_simple_raw_events_with_capacities<S: SimpleRawSink>(
    input: &str,
    sink: &mut S,
    depth_capacity: usize,
) -> Option<Result<(), S::Error>> {
    if depth_capacity <= 4 {
        drive_simple_raw_events(input, sink, InlineSimpleOpenNames::new())
    } else {
        drive_simple_raw_events(
            input,
            sink,
            Vec::with_capacity(depth_capacity.saturating_add(
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec13 2781321b277e: These values only reserve initial capacity; growable buffers retain the same checked limits and parsed contents.")]
                1,
            )),
        )
    }
}

#[cfg(feature = "readwrite-dom")]
trait SimpleOpenNames<'a> {
    fn is_empty(&self) -> bool;
    fn len(&self) -> usize;
    fn push(&mut self, name: &'a str) -> bool;
    fn pop(&mut self) -> Option<&'a str>;
}

#[cfg(feature = "readwrite-dom")]
struct InlineSimpleOpenNames<'a> {
    names: [&'a str; 4],
    len: usize,
}

#[cfg(feature = "readwrite-dom")]
impl InlineSimpleOpenNames<'_> {
    const fn new() -> Self {
        Self {
            names: [""; 4],
            len: 0,
        }
    }
}

#[cfg(feature = "readwrite-dom")]
impl<'a> SimpleOpenNames<'a> for InlineSimpleOpenNames<'a> {
    #[inline]
    fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[inline]
    fn len(&self) -> usize {
        self.len
    }

    #[inline]
    fn push(&mut self, name: &'a str) -> bool {
        if self.len == self.names.len() {
            return false;
        }
        self.names[self.len] = name;
        self.len += 1;
        true
    }

    #[inline]
    fn pop(&mut self) -> Option<&'a str> {
        if self.len == 0 {
            return None;
        }
        self.len -= 1;
        Some(self.names[self.len])
    }
}

#[cfg(feature = "readwrite-dom")]
impl<'a> SimpleOpenNames<'a> for Vec<&'a str> {
    #[inline]
    fn is_empty(&self) -> bool {
        Vec::is_empty(self)
    }

    #[inline]
    fn len(&self) -> usize {
        Vec::len(self)
    }

    #[inline]
    fn push(&mut self, name: &'a str) -> bool {
        #[cfg(all(test, feature = "std"))]
        if self.len() == self.capacity() {
            super::campaign_work::record(super::campaign_work::Work::SimpleOpenGrowth);
        }
        Vec::push(self, name);
        true
    }

    #[inline]
    fn pop(&mut self) -> Option<&'a str> {
        Vec::pop(self)
    }
}

#[inline]
#[cfg(feature = "readwrite-dom")]
fn simple_xml_whitespace(byte: u8) -> bool {
    matches!(byte, b' ' | b'\n' | b'\t')
}

#[inline]
#[cfg(feature = "readwrite-dom")]
fn simple_attribute_value_is_valid(bytes: &[u8]) -> bool {
    !bytes.iter().any(|&byte| {
        byte == b'<'
            || !(MIN_RAW_ATTR_VALUE_BYTE..MAX_RAW_ATTR_VALUE_BYTE_EXCLUSIVE).contains(&byte)
    })
}

/// Parse a simple start tag directly into a fixed-size attribute buffer.
///
/// The caller has already excluded entities, CR, and namespaces. More than four attributes
/// deliberately falls back to the full reader rather than growing a buffer on this hot path.
#[inline]
#[cfg(feature = "readwrite-dom")]
fn skip_simple_xml_whitespace(bytes: &[u8], index: &mut usize) {
    while bytes
        .get(*index)
        .is_some_and(|&byte| simple_xml_whitespace(byte))
    {
        // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Dec13 4fa6064c19fd: The raw parser must advance its cursor or leave the delimiter scan to make progress.")]
        *index +=
            // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "Dec13 6fd633371e41: The raw parser must advance its cursor or leave the delimiter scan to make progress.")]
            1;
    }
}

#[inline]
#[cfg(feature = "readwrite-dom")]
#[expect(
    clippy::too_many_lines,
    reason = "one bounded inline start-tag scan keeps its validation and cursor update together"
)]
fn parse_inline_simple_start_tag<'a>(
    input: &'a str,
    cursor: &mut usize,
    attributes: &mut [SinkAttr<'a>; 4],
) -> Option<(&'a str, usize, bool)> {
    let bytes = input.as_bytes();
    let mut index =
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 371a545e609e: The driver calls this helper with a cursor below the source length, so adding one cannot overflow.")]
        cursor.checked_add(1)?;
    let name_start = index;
    while let Some(&byte) = bytes.get(index) {
        if simple_xml_whitespace(byte) || matches!(byte, b'>' | b'/') {
            // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "Dec13 a832de21b548: The raw parser must advance its cursor or leave the delimiter scan to make progress.")]
            break;
        }
        // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Dec13 2452ad612c34: The raw parser must advance its cursor or leave the delimiter scan to make progress.")]
        index +=
            // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "Dec13 c36331da39ee: The raw parser must advance its cursor or leave the delimiter scan to make progress.")]
            1;
    }
    let name =
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 c0397617f04a: The scan advances within the source and stops only at ASCII delimiters or EOF; both ordered slice endpoints are UTF-8 boundaries.")]
        input.get(name_start..index)?;
    if (
        // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "Dec13 fddd01c60923: The subsequent NCName validation already rejects an empty name.")]
        name.is_empty() || !raw_name_len_is_valid(name.len())
    ) || !is_simple_ncname(name)
    {
        return None;
    }

    match bytes.get(index) {
        Some(b'>') => {
            *cursor = index + 1;
            return Some((name, 0, false));
        }
        Some(b'/') if bytes.get(index + 1) == Some(&b'>') => {
            // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "Dec13 b94a1d6180e6: The raw parser must advance its cursor or leave the delimiter scan to make progress.")]
            *cursor = index + 2;
            return Some((name, 0, true));
        }
        Some(byte) if
            // #[gamma::skip(match_guard.always_true, tag = "equivalent", reason = "Dec13 055333159699: The name scan stops only at whitespace, slash, greater-than, or EOF; the preceding match arms already handle slash and greater-than.")]
            simple_xml_whitespace(*byte) => {}
        _ => return None,
    }

    let mut attribute_len = 0;
    loop {
        let before_whitespace = index;
        skip_simple_xml_whitespace(bytes, &mut index);
        match bytes.get(index) {
            Some(b'>') => {
                *cursor = index + 1;
                return Some((name, attribute_len, false));
            }
            Some(b'/') if bytes.get(index + 1) == Some(&b'>') => {
                *cursor = index + 2;
                return Some((name, attribute_len, true));
            }
            _ if index == before_whitespace => return None,
            _ => {}
        }

        let attribute_start = index;
        while let Some(&byte) = bytes.get(index) {
            if simple_xml_whitespace(byte) || matches!(byte, b'=' | b'>' | b'/') {
                // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "Dec13 f9935898de3c: The raw parser must advance its cursor or leave the delimiter scan to make progress.")]
                break;
            }
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Dec13 8c0fbe0ea8b2: The raw parser must advance its cursor or leave the delimiter scan to make progress.")]
            index +=
                // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "Dec13 18211948c16b: The raw parser must advance its cursor or leave the delimiter scan to make progress.")]
                1;
        }
        let local =
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 8c30f75d815b: The scan advances within the source and stops only at ASCII delimiters or EOF; both ordered slice endpoints are UTF-8 boundaries.")]
            input.get(attribute_start..index)?;
        let duplicate = attributes[..attribute_len]
            .iter()
            .any(|attribute| attribute.local == local);
        if (
            // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "Dec13 c95c3cc708be: The subsequent NCName validation already rejects an empty name.")]
            local.is_empty() || local == "xmlns"
        ) || !raw_name_len_is_valid(local.len())
            || !is_simple_ncname(local)
            || attribute_len == attributes.len()
            || duplicate
        {
            return None;
        }
        skip_simple_xml_whitespace(bytes, &mut index);
        if bytes.get(index) != Some(&b'=') {
            return None;
        }
        index += 1;
        skip_simple_xml_whitespace(bytes, &mut index);
        let quote = *bytes.get(index)?;
        if !matches!(quote, b'"' | b'\'') {
            return None;
        }
        index += 1;
        let value_start = index;
        index += memchr::memchr(quote, &bytes[index..])?;
        let checked_start = value_start;
        let checked_end = index;
        if !simple_attribute_value_is_valid(
            &bytes[
            // #[gamma::skip(range.exclusive_to_inclusive, tag = "equivalent", reason = "Dec13 ff2fd7d863e9: The extra byte is the already located ASCII closing quote, which is an allowed attribute-value byte.")]
            checked_start..checked_end
        ],
        ) {
            return None;
        }
        let value =
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 045cb27c2511: The scan advances within the source and stops only at ASCII delimiters or EOF; both ordered slice endpoints are UTF-8 boundaries.")]
            input.get(value_start..index)?;
        if !raw_text_len_is_valid(value.len()) {
            return None;
        }
        attributes[attribute_len] = SinkAttr {
            prefix: None,
            local,
            value,
        };
        attribute_len += 1;
        index += 1;
    }
}

#[expect(
    clippy::inline_always,
    reason = "each simple fast-path specialization is monomorphized for its open-name storage"
)]
#[expect(
    clippy::too_many_lines,
    reason = "keep the framed raw-event loop together with its exact mutation-directive scopes"
)]
#[inline(always)]
#[cfg(feature = "readwrite-dom")]
fn drive_simple_raw_events<'a, S, O>(
    input: &'a str,
    sink: &mut S,
    mut open: O,
) -> Option<Result<(), S::Error>>
where
    S: SimpleRawSink,
    O: SimpleOpenNames<'a>,
{
    let bytes = input.as_bytes();
    let mut cursor = 0;
    let mut saw_root = false;
    // The placeholder lies outside every live attribute slice and is never observed.
    let placeholder = SinkAttr {
        prefix:
            // #[gamma::skip(option.none_to_some, tag = "equivalent", reason = "Dec13 1f85fd856521: This fixed-buffer placeholder lies outside every live attribute slice and is overwritten before observation.")]
            None,
        local:
            // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "Dec13 fc30a5fd313b: This fixed-buffer placeholder lies outside every live attribute slice and is overwritten before observation.")]
            "",
        value:
            // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "Dec13 1408297e96e6: This fixed-buffer placeholder lies outside every live attribute slice and is overwritten before observation.")]
            "",
    };
    let mut attributes = [placeholder; 4];

    macro_rules! sink_try {
        ($result:expr) => {
            if let Err(error) = $result {
                return Some(Err(error));
            }
        };
    }

    while cursor < bytes.len() {
        if
        // #[gamma::skip(cond.always_false, tag = "timeout", reason = "Dec13 82972516b8ef: The raw parser must advance its cursor or leave the delimiter scan to make progress.")]
        bytes[cursor] ==
                // #[gamma::skip(literal.byte_to_distinct, literal.byte_to_nul, tag = "timeout", reason = "Dec13 08299c45919c, 2036844aff0b: The raw parser must advance its cursor or leave the delimiter scan to make progress.")]
                b'<'
        {
            match bytes.get(cursor + 1) {
                Some(b'/') => {
                    let name_start = cursor + 2;
                    let mut index = name_start;
                    while let Some(&byte) = bytes.get(index) {
                        if simple_xml_whitespace(byte) || byte == b'>' {
                            // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "Dec13 2dfe74e386f6: The raw parser must advance its cursor or leave the delimiter scan to make progress.")]
                            break;
                        }
                        // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Dec13 c84430d9a67d: The raw parser must advance its cursor or leave the delimiter scan to make progress.")]
                        index +=
                            // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "Dec13 d9eadb1435f9: The raw parser must advance its cursor or leave the delimiter scan to make progress.")]
                            1;
                    }
                    let name =
                        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 c4a19027a5d6: The scan advances within the source and stops only at ASCII delimiters or EOF; both ordered slice endpoints are UTF-8 boundaries.")]
                        input.get(name_start..index)?;
                    // An invalid closing name cannot equal the already-validated open name, so the
                    // subsequent equality check independently rejects it.
                    if
                    // #[gamma::skip(cond.always_false, logical.or_remove_left, logical.or_remove_right, logical.or_to_and, tag = "equivalent", reason = "Dec13 155f96b8319d, 3cc5caa15db5, a73d62b2b522, d01f4973e93e, e43f6911ad9f, eff7d18dc658, f8cb6bbbe717: A closing name must equal the already validated opening NCName; the subsequent stack comparison independently rejects every invalid closing name.")]
                    name.is_empty()
                        || !raw_name_len_is_valid(name.len())
                        || !is_simple_ncname(name)
                    {
                        return None;
                    }
                    while bytes
                        .get(index)
                        .is_some_and(|&byte| simple_xml_whitespace(byte))
                    {
                        // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Dec13 67c13273ce52: The raw parser must advance its cursor or leave the delimiter scan to make progress.")]
                        index +=
                            // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "Dec13 362fe5a3280a: The raw parser must advance its cursor or leave the delimiter scan to make progress.")]
                            1;
                    }
                    if bytes.get(index) != Some(&b'>')
                        || !raw_lexical_len_is_valid((index + 1) - cursor)
                        || open.pop() != Some(name)
                    {
                        return None;
                    }
                    sink_try!(sink.end_simple_element(name));
                    cursor = index + 1;
                }
                Some(b'!' | b'?') | None => return None,
                Some(_) => {
                    let tag_start = cursor;
                    let (name, attribute_len, empty) =
                        parse_inline_simple_start_tag(input, &mut cursor, &mut attributes)?;
                    if !raw_lexical_len_is_valid(cursor - tag_start) {
                        return None;
                    }
                    if open.is_empty() {
                        if saw_root {
                            return None;
                        }
                        saw_root = true;
                    } else if !raw_depth_allows_child(open.len()) {
                        return None;
                    }
                    sink_try!(sink.start_simple_element(name, &attributes[..attribute_len]));
                    if empty {
                        sink_try!(sink.end_simple_element(name));
                    } else if !open.push(name) {
                        return None;
                    }
                }
            }
        } else {
            let text_start = cursor;
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Dec13 8f4ded1bfa2a: The raw parser must advance its cursor or leave the delimiter scan to make progress.")]
            cursor += memchr::memchr(b'<', &bytes[cursor..]).unwrap_or(bytes.len() - cursor);
            let text =
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 9d4b4df90407: The scan advances within the source and stops only at ASCII delimiters or EOF; both ordered slice endpoints are UTF-8 boundaries.")]
                input.get(text_start..cursor)?;
            if !valid_simple_text(text) {
                return None;
            }
            if open.is_empty() {
                if !raw_lexical_len_is_valid(text.len()) || !text.bytes().all(simple_xml_whitespace)
                {
                    return None;
                }
            } else {
                if !raw_text_len_is_valid(text.len()) {
                    return None;
                }
                sink_try!(sink.simple_text(text));
            }
        }
    }

    if !saw_root || !open.is_empty() {
        return None;
    }
    Some(Ok(()))
}

#[cfg(feature = "readwrite-dom")]
pub(super) fn parse_simple_qname(name: &str) -> Option<(Option<&str>, &str)> {
    match name.split_once(':') {
        Some((prefix, local))
            if is_simple_ncname(prefix) && is_simple_ncname(local) && prefix != "xmlns" =>
        {
            Some((Some(prefix), local))
        }
        None if is_simple_ncname(name) => Some((None, name)),
        _ => None,
    }
}

#[cfg(feature = "readwrite-dom")]
pub(super) fn valid_namespace_binding(prefix: Option<&str>, uri: &str) -> bool {
    if !raw_text_len_is_valid(uri.len()) {
        return false;
    }
    let below_minimum = |byte| byte < MIN_RAW_URI_BYTE;
    let at_or_above_maximum = |byte|
        // #[gamma::skip(relational.ge_to_gt, tag = "equivalent", reason = "Dec13 1781386216f2: In valid UTF-8 a non-ASCII string necessarily contains a leading byte of at least 0xC2; accepting the isolated continuation byte 0x80 still rejects the string.")]
        byte >= MAX_RAW_URI_BYTE_EXCLUSIVE;
    if uri.as_bytes().iter().any(|&byte| {
        let below = below_minimum(byte);
        let above = at_or_above_maximum(byte);
        below || above
    }) {
        return false;
    }
    match prefix {
        Some("xml") => uri == XML_NS_URI,
        Some("xmlns") => false,
        Some(_) => !uri.is_empty() && uri != XML_NS_URI && uri != XMLNS_NS_URI,
        None => uri != XML_NS_URI && uri != XMLNS_NS_URI,
    }
}

#[cfg(feature = "readwrite-dom")]
pub(super) fn resolve_raw_prefix<'a>(
    prefix: &str,
    declarations: &[SinkNs<'a>],
    scope: &[(&'a str, &'a str)],
) -> Option<&'a str> {
    if prefix == "xml" {
        return Some(XML_NS_URI);
    }
    (
        // #[gamma::skip(iter.remove_rev, tag = "equivalent", reason = "Dec13 77ed2c37cd5b: Raw attribute admission rejects duplicate declaration names, so at most one declaration can bind this prefix.")]
        declarations
            .iter()
            .rev()
            .find(|binding| binding.prefix.unwrap_or("") == prefix)
            .map(|binding| binding.uri)
    )
    .or_else(|| {
        scope
            .iter()
            .rev()
            .find(|(bound, _)| *bound == prefix)
            .map(|(_, uri)| *uri)
    })
    .filter(|uri| !uri.is_empty())
}

#[expect(
    clippy::expect_used,
    reason = "RawAttrs is only constructed after RawReader finds every closing quote"
)]
#[cfg(feature = "readwrite-dom")]
pub(super) fn parse_raw_attributes<'a>(
    raw: RawAttrs<'a>,
    attributes: &mut Vec<RawAttr<'a>>,
) -> bool {
    let text = raw.as_raw();
    let bytes = text.as_bytes();
    let mut cursor = 0;
    while cursor < bytes.len() {
        while
        // #[gamma::skip(logical.and_remove_left, relational.lt_to_le, tag = "equivalent", reason = "Dec13 35060d3da77d, b105fc66f2ec: RawReader trims trailing tag whitespace; every whitespace run here ends before the attribute slice ends.")]
        cursor < bytes.len() && matches!(bytes[cursor], b' ' | b'\n' | b'\t') {
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Dec13 3adac0092adf: The raw parser must advance its cursor or leave the delimiter scan to make progress.")]
            cursor +=
                // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "Dec13 ea0dfa4b940f: The raw parser must advance its cursor or leave the delimiter scan to make progress.")]
                1;
        }
        debug_assert!(
            cursor < bytes.len(),
            "RawReader trims trailing tag whitespace"
        );
        let name_start = cursor;
        while cursor < bytes.len() && !matches!(bytes[cursor], b' ' | b'\n' | b'\t' | b'=') {
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Dec13 6e147ed71253: The raw parser must advance its cursor or leave the delimiter scan to make progress.")]
            cursor +=
                // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "Dec13 0d05cf0fdb37: The raw parser must advance its cursor or leave the delimiter scan to make progress.")]
                1;
        }
        let name = &text[name_start..cursor];
        let valid_name = (
            // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "Dec13 00c9f8cc60c8: The later parse_simple_qname check already admits the unprefixed NCNames xmlns and xyzzy.")]
            name ==
                // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "Dec13 0cf401990d34: The later parse_simple_qname check already admits the unprefixed NCNames xmlns and xyzzy.")]
                "xmlns"
                || name.strip_prefix("xmlns:").is_some_and(is_simple_ncname)
        ) || parse_simple_qname(name).is_some();
        if !raw_name_len_is_valid(name.len())
            || !valid_name
            || attributes.len() >= MAX_RAW_ATTRIBUTES
            || attributes.iter().any(|attribute| attribute.name == name)
        {
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "Default::default() for bool is identically false.")]
            return false;
        }
        while cursor < bytes.len() && matches!(bytes[cursor], b' ' | b'\n' | b'\t') {
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Dec13 bfec09bbd226: The raw parser must advance its cursor or leave the delimiter scan to make progress.")]
            cursor +=
                // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "Dec13 503984b0f569: The raw parser must advance its cursor or leave the delimiter scan to make progress.")]
                1;
        }
        if bytes.get(cursor) != Some(&b'=') {
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "Default::default() for bool is identically false.")]
            return false;
        }
        cursor += 1;
        while cursor < bytes.len() && matches!(bytes[cursor], b' ' | b'\n' | b'\t') {
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Dec13 336404bec90e: The raw parser must advance its cursor or leave the delimiter scan to make progress.")]
            cursor +=
                // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "Dec13 801985085ba0: The raw parser must advance its cursor or leave the delimiter scan to make progress.")]
                1;
        }
        let Some(&quote @ (b'"' | b'\'')) = bytes.get(cursor) else {
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "Default::default() for bool is identically false.")]
            return false;
        };
        cursor += 1;
        let value_start = cursor;
        let value_end = value_start
            + memchr::memchr(quote, &bytes[value_start..])
                .expect("RawReader yielded a terminated attribute value");
        let below_minimum = |byte| byte < MIN_RAW_ATTR_VALUE_BYTE;
        let at_or_above_maximum = |byte|
            // #[gamma::skip(relational.ge_to_gt, tag = "equivalent", reason = "Dec13 9160eee23587: In valid UTF-8 a non-ASCII string necessarily contains a leading byte of at least 0xC2; accepting the isolated continuation byte 0x80 still rejects the string.")]
            byte >= MAX_RAW_ATTR_VALUE_BYTE_EXCLUSIVE;
        let checked_start = value_start;
        let checked_end = value_end;
        if bytes[
            // #[gamma::skip(range.exclusive_to_inclusive, tag = "equivalent", reason = "Dec13 166800cf8e36: The extra byte is the already located ASCII closing quote, which is an allowed attribute-value byte.")]
            checked_start..checked_end
        ]
            .iter()
            .any(|&byte| byte == b'<' || below_minimum(byte) || at_or_above_maximum(byte))
        {
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "Default::default() for bool is identically false.")]
            return false;
        }
        let value = &text[value_start..value_end];
        if !raw_text_len_is_valid(value.len()) {
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "Default::default() for bool is identically false.")]
            return false;
        }
        cursor = value_end + 1;
        if cursor < bytes.len() && !matches!(bytes[cursor], b' ' | b'\n' | b'\t') {
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "Default::default() for bool is identically false.")]
            return false;
        }
        attributes.push(RawAttr { name, value });
    }
    true
}

#[cfg(feature = "readwrite-dom")]
pub(super) struct ResolvedRawAttr<'a> {
    pub(crate) prefix: Option<&'a str>,
    pub(crate) local: &'a str,
    pub(crate) value: &'a str,
    pub(crate) namespace: Option<&'a str>,
}

#[cfg(feature = "readwrite-dom")]
pub(super) trait NamespacedRawSink: Sink {
    fn start_resolved_element(
        &mut self,
        prefix: Option<&str>,
        local: &str,
        namespace: Option<&str>,
        attributes: &[ResolvedRawAttr<'_>],
        namespaces: &[SinkNs<'_>],
    ) -> Result<(), Self::Error>;

    fn end_resolved_element(
        &mut self,
        prefix: Option<&str>,
        local: &str,
    ) -> Result<(), Self::Error>;
}

#[expect(
    clippy::too_many_lines,
    reason = "single-pass validated namespace construction keeps scope transitions together"
)]
#[cfg(feature = "readwrite-dom")]
pub(super) fn drive_namespaced_raw_events<S: NamespacedRawSink>(
    input: &str,
    sink: &mut S,
) -> Option<Result<(), S::Error>> {
    let mut open = Vec::new();
    let mut namespace_scope = Vec::new();
    let mut raw_attributes = Vec::new();
    let mut attributes = Vec::new();
    let mut namespaces = Vec::new();
    let mut saw_root = false;

    macro_rules! sink_try {
        ($result:expr) => {
            if let Err(error) = $result {
                return Some(Err(error));
            }
        };
    }

    let mut reader = RawReader::new(input);
    loop {
        let token_start = reader.offset();
        let Some(event) = reader.next() else {
            // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "Continuing after RawReader reaches EOF loops indefinitely.")]
            break;
        };
        let Ok(event) = event else { return None };
        let token_len = reader.offset() - token_start;
        match event {
            RawEvent::StartElement { name, attrs, empty } => {
                if !raw_lexical_len_is_valid(token_len) {
                    return None;
                }
                let (prefix, local) = parse_simple_qname(name)?;
                if open.is_empty() {
                    if saw_root {
                        return None;
                    }
                    saw_root = true;
                } else if !raw_depth_allows_child(open.len()) {
                    return None;
                }

                raw_attributes.clear();
                attributes.clear();
                namespaces.clear();
                if !parse_raw_attributes(attrs, &mut raw_attributes) {
                    return None;
                }
                for attribute in &raw_attributes {
                    if attribute.name == "xmlns" {
                        if !valid_namespace_binding(None, attribute.value) {
                            return None;
                        }
                        namespaces.push(SinkNs {
                            prefix: None,
                            uri: attribute.value,
                        });
                    } else if let Some(ns_prefix) = attribute.name.strip_prefix("xmlns:") {
                        if
                        // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "Dec13 7a5f13f7c1af: parse_raw_attributes has already validated each xmlns: suffix as an NCName.")]
                        !is_simple_ncname(ns_prefix)
                            || !valid_namespace_binding(Some(ns_prefix), attribute.value)
                        {
                            return None;
                        }
                        namespaces.push(SinkNs {
                            prefix: Some(ns_prefix),
                            uri: attribute.value,
                        });
                    }
                }
                for attribute in &raw_attributes {
                    if attribute.name == "xmlns" || attribute.name.starts_with("xmlns:") {
                        continue;
                    }

                    let (attr_prefix, attr_local) =
                        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 ea88506e901d: Raw attribute admission already validated this non-declaration QName.")]
                        parse_simple_qname(attribute.name)?;
                    let resolved_uri = attr_prefix
                        .and_then(|p| resolve_raw_prefix(p, &namespaces, &namespace_scope));
                    if attr_prefix.is_some() && resolved_uri.is_none() {
                        return None;
                    }
                    if attributes.iter().any(|existing: &ResolvedRawAttr<'_>| {
                        existing.local == attr_local && existing.namespace == resolved_uri
                    }) {
                        return None;
                    }
                    attributes.push(ResolvedRawAttr {
                        prefix: attr_prefix,
                        local: attr_local,
                        value: attribute.value,
                        namespace: resolved_uri,
                    });
                }

                let namespace = match prefix {
                    Some(prefix) => {
                        Some(resolve_raw_prefix(prefix, &namespaces, &namespace_scope)?)
                    }
                    None => resolve_raw_prefix("", &namespaces, &namespace_scope),
                };
                if namespace_scope.len() + namespaces.len() > MAX_RAW_NAMESPACE_BINDINGS {
                    return None;
                }
                sink_try!(sink.start_resolved_element(
                    prefix,
                    local,
                    namespace,
                    &attributes,
                    &namespaces
                ));
                if empty {
                    sink_try!(sink.end_resolved_element(prefix, local));
                } else {
                    let mark = namespace_scope.len();
                    namespace_scope.extend(
                        namespaces
                            .iter()
                            .map(|ns| (ns.prefix.unwrap_or(""), ns.uri)),
                    );
                    open.push((name, mark));
                }
            }
            RawEvent::EndElement { name } => {
                if !raw_lexical_len_is_valid(token_len) {
                    return None;
                }
                let (expected, mark) = open.pop()?;
                if expected != name {
                    return None;
                }
                let (prefix, local) =
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 1ec2dfdb2c5c: The closing lexical name already equals the validated opening QName.")]
                    parse_simple_qname(name)?;
                sink_try!(sink.end_resolved_element(prefix, local));
                namespace_scope.truncate(mark);
            }
            RawEvent::Text(text) => {
                if !valid_simple_text(text) {
                    return None;
                }
                if open.is_empty() {
                    if !raw_lexical_len_is_valid(text.len())
                        || !text
                            .bytes()
                            .all(|byte| matches!(byte, b' ' | b'\n' | b'\t'))
                    {
                        return None;
                    }
                } else {
                    if !raw_text_len_is_valid(text.len()) {
                        return None;
                    }
                    sink_try!(sink.text(text));
                }
            }
            RawEvent::CData(_)
            | RawEvent::Comment(_)
            | RawEvent::ProcessingInstruction { .. }
            | RawEvent::Declaration(_)
            | RawEvent::Doctype(_) => return None,
        }
    }

    if !saw_root || !open.is_empty() {
        return None;
    }
    Some(Ok(()))
}

/// A [`Sink`] that materializes events into a [`Document`].
///
/// Readers drive this sink to build a fresh tree. To construct a tree without
/// parser events, use [`Document::append_element_with`].
#[derive(Debug)]
#[must_use]
#[cfg(feature = "readwrite-dom")]
pub(super) struct DocumentSink {
    pub(crate) doc: Document,
    stack: Vec<NodeHandle>,
    /// In-scope namespace bindings of the currently-open ancestor elements.
    ns_scope: NamespaceScope<Atom, Atom>,
    ns_marks: Vec<usize>,
    name_imports: AtomImports<16, 0>,
}

#[cfg(feature = "readwrite-dom")]
impl DocumentSink {
    pub(super) fn reserve_hints(&mut self, hints: SimpleRawCapacityHints) {
        self.doc
            .reserve_parse_capacity(hints.nodes, hints.text_values, hints.text_bytes);
        self.stack.reserve(
            hints
                .max_depth
                .saturating_add(1)
                .saturating_sub(self.stack.len()),
        );
        self.ns_marks
            .reserve(hints.max_depth.saturating_sub(self.ns_marks.len()));
    }

    /// Create a new event sink over a fresh document.
    pub(crate) fn new() -> Result<Self, NodeAccessError> {
        let mut builder = Self::with_capacity(
            // #[gamma::skip(literal.int_decrement, literal.int_increment, literal.int_to_one, literal.int_to_zero, tag = "equivalent", reason = "Dec13 1353b992d432, 6327f9c0f4cb, 6d8d927ee0f5, 7359d268be3f: These values only reserve initial capacity; growable buffers retain the same checked limits and parsed contents.")]
            256,
        )?;
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Dec13 9d1d4bb3fa34: These values only reserve initial capacity; growable buffers retain the same checked limits and parsed contents.")]
        builder.doc.reserve_parse_capacity(
            // #[gamma::skip(literal.int_decrement, literal.int_increment, literal.int_to_one, literal.int_to_zero, tag = "equivalent", reason = "Dec13 611ed3860c5f, 690c293c56c3, 9d102068b7db, dd28d2e2085c: These values only reserve initial capacity; growable buffers retain the same checked limits and parsed contents.")]
            256,
            // #[gamma::skip(literal.int_decrement, literal.int_increment, literal.int_to_one, literal.int_to_zero, tag = "equivalent", reason = "Dec13 1c34a04fa4ba, 2d195bb0bf21, 7e2f8f525461, cdc9d882959f: These values only reserve initial capacity; growable buffers retain the same checked limits and parsed contents.")]
            128,
            // #[gamma::skip(literal.int_decrement, literal.int_increment, literal.int_to_one, literal.int_to_zero, tag = "equivalent", reason = "Dec13 24526e75a35e, 7e0d7a911cc5, c0559a6d3b73, fd94ca89b8c7: These values only reserve initial capacity; growable buffers retain the same checked limits and parsed contents.")]
            4096,
        );
        Ok(builder)
    }

    /// Create a new event sink, reserving arena capacity for `n` nodes up front.
    ///
    /// Reserving cuts reallocations; the parse paths pass a size hint derived from the input
    /// length.
    pub(crate) fn with_capacity(n: usize) -> Result<Self, NodeAccessError> {
        let mut doc = Document::new()?;
        doc.nodes.reserve(n.saturating_sub(doc.nodes.len()));
        let root = doc.root;
        let mut stack = Vec::with_capacity(
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec13 3fc63cfca61c: These values only reserve initial capacity; growable buffers retain the same checked limits and parsed contents.")]
            33,
        );
        stack.push(root);
        Ok(Self {
            doc,
            stack,
            ns_scope: NamespaceScope::new(),
            ns_marks: Vec::new(),
            name_imports: AtomImports::new(),
        })
    }

    pub(super) fn with_simple_capacity_hints(
        hints: SimpleRawCapacityHints,
    ) -> Result<Self, NodeAccessError> {
        let mut doc = Document::new()?;
        doc.reserve_parse_capacity(hints.nodes, hints.text_values, hints.text_bytes);
        let root = doc.root;
        let mut stack = Vec::with_capacity(hints.max_depth.saturating_add(
            // #[gamma::skip(literal.int_decrement, literal.int_increment, tag = "equivalent", reason = "Dec13 62219b9ee24e, 7ff952b1242a: These values only reserve initial capacity; growable buffers retain the same checked limits and parsed contents.")]
            1,
        ));
        stack.push(root);
        Ok(Self {
            doc,
            stack,
            ns_scope: NamespaceScope::new(),
            ns_marks: Vec::new(),
            name_imports: AtomImports::new(),
        })
    }

    /// Finish building and return the document.
    ///
    /// Releases the arena's spare capacity before returning: construction is over, and a tree built
    /// by repeated `push` otherwise carries up to twice the memory it needs for the rest of its
    /// life. See [`Document::shrink_to_fit`].
    #[must_use]
    #[cfg(all(test, feature = "readwrite-dom"))]
    pub(crate) fn finish(mut self) -> Document {
        self.doc.shrink_to_fit();
        self.doc
    }

    /// Take the document without shrinking it, for callers that still have finalization work to do
    /// and would otherwise pay for two passes over the arena.
    pub(crate) fn into_document(self) -> Document {
        self.doc
    }

    fn top(&self) -> NodeHandle {
        *self.stack.last().expect("stack never empty")
    }

    pub(crate) fn split(
        name_prefix: Option<&str>,
        local: &str,
        interner: &mut Interner,
    ) -> Result<QName, NodeAccessError> {
        Ok(QName {
            prefix: name_prefix.map(|p| intern_name(interner, p)).transpose()?,
            local: intern_name(interner, local)?,
        })
    }

    /// Import a name of the event that [`Self::imported_event`] admitted.
    #[expect(
        clippy::inline_always,
        reason = "fast atom cache lookup in the imported start-tag hot path"
    )]
    #[inline(always)]
    fn import_atom(&mut self, atom: Atom, names: &Interner) -> Atom {
        if let Some(imported) = self.name_imports.get(atom) {
            return imported;
        }
        self.import_uncached_atom(atom, names)
    }

    #[cold]
    #[inline(never)]
    fn import_uncached_atom(&mut self, atom: Atom, names: &Interner) -> Atom {
        let imported = self
            .doc
            .interner
            .try_intern(names.resolve(atom))
            .expect("imported_event admits every source name before importing it");
        self.name_imports.insert(atom, imported);
        imported
    }

    fn import_name(&mut self, name: QName, names: &Interner) -> QName {
        QName {
            prefix: name.prefix.map(|prefix| self.import_atom(prefix, names)),
            local: self.import_atom(name.local, names),
        }
    }

    fn imported_namespace(
        &mut self,
        source_prefix: Option<Atom>,
        prefix: Option<Atom>,
        namespaces: &[NamespaceBinding],
        names: &Interner,
    ) -> Option<Atom> {
        let uri = if let Some(namespace) = namespaces.iter().find(|ns| ns.prefix == source_prefix) {
            Some(self.import_atom(namespace.uri, names))
        } else if source_prefix == Some(Atom::XML) {
            Some(Atom::XML_NS_URI)
        } else {
            self.ns_scope.nearest(prefix).copied()
        };
        uri.filter(|&uri| uri != Atom::EMPTY)
    }

    fn attach_imported_namespaces(
        &mut self,
        elem: NodeHandle,
        namespaces: &[NamespaceBinding],
        names: &Interner,
    ) -> Result<(), NodeAccessError> {
        self.ns_marks.push(self.ns_scope.len());
        let mut last_ns = None;
        for namespace in namespaces {
            let prefix = namespace
                .prefix
                .map(|prefix| self.import_atom(prefix, names));
            let uri = self.import_atom(namespace.uri, names);
            let node =
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 4a3536296baf: The start-tag preflight has already admitted all element, attribute, namespace, and text storage before these allocations.")]
                self
                .doc
                .alloc_owned(elem, last_ns, NodeData::Namespace { prefix, uri })?;
            last_ns = Some(node);
            self.ns_scope.extend(iter::once((prefix, uri)));
        }
        Ok(())
    }

    #[expect(
        clippy::inline_always,
        reason = "keep common element and text events inline in the document-loading loop"
    )]
    #[inline(always)]
    pub(super) fn imported_event(
        &mut self,
        event: &XmlEvent<'_>,
        names: &Interner,
    ) -> Result<(), NodeAccessError> {
        if let XmlEvent::StartElement {
            name,
            attributes,
            namespaces,
            ..
        } = event
        {
            return self.imported_start_element(*name, attributes, namespaces, names);
        }
        // #[gamma::skip(match_arm.never_matches, tag = "equivalent", reason = "EndElement, Text, and CData fast arms have identical observable semantics to the forward_event fallback.")]
        match event {
            XmlEvent::EndElement { .. } => {
                self.stack.pop();
                if let Some(mark) = self.ns_marks.pop()
                    && mark != self.ns_scope.len()
                {
                    self.ns_scope.truncate(mark);
                }
                Ok(())
            }
            XmlEvent::Text(text) => self.parsed_text(text.as_str()),
            XmlEvent::CData(text) => {
                let top = self.top();
                if self.doc.coalesce_into_last_char_data(top, text.as_str())? {
                    return Ok(());
                }
                let node = self.doc.create_cdata_handle(text.as_str())?;
                self.doc.append_child_fresh(top, node);
                Ok(())
            }
            _ => crate::sink::forward_event(event, names, self),
        }
    }

    #[expect(
        clippy::blocks_in_conditions,
        reason = "blocks isolate exact mutation-directive AST scopes"
    )]
    #[expect(
        clippy::semicolon_outside_block,
        reason = "the statement inside the block preserves the exact mutation-directive AST scope"
    )]
    #[inline]
    fn imported_start_element(
        &mut self,
        name: QName,
        attributes: &[Attribute<'_>],
        namespaces: &[NamespaceBinding],
        names: &Interner,
    ) -> Result<(), NodeAccessError> {
        check_tag_storage(
            &self.doc,
            attributes.len(),
            namespaces.len(),
            attributes.iter().map(|attribute| attribute.value.as_str()),
        )?;
        if !self.doc.interner.can_merge_without_lookup(names) {
            self.doc.check_name_capacity(
                iter::once(name)
                    .chain(attributes.iter().map(|attribute| attribute.name))
                    .flat_map(|name| iter::once(name.local).chain(name.prefix))
                    .chain(
                        namespaces
                            .iter()
                            .flat_map(|ns| iter::once(ns.uri).chain(ns.prefix)),
                    )
                    .map(|atom| names.resolve(atom))
                    .chain(iter::once(XML_NS_URI)),
            )?;
        }
        self.name_imports.prepare(names.identity());
        {
            if
            // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Dec13 883d6184de75: The general import path computes the same no-namespace names and balanced scope marks as this unprefixed specialization.")]
            {
                name.prefix.is_none()
                    && namespaces.is_empty()
                    && self.ns_scope.len() == 0
                    && attributes
                        .iter()
                        .all(|attribute| attribute.name.prefix.is_none())
            } {
                return self.imported_unprefixed_start(name.local, attributes, names);
            }
            let source_prefix = name.prefix;
            let name = self.import_name(name, names);
            // Public event sources need not supply expanded names consistent with their bindings.
            let namespace = self.imported_namespace(source_prefix, name.prefix, namespaces, names);
            let expanded = ExpandedName::new(namespace, name.local);
            let elem = {
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 f53e03a8c44c: The start-tag preflight has already admitted all element, attribute, namespace, and text storage before these allocations.")]
                self.doc.alloc(NodeData::Element { name, expanded })?
            };
            let top = self.top();
            self.doc.append_child_fresh(top, elem);
            {
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 1b47c214e482: The start-tag preflight has already admitted all element, attribute, namespace, and text storage before these allocations.")]
                self.attach_imported_namespaces(elem, namespaces, names)?;
            }
            let mut last_attr = None;
            for attribute in attributes {
                let name = self.import_name(attribute.name, names);
                let namespace = if attribute.name.prefix.is_some() {
                    self.imported_namespace(attribute.name.prefix, name.prefix, namespaces, names)
                } else {
                    None
                };
                let expanded = ExpandedName::new(namespace, name.local);
                let value = self.doc.store_checked_text(attribute.value.as_str());
                let node = {
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 058b6d556ad3: The start-tag preflight has already admitted all element, attribute, namespace, and text storage before these allocations.")]
                    self.doc.alloc_owned(
                        elem,
                        last_attr,
                        NodeData::Attribute {
                            name,
                            expanded,
                            value,
                        },
                    )?
                };
                last_attr = Some(node);
            }
            self.stack.push(elem);
            Ok(())
        }
    }

    /// Import a start tag whose names have no prefix, with no namespace binding in scope, so every
    /// name is in no namespace.
    fn imported_unprefixed_start(
        &mut self,
        local: Atom,
        attributes: &[Attribute<'_>],
        names: &Interner,
    ) -> Result<(), NodeAccessError> {
        let local = self.import_atom(local, names);
        let elem =
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 e18e14994c86: The start-tag preflight has already admitted all element, attribute, namespace, and text storage before these allocations.")]
            self.doc.alloc(NodeData::Element {
            name: QName {
                prefix: None,
                local,
            },
            expanded: ExpandedName::new(None, local),
        })?;
        let top = self.top();
        self.doc.append_child_fresh(top, elem);
        self.ns_marks.push(self.ns_scope.len());
        let mut last_attr = None;
        for attribute in attributes {
            let local = self.import_atom(attribute.name.local, names);
            let value = self.doc.store_checked_text(attribute.value.as_str());
            let node =
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 a9b353e74449: The start-tag preflight has already admitted all element, attribute, namespace, and text storage before these allocations.")]
                self.doc.alloc_owned(
                elem,
                last_attr,
                NodeData::Attribute {
                    name: QName {
                        prefix: None,
                        local,
                    },
                    expanded: ExpandedName::new(None, local),
                    value,
                },
            )?;
            last_attr = Some(node);
        }
        self.stack.push(elem);
        Ok(())
    }

    #[expect(
        clippy::inline_always,
        reason = "measured hot parsed-text path; avoid generic sink dispatch per text node"
    )]
    #[inline(always)]
    fn parsed_text(&mut self, text: &str) -> Result<(), NodeAccessError> {
        let top = self.top();
        if self.doc.coalesce_into_last_char_data(top, text)? {
            return Ok(());
        }
        let node = self.doc.create_text_handle(text)?;
        self.doc.append_child_fresh(top, node);
        Ok(())
    }

    #[expect(
        clippy::inline_always,
        reason = "measured hot parse loop; parsed events must materialize without a call per event"
    )]
    #[inline(always)]
    pub(super) fn parsed_event(&mut self, event: &XmlEvent<'_>) -> Result<(), NodeAccessError> {
        match event {
            XmlEvent::StartDocument { declaration } => {
                self.doc.declaration.clone_from(declaration);
            }
            XmlEvent::Doctype(info) => {
                let node = self.doc.alloc_doctype(crate::dom::node_data::DoctypeData {
                    name: CompactString::from(info.name.as_str()),
                    public_id: info
                        .public_id
                        .as_ref()
                        .map(|value| CompactString::from(value.as_str())),
                    system_id: info
                        .system_id
                        .as_ref()
                        .map(|value| CompactString::from(value.as_str())),
                })?;
                let top = self.top();
                self.doc.append_child_fresh(top, node);
            }
            XmlEvent::StartElement {
                name,
                expanded,
                attributes,
                namespaces,
                ..
            } => {
                check_tag_storage(
                    &self.doc,
                    attributes.len(),
                    namespaces.len(),
                    attributes.iter().map(|a| a.value.as_str()),
                )?;
                {
                    let elem =
                        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 9baf48f7b0e9: The start-tag preflight has already admitted all element, attribute, namespace, and text storage before these allocations.")]
                        self.doc.alloc(NodeData::Element {
                        name: *name,
                        expanded: *expanded,
                    })?;
                    let top = self.top();
                    self.doc.append_child_fresh(top, elem);
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 f5d10b6c8f2f: The start-tag preflight has already admitted all element, attribute, namespace, and text storage before these allocations.")]
                    attach_parsed_namespace_nodes(&mut self.doc, elem, namespaces)?;

                    let mut last_attr = None;
                    for attribute in attributes {
                        let value =
                            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 50668635d9f0: The start-tag preflight has already admitted all element, attribute, namespace, and text storage before these allocations.")]
                            self.doc.store_text(attribute.value.as_str())?;
                        let node =
                            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 8d6e2ecf4a5f: The start-tag preflight has already admitted all element, attribute, namespace, and text storage before these allocations.")]
                            self.doc.alloc_owned(
                            elem,
                            last_attr,
                            NodeData::Attribute {
                                name: attribute.name,
                                expanded: attribute.expanded,
                                value,
                            },
                        )?;
                        last_attr = Some(node);
                    }
                    self.stack.push(elem);
                }
            }
            XmlEvent::EndElement { .. } => {
                self.stack.pop();
            }
            XmlEvent::Text(text) => self.parsed_text(text.as_str())?,
            XmlEvent::EntityReference(name) => {
                let raw = entity_reference_text(name.as_str());
                <Self as Sink>::text(self, &raw)?;
            }
            XmlEvent::CData(text) => {
                <Self as Sink>::cdata(self, text.as_str())?;
            }
            XmlEvent::Comment(text) => {
                <Self as Sink>::comment(self, text.as_str())?;
            }
            XmlEvent::ProcessingInstruction { target, data } => {
                <Self as Sink>::processing_instruction(self, target.as_str(), data.as_str())?;
            }
            XmlEvent::EndDocument => {}
        }
        Ok(())
    }
}

#[inline]
#[cfg(feature = "readwrite-dom")]
pub(crate) fn intern_name(interner: &mut Interner, name: &str) -> Result<Atom, NodeAccessError> {
    interner
        .try_intern(name)
        .map_err(|_capacity| NodeAccessError::CapacityExceeded {
            resource: "name interner",
        })
}

/// Intern a name that the caller has checked against the interner capacity, for example with
/// [`check_element_capacity`].
#[cfg(feature = "readwrite-dom")]
pub(super) fn intern_admitted(interner: &mut Interner, name: &str) -> Atom {
    interner
        .try_intern(name)
        .expect("the caller admitted this name against the interner capacity")
}

#[cfg(feature = "readwrite-dom")]
pub(super) fn check_tag_storage<'a>(
    doc: &Document,
    attributes: usize,
    namespaces: usize,
    values: impl Iterator<Item = &'a str>,
) -> Result<(), NodeAccessError> {
    let nodes = attributes
        .checked_add(namespaces)
        .and_then(|n| n.checked_add(1))
        .ok_or(NodeAccessError::CapacityExceeded { resource: "nodes" })?;
    doc.check_node_capacity(nodes)?;
    doc.check_text_batch(values)
}

#[inline]
#[cfg(feature = "readwrite-dom")]
pub(super) fn check_element_capacity(
    doc: &Document,
    prefix: Option<&str>,
    local: &str,
    attributes: &[SinkAttr<'_>],
    namespaces: &[SinkNs<'_>],
) -> Result<(), NodeAccessError> {
    check_tag_storage(
        doc,
        attributes.len(),
        namespaces.len(),
        attributes.iter().map(|a| a.value),
    )?;
    let (count, bytes) = element_name_bound(prefix, local, attributes, namespaces);
    if doc.interner.fits_new_names(
        // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "Dec13 1fe55186756d: The conservative bound includes the predefined XML namespace name and URI; subtracting one name or byte still overestimates missing-name storage.")]
        count,
        // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "Dec13 0cfb959e1675: The conservative bound includes the predefined XML namespace name and URI; subtracting one name or byte still overestimates missing-name storage.")]
        bytes,
    ) {
        return Ok(());
    }
    doc.check_name_capacity(
        iter::once(local)
            .chain(prefix)
            .chain(
                attributes
                    .iter()
                    .flat_map(|a| iter::once(a.local).chain(a.prefix)),
            )
            .chain(
                namespaces
                    .iter()
                    .flat_map(|ns| iter::once(ns.uri).chain(ns.prefix)),
            )
            .chain(iter::once(XML_NS_URI)),
    )
}

/// The names a start tag can add to the interner and their total length, counting every
/// occurrence as new. Saturation only makes the bound fail, which falls back to exact lookups.
#[cfg(feature = "readwrite-dom")]
fn element_name_bound(
    prefix: Option<&str>,
    local: &str,
    attributes: &[SinkAttr<'_>],
    namespaces: &[SinkNs<'_>],
) -> (usize, usize) {
    let optional = |name: Option<&str>| -> (usize, usize) {
        // #[gamma::skip(fallback.map_or_to_default, tag = "equivalent", reason = "Dec13 3f551fb062b5: The default value of the (usize, usize) fallback is exactly (0, 0).")]
        name.map_or((0, 0), |name| (1, name.len()))
    };
    let (prefixes, prefix_bytes) = optional(prefix);
    let mut count = 2 + prefixes;
    let mut bytes = local
        .len()
        .saturating_add(XML_NS_URI.len())
        .saturating_add(prefix_bytes);
    for attribute in attributes {
        let (prefixes, prefix_bytes) = optional(attribute.prefix);
        count = count.saturating_add(1 + prefixes);
        bytes = bytes
            .saturating_add(attribute.local.len())
            .saturating_add(prefix_bytes);
    }
    for namespace in namespaces {
        let (prefixes, prefix_bytes) = optional(namespace.prefix);
        count = count.saturating_add(1 + prefixes);
        bytes = bytes
            .saturating_add(namespace.uri.len())
            .saturating_add(prefix_bytes);
    }
    (count, bytes)
}

/// Outcome of resolving a prefix against an element's freshly-declared namespace bindings.
enum DeclaredNs<'a> {
    /// Resolved to this namespace URI (by a declared binding or the implicit `xml` prefix).
    Uri(&'a str),
    /// Resolved to *no* namespace — an `xmlns=""` undeclaration or an empty declared URI.
    NoNamespace,
    /// The prefix is not declared here; fall through to the sink-specific in-scope lookup.
    Fallthrough,
}

/// Resolve `prefix` against the element's freshly-declared namespace bindings (and the implicit
/// `xml` prefix), the part of prefix resolution shared by both event sinks. Returns
/// [`DeclaredNs::Fallthrough`] when the prefix is not declared here, so the caller consults its
/// sink-specific in-scope lookup (the builder's cached scope vs an ancestor walk).
fn declared_ns_uri<'a>(
    prefix: Option<&str>,
    declared: impl IntoIterator<Item = SinkNs<'a>>,
) -> DeclaredNs<'a> {
    for ns in declared {
        if ns.prefix == prefix {
            return if ns.uri.is_empty() {
                DeclaredNs::NoNamespace
            } else {
                DeclaredNs::Uri(ns.uri)
            };
        }
    }
    if prefix == Some("xml") {
        return DeclaredNs::Uri(XML_NS_URI);
    }
    DeclaredNs::Fallthrough
}

/// Where a resolved namespace URI came from, which decides whether it still needs interning.
pub(super) enum ResolvedNs<'a> {
    /// Declared on this element, or the implicit `xml` prefix: a borrow of the event, not yet
    /// interned.
    Fresh(&'a str),
    /// Inherited from an enclosing element, so already in the interner.
    Interned(Atom),
    /// No namespace — an `xmlns=""` undeclaration, an empty declared URI, or an unbound prefix.
    None,
}

/// Resolve an interned namespace prefix from a sink-specific in-scope representation.
pub(super) trait NamespaceScopeLookup {
    fn nearest_namespace(&self, prefix: Option<Atom>) -> Option<Atom>;
}

impl NamespaceScopeLookup for NamespaceScope<Atom, Atom> {
    fn nearest_namespace(&self, prefix: Option<Atom>) -> Option<Atom> {
        self.nearest(prefix).copied()
    }
}

impl NamespaceScopeLookup for [(Option<Atom>, Atom)] {
    fn nearest_namespace(&self, prefix: Option<Atom>) -> Option<Atom> {
        self.iter()
            .rev()
            .find(|(bound, _)| *bound == prefix)
            .map(|(_, uri)| *uri)
    }
}

/// Resolve `prefix`, already interned as `key`, to a namespace URI: the element's own
/// declarations first, then `in_scope` (most recent binding wins).
///
/// Returns a **borrow or an `Atom`** rather than a copy. Both sinks intern the result, which needs
/// `&mut` access to the interner, so a method on the sink would hold the sink borrowed across that
/// call; taking the stack as its own parameter splits the borrow instead. The returned lifetime is
/// tied only to `declared`.
#[cfg(feature = "readwrite-dom")]
pub(super) fn resolve_ns_uri<'a>(
    prefix: Option<&str>,
    key: Option<Atom>,
    declared: &'a [SinkNs<'_>],
    in_scope: &(impl NamespaceScopeLookup + ?Sized),
) -> ResolvedNs<'a> {
    match declared_ns_uri(prefix, declared.iter().copied()) {
        DeclaredNs::Uri(uri) => ResolvedNs::Fresh(uri),
        DeclaredNs::NoNamespace => ResolvedNs::None,
        DeclaredNs::Fallthrough => nearest_ns(key, in_scope),
    }
}

#[cfg(any(
    feature = "readonly-dom",
    all(feature = "xinclude", feature = "readwrite-dom")
))]
pub(super) fn resolve_ns_uri_iter<'a>(
    prefix: Option<&str>,
    declared: impl IntoIterator<Item = SinkNs<'a>>,
    in_scope: &(impl NamespaceScopeLookup + ?Sized),
    interner: &Interner,
) -> ResolvedNs<'a> {
    match declared_ns_uri(prefix, declared) {
        DeclaredNs::Uri(uri) => return ResolvedNs::Fresh(uri),
        DeclaredNs::NoNamespace => return ResolvedNs::None,
        DeclaredNs::Fallthrough => {}
    }
    let key = match prefix {
        Some(prefix) => match interner.get(prefix) {
            Some(atom) => Some(atom),
            None => return ResolvedNs::None,
        },
        None => None,
    };
    nearest_ns(key, in_scope)
}

fn nearest_ns<'a>(
    key: Option<Atom>,
    in_scope: &(impl NamespaceScopeLookup + ?Sized),
) -> ResolvedNs<'a> {
    in_scope
        .nearest_namespace(key)
        .filter(|&uri| uri != Atom::EMPTY)
        .map_or(ResolvedNs::None, ResolvedNs::Interned)
}

/// Push `namespaces` onto `in_scope` as interned bindings, returning nothing — the caller records
/// the previous length to pop them on the matching end tag.
#[cfg(feature = "readwrite-dom")]
fn push_ns_scope(
    in_scope: &mut NamespaceScope<Atom, Atom>,
    namespaces: &[SinkNs<'_>],
    interner: &mut Interner,
) -> Result<(), NodeAccessError> {
    for ns in namespaces {
        let prefix = ns.prefix.map(|p| intern_name(interner, p)).transpose()?;
        let uri = intern_name(interner, ns.uri)?;
        in_scope.extend(iter::once((prefix, uri)));
    }
    Ok(())
}

#[cfg(feature = "readwrite-dom")]
fn entity_reference_text(name: &str) -> String {
    let mut raw = String::with_capacity(name.len() + 2);
    raw.push('&');
    raw.push_str(name);
    raw.push(';');
    raw
}

/// Create and link the namespace nodes declared on `elem`, in order. Shared by both event sinks;
/// namespace-node construction is independent of how the element itself is attached.
///
/// The caller has admitted the prefix and URI of every declaration against the name capacity.
#[cfg(feature = "readwrite-dom")]
pub(super) fn attach_namespace_nodes(
    doc: &mut Document,
    elem: NodeHandle,
    namespaces: &[SinkNs<'_>],
) -> Result<(), NodeAccessError> {
    let mut last_ns = None;
    for ns in namespaces {
        let prefix = ns.prefix.map(|p| intern_admitted(&mut doc.interner, p));
        let uri = intern_admitted(&mut doc.interner, ns.uri);
        let node =
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 6f41317849fb: The start-tag preflight has already admitted all element, attribute, namespace, and text storage before these allocations.")]
            doc.alloc_owned(elem, last_ns, NodeData::Namespace { prefix, uri })?;
        last_ns = Some(node);
    }
    Ok(())
}

#[cfg(feature = "readwrite-dom")]
fn attach_parsed_namespace_nodes(
    doc: &mut Document,
    elem: NodeHandle,
    namespaces: &[NamespaceBinding],
) -> Result<(), NodeAccessError> {
    let mut last_ns = None;
    for namespace in namespaces {
        let node =
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 1292fda98bdf: The start-tag preflight has already admitted all element, attribute, namespace, and text storage before these allocations.")]
            doc.alloc_owned(
            elem,
            last_ns,
            NodeData::Namespace {
                prefix: namespace.prefix,
                uri: namespace.uri,
            },
        )?;
        last_ns = Some(node);
    }
    Ok(())
}

#[cfg(feature = "readwrite-dom")]
impl Sink for DocumentSink {
    type Error = NodeAccessError;

    fn event_origin(&mut self, origin: crate::model::EventOrigin<'_>, kind: crate::NodeKind) {
        let node = if kind == crate::NodeKind::Element {
            Some(self.top().index())
        } else {
            self.doc
                .node(self.top())
                .last_child
                .map(|node| node.get() as usize)
        };
        if let Some(node) = node {
            self.doc.entity_origins.insert(node, origin.base_uri());
        }
    }

    fn start_document(&mut self, declaration: Option<&Declaration>) -> Result<(), Self::Error> {
        self.doc.declaration = declaration.cloned();
        Ok(())
    }

    fn doctype(
        &mut self,
        name: &str,
        public_id: Option<&str>,
        system_id: Option<&str>,
    ) -> Result<(), Self::Error> {
        let node = self.doc.alloc_doctype(crate::dom::node_data::DoctypeData {
            name: CompactString::from(name),
            public_id: public_id.map(CompactString::from),
            system_id: system_id.map(CompactString::from),
        })?;
        let top = self.top();
        self.doc.append_child_fresh(top, node);
        Ok(())
    }

    fn start_element(
        &mut self,
        prefix: Option<&str>,
        local: &str,
        attributes: &[SinkAttr<'_>],
        namespaces: &[SinkNs<'_>],
    ) -> Result<(), Self::Error> {
        check_element_capacity(&self.doc, prefix, local, attributes, namespaces)?;
        {
            let name =
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 9e8e9f8de067: The complete start-tag name preflight already admitted these local names, prefixes, and namespace URIs.")]
                Self::split(prefix, local, &mut self.doc.interner)?;
            let el_ns = match resolve_ns_uri(prefix, name.prefix, namespaces, &self.ns_scope) {
                ResolvedNs::Fresh(uri) => Some(
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 db982880a7d5: The complete start-tag name preflight already admitted these local names, prefixes, and namespace URIs.")]
                    intern_name(&mut self.doc.interner, uri)?,
                ),
                ResolvedNs::Interned(atom) => Some(atom),
                ResolvedNs::None => None,
            };
            let expanded = ExpandedName::new(el_ns, name.local);
            let elem =
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 dfef6d537988: The start-tag preflight has already admitted all element, attribute, namespace, and text storage before these allocations.")]
                self.doc.alloc(NodeData::Element { name, expanded })?;
            let top = self.top();
            self.doc.append_child_fresh(top, elem);

            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 f01c7d574867: The start-tag preflight has already admitted all element, attribute, namespace, and text storage before these allocations.")]
            attach_namespace_nodes(&mut self.doc, elem, namespaces)?;

            let mut last_attr = None;
            for a in attributes {
                let aname =
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 3a6014b00f89: The complete start-tag name preflight already admitted these local names, prefixes, and namespace URIs.")]
                    Self::split(a.prefix, a.local, &mut self.doc.interner)?;
                let ans = if a.prefix.is_some() {
                    match resolve_ns_uri(a.prefix, aname.prefix, namespaces, &self.ns_scope) {
                        ResolvedNs::Fresh(uri) => Some(
                            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 8775c84a170b: The complete start-tag name preflight already admitted these local names, prefixes, and namespace URIs.")]
                            intern_name(&mut self.doc.interner, uri)?,
                        ),
                        ResolvedNs::Interned(atom) => Some(atom),
                        ResolvedNs::None => None,
                    }
                } else {
                    None
                };
                let aexpanded = ExpandedName::new(ans, aname.local);
                let value = self.doc.store_checked_text(a.value);
                let node =
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 b631fc388f91: The start-tag preflight has already admitted all element, attribute, namespace, and text storage before these allocations.")]
                    self.doc.alloc_owned(
                    elem,
                    last_attr,
                    NodeData::Attribute {
                        name: aname,
                        expanded: aexpanded,
                        value,
                    },
                )?;
                last_attr = Some(node);
            }

            // Record this element's namespace scope so children resolve prefixes in O(1).
            self.ns_marks.push(self.ns_scope.len());
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 f72f69e4e74b: The complete start-tag name preflight already admitted these local names, prefixes, and namespace URIs.")]
            push_ns_scope(&mut self.ns_scope, namespaces, &mut self.doc.interner)?;
            self.stack.push(elem);
            Ok(())
        }
    }

    // #[gamma::skip(parameter.default_shadow, tag = "equivalent", reason = "Dec13 cc4bc35b1841: The underscore-prefixed end-tag parameter is unused; framing has already paired the opening and closing names.")]
    fn end_element(&mut self, _prefix: Option<&str>, _local: &str) -> Result<(), Self::Error> {
        self.stack.pop();
        if let Some(mark) = self.ns_marks.pop() {
            self.ns_scope.truncate(mark);
        }
        Ok(())
    }

    fn text(&mut self, text: &str) -> Result<(), Self::Error> {
        let top = self.top();
        // XPath 1.0 §5.7 / XML data model: adjacent character data — including across a CDATA
        // boundary — forms a single text node. The reader emits text in separate chunks (entity/
        // char-reference boundaries) and CDATA as its own event, so coalesce a text chunk into an
        // immediately-preceding Text *or* CData sibling (the run keeps that sibling's node kind).
        if self.doc.coalesce_into_last_char_data(top, text)? {
            return Ok(());
        }
        let node = self.doc.create_text_handle(text)?;
        self.doc.append_child_fresh(top, node);
        Ok(())
    }

    fn cdata(&mut self, text: &str) -> Result<(), Self::Error> {
        let top = self.top();
        // §5.7: a CDATA section coalesces with an immediately-preceding text/CDATA sibling into one
        // logical text node (merging into a plain Text node keeps that node's kind for round-trip;
        // a leading CDATA run stays a CData node).
        if self.doc.coalesce_into_last_char_data(top, text)? {
            return Ok(());
        }
        let node = self.doc.create_cdata_handle(text)?;
        self.doc.append_child_fresh(top, node);
        Ok(())
    }

    fn comment(&mut self, text: &str) -> Result<(), Self::Error> {
        let node = self.doc.create_comment_handle(text)?;
        let top = self.top();
        self.doc.append_child_fresh(top, node);
        Ok(())
    }

    fn processing_instruction(&mut self, target: &str, data: &str) -> Result<(), Self::Error> {
        let node = self.doc.create_pi_handle(target, data)?;
        let top = self.top();
        self.doc.append_child_fresh(top, node);
        Ok(())
    }

    fn end_document(&mut self) -> Result<(), Self::Error> {
        Ok(())
    }
}

#[cfg(feature = "readwrite-dom")]
impl SimpleRawSink for DocumentSink {
    #[inline]
    fn start_simple_element(
        &mut self,
        local: &str,
        attributes: &[SinkAttr<'_>],
    ) -> Result<(), Self::Error> {
        check_element_capacity(&self.doc, None, local, attributes, &[])?;
        {
            let local =
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 55b76d042bf5: The complete start-tag name preflight already admitted these local names, prefixes, and namespace URIs.")]
                intern_name(&mut self.doc.interner, local)?;
            let name = QName {
                prefix: None,
                local,
            };
            let expanded = ExpandedName::new(None, local);
            let elem =
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 0c3c01ea0262: The start-tag preflight has already admitted all element, attribute, namespace, and text storage before these allocations.")]
                self.doc.alloc(NodeData::Element { name, expanded })?;
            let top = self.top();
            self.doc.append_child_fresh(top, elem);

            let mut last_attr = None;
            for attribute in attributes {
                let local =
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 8b04bfbb9665: The complete start-tag name preflight already admitted these local names, prefixes, and namespace URIs.")]
                    intern_name(&mut self.doc.interner, attribute.local)?;
                let name = QName {
                    prefix: None,
                    local,
                };
                let value =
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 c1dfdd252b1a: The start-tag preflight has already admitted all element, attribute, namespace, and text storage before these allocations.")]
                    self.doc.store_text(attribute.value)?;
                let node =
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 df70af441b6e: The start-tag preflight has already admitted all element, attribute, namespace, and text storage before these allocations.")]
                    self.doc.alloc_owned(
                    elem,
                    last_attr,
                    NodeData::Attribute {
                        name,
                        expanded: ExpandedName::new(None, local),
                        value,
                    },
                )?;
                last_attr = Some(node);
            }
            self.stack.push(elem);
            Ok(())
        }
    }

    #[inline]
    fn end_simple_element(&mut self, _local: &str) -> Result<(), Self::Error> {
        self.stack.pop();
        Ok(())
    }

    #[inline]
    fn simple_text(&mut self, text: &str) -> Result<(), Self::Error> {
        self.parsed_text(text)
    }
}

#[cfg(feature = "readwrite-dom")]
impl NamespacedRawSink for DocumentSink {
    fn start_resolved_element(
        &mut self,
        prefix: Option<&str>,
        local: &str,
        namespace: Option<&str>,
        attributes: &[ResolvedRawAttr<'_>],
        namespaces: &[SinkNs<'_>],
    ) -> Result<(), Self::Error> {
        check_tag_storage(
            &self.doc,
            attributes.len(),
            namespaces.len(),
            attributes.iter().map(|a| a.value),
        )?;
        self.doc.check_name_capacity(
            iter::once(local)
                .chain(prefix)
                .chain(namespace)
                .chain(
                    attributes
                        .iter()
                        .flat_map(|a| iter::once(a.local).chain(a.prefix).chain(a.namespace)),
                )
                .chain(
                    namespaces
                        .iter()
                        .flat_map(|ns| iter::once(ns.uri).chain(ns.prefix)),
                ),
        )?;
        {
            let name =
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 90df9b067ae9: The complete start-tag name preflight already admitted these local names, prefixes, and namespace URIs.")]
                Self::split(prefix, local, &mut self.doc.interner)?;
            let expanded = ExpandedName::new(
                namespace.map(|uri| intern_admitted(&mut self.doc.interner, uri)),
                name.local,
            );
            let elem =
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 550c4fe7cf6e: The start-tag preflight has already admitted all element, attribute, namespace, and text storage before these allocations.")]
                self.doc.alloc(NodeData::Element { name, expanded })?;
            let top = self.top();
            self.doc.append_child_fresh(top, elem);
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 5a90ece0c207: The start-tag preflight has already admitted all element, attribute, namespace, and text storage before these allocations.")]
            attach_namespace_nodes(&mut self.doc, elem, namespaces)?;

            let mut last_attr = None;
            for attribute in attributes {
                let name =
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 582ed9ef4f6b: The complete start-tag name preflight already admitted these local names, prefixes, and namespace URIs.")]
                    Self::split(attribute.prefix, attribute.local, &mut self.doc.interner)?;
                let expanded = ExpandedName::new(
                    attribute
                        .namespace
                        .map(|uri| intern_admitted(&mut self.doc.interner, uri)),
                    name.local,
                );
                let value =
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 7a208bdfc2aa: The start-tag preflight has already admitted all element, attribute, namespace, and text storage before these allocations.")]
                    self.doc.store_text(attribute.value)?;
                let node =
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 09d61707649a: The start-tag preflight has already admitted all element, attribute, namespace, and text storage before these allocations.")]
                    self.doc.alloc_owned(
                    elem,
                    last_attr,
                    NodeData::Attribute {
                        name,
                        expanded,
                        value,
                    },
                )?;
                last_attr = Some(node);
            }
            self.stack.push(elem);
            Ok(())
        }
    }

    // #[gamma::skip(parameter.default_shadow, tag = "equivalent", reason = "Dec13 27e91951127a: The underscore-prefixed end-tag parameter is unused; framing has already paired the opening and closing names.")]
    fn end_resolved_element(
        &mut self,
        _prefix: Option<&str>,
        _local: &str,
    ) -> Result<(), Self::Error> {
        self.stack.pop();
        Ok(())
    }
}

#[cfg(all(test, feature = "readwrite-dom"))]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test code")]

    use super::*;
    use crate::XmlText;
    use crate::stream::adapters::StringEventReader;
    use alloc::format;

    #[test]
    fn raw_attributes_reject_an_empty_lexical_name_before_appending_it() {
        let mut attributes = Vec::new();
        assert!(!parse_raw_attributes(
            attrs("<r ='value'/>"),
            &mut attributes
        ));
        assert_eq!(attributes, []);
    }

    #[test]
    fn namespaced_raw_closing_names_decline_instead_of_panicking() {
        for input in [
            "<p:r xmlns:p='urn:p'></:r>",
            "<p:r xmlns:p='urn:p'></p:>",
            "<p:r xmlns:p='urn:p'></p:a:b>",
        ] {
            let name = RawReader::new(input)
                .filter_map(|event| match event.expect("raw token") {
                    RawEvent::EndElement { name } => Some(name),
                    _ => None,
                })
                .last()
                .expect("fixture must reach raw closing-name validation");
            assert!(parse_simple_qname(name).is_none());
            let mut sink = DocumentSink::new().expect("sink");
            assert_eq!(
                drive_namespaced_raw_events(input, &mut sink),
                None,
                "{input}"
            );
            assert_eq!(sink.stack.len(), 2, "the admitted start is still open");
            assert_eq!(sink.doc.local_name(sink.top()), Some("r"));
        }
    }

    #[test]
    fn entity_reference_lexical_buffer_is_exactly_sized_without_geometric_regrowth() {
        let text = entity_reference_text("ref");
        assert_eq!(text, "&ref;");
        assert_eq!(text.capacity(), text.len());
    }

    #[test]
    fn namespace_scope_returns_prefix_and_uri_admission_failures_without_panicking() {
        for declaration in [
            SinkNs {
                prefix: Some("fresh"),
                uri: crate::XML_NS_URI,
            },
            SinkNs {
                prefix: Some("xml"),
                uri: "urn:fresh",
            },
        ] {
            let mut names = Interner::new();
            names.set_capacity_limits(names.len(), usize::MAX);
            let mut scope = NamespaceScope::new();
            assert!(push_ns_scope(&mut scope, &[declaration], &mut names).is_err());
            assert_eq!(scope.len(), 0);
        }
    }

    #[test]
    fn qualified_name_rejection_checks_the_local_ncname_too() {
        for lexical in ["p:0name", "p:", "p:a?", "p:bad name", "p:a:b"] {
            assert!(parse_simple_qname(lexical).is_none());
            let xml = format!("<{lexical} xmlns:p='urn:p'/>");
            Document::parse_str_internal(&xml).expect_err("invalid local NCName");
        }
    }

    #[test]
    fn parsed_namespace_events_link_every_declaration_in_source_order() {
        let mut reader = crate::stream::adapters::StringEventReader::from_str(
            "<r xmlns:p='urn:p' xmlns:q='urn:q' xmlns:s='urn:s'/>",
        );
        let mut sink = DocumentSink::new().unwrap();
        while let Some(event) = reader.next_raw_event() {
            let event = event.unwrap();
            sink.doc.interner.clone_from(reader.interner());
            sink.parsed_event(&event).unwrap();
        }
        let document = sink.into_document();
        assert_eq!(
            document.to_xml_string().unwrap(),
            "<r xmlns:p=\"urn:p\" xmlns:q=\"urn:q\" xmlns:s=\"urn:s\"></r>"
        );
    }

    #[cfg(feature = "std")]
    #[test]
    fn admitted_name_tables_and_sufficient_bounds_avoid_redundant_name_walks() {
        use crate::dom::campaign_work::{self, Work};

        let locals: Vec<_> = (0..128).map(|index| format!("attribute{index}")).collect();
        let attributes: Vec<_> = locals
            .iter()
            .map(|local| SinkAttr {
                prefix: None,
                local,
                value: "value",
            })
            .collect();
        let namespaces = [SinkNs {
            prefix: Some("p"),
            uri: "urn:p",
        }];
        let (count, bytes) = element_name_bound(Some("p"), "root", &attributes, &namespaces);
        let mut document = Document::new().expect("document");
        document.interner.set_capacity_limits(
            document.interner.len() + count,
            document.interner.stored_bytes() + bytes,
        );
        let (result, work) = campaign_work::observe(|| {
            check_element_capacity(&document, Some("p"), "root", &attributes, &namespaces)
        });
        result.expect("upper bound fits exactly");
        assert_eq!(work.get(&Work::NameAdmission).copied().unwrap_or(0), 0);

        let mut names = Interner::new();
        let root = names.intern("root");
        let event = XmlEvent::StartElement {
            name: QName::local(root),
            expanded: ExpandedName::no_namespace(root),
            attributes: locals
                .iter()
                .map(|local| {
                    let local = names.intern(local);
                    Attribute {
                        name: QName::local(local),
                        expanded: ExpandedName::no_namespace(local),
                        value: XmlText::from("value"),
                    }
                })
                .collect(),
            namespaces: Vec::new(),
            empty: false,
        };
        let mut sink = DocumentSink::new().expect("sink");
        let (result, work) = campaign_work::observe(|| sink.imported_event(&event, &names));
        result.expect("the complete source table fits");
        assert_eq!(work.get(&Work::NameAdmission).copied().unwrap_or(0), 0);
    }

    #[test]
    fn raw_admission_preserves_carriage_returns_and_valid_ascii_names() {
        assert!(is_simple_raw_candidate("<x>text</x>"));
        assert!(!is_simple_raw_candidate("<r>\r</r>"));
        assert!(is_namespaced_raw_candidate("<x:r xmlns:x='urn:x'/>"));
        assert!(!is_namespaced_raw_candidate("<p:r xmlns:p='u'>\r</p:r>"));
        for xml in [
            "<r/>",
            "<r a='one' b='two'><c/>text</r>",
            "<r>x<c a='one' b='two' c='three'/>y</r>",
        ] {
            let document = Document::parse_str_internal(xml).expect("document");
            assert_eq!(
                sampled_node_count(xml.as_bytes()),
                document.nodes.len() - 2,
                "{xml}"
            );
        }
    }

    #[test]
    fn complete_tag_admission_counts_optional_names_and_all_storage_rows() {
        let attributes = [
            SinkAttr {
                prefix: None,
                local: "a",
                value: "value",
            },
            SinkAttr {
                prefix: Some("q"),
                local: "b",
                value: "value",
            },
        ];
        let namespaces = [
            SinkNs {
                prefix: None,
                uri: "urn:default",
            },
            SinkNs {
                prefix: Some("n"),
                uri: "urn:n",
            },
        ];
        assert_eq!(
            element_name_bound(Some("p"), "root", &attributes, &namespaces),
            (9, XML_NS_URI.len() + 25)
        );
        let mut document = Document::new().expect("document");
        document.limit_campaign_nodes(document.nodes.len() + 1);
        assert_eq!(
            check_tag_storage(&document, 0, 1, iter::empty()),
            Err(NodeAccessError::CapacityExceeded {
                resource: "node arena"
            })
        );
        for (attributes, namespaces) in [(usize::MAX, 1), (0, usize::MAX)] {
            assert_eq!(
                check_tag_storage(&document, attributes, namespaces, iter::empty()),
                Err(NodeAccessError::CapacityExceeded { resource: "nodes" })
            );
        }
        let mut document = Document::new().expect("document");
        document.interner.intern("root");
        document
            .interner
            .set_capacity_limits(document.interner.len(), usize::MAX);
        assert_eq!(
            check_element_capacity(&document, Some("new-prefix"), "root", &[], &[]),
            Err(NodeAccessError::CapacityExceeded {
                resource: "name interner"
            })
        );
        for (attributes, namespaces) in [(&[][..], &namespaces[..1]), (&attributes[..1], &[][..])] {
            let mut document = Document::new().expect("document");
            document.limit_campaign_nodes(document.nodes.len() + 2);
            check_element_capacity(&document, None, "root", attributes, namespaces)
                .expect("exact tag storage admission");
        }
    }

    #[test]
    fn imported_unprefixed_starts_balance_scope_markers_at_every_depth() {
        let mut reader = crate::stream::adapters::StringEventReader::from_str("<a><b/><c/></a>");
        let mut sink = DocumentSink::new().expect("sink");
        while let Some(event) = reader.next_raw_event() {
            sink.imported_event(&event.expect("event"), reader.interner())
                .expect("import");
            assert_eq!(sink.ns_marks.len(), sink.stack.len() - 1);
        }
    }

    #[test]
    fn parsed_start_document_retains_the_supplied_declaration() {
        let mut reader = crate::stream::adapters::StringEventReader::from_str(
            "<?xml version='1.0' encoding='UTF-8' standalone='yes'?><r/>",
        );
        let event = reader.next_raw_event().expect("start").expect("event");
        let declaration = match &event {
            XmlEvent::StartDocument { declaration } => declaration.as_ref(),
            _ => None,
        };
        assert!(declaration.is_some());
        let mut sink = DocumentSink::new().expect("sink");
        sink.parsed_event(&event).expect("parsed declaration");
        assert_eq!(sink.doc.declaration.as_ref(), declaration);
    }

    #[test]
    fn character_sinks_coalesce_and_propagate_creation_and_growth_limits() {
        type Append = fn(&mut DocumentSink, &str) -> Result<(), NodeAccessError>;
        for append in [
            DocumentSink::parsed_text as Append,
            <DocumentSink as Sink>::text,
            <DocumentSink as Sink>::cdata,
        ] {
            for existing in [false, true] {
                let mut sink = DocumentSink::new().expect("sink");
                sink.start_simple_element("r", &[]).expect("root");
                if existing {
                    append(&mut sink, "a").expect("initial text");
                    append(&mut sink, "b").expect("coalesced text");
                    let children: Vec<_> = sink.doc.cursor_children(sink.top()).collect();
                    assert_eq!(children.len(), 1);
                    assert_eq!(
                        sink.doc.resolve(children[0]).expect("text").string_value(),
                        "ab"
                    );
                    sink.doc.limit_campaign_text_length(2);
                } else {
                    sink.doc.limit_campaign_nodes(sink.doc.nodes.len());
                }
                assert!(matches!(
                    append(&mut sink, "c"),
                    Err(NodeAccessError::CapacityExceeded { .. })
                ));
            }
        }
        let mut sink = DocumentSink::new().expect("sink");
        sink.doc.limit_campaign_nodes(sink.doc.nodes.len());
        assert!(matches!(
            sink.doctype("r", None, None),
            Err(NodeAccessError::CapacityExceeded { .. })
        ));
        let mut sink = DocumentSink::new().expect("sink");
        sink.doc.limit_campaign_nodes(sink.doc.nodes.len());
        assert!(matches!(
            sink.start_element(None, "r", &[], &[]),
            Err(NodeAccessError::CapacityExceeded { .. })
        ));
    }

    #[cfg(feature = "std")]
    #[test]
    fn sink_constructors_propagate_document_identity_exhaustion() {
        type Construct = fn() -> Result<DocumentSink, NodeAccessError>;
        for construct in [
            DocumentSink::new as Construct,
            || DocumentSink::with_capacity(2),
            || {
                DocumentSink::with_simple_capacity_hints(SimpleRawCapacityHints {
                    nodes: 2,
                    text_values: 0,
                    text_bytes: 0,
                    max_depth: 1,
                })
            },
        ] {
            crate::dom::doc_tag::DocTag::with_identity_exhausted(|| {
                assert_eq!(
                    construct().expect_err("identity exhausted"),
                    NodeAccessError::CapacityExceeded {
                        resource: "document identity"
                    }
                );
            });
        }
    }

    #[test]
    fn imported_events_keep_translations_enabled_and_honor_the_implicit_xml_prefix() {
        let mut reader = crate::stream::adapters::StringEventReader::from_str("<xml:r/>");
        let mut sink = DocumentSink::new().unwrap();
        while let Some(event) = reader.next_raw_event() {
            let event = event.unwrap();
            sink.imported_event(&event, reader.interner()).unwrap();
            if let XmlEvent::StartElement { name, .. } = event {
                let imported = sink.name_imports.get(name.local).unwrap();
                assert_eq!(sink.doc.interner.resolve(imported), "r");
            }
        }
        let doc = sink.finish();
        let root = doc.document_element_handle().unwrap().as_node();
        assert_eq!(doc.namespace_uri(root), Some(XML_NS_URI));
        assert_eq!(doc.to_xml_string().unwrap(), "<xml:r></xml:r>");
    }

    #[test]
    fn imported_events_preserve_namespace_scopes_and_string_sink_semantics() {
        let xml = "<r xmlns='urn:root' xmlns:p='urn:outer' xml:id='id'>\
                   <p:a p:x='1'/><b xmlns='' xmlns:p='urn:inner' p:x='2'/>\
                   <p:c plain='3'>a<![CDATA[b]]>&amp;</p:c></r>";
        let mut reader = crate::stream::adapters::StringEventReader::from_str(xml);
        let mut direct = DocumentSink::new().unwrap();
        let mut strings = DocumentSink::new().unwrap();
        while let Some(event) = reader.next_raw_event() {
            let mut event = event.unwrap();
            if let XmlEvent::StartElement { expanded, .. } = &mut event {
                *expanded = ExpandedName::no_namespace(Atom::EMPTY);
            }
            direct.imported_event(&event, reader.interner()).unwrap();
            crate::sink::forward_event(&event, reader.interner(), &mut strings).unwrap();
        }
        let doc = direct.finish();
        assert_eq!(
            doc.to_xml_string().unwrap(),
            strings.finish().to_xml_string().unwrap()
        );
        let root = doc.document_element_handle().unwrap().as_node();
        assert_eq!(doc.namespace_uri(root), Some("urn:root"));
        let children: Vec<_> = doc
            .child_elements(root)
            .map(|child| child.as_node().handle())
            .collect();
        assert_eq!(children.len(), 3);
        assert_eq!(doc.namespace_uri(children[0]), Some("urn:outer"));
        assert_eq!(doc.namespace_uri(children[1]), None);
        assert_eq!(doc.namespace_uri(children[2]), Some("urn:outer"));
        let attribute = doc.cursor_attributes(children[1]).next().unwrap();
        assert_eq!(doc.namespace_uri(attribute), Some("urn:inner"));
        assert_eq!(doc.direct_text(children[2]), "ab&");
        assert_eq!(doc.element_by_id("id").unwrap().as_node().handle(), root);
    }

    #[test]
    fn imported_events_reset_translations_when_the_name_source_changes() {
        let start = |local| XmlEvent::StartElement {
            name: QName::local(local),
            expanded: ExpandedName::no_namespace(local),
            attributes: Vec::new(),
            namespaces: Vec::new(),
            empty: false,
        };
        let end = |local| XmlEvent::EndElement {
            name: QName::local(local),
            expanded: ExpandedName::no_namespace(local),
        };
        let mut original = Interner::new();
        let root = original.intern("root");
        let mut replacement = Interner::new();
        let leaf = replacement.intern("leaf");
        assert_eq!(root, leaf);
        let mut sink = DocumentSink::new().unwrap();
        sink.imported_event(&start(root), &original).unwrap();
        sink.imported_event(&start(leaf), &replacement).unwrap();
        sink.imported_event(&end(leaf), &replacement).unwrap();
        sink.imported_event(&start(root), &original).unwrap();
        sink.imported_event(&end(root), &original).unwrap();
        sink.imported_event(&end(root), &original).unwrap();
        assert_eq!(
            sink.finish().to_xml_string().unwrap(),
            "<root><leaf></leaf><root></root></root>"
        );
    }

    #[test]
    fn imported_events_admit_only_used_names_and_preflight_name_storage() {
        let mut names = Interner::new();
        for index in 0..100 {
            names.intern(format!("unused{index}"));
        }
        let root = names.intern("root");
        let mut event = XmlEvent::StartElement {
            name: QName::local(root),
            expanded: ExpandedName::no_namespace(root),
            attributes: Vec::new(),
            namespaces: Vec::new(),
            empty: false,
        };
        let mut sink = DocumentSink::new().unwrap();
        sink.doc.interner.intern("root");
        let count = sink.doc.interner.len();
        let bytes = sink.doc.interner.stored_bytes();
        sink.doc.interner.set_capacity_limits(count, bytes);
        sink.imported_event(&event, &names).unwrap();
        assert_eq!(sink.doc.interner.len(), count);

        if let XmlEvent::StartElement { attributes, .. } = &mut event {
            let local = names.intern("attribute");
            attributes.push(crate::Attribute {
                name: QName::local(local),
                expanded: ExpandedName::no_namespace(local),
                value: XmlText::from("value"),
            });
        }
        let mut sink = DocumentSink::new().unwrap();
        sink.doc.interner.set_capacity_limits(5, usize::MAX);
        let nodes = sink.doc.nodes.len();
        assert!(matches!(
            sink.imported_event(&event, &names),
            Err(NodeAccessError::CapacityExceeded { .. })
        ));
        assert_eq!(sink.doc.nodes.len(), nodes);
        assert_eq!(sink.doc.interner.len(), 5);
        assert_eq!(sink.stack.len(), 1);
        assert_eq!(sink.ns_scope.len(), 0);
    }

    #[test]
    fn namespaced_starts_at_name_capacity_admit_names_already_stored() {
        let at_capacity = || {
            let mut sink = DocumentSink::new().unwrap();
            for name in ["p", "r", "urn:p"] {
                sink.doc.interner.intern(name);
            }
            let count = sink.doc.interner.len();
            let bytes = sink.doc.interner.stored_bytes();
            sink.doc.interner.set_capacity_limits(count, bytes);
            (sink, count)
        };
        let (mut imported, count) = at_capacity();
        let mut reader =
            crate::stream::adapters::StringEventReader::from_str("<p:r xmlns:p='urn:p'/>");
        while let Some(event) = reader.next_raw_event() {
            imported
                .imported_event(&event.unwrap(), reader.interner())
                .unwrap();
        }
        assert_eq!(imported.doc.interner.len(), count);
        let (mut strings, count) = at_capacity();
        let namespaces = [SinkNs {
            prefix: Some("p"),
            uri: "urn:p",
        }];
        Sink::start_element(&mut strings, Some("p"), "r", &[], &namespaces).unwrap();
        Sink::end_element(&mut strings, Some("p"), "r").unwrap();
        assert_eq!(strings.doc.interner.len(), count);
        let expected = "<p:r xmlns:p=\"urn:p\"></p:r>";
        assert_eq!(imported.finish().to_xml_string().unwrap(), expected);
        assert_eq!(strings.finish().to_xml_string().unwrap(), expected);
    }

    #[test]
    fn unbound_attribute_prefixes_and_unmatched_origins_and_end_tags_add_nothing() {
        use crate::model::EventOrigin;

        let mut sink = DocumentSink::new().unwrap();
        sink.event_origin(
            EventOrigin::new("urn:origin"),
            crate::NodeKind::ProcessingInstruction,
        );
        assert_eq!(sink.doc.entity_origins.iter().count(), 0);
        let attributes = [SinkAttr {
            prefix: Some("p"),
            local: "a",
            value: "v",
        }];
        Sink::start_element(&mut sink, None, "r", &attributes, &[]).unwrap();
        let attribute = sink.doc.cursor_attributes(sink.top()).next().unwrap();
        assert_eq!(sink.doc.namespace_uri(attribute), None);
        assert_eq!(sink.doc.local_name(attribute), Some("a"));
        Sink::end_element(&mut sink, None, "r").unwrap();
        assert_eq!(sink.ns_marks, [] as [usize; 0]);
        Sink::end_element(&mut sink, None, "r").unwrap();
        assert_eq!(sink.stack, [] as [NodeHandle; 0]);
        assert_eq!(sink.ns_scope.len(), 0);
    }

    #[test]
    fn interning_past_the_name_capacity_reports_the_name_interner() {
        let mut interner = Interner::new();
        interner.set_capacity_limits(interner.len(), interner.stored_bytes());
        assert_eq!(
            intern_name(&mut interner, "new"),
            Err(NodeAccessError::CapacityExceeded {
                resource: "name interner"
            })
        );
        assert_eq!(intern_name(&mut interner, "xml"), Ok(Atom::XML));
    }

    #[test]
    fn event_origin_retention_updates_processing_instructions_but_not_text() {
        use crate::model::EventOrigin;

        let mut sink = DocumentSink::new().unwrap();
        Sink::start_element(&mut sink, None, "root", &[], &[]).unwrap();
        Sink::processing_instruction(&mut sink, "p", "data").unwrap();
        let event = XmlEvent::ProcessingInstruction {
            target: XmlText::from("p"),
            data: XmlText::from("data"),
        };
        sink.retain_event_origin(&event, Some(EventOrigin::new("urn:pi")));
        let origins: Vec<_> = sink.doc.entity_origins.iter().collect();
        assert_eq!(origins.len(), 1);
        assert_eq!(origins[0].1, "urn:pi");
        let index = origins[0].0;

        let text = XmlEvent::Text(XmlText::from("text"));
        Sink::text(&mut sink, "text").unwrap();
        sink.retain_event_origin(&text, Some(EventOrigin::new("urn:ignored")));
        sink.retain_event_origin(&event, None);
        assert_eq!(
            sink.doc.entity_origins.iter().collect::<Vec<_>>(),
            [(index, "urn:pi")]
        );
        Sink::end_element(&mut sink, None, "root").unwrap();
        assert_eq!(
            sink.finish().to_xml_string().unwrap(),
            "<root><?p data?>text</root>"
        );
    }

    struct RejectSink;

    impl Sink for RejectSink {
        type Error = ();

        fn start_document(&mut self, _: Option<&Declaration>) -> Result<(), Self::Error> {
            Ok(())
        }

        fn doctype(
            &mut self,
            _: &str,
            _: Option<&str>,
            _: Option<&str>,
        ) -> Result<(), Self::Error> {
            Ok(())
        }

        fn start_element(
            &mut self,
            _: Option<&str>,
            _: &str,
            _: &[SinkAttr<'_>],
            _: &[SinkNs<'_>],
        ) -> Result<(), Self::Error> {
            Err(())
        }

        fn end_element(&mut self, _: Option<&str>, _: &str) -> Result<(), Self::Error> {
            Ok(())
        }

        fn text(&mut self, _: &str) -> Result<(), Self::Error> {
            Ok(())
        }

        fn cdata(&mut self, _: &str) -> Result<(), Self::Error> {
            Ok(())
        }

        fn comment(&mut self, _: &str) -> Result<(), Self::Error> {
            Ok(())
        }

        fn processing_instruction(&mut self, _: &str, _: &str) -> Result<(), Self::Error> {
            Ok(())
        }

        fn end_document(&mut self) -> Result<(), Self::Error> {
            Ok(())
        }
    }

    impl SimpleRawSink for RejectSink {}

    struct ForwardSink;

    impl Sink for ForwardSink {
        type Error = u8;

        fn start_document(&mut self, _: Option<&Declaration>) -> Result<(), Self::Error> {
            Ok(())
        }
        fn doctype(
            &mut self,
            _: &str,
            _: Option<&str>,
            _: Option<&str>,
        ) -> Result<(), Self::Error> {
            Ok(())
        }
        fn start_element(
            &mut self,
            prefix: Option<&str>,
            _: &str,
            _: &[SinkAttr<'_>],
            _: &[SinkNs<'_>],
        ) -> Result<(), Self::Error> {
            if prefix.is_none() { Ok(()) } else { Err(3) }
        }
        fn end_element(&mut self, prefix: Option<&str>, _: &str) -> Result<(), Self::Error> {
            if prefix.is_none() { Err(1) } else { Err(3) }
        }
        fn text(&mut self, _: &str) -> Result<(), Self::Error> {
            Err(2)
        }
        fn cdata(&mut self, _: &str) -> Result<(), Self::Error> {
            Ok(())
        }
        fn comment(&mut self, _: &str) -> Result<(), Self::Error> {
            Ok(())
        }
        fn processing_instruction(&mut self, _: &str, _: &str) -> Result<(), Self::Error> {
            Ok(())
        }
        fn end_document(&mut self) -> Result<(), Self::Error> {
            Ok(())
        }
    }

    impl SimpleRawSink for ForwardSink {}

    impl NamespacedRawSink for RejectSink {
        fn start_resolved_element(
            &mut self,
            _: Option<&str>,
            _: &str,
            _: Option<&str>,
            _: &[ResolvedRawAttr<'_>],
            _: &[SinkNs<'_>],
        ) -> Result<(), Self::Error> {
            Err(())
        }

        fn end_resolved_element(
            &mut self,
            prefix: Option<&str>,
            local: &str,
        ) -> Result<(), Self::Error> {
            self.end_element(prefix, local)
        }
    }

    fn hint_tuple(hints: SimpleRawCapacityHints) -> (usize, usize, usize, usize) {
        (
            hints.nodes,
            hints.text_values,
            hints.text_bytes,
            hints.max_depth,
        )
    }

    #[test]
    fn sparse_and_large_capacity_hints_obey_reservation_budgets() {
        assert_eq!(
            hint_tuple(simple_raw_capacity_hints("<r><a/></r>")),
            (5, 1, 11, 2)
        );
        assert_eq!(
            hint_tuple(simple_raw_capacity_hints("<r><a/><a/><a/></r>")),
            (8, 1, 19, 2)
        );
        for (input, expected) in [
            (format!("<r>{}</r>", "<a/>".repeat(77)), (21, 17, 113, 13)),
            (
                format!("<r>{}   </r>", "<a/>".repeat(77)),
                (21, 17, 114, 13),
            ),
            (format!("<r>{}</r>", "<a/>".repeat(78)), (22, 17, 115, 13)),
            (
                format!("<r>{}{}</r>", "<a></a>".repeat(40), "x".repeat(25)),
                (53, 17, 130, 2),
            ),
        ] {
            assert_eq!(hint_tuple(simple_raw_capacity_hints(&input)), expected);
        }
        for (padding, nodes) in [(0, 102), (1, 340), (4, 341)] {
            let input = format!("<r>{}{}</r>", "<f>0</f>\n".repeat(113), " ".repeat(padding));
            assert_eq!(simple_raw_capacity_hints(&input).nodes, nodes);
        }
        let wide = format!("<r>{}</r>", "<a v='x'/>".repeat(150_000));
        let hints = simple_raw_capacity_hints(&wide);
        assert_eq!(hints.nodes, 65536);
        assert_eq!(hints.text_values, 65536);
        let deep = format!("{}{}", "<a>".repeat(5148), "</a>".repeat(5148));
        let hints = simple_raw_capacity_hints(&deep);
        assert_eq!(hints.max_depth, 512);
        assert_eq!(hints.text_values, 2002);
        let input = "<r a='v'>x</r>";
        let doc =
            Document::parse(crate::stream::adapters::StringEventReader::from_str(input)).unwrap();
        assert_eq!(sampled_node_count(input.as_bytes()), doc.nodes.len() - 2);
    }

    #[test]
    fn simple_capacity_hints_cover_sparse_dense_deep_and_sample_boundaries() {
        assert_eq!(hint_tuple(simple_raw_capacity_hints("")), (4, 1, 0, 1));
        assert_eq!(
            hint_tuple(simple_raw_capacity_hints("<r><a/><b/><c/><d/></r>")),
            (8, 2, 23, 2)
        );
        assert_eq!(
            hint_tuple(simple_raw_capacity_hints(&"<a></a>".repeat(50))),
            (56, 19, 145, 2)
        );
        assert_eq!(
            hint_tuple(simple_raw_capacity_hints(&"<a>".repeat(100))),
            (20, 16, 108, 12)
        );
        assert_eq!(
            hint_tuple(simple_raw_capacity_hints(&format!(
                "<r>{}</r>",
                "x".repeat(294)
            ))),
            (4, 1, 301, 12)
        );
        assert_eq!(
            hint_tuple(simple_raw_capacity_hints(&format!(
                "{}{}",
                "<a>".repeat(21),
                "x".repeat(192)
            ))),
            (17, 14, 92, 10)
        );
        assert_eq!(proportional_hint(0, 5, 12), 0);
        assert_eq!(proportional_hint(11, 5, 12), 4);
        assert_eq!(proportional_hint(12, 5, 12), 5);
        assert_eq!(proportional_hint(25, 5, 12), 10);
    }

    #[test]
    fn sampled_node_hint_covers_element_dense_inputs_over_one_kib() {
        assert_eq!(sampled_node_count(b""), 0);
        assert_eq!(sampled_node_count(b"<"), 0);
        // a, x, t, the newline run, and b; the final `>` has no following byte to classify.
        assert_eq!(sampled_node_count(b"<a x='1'>t</a>\n<b/>"), 5);

        let dense = format!("<r>{}</r>", "<f>0</f>\n".repeat(200));
        assert_eq!(dense.len(), 1807);
        assert_eq!(simple_raw_capacity_hints(&dense).nodes, 599);

        let at_threshold = format!("<r>{}</r>", "<f>0</f>\n".repeat(113));
        assert_eq!(at_threshold.len(), SAMPLED_NODE_HINT_MIN_LEN);
        assert_eq!(simple_raw_capacity_hints(&at_threshold).nodes, 102);
    }

    #[test]
    fn capacity_sampling_distinguishes_tags_at_the_prefix_boundary() {
        for (third_tag, expected_nodes) in [(63, 49), (64, 4)] {
            let input = format!(
                "<r>{}<a/>{}<b/>{}</r>",
                "x".repeat(17),
                "x".repeat(third_tag - 24),
                "x".repeat(256 - third_tag - 8),
            );
            assert_eq!(input.len(), 256);
            assert_eq!(
                simple_raw_capacity_hints(&input).nodes,
                expected_nodes,
                "the third tag starts at byte {third_tag}"
            );
            let mut sink = DocumentSink::new().unwrap();
            assert_eq!(
                drive_simple_raw_events_with_capacities(&input, &mut sink, 4),
                Some(Ok(()))
            );
            assert_eq!(
                sink.finish().to_xml_string().unwrap(),
                input.replace("<a/>", "<a></a>").replace("<b/>", "<b></b>")
            );
        }
    }

    #[test]
    fn raw_attribute_parser_declines_truncated_and_missing_equals_syntax() {
        for input in ["<r a/>", "<r a=/>", "<r a ?'v'/>"] {
            let mut parsed = Vec::new();
            assert!(
                !parse_raw_attributes(attrs(input), &mut parsed),
                "{input:?}"
            );
            assert!(parsed.is_empty(), "no malformed attribute is emitted");
        }
    }

    #[test]
    fn raw_drivers_decline_invalid_text_and_preserve_document_whitespace() {
        for input in [" \n<r/> \t", "<r/> \t"] {
            let mut sink = DocumentSink::new().unwrap();
            assert_eq!(
                drive_simple_raw_events_with_capacities(input, &mut sink, 4),
                Some(Ok(())),
                "{input:?}"
            );
            assert_eq!(sink.finish().to_xml_string().unwrap(), "<r></r>");
        }
        for input in ["<r>é</r>", "<r>\r</r>", "<r></r", "<r></r x>"] {
            assert_eq!(
                drive_simple_raw_events_with_capacities(
                    input,
                    &mut DocumentSink::new().unwrap(),
                    4
                ),
                None,
                "{input:?}"
            );
        }
        for input in [
            "<p:r xmlns:p='u'>é</p:r>",
            "<p:r xmlns:p='u'>\r</p:r>",
            " stray<p:r xmlns:p='u'/>",
            "<p:r xmlns:p='u'/> stray",
        ] {
            assert_eq!(
                drive_namespaced_raw_events(input, &mut DocumentSink::new().unwrap()),
                None,
                "{input:?}"
            );
        }
    }

    #[test]
    fn namespaced_raw_driver_declines_unbound_elements_and_unmatched_end_tags() {
        for input in ["<missing:r/>", "</r>", "<r/></r>"] {
            assert_eq!(
                drive_namespaced_raw_events(input, &mut DocumentSink::new().unwrap()),
                None,
                "{input:?}"
            );
        }
    }

    #[test]
    fn simple_name_and_text_validation_checks_every_boundary() {
        for valid in ["a", "_", "a-1", "a.b"] {
            assert!(is_simple_ncname(valid), "{valid}");
        }
        for invalid in ["", "1a", ":a", "a:b", "a b", "é"] {
            assert!(!is_simple_ncname(invalid), "{invalid}");
        }

        for valid in ["", "]", "]]", "x]]", "\n\t", "\u{7f}"] {
            assert!(valid_simple_text(valid), "{valid:?}");
        }
        for invalid in ["]]>", "x]]>", "\r", "\0", "\u{1f}", "\u{80}", "é", "aé"] {
            assert!(!valid_simple_text(invalid), "{invalid:?}");
        }
        assert!(is_simple_raw_candidate("<r a='v'/>"));
        assert!(!is_simple_raw_candidate("<r:a/>"));
        assert!(!is_simple_raw_candidate("<r>&amp;</r>"));
        assert!(is_namespaced_raw_candidate("<p:r/>"));
        assert!(!is_namespaced_raw_candidate("<r/>"));
        assert!(!is_namespaced_raw_candidate("<p:r>&amp;</p:r>"));
        assert!(valid_namespace_binding(Some("p"), " \u{7f}"));
        assert!(!valid_namespace_binding(Some("p"), "\u{1f}"));
        assert!(!valid_namespace_binding(Some("p"), "aé"));
        assert!(raw_name_len_is_valid(1024));
        assert!(!raw_name_len_is_valid(1025));
        assert!(raw_depth_allows_child(511));
        assert!(!raw_depth_allows_child(512));
        assert!(raw_text_len_is_valid(16_777_216));
        assert!(!raw_text_len_is_valid(16_777_217));

        for valid in [b" ".as_slice(), b"a\x7f", b"abc"] {
            assert!(simple_attribute_value_is_valid(valid), "{valid:?}");
        }
        for invalid in [b"<".as_slice(), b"a<", b"a\x1f", b"\x80", b"a\x80"] {
            assert!(!simple_attribute_value_is_valid(invalid), "{invalid:?}");
        }
    }

    #[test]
    fn inline_and_heap_open_name_stacks_obey_exact_capacity_and_lifo_order() {
        let mut inline = InlineSimpleOpenNames::new();
        for name in ["a", "b", "c", "d"] {
            assert!(inline.push(name));
        }

        assert_eq!(inline.len(), 4);
        assert!(!inline.is_empty());
        assert!(!inline.push("overflow"));
        assert_eq!(inline.pop(), Some("d"));
        assert_eq!(inline.pop(), Some("c"));
        assert_eq!(inline.pop(), Some("b"));
        assert_eq!(inline.pop(), Some("a"));
        assert_eq!(inline.pop(), None);
        assert!(inline.is_empty());

        let mut heap = Vec::new();
        assert!(SimpleOpenNames::push(&mut heap, "a"));
        assert!(SimpleOpenNames::push(&mut heap, "b"));
        assert_eq!(SimpleOpenNames::len(&heap), 2);
        assert_eq!(SimpleOpenNames::pop(&mut heap), Some("b"));
        assert_eq!(SimpleOpenNames::pop(&mut heap), Some("a"));
        assert_eq!(SimpleOpenNames::pop(&mut heap), None);
        assert!(SimpleOpenNames::is_empty(&heap));
    }

    #[expect(clippy::panic, reason = "fixture helper requires a raw start element")]
    fn attrs(xml: &str) -> RawAttrs<'_> {
        match RawReader::new(xml).next() {
            Some(Ok(RawEvent::StartElement { attrs, .. })) => attrs,
            event => panic!("expected start element, got {event:?}"),
        }
    }

    #[test]
    fn raw_attribute_parser_checks_empty_reserved_and_byte_boundaries() {
        let mut parsed = Vec::new();
        assert!(parse_raw_attributes(attrs("<r/>"), &mut parsed));
        assert_eq!((parsed).len(), 0);
        assert!(parse_raw_attributes(
            attrs("<r xmlns='u' xmlns:p='v' a=' \u{7f}'/>"),
            &mut parsed
        ));
        assert_eq!(parsed.len(), 3);
        for invalid in [
            "<r a 'v'/>",
            "<r a='\u{1f}'/>",
            "<r a='aé'/>",
            "<r a='v'x='z'/>",
            "<r xmlns:p/>",
        ] {
            parsed.clear();
            assert!(!parse_raw_attributes(attrs(invalid), &mut parsed));
        }
    }

    #[test]
    #[should_panic(expected = "expected start element")]
    fn raw_attribute_fixture_rejects_non_element_events() {
        let _ = attrs("not an element");
    }

    #[test]
    fn simple_raw_driver_rejects_invalid_fast_path_inputs() {
        let long_name = "a".repeat(1025);
        let cases = [
            String::new(),
            String::from(" \n\t"),
            String::from("text<r/>"),
            String::from(" x<r/>"),
            String::from("<r/>text"),
            String::from("<r/><s/>"),
            String::from("<r>"),
            String::from("<r></s>"),
            format!("<r></{long_name}>"),
            String::from("<r><!--x--></r>"),
            String::from("<r><?p x?></r>"),
            String::from("<r a='1' b='2' c='3' d='4' e='5'/>"),
            format!("<{long_name}/>"),
        ];
        for input in cases {
            let mut builder = DocumentSink::new().unwrap();
            assert_eq!(
                drive_simple_raw_events_with_capacities(&input, &mut builder, 4),
                None,
                "{input:?}"
            );
        }
    }

    #[test]
    fn inline_start_tag_parser_reports_exact_fields_and_rejects_partial_syntax() {
        let placeholder = SinkAttr {
            prefix: None,
            local: "",
            value: "",
        };
        let mut attributes = [placeholder; 4];
        let input = r#"<root a = 'one' b="two" />tail"#;
        let mut cursor = 0;
        let (name, len, empty) =
            parse_inline_simple_start_tag(input, &mut cursor, &mut attributes).expect("tag");
        assert_eq!((name, len, empty, cursor), ("root", 2, true, 26));
        assert_eq!(
            attributes[..len]
                .iter()
                .map(|attribute| (attribute.local, attribute.value))
                .collect::<Vec<_>>(),
            [("a", "one"), ("b", "two")]
        );
        assert!(
            attributes[..len]
                .iter()
                .all(|attribute| attribute.prefix.is_none())
        );

        for invalid in [
            "<",
            "<>",
            "<1root/>",
            "<r/",
            "<r x",
            "<r x=",
            "<r x='",
            "<r x='unterminated",
            "<r x >",
            "<r ='value'>",
            "<r xmlns='urn:not-simple'>",
            "<r x:y='value'>",
            "<r x 'value'>",
            "<r x ?'value'>",
            "<r x = value>",
            "<r x = xv x>",
            "<r x='a<'>",
            "<r x='<a'>",
            "<r /",
            "<r /x",
            "<r x='1' /x",
            "<r x='1'/x",
            "<r x='1'x>",
            "<r a='1'b='2'/>",
            "<r a='1' a='2'/>",
            "<r a='1' b='2' c='3' d='4' e='5'/>",
        ] {
            let mut cursor = 0;
            let mut attributes = [placeholder; 4];
            assert_eq!(
                parse_inline_simple_start_tag(invalid, &mut cursor, &mut attributes),
                None,
                "{invalid:?}"
            );
        }
        let too_long = format!("<r {}='v'/>", "a".repeat(MAX_RAW_NAME_LEN + 1));
        let mut cursor = 0;
        let mut attributes = [placeholder; 4];
        assert_eq!(
            parse_inline_simple_start_tag(&too_long, &mut cursor, &mut attributes),
            None
        );
    }

    #[test]
    fn simple_raw_driver_uses_inline_stack_through_depth_four() {
        let input = "<a><b><c><d><e><f/></e></d></c></b></a>";
        let mut inline = DocumentSink::new().unwrap();
        assert_eq!(
            drive_simple_raw_events_with_capacities(input, &mut inline, 4),
            None
        );
        let mut heap = DocumentSink::new().unwrap();
        assert!(matches!(
            drive_simple_raw_events_with_capacities(input, &mut heap, 5),
            Some(Ok(()))
        ));
        assert_eq!(
            heap.finish().to_xml_string().unwrap(),
            input.replace("<f/>", "<f></f>")
        );
    }

    #[test]
    fn simple_raw_driver_accepts_exact_depth_and_text_limits() {
        let mut deep = "<a>".repeat(MAX_RAW_DEPTH);
        deep.push_str(&"</a>".repeat(MAX_RAW_DEPTH));
        let mut builder = DocumentSink::new().unwrap();
        assert!(matches!(
            drive_simple_raw_events_with_capacities(&deep, &mut builder, MAX_RAW_DEPTH),
            Some(Ok(()))
        ));

        let large = format!("<r>{}</r>", "x".repeat(MAX_RAW_TEXT_LEN));
        let mut builder = DocumentSink::new().unwrap();
        assert!(matches!(
            drive_simple_raw_events_with_capacities(&large, &mut builder, 1),
            Some(Ok(()))
        ));
        let excessive_depth = format!(
            "{}{}",
            "<a>".repeat(MAX_RAW_DEPTH + 1),
            "</a>".repeat(MAX_RAW_DEPTH + 1)
        );
        assert_eq!(
            drive_simple_raw_events_with_capacities(
                &excessive_depth,
                &mut DocumentSink::new().unwrap(),
                MAX_RAW_DEPTH + 1,
            ),
            None
        );
        let excessive_text = format!("<r>{}</r>", "x".repeat(MAX_RAW_TEXT_LEN + 1));
        assert_eq!(
            drive_simple_raw_events_with_capacities(
                &excessive_text,
                &mut DocumentSink::new().unwrap(),
                1,
            ),
            None
        );
    }

    #[test]
    fn simple_raw_driver_preserves_boundary_names_values_and_spacing() {
        let long_name = "n".repeat(MAX_RAW_NAME_LEN);
        let long_attribute = "a".repeat(MAX_RAW_NAME_LEN);
        let input = format!(
            "<{long_name} {long_attribute} = 'value' plain=\" \u{7f}\" > body </{long_name} >"
        );
        let mut builder = DocumentSink::new().unwrap();
        assert!(matches!(
            drive_simple_raw_events_with_capacities(&input, &mut builder, 8),
            Some(Ok(()))
        ));
        let doc = builder.finish();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .expect("root");
        assert_eq!(doc.local_name(root), Some(long_name.as_str()));
        assert_eq!(doc.direct_text(root), " body ");
        let attributes: Vec<_> = doc.cursor_attributes(root).collect();
        assert_eq!(attributes.len(), 2);
        assert_eq!(doc.local_name(attributes[0]), Some(long_attribute.as_str()));
        assert_eq!(doc.node_text(attributes[0]), Some("value"));
        assert_eq!(doc.node_text(attributes[1]), Some(" \u{7f}"));
    }

    #[test]
    fn namespaced_raw_driver_accepts_sixteen_attributes_and_declines_seventeen() {
        use core::fmt::Write as _;

        let tag = |count: usize| {
            let mut tag = String::from("<r");
            for index in 0..count {
                write!(tag, " a{index}='v'").expect("write to String");
            }
            tag.push_str("/>");
            tag
        };

        let mut builder = DocumentSink::new().unwrap();
        assert!(matches!(
            drive_namespaced_raw_events(&tag(16), &mut builder),
            Some(Ok(()))
        ));
        let doc = builder.finish();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .expect("root");
        assert_eq!(doc.cursor_attributes(root).count(), 16);

        let mut builder = DocumentSink::new().unwrap();
        assert!(drive_namespaced_raw_events(&tag(17), &mut builder).is_none());
    }

    #[test]
    fn namespaced_raw_driver_restores_shadowed_scopes_and_accepts_exact_limits() {
        let mut input = String::from("<p:root xmlns:p='urn:outer'");
        for index in 0..MAX_RAW_NAMESPACE_BINDINGS - 2 {
            use core::fmt::Write as _;
            write!(input, " xmlns:n{index}='urn:{index}'").expect("write fixture");
        }
        input.push_str(
            "><p:inner xmlns:p='urn:inner' p:a='1'></p:inner>ok<p:after p:a='2'/></p:root> \t",
        );
        let mut builder = DocumentSink::new().unwrap();
        assert!(matches!(
            drive_namespaced_raw_events(&input, &mut builder),
            Some(Ok(()))
        ));
        let doc = builder.finish();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .expect("root");
        let mut children = doc
            .child_elements(root)
            .map(|element| element.as_node().handle());
        let inner = children.next().expect("inner");
        let after = children.next().expect("after");
        assert_eq!(doc.namespace_uri(root), Some("urn:outer"));
        assert_eq!(doc.namespace_uri(inner), Some("urn:inner"));
        assert_eq!(doc.namespace_uri(after), Some("urn:outer"));
        assert_eq!(doc.direct_text(root), "ok");
        assert_eq!(
            doc.namespace_uri(doc.cursor_attributes(inner).next().expect("inner attr")),
            Some("urn:inner")
        );
        assert_eq!(
            doc.namespace_uri(doc.cursor_attributes(after).next().expect("after attr")),
            Some("urn:outer")
        );
        assert_eq!(doc.cursor_children(doc.root_handle().as_node()).count(), 1);

        let distinct = "<r xmlns:p='urn:p' xmlns:q='urn:q' p:x='1' q:x='2' p:y='3'/>";
        let mut builder = DocumentSink::new().unwrap();
        assert!(matches!(
            drive_namespaced_raw_events(distinct, &mut builder),
            Some(Ok(()))
        ));
        let doc = builder.finish();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .expect("distinct root");
        assert_eq!(doc.attribute_count(root), 3);

        let defaulted = "<root xmlns='urn:default'><child/></root>";
        let mut builder = DocumentSink::new().unwrap();
        assert!(matches!(
            drive_namespaced_raw_events(defaulted, &mut builder),
            Some(Ok(()))
        ));
        let doc = builder.finish();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .expect("default root");
        let child = doc
            .child_elements(root)
            .map(|element| element.as_node().handle())
            .next()
            .expect("default child");
        assert_eq!(doc.namespace_uri(root), Some("urn:default"));
        assert_eq!(doc.namespace_uri(child), Some("urn:default"));

        let mut deep = String::from("<p:a xmlns:p='urn:p'>");
        deep.push_str(&"<p:a>".repeat(MAX_RAW_DEPTH - 1));
        deep.push_str(&"</p:a>".repeat(MAX_RAW_DEPTH));
        let mut builder = DocumentSink::new().unwrap();
        assert!(matches!(
            drive_namespaced_raw_events(&deep, &mut builder),
            Some(Ok(()))
        ));

        let large = format!("<r marker=':'>{}</r>", "x".repeat(MAX_RAW_TEXT_LEN));
        let mut builder = DocumentSink::new().unwrap();
        assert!(matches!(
            drive_namespaced_raw_events(&large, &mut builder),
            Some(Ok(()))
        ));
    }

    #[test]
    fn namespaced_raw_driver_falls_back_on_structure_binding_and_scope_limits() {
        for input in [
            "",
            "<p:r xmlns:p='u'/>text",
            "<p:r xmlns:p='u'/><p:r xmlns:p='u'/>",
            "<p:r xmlns:p='u'>",
            "<p:r xmlns:p='u'></p:s>",
            "<r xmlns='http://www.w3.org/XML/1998/namespace'/>",
            "<r xmlns:xml='urn:wrong'/>",
            "<r p:a='unbound'/>",
            "<r xmlns:p='u' xmlns:q='u' p:a='one' q:a='two'/>",
        ] {
            assert_eq!(
                drive_namespaced_raw_events(input, &mut DocumentSink::new().unwrap()),
                None,
                "{input:?}"
            );
        }
        let mut wide = String::from("<r");
        for index in 0..MAX_RAW_NAMESPACE_BINDINGS {
            use core::fmt::Write as _;
            write!(wide, " xmlns:p{index}='urn:{index}'").unwrap();
        }
        wide.push_str("><child xmlns:extra='urn:extra'/></r>");
        let deep = format!(
            "<p:r xmlns:p='u'>{}{}</p:r>",
            "<p:r>".repeat(MAX_RAW_DEPTH),
            "</p:r>".repeat(MAX_RAW_DEPTH)
        );
        let text = format!(
            "<p:r xmlns:p='u'>{}</p:r>",
            "x".repeat(MAX_RAW_TEXT_LEN + 1)
        );
        for input in [wide, deep, text] {
            assert_eq!(
                drive_namespaced_raw_events(&input, &mut DocumentSink::new().unwrap()),
                None
            );
        }
    }

    #[test]
    fn simple_raw_driver_propagates_sink_errors() {
        let mut sink = RejectSink;
        assert_eq!(
            drive_simple_raw_events_with_capacities("<r/>", &mut sink, 0),
            Some(Err(()))
        );
        assert_eq!(
            drive_namespaced_raw_events("<p:r xmlns:p='u'/>", &mut sink),
            Some(Err(()))
        );
        assert_eq!(
            NamespacedRawSink::end_resolved_element(&mut sink, None, "r"),
            Ok(())
        );
        assert_eq!(sink.start_document(None), Ok(()));
        assert_eq!(sink.doctype("r", None, None), Ok(()));
        assert_eq!(sink.end_element(None, "r"), Ok(()));
        assert_eq!(sink.text("x"), Ok(()));
        assert_eq!(sink.cdata("x"), Ok(()));
        assert_eq!(sink.comment("x"), Ok(()));
        assert_eq!(sink.processing_instruction("p", "x"), Ok(()));
        assert_eq!(sink.end_document(), Ok(()));
    }

    #[test]
    fn explicit_builder_capacity_is_reserved() {
        let builder = DocumentSink::with_capacity(17).unwrap();
        assert!(builder.doc.nodes.capacity() >= 17);
    }

    #[test]
    fn ordinary_depth_and_sparse_siblings_do_not_double_their_initial_storage() {
        let mut builder = DocumentSink::with_capacity(64).unwrap();
        for _ in 0..32 {
            Sink::start_element(&mut builder, None, "n", &[], &[]).unwrap();
        }
        for _ in 0..32 {
            Sink::end_element(&mut builder, None, "n").unwrap();
        }
        assert!(builder.stack.capacity() <= 40);
        assert_eq!(
            builder
                .doc
                .document_element()
                .unwrap()
                .as_node()
                .descendants()
                .count(),
            31
        );
        let xml = "<r><a/><b/></r>";
        let hints = simple_raw_capacity_hints(xml);
        let mut builder = DocumentSink::with_simple_capacity_hints(hints).unwrap();
        let reserved = builder.doc.nodes.capacity();
        drive_simple_raw_events_with_capacities(xml, &mut builder, hints.max_depth)
            .expect("simple input")
            .unwrap();
        assert!(reserved <= builder.doc.nodes.len());
        assert_eq!(
            builder
                .doc
                .document_element()
                .unwrap()
                .as_node()
                .child_elements()
                .count(),
            2
        );
    }

    #[cfg(feature = "std")]
    #[test]
    fn the_raw_driver_reserves_its_inclusive_depth_boundary_before_population() {
        use crate::dom::campaign_work::{self, Work};
        let xml = format!("{}{}", "<n>".repeat(33), "</n>".repeat(33));
        let mut builder = DocumentSink::with_capacity(64).unwrap();
        let ((), work) = campaign_work::observe(|| {
            drive_simple_raw_events_with_capacities(&xml, &mut builder, 32)
                .expect("simple input")
                .unwrap();
        });
        assert_eq!(work.get(&Work::SimpleOpenGrowth), None);
        assert_eq!(
            builder
                .doc
                .document_element()
                .unwrap()
                .as_node()
                .descendants()
                .count(),
            32
        );
    }

    #[test]
    fn simple_sink_defaults_forward_all_arguments_and_errors() {
        let mut sink = ForwardSink;
        assert_eq!(sink.start_simple_element("r", &[]), Ok(()));
        assert_eq!(sink.end_simple_element("r"), Err(1));
        assert_eq!(sink.simple_text("text"), Err(2));
        assert_eq!(sink.start_document(None), Ok(()));
        assert_eq!(sink.doctype("r", None, None), Ok(()));
        assert_eq!(sink.cdata("content"), Ok(()));
        assert_eq!(sink.comment("comment"), Ok(()));
        assert_eq!(sink.processing_instruction("p", "data"), Ok(()));
        assert_eq!(sink.end_document(), Ok(()));
    }

    #[test]
    fn simple_raw_driver_parses_inline_attributes_and_falls_back_beyond_them() {
        let mut builder = DocumentSink::new().unwrap();
        assert!(matches!(
            drive_simple_raw_events_with_capacities(
                r#"<r a="1" b='2' c="3" d='4'><empty z="5"/><tail>text</tail></r>"#,
                &mut builder,
                2,
            ),
            Some(Ok(()))
        ));
        let doc = builder.finish();
        let root = doc
            .cursor_children(doc.root_handle().as_node())
            .next()
            .expect("simple driver built the root");
        assert_eq!(doc.cursor_attributes(root).count(), 4);

        let mut builder = DocumentSink::new().unwrap();
        assert_eq!(
            drive_simple_raw_events_with_capacities(
                r#"<r a="1" b="2" c="3" d="4" e="5"/>"#,
                &mut builder,
                2,
            ),
            None,
            "the bounded fast path must let the full reader handle larger tags"
        );
    }

    #[test]
    fn parsed_entity_references_are_preserved_as_literal_text() {
        let mut builder = DocumentSink::new().unwrap();
        builder
            .parsed_event(&XmlEvent::EntityReference(XmlText::Borrowed("ent")))
            .expect("entity event is accepted");

        let doc = builder.finish();
        let text = doc
            .cursor_children(doc.root_handle().as_node())
            .next()
            .expect("entity event creates text");
        assert_eq!(doc.node_text(text), Some("&ent;"));
    }

    #[test]
    fn cooked_builder_preserves_attribute_counts_namespaces_and_xml_id() {
        let doc = Document::parse(StringEventReader::from_str(
            r#"<p:r xmlns:p="urn:p" xml:id="root" p:a="1">&amp;</p:r>"#,
        ))
        .expect("valid XML parses");
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .expect("root");
        assert_eq!(doc.attribute_count(root), 2);
        assert_eq!(doc.namespace_uri(root), Some("urn:p"));
        let attributes: Vec<_> = doc.cursor_attributes(root).collect();
        assert_eq!(doc.namespace_uri(attributes[0]), Some(XML_NS_URI));
        assert_eq!(doc.namespace_uri(attributes[1]), Some("urn:p"));
        assert_eq!(
            doc.element_by_id("root")
                .map(|element| element.as_node().handle()),
            Some(root)
        );
        assert_eq!(doc.direct_text(root), "&");
    }

    #[test]
    fn sink_attributes_resolve_against_fresh_namespace_declarations() {
        let mut builder = DocumentSink::new().unwrap();
        let attributes = [SinkAttr {
            prefix: Some("p"),
            local: "code",
            value: "7",
        }];
        let namespaces = [SinkNs {
            prefix: Some("p"),
            uri: "urn:test",
        }];
        Sink::start_element(&mut builder, Some("p"), "item", &attributes, &namespaces)
            .expect("element is accepted");

        let doc = builder.finish();
        let item = doc
            .cursor_children(doc.root_handle().as_node())
            .next()
            .expect("element exists");
        let attr = doc
            .cursor_attributes(item)
            .next()
            .expect("attribute exists");
        assert_eq!(doc.namespace_uri(attr), Some("urn:test"));
    }

    #[test]
    fn sink_scope_marks_restore_outer_bindings_for_later_siblings() {
        let mut builder = DocumentSink::new().unwrap();
        let outer = [
            SinkNs {
                prefix: Some("p"),
                uri: "urn:outer",
            },
            SinkNs {
                prefix: None,
                uri: "urn:default",
            },
        ];
        let plain = [SinkAttr {
            prefix: None,
            local: "plain",
            value: "0",
        }];
        Sink::start_element(&mut builder, Some("p"), "root", &plain, &outer).expect("root");
        let inner = [SinkNs {
            prefix: Some("p"),
            uri: "urn:inner",
        }];
        let prefixed = [SinkAttr {
            prefix: Some("p"),
            local: "a",
            value: "1",
        }];
        Sink::start_element(&mut builder, Some("p"), "inner", &prefixed, &inner).expect("inner");
        Sink::end_element(&mut builder, Some("p"), "inner").expect("end inner");
        Sink::start_element(&mut builder, Some("p"), "after", &prefixed, &[]).expect("after");
        Sink::end_element(&mut builder, Some("p"), "after").expect("end after");
        Sink::end_element(&mut builder, Some("p"), "root").expect("end root");

        let doc = builder.finish();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .expect("root");
        let mut children = doc
            .child_elements(root)
            .map(|element| element.as_node().handle());
        let inner = children.next().expect("inner");
        let after = children.next().expect("after");
        let root_attr = doc.cursor_attributes(root).next().expect("root attr");
        assert_eq!(doc.namespace_uri(root_attr), None);
        assert_eq!(doc.attribute_count(root), 1);
        assert_eq!(doc.namespace_uri(inner), Some("urn:inner"));
        assert_eq!(doc.namespace_uri(after), Some("urn:outer"));
        assert_eq!(
            doc.namespace_uri(doc.cursor_attributes(inner).next().expect("inner attr")),
            Some("urn:inner")
        );
        assert_eq!(
            doc.namespace_uri(doc.cursor_attributes(after).next().expect("after attr")),
            Some("urn:outer")
        );
    }

    #[test]
    fn namespace_resolution_distinguishes_xml_fresh_inherited_and_unbound() {
        let mut interner = Interner::new();
        let prefix = interner.intern("p");
        let uri = interner.intern("urn:inherited");
        let missing = interner.intern("missing");
        let scope = [(Some(prefix), uri), (None, uri)];
        assert!(matches!(
            resolve_ns_uri(Some("xml"), Some(Atom::XML), &[], scope.as_slice()),
            ResolvedNs::Fresh(XML_NS_URI)
        ));
        assert!(matches!(
            resolve_ns_uri(Some("p"), Some(prefix), &[], scope.as_slice()),
            ResolvedNs::Interned(found) if found == uri
        ));
        assert!(matches!(
            resolve_ns_uri(Some("missing"), Some(missing), &[], scope.as_slice()),
            ResolvedNs::None
        ));
        #[cfg(any(
            feature = "readonly-dom",
            all(feature = "xinclude", feature = "readwrite-dom")
        ))]
        assert!(matches!(
            resolve_ns_uri_iter(Some("absent"), [], scope.as_slice(), &interner),
            ResolvedNs::None
        ));
        let undeclared = [SinkNs {
            prefix: None,
            uri: "",
        }];
        assert!(matches!(
            resolve_ns_uri(None, None, &undeclared, scope.as_slice()),
            ResolvedNs::None
        ));
        #[cfg(any(
            feature = "readonly-dom",
            all(feature = "xinclude", feature = "readwrite-dom")
        ))]
        {
            assert!(matches!(
                resolve_ns_uri_iter(None, [], scope.as_slice(), &interner),
                ResolvedNs::Interned(found) if found == uri
            ));
            assert!(matches!(
                resolve_ns_uri_iter(None, undeclared, scope.as_slice(), &interner),
                ResolvedNs::None
            ));
        }
    }

    #[test]
    fn raw_attributes_use_later_declarations_on_the_same_element() {
        let doc = Document::parse(StringEventReader::from_str(
            "<p:r xmlns:p='urn:old'><p:item p:code='7' xmlns:p='urn:new'/></p:r>",
        ))
        .expect("valid namespaced XML parses");
        let root = doc
            .cursor_children(doc.root_handle().as_node())
            .next()
            .expect("root exists");
        let item = doc.cursor_children(root).next().expect("item exists");
        let attr = doc
            .cursor_attributes(item)
            .next()
            .expect("attribute exists");
        assert_eq!(doc.namespace_uri(attr), Some("urn:new"));
    }

    #[test]
    fn loading_capacity_hints_detects_xmlns_prefix_ending_at_sample_tail() {
        let mut input = String::from("<r>");
        input.push_str(&"a".repeat(247));
        input.push_str("xmlns:");
        input.push_str(&"b".repeat(800));
        input.push_str("</r>");
        assert_eq!(&input.as_bytes()[250..256], b"xmlns:");
        let hints = loading_capacity_hints(&input);
        assert_eq!(hints.nodes, input.len() / 14);
        assert_eq!(hints.text_values, input.len() / 32);
        assert_eq!(hints.text_bytes, input.len() / 8);
    }

    #[test]
    fn raw_fast_paths_decline_oversized_tags_attributes_and_namespaces() {
        let mut simple_tag = String::with_capacity(MAX_RAW_LEXICAL_LEN + 8);
        simple_tag.push_str("<r");
        simple_tag.extend(iter::repeat_n(' ', MAX_RAW_LEXICAL_LEN));
        simple_tag.push_str("/>");
        let mut sink = DocumentSink::new().expect("sink");
        assert!(drive_simple_raw_events_with_capacities(&simple_tag, &mut sink, 1).is_none());

        let mut ns_close = String::with_capacity(MAX_RAW_LEXICAL_LEN + 16);
        ns_close.push_str("<r xmlns='urn:x'></r");
        ns_close.extend(iter::repeat_n(' ', MAX_RAW_LEXICAL_LEN));
        ns_close.push('>');
        let mut ns_sink = DocumentSink::new().expect("sink");
        assert!(drive_namespaced_raw_events(&ns_close, &mut ns_sink).is_none());

        let oversized_text = "x".repeat(MAX_RAW_TEXT_LEN + 1);
        assert!(!valid_namespace_binding(Some("p"), &oversized_text));

        let mut attr_input = String::with_capacity(oversized_text.len() + 12);
        attr_input.push_str("<r a='");
        attr_input.push_str(&oversized_text);
        attr_input.push_str("'/>");
        let mut parsed = Vec::new();
        assert!(!parse_raw_attributes(attrs(&attr_input), &mut parsed));
    }

    #[test]
    fn raw_fast_path_exact_limits_and_namespaced_lexical_overflows() {
        let exact_text = "x".repeat(MAX_RAW_TEXT_LEN);
        assert!(valid_namespace_binding(Some("p"), &exact_text));

        let placeholder = SinkAttr {
            prefix: None,
            local: "",
            value: "",
        };
        let mut exact_attr_xml = String::with_capacity(MAX_RAW_TEXT_LEN + 12);
        exact_attr_xml.push_str("<r a='");
        exact_attr_xml.push_str(&exact_text);
        exact_attr_xml.push_str("'/>");
        let mut cursor = 0;
        let mut inline_attrs = [placeholder; 4];
        assert!(
            parse_inline_simple_start_tag(&exact_attr_xml, &mut cursor, &mut inline_attrs)
                .is_some()
        );
        let mut parsed = Vec::new();
        assert!(parse_raw_attributes(attrs(&exact_attr_xml), &mut parsed));

        let mut over_attr_xml = String::with_capacity(MAX_RAW_TEXT_LEN + 13);
        over_attr_xml.push_str("<r a='");
        over_attr_xml.push_str(&exact_text);
        over_attr_xml.push_str("x'/>");
        cursor = 0;
        assert!(
            parse_inline_simple_start_tag(&over_attr_xml, &mut cursor, &mut inline_attrs).is_none()
        );

        // Simple closing tag of exact MAX_RAW_LEXICAL_LEN and MAX_RAW_LEXICAL_LEN + 1.
        let mut exact_close = String::with_capacity(MAX_RAW_LEXICAL_LEN + 8);
        exact_close.push_str("<r></r");
        exact_close.extend(iter::repeat_n(' ', MAX_RAW_LEXICAL_LEN - 4));
        exact_close.push('>');
        let mut sink = DocumentSink::new().expect("sink");
        assert!(matches!(
            drive_simple_raw_events_with_capacities(&exact_close, &mut sink, 2),
            Some(Ok(()))
        ));

        let mut over_close = String::with_capacity(MAX_RAW_LEXICAL_LEN + 9);
        over_close.push_str("<r></r");
        over_close.extend(iter::repeat_n(' ', MAX_RAW_LEXICAL_LEN - 3));
        over_close.push('>');
        assert!(
            drive_simple_raw_events_with_capacities(
                &over_close,
                &mut DocumentSink::new().expect("sink"),
                2,
            )
            .is_none()
        );

        // Start tag at non-zero offset with exact MAX_RAW_LEXICAL_LEN bytes.
        let mut offset_start = String::with_capacity(MAX_RAW_LEXICAL_LEN + 16);
        offset_start.push_str("<a><b");
        offset_start.extend(iter::repeat_n(' ', MAX_RAW_LEXICAL_LEN - 4));
        offset_start.push_str("/></a>");
        let mut sink = DocumentSink::new().expect("sink");
        assert!(matches!(
            drive_simple_raw_events_with_capacities(&offset_start, &mut sink, 2),
            Some(Ok(()))
        ));

        // Oversized start tag and oversized outer whitespace in namespaced raw driver.
        let mut ns_over_start = String::with_capacity(MAX_RAW_LEXICAL_LEN + 32);
        ns_over_start.push_str("<r xmlns='urn:x'");
        ns_over_start.extend(iter::repeat_n(' ', MAX_RAW_LEXICAL_LEN));
        ns_over_start.push_str("/>");
        assert!(
            drive_namespaced_raw_events(&ns_over_start, &mut DocumentSink::new().expect("sink"))
                .is_none()
        );

        let mut ns_over_ws = String::with_capacity(MAX_RAW_LEXICAL_LEN + 32);
        ns_over_ws.extend(iter::repeat_n(' ', MAX_RAW_LEXICAL_LEN + 1));
        ns_over_ws.push_str("<p:r xmlns:p='u'/>");
        assert!(
            drive_namespaced_raw_events(&ns_over_ws, &mut DocumentSink::new().expect("sink"))
                .is_none()
        );
    }

    #[test]
    fn reserve_hints_reserves_document_stack_and_namespace_mark_capacities() {
        let mut sink = DocumentSink::with_capacity(2).expect("sink");
        let initial_stack_cap = sink.stack.capacity();
        assert_eq!(sink.stack.len(), 1);
        assert!(initial_stack_cap >= 1);

        // max_depth == initial_stack_cap - 1 requires initial_stack_cap total slots (no growth).
        sink.reserve_hints(SimpleRawCapacityHints {
            nodes: 4,
            text_values: 0,
            text_bytes: 0,
            max_depth: initial_stack_cap - 1,
        });
        assert_eq!(sink.stack.capacity(), initial_stack_cap);

        // max_depth == initial_stack_cap requires initial_stack_cap + 1 slots (must grow).
        sink.reserve_hints(SimpleRawCapacityHints {
            nodes: 500,
            text_values: 100,
            text_bytes: 2048,
            max_depth: initial_stack_cap,
        });
        assert!(sink.doc.nodes.capacity() >= 500);
        assert!(sink.stack.capacity() > initial_stack_cap);
        assert!(sink.ns_marks.capacity() >= initial_stack_cap);
    }

    #[test]
    fn imported_event_propagates_cdata_limits_and_admits_exact_tag_storage() {
        let mut names = Interner::new();
        let root = names.intern("root");
        let attr_name = names.intern("a");
        let ns_prefix = names.intern("p");
        let ns_uri = names.intern("urn:p");

        // Exact node admission for 1 attribute and 1 namespace in imported_start_element.
        let attr_start = XmlEvent::StartElement {
            name: QName::local(root),
            expanded: ExpandedName::no_namespace(root),
            attributes: alloc::vec![Attribute {
                name: QName::local(attr_name),
                expanded: ExpandedName::no_namespace(attr_name),
                value: XmlText::from("v"),
            }],
            namespaces: Vec::new(),
            empty: false,
        };
        let mut sink = DocumentSink::new().expect("sink");
        sink.doc.limit_campaign_nodes(sink.doc.nodes.len() + 2);
        sink.imported_event(&attr_start, &names)
            .expect("exact element + attribute fits");

        let ns_start = XmlEvent::StartElement {
            name: QName::local(root),
            expanded: ExpandedName::no_namespace(root),
            attributes: Vec::new(),
            namespaces: alloc::vec![NamespaceBinding {
                prefix: Some(ns_prefix),
                uri: ns_uri,
            }],
            empty: false,
        };
        let mut sink = DocumentSink::new().expect("sink");
        sink.doc.limit_campaign_nodes(sink.doc.nodes.len() + 2);
        sink.imported_event(&ns_start, &names)
            .expect("exact element + namespace fits");

        // CData coalescing error and fresh CData creation error via imported_event.
        let plain_start = XmlEvent::StartElement {
            name: QName::local(root),
            expanded: ExpandedName::no_namespace(root),
            attributes: Vec::new(),
            namespaces: Vec::new(),
            empty: false,
        };
        let mut sink = DocumentSink::new().expect("sink");
        sink.imported_event(&plain_start, &names).expect("root");
        sink.imported_event(&XmlEvent::CData(XmlText::from("ab")), &names)
            .expect("initial cdata");
        sink.doc.limit_campaign_text_length(2);
        assert!(matches!(
            sink.imported_event(&XmlEvent::CData(XmlText::from("c")), &names),
            Err(NodeAccessError::CapacityExceeded { .. })
        ));

        let mut sink = DocumentSink::new().expect("sink");
        sink.imported_event(&plain_start, &names).expect("root");
        sink.doc.limit_campaign_nodes(sink.doc.nodes.len());
        assert!(matches!(
            sink.imported_event(&XmlEvent::CData(XmlText::from("a")), &names),
            Err(NodeAccessError::CapacityExceeded { .. })
        ));
    }

    #[test]
    fn slice_namespace_scope_prefers_innermost_shadowed_binding() {
        let mut interner = Interner::new();
        let prefix = interner.intern("p");
        let outer = interner.intern("urn:outer");
        let inner = interner.intern("urn:inner");
        let scope = [(Some(prefix), outer), (Some(prefix), inner)];
        assert!(matches!(
            resolve_ns_uri(Some("p"), Some(prefix), &[], scope.as_slice()),
            ResolvedNs::Interned(found) if found == inner
        ));
    }

    #[test]
    #[expect(clippy::too_many_lines, reason = "table-style boundary assertions")]
    fn loading_capacity_hints_covers_small_sparse_dense_deep_xmlns_and_depth_boundaries() {
        // Small-document fast branch (len < 1024).
        assert_eq!(hint_tuple(loading_capacity_hints("")), (4, 0, 0, 1));
        assert_eq!(
            hint_tuple(loading_capacity_hints(&"a".repeat(70))),
            (5, 0, 0, 4)
        );
        // nodes == 8 -> small == true; nodes == 9 -> small == false.
        assert_eq!(
            hint_tuple(loading_capacity_hints(&"a".repeat(112))),
            (8, 0, 0, 7)
        );
        assert_eq!(
            hint_tuple(loading_capacity_hints(&"a".repeat(126))),
            (9, 7, 63, 7)
        );
        // max_depth upper clamp at 32 (528 / 16 == 33 -> 32).
        assert_eq!(
            hint_tuple(loading_capacity_hints(&"a".repeat(528))),
            (37, 29, 264, 32)
        );
        assert_eq!(
            hint_tuple(loading_capacity_hints(&"a".repeat(1023))),
            (73, 56, 511, 32)
        );

        // Plain text >= 1024 (no tags -> tag_count = 0, sparse_prefix = true, max_depth stays 1).
        assert_eq!(
            hint_tuple(loading_capacity_hints(&"a".repeat(1024))),
            (4, 0, 0, 1)
        );
        // Two tags in first 64 bytes -> still sparse (tag_count == 2).
        let two_tags = format!("<a/><b/>{}", "x".repeat(1016));
        assert_eq!(two_tags.len(), 1024);
        assert_eq!(hint_tuple(loading_capacity_hints(&two_tags)), (4, 0, 0, 1));

        // TAG_LIMIT boundary: 3rd '<' at byte 63 (dense) vs byte 64 (sparse).
        let third_at_63 = format!("<a/><b/>{}<c/>{}", "x".repeat(55), "y".repeat(961));
        assert_eq!(third_at_63.as_bytes()[63], b'<');
        assert_eq!(third_at_63.len(), 1028);
        assert_eq!(
            hint_tuple(loading_capacity_hints(&third_at_63)),
            (70, 57, 371, 1)
        );
        let third_at_64 = format!("<a/><b/>{}<c/>{}", "x".repeat(56), "y".repeat(960));
        assert_eq!(third_at_64.as_bytes()[64], b'<');
        assert_eq!(third_at_64.len(), 1028);
        assert_eq!(
            hint_tuple(loading_capacity_hints(&third_at_64)),
            (4, 0, 0, 1)
        );

        // Exact len == 1024 vs len == 1025 on dense high-sampled_nodes XML.
        // Pattern has '=', '>t', '>\0', '><', '>x', '<a', '</a', '<b', '/>'.
        let dense_unit = "<a x='1'>t</a>\0<b/><c/>x";
        let mut dense_1024 = dense_unit.repeat(42);
        dense_1024.push_str("<d/><d/><d/><d/>");
        assert_eq!(dense_1024.len(), 1024);
        assert_eq!(
            hint_tuple(loading_capacity_hints(&dense_1024)),
            (102, 56, 426, 1)
        );
        let mut dense_1025 = dense_1024.clone();
        dense_1025.push(' ');
        assert_eq!(dense_1025.len(), 1025);
        // sampled_nodes (74) in first 256 bytes kicks in at len > 1024 and dominates proportional_hint.
        assert_eq!(
            hint_tuple(loading_capacity_hints(&dense_1025)),
            (296, 56, 427, 1)
        );
        // Straddle a multiple of 256 (1280 and 1279) so both (len - 1) and (len + 1) change sampled.
        let mut dense_1280 = dense_unit.repeat(53);
        dense_1280.push_str("        ");
        assert_eq!(dense_1280.len(), 1280);
        assert_eq!(
            hint_tuple(loading_capacity_hints(&dense_1280)),
            (370, 71, 533, 1)
        );
        dense_1280.pop();
        assert_eq!(dense_1280.len(), 1279);
        assert_eq!(
            hint_tuple(loading_capacity_hints(&dense_1280)),
            (369, 71, 532, 1)
        );

        // Asymmetric dense sample with `><` and `=` but no `>x` or `\0` distinguishes
        // `next != b'<'` from `next != b'x'` and `byte == b'='` from `byte == b'\0'`.
        let asymmetric_dense = "<a k='1'/><b/>  ".repeat(65);
        assert_eq!(asymmetric_dense.len(), 1040);
        assert_eq!(loading_capacity_hints(&asymmetric_dense).nodes, 260);

        // Low-sampled dense inputs where proportional_hint(len, 2, 29) + (0 or 32) wins over sampled.
        // Non-deep (has '</'): len = 1160 (29 * 40 -> 80 + 32 = 112) and len = 1159 (79 + 32 = 111).
        let non_deep_prefix = "<a><b></b><c><d></d></c></a><!--m--><?p?>a/b";
        let non_deep_1160 = format!(
            "{}{}",
            non_deep_prefix,
            "z".repeat(1160 - non_deep_prefix.len())
        );
        assert_eq!(
            hint_tuple(loading_capacity_hints(&non_deep_1160)),
            (112, 64, 483, 3)
        );
        let non_deep_1159 = &non_deep_1160[..1159];
        assert_eq!(
            hint_tuple(loading_capacity_hints(non_deep_1159)),
            (111, 64, 482, 3)
        );
        // Exact multiple of 12 (1080) and 1079 for proportional_hint(len, 5, 12).
        let non_deep_1080 = &non_deep_1160[..1080];
        assert_eq!(
            hint_tuple(loading_capacity_hints(non_deep_1080)),
            (106, 60, 450, 3)
        );
        let non_deep_1079 = &non_deep_1160[..1079];
        assert_eq!(
            hint_tuple(loading_capacity_hints(non_deep_1079)),
            (106, 59, 449, 3)
        );

        // Deep (no '</') with comments, PIs, self-closing tags, and '/' not followed by '>'.
        let deep_prefix_str = "<a><!--c--><?p?><b/>a/b<c><d>";
        let deep_1160 = format!(
            "{}{}",
            deep_prefix_str,
            "z".repeat(1160 - deep_prefix_str.len())
        );
        assert_eq!(
            hint_tuple(loading_capacity_hints(&deep_1160)),
            (80, 64, 418, 3)
        );
        let deep_1080 = &deep_1160[..1080];
        assert_eq!(
            hint_tuple(loading_capacity_hints(deep_1080)),
            (74, 60, 390, 3)
        );
        let deep_1079 = &deep_1160[..1079];
        assert_eq!(
            hint_tuple(loading_capacity_hints(deep_1079)),
            (74, 59, 389, 3)
        );

        // Depth cap at 64 (70 nested opening tags in first 256 bytes).
        let deep_70 = format!("{}{}", "<a>".repeat(70), "z".repeat(1024 - 210));
        assert_eq!(loading_capacity_hints(&deep_70).max_depth, 64);

        // Dense MAX_NODE_HINT clamp (65536) for both nodes and text_values.
        let huge_dense = format!("<a><b></b></a>{}", "z".repeat(1_200_000));
        let huge_hints = loading_capacity_hints(&huge_dense);
        assert_eq!(huge_hints.nodes, 65536);
        assert_eq!(huge_hints.text_values, 65536);

        // Sample boundary at 256: "xmlns:" ending at byte index 256 (outside [..256]) is NOT detected.
        let mut xmlns_past_256 = "a".repeat(251);
        xmlns_past_256.push_str("xmlns:");
        xmlns_past_256.push_str(&"b".repeat(800));
        assert_eq!(&xmlns_past_256.as_bytes()[251..257], b"xmlns:");
        assert_eq!(
            hint_tuple(loading_capacity_hints(&xmlns_past_256)),
            (4, 0, 0, 1)
        );

        // xmlns: at exact idx == 5 and at idx == 20 (where idx / 5 != idx - 5).
        let xmlns_at_5 = format!("xmlns:{}", "a".repeat(1024));
        assert_eq!(
            hint_tuple(loading_capacity_hints(&xmlns_at_5)),
            (1030 / 14, 1030 / 32, 1030 / 8, 1)
        );
        let xmlns_at_20 = format!("{}xmlns:{}", "a".repeat(15), "b".repeat(1024));
        assert_eq!(
            hint_tuple(loading_capacity_hints(&xmlns_at_20)),
            (1045 / 14, 1045 / 32, 1045 / 8, 1)
        );

        // Negative xmlns checks: ':' before idx 5, non-xmlns ':' in body/tail, and 'xmlnsx' in body/tail.
        let mut false_colons = String::from("a:b foo:bar xmlnsx ");
        false_colons.push_str(&"c".repeat(255 - false_colons.len()));
        false_colons.push(':');
        false_colons.push_str(&"d".repeat(800));
        assert_eq!(false_colons.as_bytes()[255], b':');
        assert_eq!(
            hint_tuple(loading_capacity_hints(&false_colons)),
            (4, 0, 0, 1)
        );

        let mut tail_xmlns_no_colon = "a".repeat(250);
        tail_xmlns_no_colon.push_str("xmlnsx");
        tail_xmlns_no_colon.push_str(&"b".repeat(800));
        assert_eq!(&tail_xmlns_no_colon.as_bytes()[250..256], b"xmlnsx");
        assert_eq!(
            hint_tuple(loading_capacity_hints(&tail_xmlns_no_colon)),
            (4, 0, 0, 1)
        );

        // Huge xmlns input hitting 128 * 1024 node cap and 64 * 1024 text_values cap.
        let huge_xmlns = format!("xmlns:p='u'{}", "z".repeat(2_100_000));
        let huge_xmlns_hints = loading_capacity_hints(&huge_xmlns);
        assert_eq!(huge_xmlns_hints.nodes, 128 * 1024);
        assert_eq!(huge_xmlns_hints.text_values, 64 * 1024);
        assert_eq!(huge_xmlns_hints.text_bytes, huge_xmlns.len() / 8);
    }
}

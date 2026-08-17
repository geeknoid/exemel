//! Element, attribute, namespace, and DTD-validity parsing.

use super::Parser;
use super::retry::ScanKind;
use crate::XmlText;
#[cfg(test)]
use crate::reader::att_decl::AttDecl;
use crate::reader::attribute_shape::AttributeShape;
use crate::reader::chars;
use crate::reader::content_model::ContentModel;
use crate::reader::end_tag_key::EndTagKey;
use crate::reader::helpers::{
    ParseResult, collapse_spaces, collapse_spaces_if_changed, is_xml11_line_ending, split_qname,
};
use crate::reader::open_elem::OpenElem;
use crate::reader::options::DtdPolicy;
use crate::reader::parse_failure::ParseFailure;
use crate::reader::raw_attr::RawAttr;
use crate::reader::scan;
use crate::reader::secure_collections::Set as SecureSet;
use crate::reader::table_indexes::LINEAR_SCAN_LIMIT;
use crate::reader::validation_frame::ValidationFrame;
use crate::reader::xml_space::XmlSpace;
use crate::{Atom, XML_NS_URI, XMLNS_NS_URI};
use crate::{Attribute, NamespaceBinding, XmlEvent};
use crate::{Error, Result};
use crate::{ExpandedName, QName};
use alloc::borrow::Cow;
use alloc::string::String;
use alloc::vec::Vec;
use core::mem;
use smallvec::SmallVec;

#[expect(
    clippy::inline_always,
    reason = "Keep the isolated ANY mutation scope inlined into model-fact extraction"
)]
#[inline(always)]
fn nonempty_model_facts(model: &ContentModel, external: bool) -> (bool, bool, bool, bool, bool) {
    // #[gamma::skip(match_arm.never_matches, tag = "equivalent", reason = "Only ANY precedes the wildcard fallback; disabling that arm records unused children but ANY still accepts every child sequence. EMPTY handling remains outside this match.")]
    match model {
        ContentModel::Any => (
            true, true, false, false,
            // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "ANY accepts every child sequence, so recording extra child names changes no validation result.")]
            false,
        ),
        m => (
            true,
            m.allows_text(),
            false,
            external && m.is_element_content(),
            true,
        ),
    }
}

type NamespaceDeclaration<'a> = (Option<Atom>, Atom, Cow<'a, str>);

/// The word and bit for `atom` in a 256-bit attribute-name filter.
const fn attribute_filter_slot(atom: Atom) -> (usize, u64) {
    let index = atom.index();
    (((index >> 6) & 3) as usize, 1 << (index & 63))
}

/// The word and bit for `atom` in a bitmap over all atom indices.
const fn attribute_bitmap_slot(atom: Atom) -> (usize, u64) {
    let index = atom.index();
    ((index >> 6) as usize, 1 << (index & 63))
}

/// How a start tag read by the single-pass attribute parser ends.
enum SimpleAttributesEnd<'b> {
    Tag { empty: bool },
    Decline,
    TooManyAttributes,
    Duplicate(&'b str),
}

/// The most attributes that the qualified single-pass start-tag parser reads. They stay inline.
const QUALIFIED_ATTRIBUTE_LIMIT: usize = 8;

/// One attribute that the qualified single-pass start-tag parser scanned.
#[derive(Clone, Copy)]
struct QualifiedAttribute<'b> {
    full: &'b str,
    /// The length of the prefix, or zero for an unprefixed name.
    prefix_len: usize,
    value: &'b str,
}

impl<'b> QualifiedAttribute<'b> {
    fn prefix(&self) -> &'b str {
        &self.full[..self.prefix_len]
    }

    /// The local part of a prefixed name.
    fn local(&self) -> &'b str {
        debug_assert_ne!(
            self.prefix_len, 0,
            "only a prefixed name has a separate local part"
        );
        &self.full[self.prefix_len + 1..]
    }

    fn declares_namespace(&self) -> bool {
        if self.prefix_len == 0 {
            self.full == "xmlns"
        } else {
            self.prefix() == "xmlns"
        }
    }
}

#[expect(
    clippy::inline_always,
    reason = "inline short attribute-name comparison to avoid libc memcmp calls in read_shaped_attributes"
)]
#[inline(always)]
fn starts_with_short(haystack: &[u8], needle: &[u8]) -> bool {
    let len = needle.len();
    if haystack.len() < len {
        return false;
    }
    // #[gamma::skip(match_arm.never_matches, tag = "equivalent", reason = "Every fixed-length arm specializes the same prefix byte comparison performed by the fallback arm.")]
    match len {
        1 => haystack[0] == needle[0],
        2 => haystack[..2] == needle[..2],
        3 => haystack[..3] == needle[..3],
        // #[gamma::skip(relational.eq_to_ne, tag = "timeout", reason = "Inverting 4-byte prefix matching timed out during mutation testing.")]
        4 => {
            haystack[..
                // #[gamma::skip(literal.int_to_zero, tag = "timeout", reason = "Comparing an empty prefix instead of 4 bytes timed out during mutation testing.")]
                4]
                == needle[..4]
        }
        5 => haystack[..5] == needle[..5],
        6 => haystack[..6] == needle[..6],
        7 => haystack[..7] == needle[..7],
        8 => haystack[..8] == needle[..8],
        _ => haystack[..len] == *needle,
    }
}

#[expect(
    clippy::inline_always,
    reason = "per-attribute fast path called from read_shaped_attributes and start-tag scanners"
)]
#[inline(always)]
fn read_simple_attribute_value(
    input: &str,
    mut cursor: usize,
    doc_is_11: bool,
    max_text_len: usize,
) -> Option<(&str, usize)> {
    let bytes = input.as_bytes();
    let quote = if let Some(q @ (b'"' | b'\'')) = bytes.get(cursor).copied() {
        q
    } else {
        skip_ascii_whitespace(bytes, &mut cursor);
        let quote @ (b'"' | b'\'') = bytes.get(cursor).copied()? else {
            return None;
        };
        quote
    };
    cursor += 1;
    let value_start = cursor;
    let value_len = super::scanner::simple_attribute_value_len(&bytes[cursor..], quote)?;
    if value_len > max_text_len {
        return None;
    }
    cursor += value_len;
    let value = &input[value_start..cursor];
    if doc_is_11 && !value.is_ascii() {
        return None;
    }
    Some((value, cursor + 1))
}

#[expect(
    clippy::inline_always,
    reason = "inner whitespace skip inside per-attribute fast path"
)]
#[inline(always)]
fn skip_ascii_whitespace(bytes: &[u8], cursor: &mut usize) {
    while bytes
        .get(*cursor)
        .is_some_and(|byte| matches!(byte, b' ' | b'\t' | b'\r' | b'\n'))
    {
        // #[gamma::skip(literal.int_decrement, stmt.delete_assign, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
        *cursor += 1;
    }
}

/// Read the attributes of a start tag whose names repeat `shape` in order, from the first name at
/// `cursor` through the closing `>` or `/>`.
///
/// Each name is compared with the tag and must be followed by whitespace or `=`, so the tag holds
/// exactly the recorded names, which are distinct and within the limits. Returns the offset after
/// the tag and whether it is empty, or `None` when the tag differs from the shape or needs the
/// general parser, which includes a non-ASCII value in an XML 1.1 document; `attributes` then
/// holds a partial list.
#[expect(
    clippy::inline_always,
    reason = "keep the repeated-shape loop inside the start-tag parser"
)]
#[inline(always)]
fn read_shaped_attributes<'b>(
    shape: &AttributeShape,
    input: &'b str,
    mut cursor: usize,
    attributes: &mut Vec<Attribute<'b>>,
    doc_is_11: bool,
    max_text_len: usize,
) -> Option<(usize, bool)> {
    let bytes = input.as_bytes();
    let names = shape.names();
    // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Shape preallocation affects capacity only; every parsed attribute is pushed independently.")]
    attributes.reserve_exact(names.len());
    for (index, (atom, name)) in names.enumerate() {
        if index > 0 {
            if
            // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Falling through to the general whitespace separator branch skips the same ASCII space.")]
            bytes.get(
                // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "cursor - 1 points to the previous attribute's closing quote, never b' ', so this always takes the equivalent general whitespace branch.")]
                cursor,
            ) ==
                // #[gamma::skip(option.some_to_none, tag = "equivalent", reason = "Matching None always declines the single-space shortcut and runs the equivalent general whitespace separator branch.")]
                Some(&b' ')
            {
                // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "Leaving cursor on the matched space lets the immediately following ASCII-whitespace skip consume it.")]
                cursor +=
                    // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "Advancing by zero leaves cursor on the matched space, which the immediately following ASCII-whitespace skip consumes.")]
                    1;
                if
                // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "skip_ascii_whitespace is a no-op when cursor is not at ASCII whitespace.")]
                bytes
                    .get(
                        // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "cursor - 1 is the matched space, so this only calls skip_ascii_whitespace unconditionally, which is a no-op when cursor is not at whitespace.")]
                        cursor,
                    )
                    .is_some_and(|byte| matches!(byte, b' ' | b'\t' | b'\r' | b'\n'))
                {
                    skip_ascii_whitespace(bytes, &mut cursor);
                }
            } else {
                let separator = cursor;
                skip_ascii_whitespace(bytes, &mut cursor);
                if cursor == separator {
                    return None;
                }
            }
        }
        if !starts_with_short(&bytes[cursor..], name.as_bytes()) {
            return None;
        }
        cursor += name.len();
        let quote = if let Some([b'=', quote @ (b'"' | b'\''), ..]) = bytes.get(
            // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "cursor - 1 is the last byte of the XML attribute name, never b'=', so the fast path declines to the identical general equals-and-quote scan.")]
            cursor..,
        ) {
            cursor += 2;
            *quote
        } else {
            if
            // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "After whitespace skipping, the following mandatory equals check rejects every byte excluded here.")]
            !matches!(bytes.get(cursor), Some(b' ' | b'\t' | b'\r' | b'\n' | b'=')) {
                return None;
            }
            skip_ascii_whitespace(bytes, &mut cursor);
            if bytes.get(cursor) != Some(&b'=') {
                return None;
            }
            cursor += 1;
            skip_ascii_whitespace(bytes, &mut cursor);
            let quote @ (b'"' | b'\'') = *bytes.get(cursor)? else {
                return None;
            };
            cursor += 1;
            quote
        };
        let value_start = cursor;
        let value_len = super::scanner::simple_attribute_value_len(&bytes[cursor..], quote)?;
        if value_len > max_text_len {
            return None;
        }
        cursor += value_len;
        let value = &input[value_start..cursor];
        if
        // #[gamma::skip(logical.and_remove_left, logical.and_remove_right, logical.and_to_or, tag = "equivalent", reason = "These broader decline conditions only use the general attribute decoder, which preserves XML 1.0 Unicode and applies the same XML 1.1 line normalization.")]
        doc_is_11 && !value.is_ascii() {
            return None;
        }
        attributes.push(Attribute {
            name: QName::local(atom),
            expanded: ExpandedName::no_namespace(atom),
            value: XmlText::Borrowed(value),
        });
        cursor += 1;
    }
    // #[gamma::skip(match_arm.never_matches, tag = "equivalent", reason = "Both direct close arms are fast paths over the immediately following post-whitespace close match.")]
    match bytes.get(
        // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "cursor - 1 is the last attribute's closing quote, never '>' or '/', so this falls through to the identical post-whitespace close match.")]
        cursor..,
    ) {
        Some([b'>', ..]) => return Some((cursor + 1, false)),
        Some([b'/', b'>', ..]) => return Some((cursor + 2, true)),
        _ => {}
    }
    skip_ascii_whitespace(bytes, &mut cursor);
    match bytes.get(cursor..) {
        Some([b'>', ..]) => Some((cursor + 1, false)),
        Some([b'/', b'>', ..]) => Some((
            cursor
                +
                // #[gamma::skip(literal.int_to_zero, tag = "timeout", reason = "Not advancing past '/>' leaves the parser cursor stationary and loops indefinitely.")]
                2,
            true,
        )),
        _ => None,
    }
}

/// The end of the `NameChar` run without `:` that starts at `cursor`.
fn ncname_end(input: &str, mut cursor: usize) -> usize {
    let bytes = input.as_bytes();
    while let Some(&byte) = bytes.get(
        // #[gamma::skip(expr.increment, tag = "equivalent", reason = "Dec10:2e7a97abc975 The peek only chooses ASCII versus scalar classification of the unchanged current cursor. A UTF-8 lead is followed by a non-ASCII continuation, and both classifiers agree on ASCII. Stopping one byte early at input EOF makes the required '=' probe decline to unchanged general parsing.")]
        cursor,
    ) {
        if
        // #[gamma::skip(relational.lt_to_le, tag = "equivalent", reason = "A UTF-8 character boundary cannot begin with 0x80.")]
        byte <
                // #[gamma::skip(literal.int_decrement, literal.int_increment, tag = "equivalent", reason = "DEL is rejected by both name predicates; 0x80 and 0x81 cannot lead valid UTF-8.")]
                0x80
        {
            let run = scan::ascii_ncname_run(&bytes[cursor..]);
            if
            // #[gamma::skip(cond.always_false, cond.negate, relational.eq_to_ne, tag = "timeout", reason = "A zero ASCII run must stop before the unchanged cursor is scanned again.")]
            run ==
                    // #[gamma::skip(literal.int_increment, tag = "timeout", reason = "Changing the zero-run sentinel to one permits a stationary zero-run iteration.")]
                    0
            {
                // #[gamma::skip(loop.break_to_continue, loop.delete_break, tag = "timeout", reason = "A zero ASCII run must leave the name scanner.")]
                break;
            }
            // #[gamma::skip(stmt.delete_assign, assign.add_to_mul, tag = "timeout", reason = "The name scanner must advance by its nonzero ASCII run; multiplication leaves a zero cursor stationary.")]
            cursor += run;
        } else {
            let c = input[cursor..]
                .chars()
                .next()
                .expect("byte >= 0x80 begins a char");
            if !chars::is_name_char(c) {
                // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "An invalid name character must leave the loop rather than repeat the same cursor.")]
                break;
            }
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The Unicode name scanner must consume the current character.")]
            cursor += c.len_utf8();
        }
    }
    cursor
}

impl Parser {
    #[expect(
        clippy::inline_always,
        reason = "forward the matching end-tag event into content dispatch"
    )]
    #[inline(always)]
    pub(super) fn parse_end_tag<'b>(
        &mut self,
        input: &'b str,
        complete: bool,
    ) -> ParseResult<Option<XmlEvent<'b>>> {
        self.parse_end_tag_above(input, complete, 0)
    }

    #[expect(
        clippy::inline_always,
        reason = "construct matching end-tag events directly in the pull-reader return place"
    )]
    #[inline(always)]
    pub(super) fn parse_end_tag_above<'b>(
        &mut self,
        input: &'b str,
        complete: bool,
        min_open_len: usize,
    ) -> ParseResult<Option<XmlEvent<'b>>> {
        let tag_start = self.pos;
        self.bump(2);
        if
        // #[gamma::skip(unary.remove_not, tag = "equivalent", reason = "Exact matching end tags close the same scope in strict and recovery modes; every nonmatching tag still uses the unchanged general parser.")]
        !self.options.recover()
            && let Some(open) = self.open.last()
        {
            let name = open.name;
            let expanded = open.expanded;
            let rest = self.rest(input).as_bytes();
            let matched_len = if
            // #[gamma::skip(cond.always_false, cond.always_true, cond.negate, unary.remove_not, tag = "equivalent", reason = "The packed key and literal-name fallback recognize the same exact end tag; a missing packed key merely falls through to the same general name validation.")]
            !open.end_key.is_none() {
                open.end_key.match_len(rest)
            } else if let Some(prefix) = name.prefix {
                let prefix = self.interner.resolve(prefix).as_bytes();
                let local = self.interner.resolve(name.local).as_bytes();
                let len = (
                    // #[gamma::skip(arith.add_to_mul, arith.add_to_sub, tag = "equivalent", reason = "Dropping the colon's contribution makes the greater-than check fall inside the required nonempty local name, so this shortcut only declines to identical general parsing.")]
                    prefix.len() +
                    // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "A zero colon width checks greater-than inside the required local name and therefore only disables the shortcut.")]
                    1
                ) + local.len();
                (rest.starts_with(prefix)
                    && rest.get(prefix.len()) ==
                        // #[gamma::skip(option.some_to_none, tag = "equivalent", reason = "If the colon byte is absent, the later slice after that byte is absent too, so this replacement can only disable the shortcut.")]
                        Some(&b':')
                    && rest
                        .get(
                            // #[gamma::skip(arith.add_to_mul, tag = "equivalent", reason = "Starting the local-name comparison on the required colon cannot match a valid nonempty NCName; the general parser remains unchanged.")]
                            prefix.len() +
                                // #[gamma::skip(literal.int_decrement, literal.int_increment, tag = "equivalent", reason = "Moving the local comparison onto the colon or past its first byte cannot satisfy the unchanged fixed-position terminator check; the general name parser handles the same tag.")]
                                1..,
                        )
                        .is_some_and(|after| after.starts_with(local))
                    && rest.get(len) == Some(&b'>'))
                .then_some(len)
            } else {
                let local = self.interner.resolve(name.local).as_bytes();
                rest.starts_with(local)
                    .then_some(local.len())
                    .filter(|&len| rest.get(len) == Some(&b'>'))
            };
            if let Some(len) = matched_len {
                self.check_lexical_len(len.saturating_add(3))?;
                self.bump(len + 1);
                self.close_element_scope()?;
                return Ok(Some(XmlEvent::EndElement { name, expanded }));
            }
        }
        let name = self.read_name(input, complete)?;
        self.skip_ws_outlined(input);
        self.check_lexical_len(self.pos.saturating_sub(tag_start))?;
        if self.cur(input) != Some(b'>') {
            if self.options.recover() {
                // Skip any junk between the end-tag name and its `>` (e.g. `</a foo>`).
                let rel = self.find_required(input, ">", Error::malformed_tag, complete)?;
                self.bump(rel);
            } else {
                return if self.cur(input).is_none() {
                    Err(self.eof_or(Error::malformed_tag, complete))
                } else {
                    Err(self.err(Error::malformed_tag).into())
                };
            }
        }
        self.check_lexical_len(self.pos.saturating_sub(tag_start).saturating_add(1))?;
        self.bump(1);
        let Some(open) = self.open.last() else {
            // Stray end tag with nothing open: drop it in recover mode, else error.
            if self.options.recover() {
                return Ok(None);
            }
            return Err(self.err(Error::mismatched_end_tag).into());
        };
        let (last_name, last_expanded) = (open.name, open.expanded);
        if self.qname_matches(last_name, name) {
            self.close_element_scope()?;
            return Ok(Some(XmlEvent::EndElement {
                name: last_name,
                expanded: last_expanded,
            }));
        }
        if self.options.recover() {
            // Recover: if the end tag names an open ancestor, auto-close the elements between the
            // top of the stack and it (inclusive); otherwise drop the stray end tag.
            if let Some(idx) = self
                .find_open_matching(name)
                .filter(|&idx| idx >= min_open_len)
            {
                let count = self.open.len() - idx;
                return Ok(Some(self.synth_close(count)?));
            }
            return Ok(None);
        }
        Err(self.err_ctx(Error::mismatched_end_tag, name).into())
    }

    /// Whether the end-tag `name` matches an open element's `QName` (prefix:local or local).
    #[expect(
        clippy::inline_always,
        reason = "measured public pull-reader end-tag loop"
    )]
    #[inline(always)]
    fn qname_matches(&self, qname: QName, name: &str) -> bool {
        match qname.prefix {
            Some(prefix) => {
                let prefix = self.interner.resolve(prefix);
                let local = self.interner.resolve(qname.local);
                (
                    // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "The exact prefix, colon position and suffix checks below already imply the full name length. Campaign ID: 023721f73098.")]
                    name.len() == (prefix.len() + 1) + local.len()
                        && name.as_bytes().get(prefix.len()) == Some(&b':')
                ) && name.starts_with(prefix)
                    && name[prefix.len() + 1..] == *local
            }
            None => name == self.interner.resolve(qname.local),
        }
    }

    /// The index of the nearest open element (searching from the top) whose name matches `name`.
    ///
    /// Every open name is interned, so `name` is looked up once, both whole and split at its
    /// first colon, and the open stack is then matched by atom.
    fn find_open_matching(&self, name: &str) -> Option<usize> {
        let whole = self.interner.get(name);
        let split = name.split_once(':').and_then(|(prefix, local)| {
            Some((self.interner.get(prefix)?, self.interner.get(local)?))
        });
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "When neither whole nor split name is interned, every open-name atom comparison is false; scanning the stack therefore returns the same None. Campaign: e256e527d1c4.")]
        whole.is_none() && split.is_none() {
            return None;
        }
        self.open.iter().rposition(|open| match open.name.prefix {
            None => Some(open.name.local) == whole,
            Some(prefix) => Some((prefix, open.name.local)) == split,
        })
    }

    /// Recover mode: synthesize `EndElement` events closing the top `count` open elements. Returns
    /// the first close; the remainder are queued in `pending` (drained by subsequent `next` calls).
    pub(super) fn synth_close(&mut self, count: usize) -> ParseResult<XmlEvent<'static>> {
        let mut first: Option<XmlEvent<'static>> = None;
        for _ in 0..count {
            let (name, expanded) = {
                let open = self
                    .open
                    .last()
                    .expect("open element present while closing");
                (open.name, open.expanded)
            };
            self.close_element_scope()?;
            let event = XmlEvent::EndElement { name, expanded };
            match first {
                None => first = Some(event),
                Some(_) => self.pending.push_back(event.into()),
            }
        }
        Ok(first.expect("synth_close called with count >= 1"))
    }

    #[expect(
        clippy::inline_always,
        reason = "keep non-validating scope updates in the end-tag dispatch path"
    )]
    #[inline(always)]
    pub(super) fn close_element_scope(&mut self) -> ParseResult<()> {
        let open = self
            .open
            .pop()
            .expect("an element scope is always open when closing");
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "These mutations only choose an equivalent linear/indexed validation path, recycle child storage, or pop zero namespace bindings. All actual name/value/content checks and ID recording remain in the general path. Campaign: 7a6be6991e08.")]
        open.ns_count != 0 {
            self.ns_pop(open.ns_count);
        }
        self.depth -= 1;
        self.xml_space = self.open.last().map_or(XmlSpace::Default, |o| o.xml_space);
        if self.options.dtd() == DtdPolicy::Validate {
            self.validate_element_end()?;
        }
        Ok(())
    }

    /// Whether the DTD-validation policy is active.
    pub(super) fn is_validating(&self) -> bool {
        self.options.dtd() == DtdPolicy::Validate
    }

    /// Validity checks performed when an element start tag is processed: the Root Element
    /// Type constraint, attribute validity, and registering the element with its parent's
    /// content sequence, then pushing a validation frame.
    pub(super) fn validate_element_start(
        &mut self,
        elem: Atom,
        attributes: &[Attribute<'_>],
    ) -> ParseResult<()> {
        if self.open.is_empty() {
            match self.doctype_name {
                Some(root) if root == elem => {}
                Some(_) => {
                    return Err(self
                        .err_ctx(
                            Error::well_formedness,
                            "root element does not match the DOCTYPE name",
                        )
                        .into());
                }
                None => {
                    return Err(self
                        .err_ctx(Error::well_formedness, "document is not valid: no DTD")
                        .into());
                }
            }
        }
        if let Some(parent) = self.validation_stack.last_mut()
            && parent.records_children
        {
            parent.children.push(elem);
        }
        // Borrow the content model through the element-model index rather than cloning it: only
        // four `Copy` facts are needed, and routing the lookup through the index keeps the
        // per-element cost independent of the number of declared element types.
        let (declared, allows_text, is_empty, external_element_content, records_children) = {
            let Self {
                element_models,
                tables,
                ..
            } = self;
            match tables
                .element_models
                .find(element_models, elem, |(n, _, _)| *n)
            {
                Some(i) => {
                    let (_, model, ext) = &element_models[i];
                    match model {
                        ContentModel::Empty => (true, false, true, false, true),
                        m => nonempty_model_facts(m, *ext),
                    }
                }
                None => (
                    false, true, false, false,
                    // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "An undeclared frame is rejected independently of its child sequence; recording extra children cannot make it valid.")]
                    false,
                ),
            }
        };
        self.validate_attributes(elem, attributes)?;
        let children = if
        // #[gamma::skip(cond.always_false, cond.always_true, cond.negate, tag = "equivalent", reason = "Pooled child vectors are cleared before pooling; either branch starts with the same empty child sequence.")]
        records_children {
            self.validation_children_pool.pop().unwrap_or_default()
        } else {
            Vec::new()
        };
        self.validation_stack.push(ValidationFrame {
            name: elem,
            children,
            declared,
            allows_text,
            is_empty,
            external_element_content,
            records_children,
        });
        Ok(())
    }

    /// Validity check performed when an element ends: its declared content model must accept
    /// the exact sequence of child elements seen.
    pub(super) fn validate_element_end(&mut self) -> ParseResult<()> {
        let Some(frame) = self.validation_stack.pop() else {
            return Ok(());
        };
        let result = self.validate_finished_frame(&frame);
        let mut children = frame.children;
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "These mutations only choose an equivalent linear/indexed validation path, recycle child storage, or pop zero namespace bindings. All actual name/value/content checks and ID recording remain in the general path. Campaign: 7542ba308724.")]
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Dec10:b921f0eccdf0 Only retaining/discarding cleared validation child-vector allocations changes; the logical child sequence starts empty on every new frame.")]
        // #[gamma::skip(cond.negate, tag = "equivalent", reason = "Dec10:8fd43dcadaf9 Only retaining/discarding cleared validation child-vector allocations changes; the logical child sequence starts empty on every new frame.")]
        // #[gamma::skip(relational.ne_to_eq, tag = "equivalent", reason = "Dec10:c74030233011 Only retaining/discarding cleared validation child-vector allocations changes; the logical child sequence starts empty on every new frame.")]
        children.capacity() !=
        // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec10:e77ec71b61e9 Only retaining/discarding cleared validation child-vector allocations changes; the logical child sequence starts empty on every new frame.")]
        0
        {
            children.clear();
            // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Dec10:bf42ad1cfa07 Only retaining/discarding cleared validation child-vector allocations changes; the logical child sequence starts empty on every new frame.")]
            self.validation_children_pool.push(children);
        }
        result
    }

    fn validate_finished_frame(&mut self, frame: &ValidationFrame) -> ParseResult<()> {
        if !frame.declared {
            return Err(self
                .err_ctx(Error::well_formedness, "element type is not declared")
                .into());
        }
        // Route the content-model lookup through the element-model index so the end-tag check
        // stays independent of the number of declared element types, matching the start-tag path.
        let accepts = {
            let Self {
                element_models,
                tables,
                dtd_work_remaining,
                ..
            } = self;
            tables
                .element_models
                .find(element_models, frame.name, |(n, _, _)| *n)
                .map(|i| {
                    element_models[i]
                        .1
                        .accepts(&frame.children, dtd_work_remaining)
                })
                .transpose()
                .map_err(|()| self.err_ctx(Error::resource_limit, "DTD work limit exceeded"))?
        };
        if accepts == Some(false) {
            return Err(self
                .err_ctx(
                    Error::well_formedness,
                    "element content does not match its declared content model",
                )
                .into());
        }
        Ok(())
    }

    /// Reject character data that the current element's content model does not permit
    /// (element content allows only whitespace; `EMPTY` allows nothing).
    ///
    /// `from_reference` is set when `raw` is the replacement text of a reference: NEL (U+0085)
    /// and LSEP (U+2028) delivered via a character reference are character data, not line
    /// endings (§4.4.2 — references bypass end-of-line normalization), so they do not count as
    /// ignorable whitespace in element content (W3C ibm-1-1-valid-P46-ibm46i01/i02).
    pub(super) fn validate_text(&self, raw: &str, from_reference: bool) -> ParseResult<()> {
        if let Some(frame) = self.validation_stack.last() {
            let non_ws = raw.chars().any(|c| {
                !(chars::is_whitespace(c)
                    || (!from_reference && self.doc_is_11 && is_xml11_line_ending(c)))
            });
            if frame.is_empty && !raw.is_empty() {
                return Err(self
                    .err_ctx(Error::well_formedness, "character data in an EMPTY element")
                    .into());
            }
            if !frame.allows_text && non_ws {
                return Err(self
                    .err_ctx(
                        Error::well_formedness,
                        "character data not allowed in element content",
                    )
                    .into());
            }
            // Standalone Document Declaration VC (§2.9): whitespace directly within element
            // content whose element type was declared in the external subset must not appear
            // in a `standalone="yes"` document.
            if frame.external_element_content && self.standalone && !raw.is_empty() {
                return Err(self
                    .err_ctx(
                        Error::well_formedness,
                        "white space in externally-declared element content in a standalone document",
                    )
                    .into());
            }
        }
        Ok(())
    }

    /// Attribute validity constraints: required-attribute presence, `#FIXED` values,
    /// declared-attribute requirement, enumerated/notation membership, and `ID`/`IDREF`/
    /// `ENTITY` integrity (the latter collected for a document-end check).
    #[expect(
        clippy::too_many_lines,
        reason = "attribute DTD validation checks required, fixed, declared, and ID/IDREF rules in one pass"
    )]
    fn validate_attributes(&mut self, elem: Atom, attributes: &[Attribute<'_>]) -> ParseResult<()> {
        // Gather this element's declarations in declaration order. The index keeps validation
        // proportional to this element's declarations; small tables are scanned directly to
        // avoid allocation.
        let mut positions: SmallVec<[usize; 8]> = SmallVec::new();
        if
        // #[gamma::skip(cond.always_false, relational.gt_to_ge, tag = "equivalent", reason = "These mutations only choose an equivalent linear/indexed validation path, recycle child storage, or pop zero namespace bindings. All actual name/value/content checks and ID recording remain in the general path. Campaign: 85a812f943f2.")]
        self.att_decls.len() > LINEAR_SCAN_LIMIT {
            let Self {
                att_decls,
                tables,
                interner,
                ..
            } = self;
            let elem_full = interner.resolve(elem);
            let entry = tables
                .att_decls
                .get(att_decls, elem_full)
                .expect("attribute declaration index is active above the linear scan limit");
            positions.extend_from_slice(&entry.all);
        } else {
            positions.extend(
                self.att_decls
                    .iter()
                    .enumerate()
                    .filter(|(_, d)| d.element_qname == elem)
                    .map(|(i, _)| i),
            );
        }
        if let Some(result) = self.validate_attributes_in_declaration_order(&positions, attributes)
        {
            return result;
        }
        // Walk required and fixed constraints in declaration order for deterministic errors.
        {
            // #[gamma::skip(relational.gt_to_ge, tag = "timeout", reason = "Shifting the linear-scan crossover threshold for attribute validation timed out during mutation testing.")]
            // #[gamma::skip(relational.gt_to_lt, tag = "equivalent", reason = "Choosing the indexed attribute map or linear scan returns the same first-matching attribute for every declaration.")]
            let many_positions = positions.len() > LINEAR_SCAN_LIMIT;
            let attr_index =
                // #[gamma::skip(logical.and_remove_left, logical.and_remove_right, logical.and_to_or, relational.gt_to_ge, relational.gt_to_lt, tag = "equivalent", reason = "The attribute lookup map and the linear scan return the exact same first matching attribute for every declaration.")]
                (many_positions && attributes.len() > LINEAR_SCAN_LIMIT).then(|| {
                    let mut map = crate::reader::secure_collections::map_with_capacity::<
                        Cow<'_, str>,
                        usize,
                    >(
                        // #[gamma::skip(expr.decrement, expr.increment, tag = "equivalent", reason = "attributes.len() > LINEAR_SCAN_LIMIT (>= 17) here, so subtracting or adding one changes only initial map capacity.")]
                        attributes.len(),
                    );
                    for (idx, attr) in attributes.iter().enumerate() {
                        let key = match attr.name.prefix {
                            None => Cow::Borrowed(self.interner.resolve(attr.name.local)),
                            Some(_) => Cow::Owned(self.qname_to_string(attr.name)),
                        };
                        let _ = map.entry(key).or_insert(idx);
                    }
                    map
                });
            for &pos in &positions {
                let decl = &self.att_decls[pos];
                let present = match &attr_index {
                    Some(map) => map
                        .get(decl.attribute_full.as_ref())
                        .map(|&idx| &attributes[idx]),
                    None => attributes
                        .iter()
                        .find(|a| self.qname_matches(a.name, decl.attribute_full.as_ref())),
                };
                match present {
                    None => {
                        if decl.required {
                            return Err(self
                                .err_ctx(Error::well_formedness, "required attribute is missing")
                                .into());
                        }
                    }
                    Some(attr) => {
                        if decl.fixed
                            && let Some(fixed) = &decl.value
                            && attr.value.as_str() != fixed.as_ref()
                        {
                            return Err(self
                                .err_ctx(
                                    Error::well_formedness,
                                    "attribute does not match its #FIXED value",
                                )
                                .into());
                        }
                    }
                }
            }
        }
        // Per-attribute type checks and undeclared-attribute rejection.
        for attr in attributes {
            // Every attribute — including namespace declarations (xmlns, xmlns:*) and xml:space/
            // xml:lang — must be declared in the DTD to satisfy the Attribute Value Type validity
            // constraint (W3C inv-required01/02, hst-bh-005/006). The first declaration binds
            // (XML §3.3), which the index's `find` and the small-table scan both honour.
            // More than `LINEAR_SCAN_LIMIT` positions implies as many declarations overall, so
            // `elem_full` is present whenever the index is worth consulting.
            let decl_index = if
            // #[gamma::skip(cond.always_false, cond.always_true, cond.negate, logical.and_remove_left, logical.and_remove_right, logical.and_to_or, tag = "equivalent", reason = "AttDeclIndex::find falls back to a linear scan for small tables and returns the same first-binding declaration index as scanning positions.")]
            (
                    // #[gamma::skip(relational.gt_to_ge, relational.gt_to_lt, tag = "equivalent", reason = "AttDeclIndex::find and the linear positions scan return the same first-binding declaration index for every table size.")]
                    self.att_decls.len() > LINEAR_SCAN_LIMIT
                )
                &&
                // #[gamma::skip(relational.gt_to_ge, tag = "equivalent", reason = "Dec10:207de12bb3a8 Indexed, linear, and declaration-order validation perform the same first-binding attribute checks. Declining the ordered shortcut erases its closure rather than executing checks twice; the fallback retains fixed/type/ID validation and its declaration order for the same-position case.")]
                // #[gamma::skip(relational.gt_to_lt, tag = "equivalent", reason = "Dec10:a8cb31ecb6c6 Indexed, linear, and declaration-order validation perform the same first-binding attribute checks. Declining the ordered shortcut erases its closure rather than executing checks twice; the fallback retains fixed/type/ID validation and its declaration order for the same-position case.")]
                positions.len() > LINEAR_SCAN_LIMIT
            {
                let owned_name = attr.name.prefix.map(|_| self.qname_to_string(attr.name));
                let Self {
                    att_decls,
                    tables,
                    interner,
                    ..
                } = self;
                let name = owned_name
                    .as_deref()
                    .unwrap_or_else(|| interner.resolve(attr.name.local));
                tables
                    .att_decls
                    .find(att_decls, interner.resolve(elem), name)
            } else {
                positions.iter().copied().find(|&position| {
                    self.qname_matches(attr.name, self.att_decls[position].attribute_full.as_ref())
                })
            };
            let Some(decl_index) = decl_index else {
                return Err(self
                    .err_ctx(Error::well_formedness, "attribute is not declared")
                    .into());
            };
            self.validate_declared_attribute_value(decl_index, attr.value.as_str())?;
        }
        Ok(())
    }

    /// Validate attributes when each declaration has a same-position attribute.
    ///
    /// Defaults preserve declaration order, so this detects the large all-defaults case before
    /// the general validation path would repeatedly scan all attributes for each declaration.
    #[inline]
    // #[gamma::skip(fn_value.none, tag = "equivalent", reason = "These mutations only choose an equivalent linear/indexed validation path, recycle child storage, or pop zero namespace bindings. All actual name/value/content checks and ID recording remain in the general path. Campaign: ad000f2fa3f2.")]
    fn validate_attributes_in_declaration_order(
        &mut self,
        positions: &[usize],
        attributes: &[Attribute<'_>],
    ) -> Option<ParseResult<()>> {
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Dec10:3f162446a0dd Indexed, linear, and declaration-order validation perform the same first-binding attribute checks. Declining the ordered shortcut erases its closure rather than executing checks twice; the fallback retains fixed/type/ID validation and its declaration order for the same-position case.")]
        positions.len() != attributes.len()
            || !positions
                .iter()
                .zip(attributes)
                .all(|(&position, attribute)| {
                    self.qname_matches(
                        attribute.name,
                        self.att_decls[position].attribute_full.as_ref(),
                    )
                })
        {
            return None;
        }
        // #[gamma::skip(option.some_to_none, tag = "equivalent", reason = "Dec10:7ba41eb397ba Indexed, linear, and declaration-order validation perform the same first-binding attribute checks. Declining the ordered shortcut erases its closure rather than executing checks twice; the fallback retains fixed/type/ID validation and its declaration order for the same-position case.")]
        Some((|| {
            for (&position, attribute) in positions.iter().zip(attributes) {
                let decl = &self.att_decls[position];
                if decl.fixed
                    && let Some(fixed) = &decl.value
                    && attribute.value.as_str() != fixed.as_ref()
                {
                    return Err(self
                        .err_ctx(
                            Error::well_formedness,
                            "attribute does not match its #FIXED value",
                        )
                        .into());
                }
                self.validate_declared_attribute_value(position, attribute.value.as_str())?;
            }
            Ok(())
        })())
    }

    /// Validate one attribute value against its declared type, collecting `ID`/`IDREF`
    /// tokens for the document-end integrity checks. The declaration is addressed by its position
    /// in `att_decls` so the value can be checked without cloning the declaration out of the
    /// table; `att_type` is read through a scoped borrow disjoint from the mutated ID/IDREF stores.
    #[expect(
        clippy::too_many_lines,
        reason = "one match arm per DTD attribute type keeps the per-type validity checks together"
    )]
    fn validate_declared_attribute_value(
        &mut self,
        decl_index: usize,
        value: &str,
    ) -> ParseResult<()> {
        let decl = &self.att_decls[decl_index];
        debug_assert_eq!(
            decl.tokenized,
            decl.att_type != "CDATA",
            "only CDATA attribute types are untokenized"
        );
        // `CDATA`, the only untokenized type, places no constraint on the value.
        if !decl.tokenized {
            return Ok(());
        }
        let ty = decl.att_type.as_ref();
        match ty {
            "ID" => {
                if !chars::is_valid_name(value)
                    || (self.options.namespaces() && value.contains(':'))
                {
                    return Err(self
                        .err_ctx(Error::well_formedness, "ID value is not a valid name")
                        .into());
                }
                let id = self.interner.try_intern(value)?;
                if !self.insert_declared_id(id) {
                    return Err(self
                        .err_ctx(Error::well_formedness, "duplicate ID value")
                        .into());
                }
            }
            "IDREF" => {
                // An IDREF is a single Name; under Namespaces it must be an NCName (no colon).
                if !chars::is_valid_name(value)
                    || (self.options.namespaces() && value.contains(':'))
                {
                    return Err(self
                        .err_ctx(Error::well_formedness, "IDREF value is not a valid name")
                        .into());
                }
                self.idrefs.push(self.interner.try_intern(value)?);
            }
            "IDREFS" => {
                let mut any = false;
                for token in value.split(' ').filter(|t| !t.is_empty()) {
                    any = true;
                    if !chars::is_valid_name(token)
                        || (self.options.namespaces() && token.contains(':'))
                    {
                        return Err(self
                            .err_ctx(Error::well_formedness, "IDREFS value is not a valid name")
                            .into());
                    }
                    self.idrefs.push(self.interner.try_intern(token)?);
                }
                // IDREFS ::= IDREF (S IDREF)* — at least one reference (W3C o-p06fail1).
                if !any {
                    return Err(self
                        .err_ctx(Error::well_formedness, "IDREFS value is empty")
                        .into());
                }
            }
            "ENTITY" => {
                if !self
                    .unparsed_entities
                    .iter()
                    .any(|(n, _)| n.as_ref() == value)
                {
                    return Err(self
                        .err_ctx(
                            Error::well_formedness,
                            "ENTITY attribute references an undeclared unparsed entity",
                        )
                        .into());
                }
            }
            "ENTITIES" => {
                let mut any = false;
                for token in value.split(' ').filter(|t| !t.is_empty()) {
                    any = true;
                    if !self.is_unparsed_entity(token) {
                        return Err(self
                            .err_ctx(
                                Error::well_formedness,
                                "ENTITIES attribute references an undeclared unparsed entity",
                            )
                            .into());
                    }
                }
                if !any {
                    return Err(self
                        .err_ctx(Error::well_formedness, "ENTITIES value is empty")
                        .into());
                }
            }
            "NMTOKEN" => {
                // Name Token VC: an NMTOKEN value must be a non-empty sequence of NameChars.
                // After attribute-value normalization the only white space is #x20 (leading and
                // trailing #x20 are stripped for tokenized types); a surviving tab/CR/LF/NEL came
                // from a direct character reference and is not a NameChar, so the value is invalid
                // (W3C attr05; errata E20 requires #x20 separation, rmt-e2e-20).
                let v = value.trim_matches(' ');
                if v.is_empty() || !v.chars().all(chars::is_name_char) {
                    return Err(self
                        .err_ctx(
                            Error::well_formedness,
                            "NMTOKEN attribute value is not a valid name token",
                        )
                        .into());
                }
            }
            "NMTOKENS" => {
                // Name Token VC: each token must be a valid NMTOKEN and there must be at least
                // one. Tokens are separated by #x20 only: literal white space normalizes to #x20,
                // while a tab/CR/LF from a direct character reference stays literal and is not a
                // valid separator (errata E20, W3C rmt-e2e-20; rmt-034/035 use a CR delivered
                // through an entity reference, which normalizes to #x20 and stays valid).
                let mut any = false;
                for token in value.split(' ').filter(|t| !t.is_empty()) {
                    any = true;
                    if !token.chars().all(chars::is_name_char) {
                        return Err(self
                            .err_ctx(
                                Error::well_formedness,
                                "NMTOKENS attribute value is not a valid name token",
                            )
                            .into());
                    }
                }
                if !any {
                    return Err(self
                        .err_ctx(Error::well_formedness, "NMTOKENS attribute value is empty")
                        .into());
                }
            }
            // The DTD parser accepts no other tokenized type than an enumeration or a NOTATION group.
            _ => {
                debug_assert!(ty.starts_with('(') || ty.starts_with("NOTATION"));
                let group = ty.trim_start_matches("NOTATION");
                let allowed = group
                    .trim()
                    .trim_start_matches('(')
                    .trim_end_matches(')')
                    .split('|')
                    .map(str::trim)
                    .any(|t| t == value);
                if !allowed {
                    return Err(self
                        .err_ctx(
                            Error::well_formedness,
                            "attribute value is not an allowed enumeration token",
                        )
                        .into());
                }
            }
        }
        Ok(())
    }

    /// Test-only shim so unit tests can exercise the per-type validity logic with a standalone
    /// [`AttDecl`] that is not part of the parser's `att_decls` table. It temporarily parks the
    /// declaration in the table, delegates to the index-addressed path, then restores the table.
    #[cfg(test)]
    pub(super) fn validate_attribute_value(
        &mut self,
        decl: &AttDecl,
        value: &str,
    ) -> ParseResult<()> {
        let index = self.att_decls.len();
        self.att_decls.push(decl.clone());
        let result = self.validate_declared_attribute_value(index, value);
        self.att_decls.truncate(index);
        result
    }

    /// Document-end validity check: every `IDREF`/`IDREFS` value must match a declared `ID`.
    pub(super) fn validate_document_end(&self) -> ParseResult<()> {
        for idref in &self.idrefs {
            let declared = if
            // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "These mutations only choose an equivalent linear/indexed validation path, recycle child storage, or pop zero namespace bindings. All actual name/value/content checks and ID recording remain in the general path. Campaign: 96bb016755ef.")]
            self.ids_index_built {
                self.ids_index.contains(idref)
            } else {
                self.ids_declared.contains(idref)
            };
            if !declared {
                return Err(self
                    .err_ctx(
                        Error::well_formedness,
                        "IDREF does not match any declared ID",
                    )
                    .into());
            }
        }
        Ok(())
    }

    pub(super) fn insert_declared_id(&mut self, id: Atom) -> bool {
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Linear ID membership and the complete maintained set agree. Earlier or repeated construction/rebuild changes only lookup strategy; truncate at or beyond the old length retains precisely the same IDs. Campaign: 8ee3425e68ae.")]
        self.ids_index_built {
            if !self.ids_index.insert(id) {
                return false;
            }
            self.ids_declared.push(id);
            return true;
        }

        if self.ids_declared.contains(&id) {
            return false;
        }
        self.ids_declared.push(id);
        if
        // #[gamma::skip(cond.always_true, cond.negate, relational.gt_to_ge, relational.gt_to_lt, tag = "equivalent", reason = "Linear ID membership and the complete maintained set agree. Earlier or repeated construction/rebuild changes only lookup strategy; truncate at or beyond the old length retains precisely the same IDs. Campaign: 6db118f800ca 899e80e42afe de8f88b7e29d 49d4b2927e2c.")]
        self.ids_declared.len() > LINEAR_SCAN_LIMIT {
            self.ids_index.extend(self.ids_declared.iter().copied());
            self.ids_index_built = true;
        }
        true
    }

    pub(super) fn truncate_declared_ids(&mut self, len: usize) {
        if
        // #[gamma::skip(cond.always_false, relational.ge_to_gt, tag = "equivalent", reason = "Linear ID membership and the complete maintained set agree. Earlier or repeated construction/rebuild changes only lookup strategy; truncate at or beyond the old length retains precisely the same IDs. Campaign: 9f07c9a4719c 482ffcd595b7.")]
        len >= self.ids_declared.len() {
            return;
        }
        self.ids_declared.truncate(len);
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Linear ID membership and the complete maintained set agree. Earlier or repeated construction/rebuild changes only lookup strategy; truncate at or beyond the old length retains precisely the same IDs. Campaign: d63ff434b7a0.")]
        self.ids_index_built {
            self.ids_index.clear();
            if
            // #[gamma::skip(relational.gt_to_ge, tag = "equivalent", reason = "Linear ID membership and the complete maintained set agree. Earlier or repeated construction/rebuild changes only lookup strategy; truncate at or beyond the old length retains precisely the same IDs. Campaign: 66baf57775fc.")]
            len > LINEAR_SCAN_LIMIT {
                self.ids_index.extend(self.ids_declared.iter().copied());
            } else {
                self.ids_index_built = false;
            }
        }
    }

    /// The literal name of `attr`, if it was borrowed straight from the input rather than
    /// synthesized.
    ///
    /// Used to seed the WFC Unique Att Spec indexed set from `raw_attrs` before defaults are
    /// appended: at that point every entry in `raw_attrs` is input-backed, while atom-backed
    /// defaults are only pushed afterward by `apply_default_raw_attrs`.
    pub(super) fn borrowed_full_name<'b>(attr: &RawAttr<'b>) -> Option<&'b str> {
        match attr {
            RawAttr::Input { full, .. } => Some(full),
            RawAttr::Default { .. } => None,
        }
    }

    fn is_namespace_declaration(attr: &RawAttr<'_>) -> bool {
        match attr {
            RawAttr::Input {
                namespace_declaration,
                ..
            } => *namespace_declaration,
            RawAttr::Default { prefix, local, .. } => {
                *prefix == Some(Atom::XMLNS) || (prefix.is_none() && *local == Atom::XMLNS)
            }
        }
    }

    #[expect(
        clippy::inline_always,
        reason = "forward the event return place into the simple-tag parser"
    )]
    #[inline(always)]
    pub(super) fn parse_start_tag<'b>(
        &mut self,
        input: &'b str,
        complete: bool,
    ) -> ParseResult<XmlEvent<'b>> {
        self.parse_start_tag_reusing(input, complete, Vec::new(), Vec::new())
    }

    #[expect(
        clippy::inline_always,
        clippy::too_many_lines,
        reason = "avoid materializing intermediate decoded events for simple tags, keeping the one- and two-attribute cases together"
    )]
    #[inline(always)]
    fn parse_simple_unprefixed_attributes<'b>(
        &mut self,
        input: &'b str,
        raw_name: &str,
        has_colon: bool,
        attributes: &mut Vec<Attribute<'b>>,
        declared: &mut Vec<NamespaceBinding>,
    ) -> ParseResult<Option<XmlEvent<'b>>> {
        let bytes = input.as_bytes();
        let mut cursor = self.pos;
        if
        // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "The caller is immediately after read_name: without whitespace the next byte cannot begin another name, so the attribute scan still declines; the independent zero-attribute limit remains enforced.")]
        !bytes
            .get(cursor)
            .is_some_and(|byte| matches!(byte, b' ' | b'\t' | b'\r' | b'\n'))
            || self.options.max_attributes_per_element() == 0
        {
            return Ok(None);
        }
        // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "The immediately following while loop consumes the same leading ASCII whitespace byte.")]
        cursor +=
            // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "Advancing by zero lets the immediately following while loop consume the same leading ASCII whitespace byte.")]
            1;
        while bytes
            .get(cursor)
            .is_some_and(|byte| matches!(byte, b' ' | b'\t' | b'\r' | b'\n'))
        {
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The initial attribute whitespace loop must consume its current byte.")]
            cursor +=
                // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "A zero whitespace stride repeats the same attribute byte indefinitely.")]
                1;
        }
        if has_colon {
            return self.parse_simple_qualified_attributes(
                input, raw_name, cursor, true, attributes, declared,
            );
        }
        if self.attribute_shapes.is_some()
            && let Some(parsed) =
                self.parse_shaped_attributes(input, raw_name, cursor, attributes, declared)
        {
            return parsed;
        }
        let first_attribute = cursor;
        let Some((full, value, after_value)) = self.scan_simple_unprefixed_attribute(input, cursor)
        else {
            return self.parse_qualified_after_decline(
                input,
                raw_name,
                first_attribute,
                cursor,
                attributes,
                declared,
            );
        };
        cursor = after_value;
        let whitespace_start = cursor;
        while
        // #[gamma::skip(cond.negate, tag = "timeout", reason = "Negating the whitespace guard enters at an exhausted cursor and repeats a non-whitespace suffix.")]
        bytes
            .get(cursor)
            .is_some_and(|byte| matches!(byte, b' ' | b'\t' | b'\r' | b'\n'))
        {
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Whitespace after the first attribute must be consumed before scanning another token.")]
            cursor +=
                // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "A zero stride never leaves whitespace after the first attribute.")]
                1;
        }
        let empty = match bytes.get(cursor..) {
            Some([b'>', ..]) => Some(false),
            Some([b'/', b'>', ..]) => Some(true),
            _ => None,
        };
        if let Some(empty) = empty {
            self.pos = cursor + if empty { 2 } else { 1 };
            let attr_local = self.interner.try_intern(full)?;
            let attribute = Attribute {
                name: QName::local(attr_local),
                expanded: ExpandedName::no_namespace(attr_local),
                value: XmlText::Borrowed(value),
            };
            if
            // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "The caller supplies an empty attribute vector; push and replacing it with a singleton produce the same one attribute.")]
            attributes.capacity() ==
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "The caller supplies an empty vector; this sentinel selects allocation strategy without changing the singleton result.")]
                0
            {
                *attributes = Vec::from([attribute]);
            } else {
                attributes.push(attribute);
            }
            return self
                .finish_simple_start_tag(raw_name, attributes, declared, empty)
                .map(Some);
        }
        if cursor == whitespace_start {
            return Ok(None);
        }
        if self.options.max_attributes_per_element() == 1 {
            self.pos = cursor;
            return Err(self
                .err_ctx(Error::resource_limit, "attribute count limit exceeded")
                .into());
        }
        let Some((second_name, second_value, after_value)) =
            self.scan_simple_unprefixed_attribute(input, cursor)
        else {
            return self.parse_qualified_after_decline(
                input,
                raw_name,
                first_attribute,
                cursor,
                attributes,
                declared,
            );
        };
        cursor = after_value;
        if second_name == full {
            self.pos = cursor;
            return Err(self.err_ctx(Error::duplicate_attribute, second_name).into());
        }
        let whitespace_start = cursor;
        while
        // #[gamma::skip(cond.negate, tag = "timeout", reason = "Negating the whitespace guard enters at an exhausted cursor and loses forward progress.")]
        bytes
            .get(cursor)
            .is_some_and(|byte| matches!(byte, b' ' | b'\t' | b'\r' | b'\n'))
        {
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Whitespace after the second attribute must be consumed before scanning another token.")]
            cursor +=
                // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "A zero stride never leaves whitespace after the second attribute.")]
                1;
        }
        let first_two = [(full, value), (second_name, second_value)];
        let empty = match bytes.get(cursor..) {
            Some([b'>', ..]) => Some(false),
            Some([b'/', b'>', ..]) => Some(true),
            _ => None,
        };
        if let Some(empty) = empty {
            self.pos = cursor + if empty { 2 } else { 1 };
            self.append_simple_attributes(&first_two, attributes)?;
            return self
                .finish_simple_start_tag(raw_name, attributes, declared, empty)
                .map(Some);
        }
        if cursor == whitespace_start {
            return Ok(None);
        }
        self.parse_remaining_simple_attributes(
            input, raw_name, cursor, first_two, attributes, declared,
        )
    }

    #[expect(
        clippy::inline_always,
        reason = "measured attribute scanner shared by the single and multi-attribute paths"
    )]
    #[inline(always)]
    fn scan_simple_unprefixed_attribute<'b>(
        &self,
        input: &'b str,
        mut cursor: usize,
    ) -> Option<(&'b str, &'b str, usize)> {
        let bytes = input.as_bytes();
        let name_start = cursor;
        if !bytes
            .get(cursor)
            .is_some_and(|&byte| chars::is_ascii_name_start(byte) && byte != b':')
        {
            return if
            // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "The scalar fallback rejects the same invalid ASCII name starts and accepts the same Unicode name starts; routing an invalid ASCII start there changes no scan result.")]
            bytes
                .get(
                    // #[gamma::skip(expr.increment, tag = "equivalent", reason = "A non-ASCII first scalar has a non-ASCII continuation byte; any invalid ASCII start still fails scalar validation if this lookahead routes it there.")]
                    cursor,
                )
                .is_some_and(|&byte|
                // #[gamma::skip(relational.ge_to_gt, tag = "equivalent", reason = "0x80 cannot begin a scalar in valid UTF-8; the threshold change selects the same fallback.")]
                byte >=
                // #[gamma::skip(literal.int_decrement, literal.int_increment, literal.int_to_one, literal.int_to_zero, tag = "equivalent", reason = "These thresholds only route additional invalid ASCII starts to the scalar fallback, which rejects them identically; UTF-8 cannot begin with 0x80.")]
                0x80)
            {
                self.scan_non_ascii_attribute(input, name_start)
            } else {
                None
            };
        }
        // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "The first ASCII byte is already a valid NCName start; the immediately following ASCII NCName run consumes it too if this shortcut is removed.")]
        cursor +=
            // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "A zero initial stride lets the following ASCII NCName run consume the already-validated first byte with the same final cursor.")]
            1;
        while bytes
            .get(cursor)
            .is_some_and(|&byte| chars::NCNAME_CHAR_ASCII[byte as usize])
        {
            // #[gamma::skip(stmt.delete_assign, literal.int_decrement, tag = "timeout", reason = "Failing to advance cursor while scanning ASCII NCName characters loops indefinitely.")]
            cursor += 1;
        }
        let full = &input[name_start..cursor];
        if full == "xmlns" || full.len() > self.options.max_name_len() {
            return None;
        }
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Declining the immediate '=' shortcut runs zero iterations of the whitespace loop and calls the exact same scan_simple_attribute_value.")]
        bytes.get(
            // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "cursor - 1 is the last ASCII NCName byte of full, never b'=', so this always falls through to the identical post-whitespace scan.")]
            cursor,
        ) ==
            // #[gamma::skip(option.some_to_none, tag = "equivalent", reason = "Matching None declines the immediate '=' shortcut and falls through to the identical post-whitespace scan.")]
            Some(&b'=')
        {
            let (value, after_value) = self.scan_simple_attribute_value(input, cursor + 1)?;
            return Some((full, value, after_value));
        }
        let name_end = cursor;
        while
        // #[gamma::skip(cond.negate, tag = "timeout", reason = "Negating the attribute-whitespace loop condition loops indefinitely.")]
        bytes
            .get(cursor)
            .is_some_and(|byte| matches!(byte, b' ' | b'\t' | b'\r' | b'\n'))
        {
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The attribute whitespace scanner must consume each separator.")]
            cursor +=
                // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "A zero whitespace stride leaves this attribute cursor stationary.")]
                1;
        }
        if bytes.get(cursor) != Some(&b'=') {
            // A name that goes on past its ASCII run takes the out-of-line scan.
            // #[gamma::skip(literal.int_decrement, literal.int_increment, literal.int_to_one, literal.int_to_zero, tag = "equivalent", reason = "The only integer literal in this fallback return is the Unicode lookahead threshold; changing it only routes rejected suffixes through the same exact NCName and equals checks.")]
            return if
            // #[gamma::skip(cond.always_true, logical.and_remove_left, logical.and_remove_right, logical.and_to_or, tag = "equivalent", reason = "Broader routing only rescans the same NCName and required equals; invalid ASCII suffixes still fail and Unicode suffixes are scanned identically.")]
            cursor == name_end
                && bytes
                    .get(
                        // #[gamma::skip(expr.increment, tag = "equivalent", reason = "A Unicode suffix has a non-ASCII continuation byte; broader fallback routing still validates the same full name and equals.")]
                        cursor,
                    )
                    .is_some_and(|&byte|
                    // #[gamma::skip(relational.ge_to_gt, tag = "equivalent", reason = "Byte 0x80 cannot occur at a valid UTF-8 character boundary, so the altered ASCII/Unicode threshold cannot classify a different input character. Campaign: c3d10ff9a9a0.")]
                    byte >= 0x80)
            {
                self.scan_non_ascii_attribute(input, name_start)
            } else {
                None
            };
        }
        let (value, after_value) = self.scan_simple_attribute_value(input, cursor + 1)?;
        Some((full, value, after_value))
    }

    /// [`Self::scan_simple_unprefixed_attribute`] for a name that is not all ASCII.
    #[cold]
    #[inline(never)]
    fn scan_non_ascii_attribute<'b>(
        &self,
        input: &'b str,
        name_start: usize,
    ) -> Option<(&'b str, &'b str, usize)> {
        let first =
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Both callers established a first name byte before routing to this scalar fallback; next cannot be None.")]
            input[name_start..].chars().next()?;
        if
        // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "The caller admitted either a non-ASCII first scalar or an already-valid non-colon ASCII start; first cannot be colon.")]
        first ==
                // #[gamma::skip(literal.char_to_nul, tag = "equivalent", reason = "The caller admitted a non-ASCII scalar or valid non-colon ASCII name start; first can be neither colon nor NUL.")]
                ':'
            || !chars::is_name_start(first)
        {
            return None;
        }
        let mut cursor = ncname_end(input, name_start + first.len_utf8());
        let full = &input[name_start..cursor];
        if full.len() > self.options.max_name_len() {
            return None;
        }
        let bytes = input.as_bytes();
        while bytes
            .get(cursor)
            .is_some_and(|byte| matches!(byte, b' ' | b'\t' | b'\r' | b'\n'))
        {
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The non-ASCII attribute whitespace scanner must consume each separator.")]
            cursor +=
                // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "A zero whitespace stride leaves this attribute cursor stationary.")]
                1;
        }
        if bytes.get(cursor) != Some(&b'=') {
            return None;
        }
        let (value, after_value) = self.scan_simple_attribute_value(input, cursor + 1)?;
        Some((full, value, after_value))
    }

    /// Scan the quoted value that follows the `=` of a simple attribute at `cursor`, returning it
    /// and the offset after its closing quote.
    #[expect(
        clippy::inline_always,
        reason = "measured value scanner shared by the ASCII and non-ASCII name scans"
    )]
    #[inline(always)]
    fn scan_simple_attribute_value<'b>(
        &self,
        input: &'b str,
        cursor: usize,
    ) -> Option<(&'b str, usize)> {
        read_simple_attribute_value(input, cursor, self.doc_is_11, self.options.max_text_len())
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one loop scans, interns, and checks the remaining attributes so the hot path keeps its state in locals"
    )]
    fn parse_remaining_simple_attributes<'b>(
        &mut self,
        input: &'b str,
        raw_name: &str,
        mut cursor: usize,
        first_two: [(&'b str, &'b str); 2],
        attributes: &mut Vec<Attribute<'b>>,
        declared: &mut Vec<NamespaceBinding>,
    ) -> ParseResult<Option<XmlEvent<'b>>> {
        let bytes = input.as_bytes();
        // Names are interned as they are scanned so duplicates compare as atoms. A capacity
        // failure declines to the general parser, which reports duplicates before capacity.
        let mut raw_attributes: SmallVec<[(Atom, &'b str); 16]> = SmallVec::new();
        // A 256-bit filter over atom indices: a clear bit proves the name is new, so the exact
        // check below only runs on a filter hit.
        let mut filter = [
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "An extra filter bit only invokes the exact duplicate check; it never proves an attribute duplicate.")]
            0_u64; 4];
        for (full, value) in first_two {
            let Ok(atom) = self.interner.try_intern(full) else {
                self.decline_simple_attributes(raw_name);
                return Ok(None);
            };
            let (word, bit) = attribute_filter_slot(atom);
            filter[word] |= bit;
            raw_attributes.push((atom, value));
        }
        // The leading names whose bits are set in `attribute_bitmap`; every exit clears them.
        let mut marked = 0;
        let end = loop {
            if raw_attributes.len() >= self.options.max_attributes_per_element() {
                break SimpleAttributesEnd::TooManyAttributes;
            }
            let Some((full, value, after_value)) =
                self.scan_simple_unprefixed_attribute(input, cursor)
            else {
                break SimpleAttributesEnd::Decline;
            };
            cursor = after_value;
            let Ok(atom) = self.interner.try_intern(full) else {
                break SimpleAttributesEnd::Decline;
            };
            let (word, bit) = attribute_filter_slot(atom);
            let duplicate =
                // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "The filter only skips exact duplicate comparisons; running the exact check on every name changes no result.")]
                (
                    // #[gamma::skip(bitwise.and_to_or, tag = "equivalent", reason = "OR adds filter hits; the following exact atom comparison still decides duplicates.")]
                    filter[word] & bit
                ) != 0
                && if
                    // #[gamma::skip(cond.always_true, cond.always_false, cond.negate, relational.gt_to_ge, relational.gt_to_lt, tag = "equivalent", reason = "Bitmap membership and linear atom equality recognize the identical previously scanned names.")]
                    raw_attributes.len() > LINEAR_SCAN_LIMIT {
                    let bitmap = &mut self.attribute_bitmap;
                    for &(name, _) in &raw_attributes[marked..] {
                        let (word, bit) = attribute_bitmap_slot(name);
                        if
                            // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Resizing again to the same sufficient interner-based capacity preserves all existing bitmap bits.")]
                            word >= bitmap.len() {
                            bitmap.resize(
                                // #[gamma::skip(iter.max_to_min, tag = "equivalent", reason = "The current atom belongs to this interner, so both estimates are at least word + 1; the smaller allocation still holds the current bit.")]
                                self.interner.len().div_ceil(
                                // #[gamma::skip(literal.int_decrement, literal.int_to_one, literal.int_increment, tag = "equivalent", reason = "The unchanged max(word + 1) guarantees room for the current bit; these divisors only change spare bitmap capacity.")]
                                64).max(
                                // #[gamma::skip(arith.add_to_mul, expr.decrement, expr.increment, tag = "equivalent", reason = "The interner-based bitmap length already includes every current atom, independently of max(word+1); increasing that bound or omitting output reservation changes capacity only. Campaign: 8a088987429b 57722b144929 a1d1eb0846ca.")]
                                word +
                                // #[gamma::skip(literal.int_decrement, literal.int_increment, tag = "equivalent", reason = "The interner-based bitmap length already includes every current atom, independently of max(word+1); increasing that bound or omitting output reservation changes capacity only. Campaign: c7604ddc9145 0a78d7b8968c.")]
                                1), 0);
                        }
                        bitmap[word] |= bit;
                    }
                    marked = raw_attributes.len();
                    let (word, bit) = attribute_bitmap_slot(atom);
                    bitmap.get(word).is_some_and(|&bits| bits & bit != 0)
                } else {
                    raw_attributes
                        .iter()
                        .any(|&(candidate, _)| candidate == atom)
                };
            if duplicate {
                break SimpleAttributesEnd::Duplicate(full);
            }
            filter[word] |= bit;
            raw_attributes.push((atom, value));
            let whitespace_start = cursor;
            while bytes
                .get(cursor)
                .is_some_and(|byte| matches!(byte, b' ' | b'\t' | b'\r' | b'\n'))
            {
                // #[gamma::skip(literal.int_decrement, stmt.delete_assign, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
                cursor += 1;
            }
            match bytes.get(cursor..) {
                Some([b'>', ..]) => {
                    cursor += 1;
                    break SimpleAttributesEnd::Tag { empty: false };
                }
                Some([b'/', b'>', ..]) => {
                    cursor += 2;
                    break SimpleAttributesEnd::Tag { empty: true };
                }
                _ if cursor == whitespace_start => break SimpleAttributesEnd::Decline,
                _ => {}
            }
        };
        for &(name, _) in &raw_attributes[..marked] {
            let (word, bit) = attribute_bitmap_slot(name);
            self.attribute_bitmap[word] &= !bit;
        }
        let empty = match end {
            SimpleAttributesEnd::Tag { empty } => empty,
            SimpleAttributesEnd::Decline => {
                self.decline_simple_attributes(raw_name);
                return Ok(None);
            }
            SimpleAttributesEnd::TooManyAttributes => {
                self.pos = cursor;
                return Err(self
                    .err_ctx(Error::resource_limit, "attribute count limit exceeded")
                    .into());
            }
            SimpleAttributesEnd::Duplicate(full) => {
                self.pos = cursor;
                return Err(self.err_ctx(Error::duplicate_attribute, full).into());
            }
        };
        self.pos = cursor;
        let interner = &self.interner;
        self.attribute_shapes
            .get_or_insert_default()
            .entry(raw_name)
            .record(
                raw_name,
                raw_attributes
                    .iter()
                    .map(|&(name, _)| (name, interner.resolve(name))),
            );
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "The interner-based bitmap length already includes every current atom, independently of max(word+1); increasing that bound or omitting output reservation changes capacity only. Campaign: 309cd2b20a17.")]
        attributes.reserve_exact(raw_attributes.len());
        attributes.extend(raw_attributes.iter().map(|&(name, value)| Attribute {
            name: QName::local(name),
            expanded: ExpandedName::no_namespace(name),
            value: XmlText::Borrowed(value),
        }));
        self.finish_simple_start_tag(raw_name, attributes, declared, empty)
            .map(Some)
    }

    /// Hand a tag with an unprefixed element name to the qualified single-pass parser when the
    /// unprefixed scan declined at an attribute, at `cursor`, that has a prefix or declares the
    /// default namespace. The tag's first attribute is at `first_attribute`.
    #[expect(
        clippy::inline_always,
        reason = "measured: an out-of-line router costs more on tags that it hands to the general parser"
    )]
    #[inline(always)]
    fn parse_qualified_after_decline<'b>(
        &mut self,
        input: &'b str,
        raw_name: &str,
        first_attribute: usize,
        cursor: usize,
        attributes: &mut Vec<Attribute<'b>>,
        declared: &mut Vec<NamespaceBinding>,
    ) -> ParseResult<Option<XmlEvent<'b>>> {
        let bytes = input.as_bytes();
        let run = scan::ascii_ncname_run(&bytes[cursor..]);
        if
        // #[gamma::skip(cond.always_true, logical.and_remove_left, logical.and_remove_right, logical.and_to_or, tag = "equivalent", reason = "Qualified/shape declines only select the same general attribute parser, and shape hits compare every attribute name. parse_shaped_attributes is called only after is_some. Unprefixed default resolution cannot fail, and validating raw_name interning repeats the already interned identical local name. Campaign: ec1ed028667a d0bba9280520 4c9913ee848e 6dc8c51f5a83.")]
        run !=
        // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Qualified/shape declines only select the same general attribute parser, and shape hits compare every attribute name. parse_shaped_attributes is called only after is_some. Unprefixed default resolution cannot fail, and validating raw_name interning repeats the already interned identical local name. Campaign: c9970611e9e2.")]
        0 && (bytes.get(cursor + run) == Some(&b':') || &bytes[cursor..cursor + run] == b"xmlns")
        {
            return self.parse_simple_qualified_attributes(
                input,
                raw_name,
                first_attribute,
                false,
                attributes,
                declared,
            );
        }
        Ok(None)
    }

    /// Whether the next tag of the prefixed element `raw_name` skips the qualified single-pass
    /// parser because a recent tag of that name declined.
    fn skips_declined_qualified(&mut self, raw_name: &str) -> bool {
        let Some(shapes) = self.attribute_shapes.as_deref_mut() else {
            return false;
        };
        let shape = shapes.entry(raw_name);
        // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "Qualified/shape declines only select the same general attribute parser, and shape hits compare every attribute name. parse_shaped_attributes is called only after is_some. Unprefixed default resolution cannot fail, and validating raw_name interning repeats the already interned identical local name. Campaign: b8419d45785c.")]
        shape.is_for(raw_name) && shape.skip_declined() == Some(true)
    }

    /// The single-pass parser for a start tag with a prefixed element or attribute name, or with
    /// a namespace declaration, from its first attribute name at `cursor`.
    ///
    /// Returns `None`, with the namespace scope and both vectors as they were, for any tag that the
    /// general parser must read: an error, a value that needs decoding, a non-ASCII attribute name,
    /// a reserved or empty namespace binding, or more than `QUALIFIED_ATTRIBUTE_LIMIT` attributes.
    /// The general parser then reports any error in its own order. A declined tag can scan up to
    /// `QUALIFIED_ATTRIBUTE_LIMIT` attributes first, so a decline also sends the next few tags of
    /// `raw_name` straight to the general parser. Only a prefixed `raw_name` sets
    /// `check_declined`, because the shape table already checked an unprefixed one, and a second
    /// check would cancel its retry.
    #[inline(never)]
    #[expect(
        clippy::too_many_lines,
        reason = "one pass scans, binds, resolves, and builds the attributes so the state stays in locals"
    )]
    fn parse_simple_qualified_attributes<'b>(
        &mut self,
        input: &'b str,
        raw_name: &str,
        mut cursor: usize,
        check_declined: bool,
        attributes: &mut Vec<Attribute<'b>>,
        declared: &mut Vec<NamespaceBinding>,
    ) -> ParseResult<Option<XmlEvent<'b>>> {
        if !self.options.namespaces() {
            return Ok(None);
        }
        if check_declined && self.skips_declined_qualified(raw_name) {
            return Ok(None);
        }
        let bytes = input.as_bytes();
        let limit = self
            .options
            .max_attributes_per_element()
            .min(QUALIFIED_ATTRIBUTE_LIMIT);
        let mut scanned: SmallVec<[QualifiedAttribute<'b>; QUALIFIED_ATTRIBUTE_LIMIT]> =
            SmallVec::new();
        let mut declaration_count = 0;
        let empty = loop {
            if scanned.len() >= limit {
                return Ok(self.decline_qualified_scan(raw_name));
            }
            let Some((attribute, after_value)) =
                self.scan_simple_qualified_attribute(input, cursor)
            else {
                return Ok(self.decline_qualified_scan(raw_name));
            };
            declaration_count += usize::from(attribute.declares_namespace());
            scanned.push(attribute);
            cursor = after_value;
            let whitespace_start = cursor;
            skip_ascii_whitespace(bytes, &mut cursor);
            match bytes.get(cursor..) {
                Some([b'>', ..]) => {
                    cursor += 1;
                    break
                        // #[gamma::skip(loop.break_value_default, tag = "equivalent", reason = "The bool default is false, exactly the existing non-empty-tag break value.")]
                        false;
                }
                Some([b'/', b'>', ..]) => {
                    cursor += 2;
                    break true;
                }
                _ if cursor == whitespace_start => {
                    return Ok(self.decline_qualified_scan(raw_name));
                }
                _ => {}
            }
        };
        let Some((element_prefix, element_local)) = self.split_name(raw_name) else {
            return Ok(self.decline_qualified_scan(raw_name));
        };
        let scope_start = self.ns_stack.len();
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "At zero declarations the body reserves zero and the filtered loop pushes nothing, exactly as skipping it.")]
        declaration_count != 0 {
            // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Namespace declaration preallocation does not change the independently pushed declarations.")]
            declared.reserve_exact(declaration_count);
            for attribute in &scanned {
                if !attribute.declares_namespace() {
                    continue;
                }
                let value = attribute.value;
                // The general parser reports a reserved namespace, and it reads the declarations
                // of the `xml` and `xmlns` prefixes and the unbinding of a prefix.
                let declined_prefix =
                    attribute.prefix_len != 0 && matches!(attribute.local(), "xml" | "xmlns");
                if declined_prefix
                    || value == XML_NS_URI
                    || value == XMLNS_NS_URI
                    || (attribute.prefix_len != 0 && value.is_empty())
                {
                    return Ok(self.decline_qualified(raw_name, scope_start, attributes, declared));
                }
                let binding = (|| -> Result<_> {
                    let prefix = if attribute.prefix_len == 0 {
                        None
                    } else {
                        Some(self.interner.try_intern(attribute.local())?)
                    };
                    Ok((prefix, self.interner.try_intern(value)?))
                })();
                let Ok((prefix, uri)) = binding else {
                    return Ok(self.decline_qualified(raw_name, scope_start, attributes, declared));
                };
                if declared.iter().any(|binding| binding.prefix == prefix) {
                    return Ok(self.decline_qualified(raw_name, scope_start, attributes, declared));
                }
                self.ns_push(prefix, uri);
                declared.push(NamespaceBinding { prefix, uri });
            }
        }
        let element = (|| -> Result<_> {
            let prefix = element_prefix
                .map(|prefix| self.interner.try_intern(prefix))
                .transpose()?;
            let local = self.interner.try_intern(element_local)?;
            let namespace = self.resolve_prefix(prefix)?;
            Ok((QName { prefix, local }, ExpandedName::new(namespace, local)))
        })();
        let Ok((name, expanded)) = element else {
            return Ok(self.decline_qualified(raw_name, scope_start, attributes, declared));
        };
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Attribute preallocation does not change the independently pushed attributes.")]
        attributes.reserve_exact(
            // #[gamma::skip(arith.sub_to_add, tag = "equivalent", reason = "Counting declarations as attributes only over-reserves capacity; iteration still excludes declarations.")]
            scanned.len() - declaration_count,
        );
        let mut has_explicit_xml_space =
            // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "An extra XML-space scan without an explicit xml:space attribute returns the inherited policy unchanged.")]
            false;
        for attribute in &scanned {
            if attribute.declares_namespace() {
                continue;
            }
            let resolved = (|| -> Result<_> {
                if attribute.prefix_len == 0 {
                    let local = self.interner.try_intern(attribute.full)?;
                    return Ok((QName::local(local), ExpandedName::no_namespace(local)));
                }
                let prefix = self.interner.try_intern(attribute.prefix())?;
                let local = self.interner.try_intern(attribute.local())?;
                let namespace = self.resolve_prefix(Some(prefix))?;
                Ok((
                    QName {
                        prefix: Some(prefix),
                        local,
                    },
                    ExpandedName::new(namespace, local),
                ))
            })();
            let Ok((attribute_name, attribute_expanded)) = resolved else {
                return Ok(self.decline_qualified(raw_name, scope_start, attributes, declared));
            };
            // Equal literal names have equal expanded names, and so do two prefixes that are bound
            // to one namespace.
            if attributes
                .iter()
                .any(|existing| existing.expanded == attribute_expanded)
            {
                return Ok(self.decline_qualified(raw_name, scope_start, attributes, declared));
            }
            has_explicit_xml_space |=
                // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "Other xml-prefixed attributes only trigger an extra scan; resolve_xml_space itself still selects xml:space and otherwise retains the inherited policy.")]
                attribute_name.prefix == Some(Atom::XML) && attribute.local() == "space";
            attributes.push(Attribute {
                name: attribute_name,
                expanded: attribute_expanded,
                value: XmlText::Borrowed(attribute.value),
            });
        }
        self.pos = cursor;
        self.depth += 1;
        if self.depth > self.options.max_depth() {
            return Err(self.err(Error::depth_limit_exceeded).into());
        }
        self.saw_root = true;
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Resolving XML-space with no explicit policy returns the inherited value, so unconditional resolution leaves state unchanged.")]
        has_explicit_xml_space {
            self.xml_space = self.resolve_xml_space(attributes);
        }
        if self.is_validating() {
            let full = self.interner.try_intern(raw_name)?;
            self.validate_element_start(full, attributes)?;
        }
        self.open.push(OpenElem {
            name,
            expanded,
            ns_count: self.ns_stack.len() - scope_start,
            xml_space: self.xml_space,
            end_key: EndTagKey::new(raw_name.as_bytes()),
        });
        if empty {
            self.pending_end = Some((name, expanded));
        }
        Ok(Some(XmlEvent::StartElement {
            name,
            expanded,
            attributes: mem::take(attributes),
            namespaces: mem::take(declared),
            empty,
        }))
    }

    /// Undo the namespace bindings and the attributes of a tag that the qualified single-pass
    /// parser hands to the general parser.
    #[cold]
    #[inline(never)]
    fn decline_qualified<'b>(
        &mut self,
        raw_name: &str,
        scope_start: usize,
        attributes: &mut Vec<Attribute<'b>>,
        declared: &mut Vec<NamespaceBinding>,
    ) -> Option<XmlEvent<'b>> {
        self.ns_pop(self.ns_stack.len() - scope_start);
        attributes.clear();
        declared.clear();
        self.decline_simple_attributes(raw_name);
        None
    }

    /// Record that the qualified single-pass parser declined a tag of `raw_name` before it bound
    /// a namespace.
    #[cold]
    #[inline(never)]
    fn decline_qualified_scan<'b>(&mut self, raw_name: &str) -> Option<XmlEvent<'b>> {
        self.decline_simple_attributes(raw_name);
        None
    }

    /// Scan one attribute of the qualified single-pass parser at `cursor`: an ASCII name with at
    /// most one prefix, then `=` and a value that needs no decoding. Returns the attribute and the
    /// offset after its closing quote.
    #[expect(
        clippy::inline_always,
        reason = "keep the qualified attribute scan inside its single caller loop"
    )]
    #[inline(always)]
    fn scan_simple_qualified_attribute<'b>(
        &self,
        input: &'b str,
        mut cursor: usize,
    ) -> Option<(QualifiedAttribute<'b>, usize)> {
        let bytes = input.as_bytes();
        let name_start = cursor;
        let ncname = |cursor: &mut usize| {
            if !bytes
                .get(*cursor)
                .is_some_and(|&byte| chars::is_ascii_name_start(byte) && byte != b':')
            {
                return false;
            }
            // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "The following ASCII NCName run includes the already-validated first byte and reaches the same end without this shortcut.")]
            *cursor +=
                // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "A zero initial stride lets the immediately following ASCII NCName run consume the same validated first byte.")]
                1;
            *cursor += scan::ascii_ncname_run(&bytes[*cursor..]);
            true
        };
        if !ncname(&mut cursor) {
            return None;
        }
        let mut prefix_len = 0;
        if bytes.get(cursor) == Some(&b':') {
            prefix_len = cursor - name_start;
            cursor += 1;
            if !ncname(&mut cursor) {
                return None;
            }
        }
        let full = &input[name_start..cursor];
        if full.len() > self.options.max_name_len() {
            return None;
        }
        skip_ascii_whitespace(bytes, &mut cursor);
        if bytes.get(cursor) != Some(&b'=') {
            return None;
        }
        let (value, after_value) = self.scan_simple_attribute_value(input, cursor + 1)?;
        Some((
            QualifiedAttribute {
                full,
                prefix_len,
                value,
            },
            after_value,
        ))
    }

    /// Parse the attributes of a start tag at `cursor` with the recorded shape of its element name.
    /// Returns `None` when the tag needs the attribute scan, which records the tag's own shape.
    #[inline(never)]
    fn parse_shaped_attributes<'b>(
        &mut self,
        input: &'b str,
        raw_name: &str,
        cursor: usize,
        attributes: &mut Vec<Attribute<'b>>,
        declared: &mut Vec<NamespaceBinding>,
    ) -> Option<ParseResult<Option<XmlEvent<'b>>>> {
        let doc_is_11 = self.doc_is_11;
        let shape =
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Qualified/shape declines only select the same general attribute parser, and shape hits compare every attribute name. parse_shaped_attributes is called only after is_some. Unprefixed default resolution cannot fail, and validating raw_name interning repeats the already interned identical local name. Campaign: 6429824dac02.")]
        self.attribute_shapes.as_deref_mut()?.entry(raw_name);
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Qualified/shape declines only select the same general attribute parser, and shape hits compare every attribute name. parse_shaped_attributes is called only after is_some. Unprefixed default resolution cannot fail, and validating raw_name interning repeats the already interned identical local name. Campaign: cc2caece3c87.")]
        !shape.is_for(raw_name) {
            return None;
        }
        match shape.skip_declined() {
            Some(true) => Some(Ok(None)),
            Some(false) => None,
            None => {
                if let Some((end, empty)) = read_shaped_attributes(
                    shape,
                    input,
                    cursor,
                    attributes,
                    doc_is_11,
                    self.options.max_text_len(),
                ) {
                    self.pos = end;
                    return Some(
                        self.finish_simple_start_tag(raw_name, attributes, declared, empty)
                            .map(Some),
                    );
                }
                attributes.clear();
                shape.forget();
                None
            }
        }
    }

    /// Record that the single-pass parser declined a start tag of `raw_name`, so the next few tags
    /// of that element go straight to the general parser.
    #[cold]
    #[inline(never)]
    fn decline_simple_attributes(&mut self, raw_name: &str) {
        self.attribute_shapes
            .get_or_insert_default()
            .entry(raw_name)
            .record_decline(raw_name);
    }

    #[expect(
        clippy::inline_always,
        reason = "materialize scanned attributes in both the short and general attribute loops"
    )]
    #[inline(always)]
    fn append_simple_attributes<'b>(
        &mut self,
        raw_attributes: &[(&'b str, &'b str)],
        attributes: &mut Vec<Attribute<'b>>,
    ) -> ParseResult<()> {
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Dec10:ba7f848a08c6 Removing reserve_exact only changes allocation scheduling; subsequent pushes append all the same attributes.")]
        attributes.reserve_exact(raw_attributes.len());
        for &(full, value) in raw_attributes {
            let attr_local = self.interner.try_intern(full)?;
            attributes.push(Attribute {
                name: QName::local(attr_local),
                expanded: ExpandedName::no_namespace(attr_local),
                value: XmlText::Borrowed(value),
            });
        }
        Ok(())
    }

    #[expect(
        clippy::inline_always,
        reason = "measured start-tag finalization shared by the simple attribute paths"
    )]
    #[inline(always)]
    fn finish_simple_start_tag<'b>(
        &mut self,
        raw_name: &str,
        attributes: &mut Vec<Attribute<'b>>,
        declared: &mut Vec<NamespaceBinding>,
        empty: bool,
    ) -> ParseResult<XmlEvent<'b>> {
        let local = self.interner.try_intern(raw_name)?;
        let name = QName::local(local);
        let namespace = if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Qualified/shape declines only select the same general attribute parser, and shape hits compare every attribute name. parse_shaped_attributes is called only after is_some. Unprefixed default resolution cannot fail, and validating raw_name interning repeats the already interned identical local name. Campaign: 97e4bf06bd0b.")]
        self.ns_stack.is_empty() {
            None
        } else {
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Qualified/shape declines only select the same general attribute parser, and shape hits compare every attribute name. parse_shaped_attributes is called only after is_some. Unprefixed default resolution cannot fail, and validating raw_name interning repeats the already interned identical local name. Campaign: 7fd4232420e7.")]
            self.resolve_prefix(None)?
        };
        let expanded = ExpandedName::new(namespace, local);
        self.depth += 1;
        if self.depth > self.options.max_depth() {
            return Err(self.err(Error::depth_limit_exceeded).into());
        }
        self.saw_root = true;
        if self.is_validating() {
            let full =
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Qualified/shape declines only select the same general attribute parser, and shape hits compare every attribute name. parse_shaped_attributes is called only after is_some. Unprefixed default resolution cannot fail, and validating raw_name interning repeats the already interned identical local name. Campaign: 3ba5646faff3.")]
            self.interner.try_intern(raw_name)?;
            self.validate_element_start(full, attributes)?;
        }
        self.open.push(OpenElem {
            name,
            expanded,
            ns_count: 0,
            xml_space: self.xml_space,
            end_key: EndTagKey::new(raw_name.as_bytes()),
        });
        if empty {
            self.pending_end = Some((name, expanded));
        }
        Ok(XmlEvent::StartElement {
            name,
            expanded,
            attributes: mem::take(attributes),
            namespaces: mem::take(declared),
            empty,
        })
    }

    #[expect(
        clippy::inline_always,
        reason = "keep simple tags outside the general namespace and attribute parser"
    )]
    #[inline(always)]
    // #[gamma::skip(parameter.default_shadow, tag = "timeout", reason = "Shadowing the reusable namespace-binding scratch vector timed out during mutation testing; the forwarded parameters are directly tested in parse_start_tag_inner.")]
    pub(super) fn parse_start_tag_reusing<'b>(
        &mut self,
        input: &'b str,
        complete: bool,
        attributes: Vec<Attribute<'b>>,
        declared: Vec<NamespaceBinding>,
    ) -> ParseResult<XmlEvent<'b>> {
        let tag_start = self.pos;
        if
        // #[gamma::skip(arith.sub_to_add, cond.always_true, relational.gt_to_ge, tag = "equivalent", reason = "check_start_tag_length immediately checks input.len() - tag_start <= limit and returns Ok(()) whenever the tag fits.")]
        input.len() - tag_start > self.options.max_lexical_len() {
            self.check_start_tag_length(input, tag_start)?;
        }
        self.parse_start_tag_inner(input, complete, attributes, declared)
    }

    #[cold]
    #[inline(never)]
    fn check_start_tag_value_lengths(
        &self,
        attributes: &[Attribute<'_>],
        namespaces: &[NamespaceBinding],
    ) -> ParseResult<()> {
        if attributes
            .iter()
            .any(|attribute| attribute.value.len() > self.options.max_text_len())
            || namespaces.iter().any(|binding| {
                self.interner.resolve(binding.uri).len() > self.options.max_text_len()
            })
        {
            return Err(self
                .err_ctx(
                    Error::resource_limit,
                    "attribute value length limit exceeded",
                )
                .into());
        }
        Ok(())
    }

    #[expect(
        clippy::inline_always,
        reason = "preserve inlining of the start-tag fast paths"
    )]
    #[inline(always)]
    fn parse_start_tag_inner<'b>(
        &mut self,
        input: &'b str,
        complete: bool,
        mut attributes: Vec<Attribute<'b>>,
        mut declared: Vec<NamespaceBinding>,
    ) -> ParseResult<XmlEvent<'b>> {
        // Most attributes borrow from `input` without heap storage; popping avoids an
        // out-of-line slice drop-glue call on every reused attribute vector.
        while let Some(attribute) = attributes.pop() {
            if let XmlText::Owned(owned) = attribute.value {
                drop(owned);
            }
        }
        declared.clear();
        // Complete input does not need the record, and the incremental step clears it after
        // each event.
        let tag_complete = complete
            || self
                .preflighted_tag
                .take()
                .is_some_and(|tag| Some(tag) == self.base_offset.checked_add(self.pos));
        // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "Recording a retry start on complete non-recovering input is unused because complete parsing cannot suspend for additional bytes.")]
        if !complete && !self.options.recover() {
            self.retry_tag_start = Some(self.pos);
        }
        if self.saw_root
            && self.depth == 0
            && self.entity_stack.is_empty()
            && !self.options.recover()
        {
            return Err(self
                .err_ctx(Error::not_single_root, "second root element")
                .into());
        }
        self.bump(1);
        let (raw_name, has_colon) = self.read_start_tag_name(input, complete)?;

        if tag_complete
            && self.att_decls.is_empty()
            && !self.options.recover()
            && let Some(event) = self.parse_simple_unprefixed_attributes(
                input,
                raw_name,
                has_colon,
                &mut attributes,
                &mut declared,
            )?
        {
            // Every `Some(event)` path moves `attributes` and `declared` out via `mem::take`,
            // leaving zero-capacity vectors; forgetting them avoids two drop-glue calls per tag.
            debug_assert!(attributes.capacity() == 0 && declared.capacity() == 0);
            // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Dropping a zero-capacity Vec is a no-op; mem::forget only elides the drop-glue call.")]
            mem::forget(attributes);
            // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Dropping a zero-capacity Vec is a no-op; mem::forget only elides the drop-glue call.")]
            mem::forget(declared);
            return Ok(event);
        }

        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "The general attribute path handles the same empty-attribute terminator, while simple attribute parsing declines all value references and preserves the same reference-event option semantics. Campaign: d770fed2d002.")]
        self.att_decls.is_empty() {
            let whitespace = if
            // #[gamma::skip(cond.always_false, cond.always_true, cond.negate, tag = "equivalent", reason = "ws_len_at returns 0 on '>' or '/', and returning 0 on whitespace falls through to parse_start_tag_attributes with identical results.")]
            matches!(input.as_bytes().get(self.pos), Some(b'>' | b'/')) {
                0
            } else {
                self.ws_len_at(input, self.pos)
            };
            // #[gamma::skip(match_arm.never_matches, tag = "equivalent", reason = "Dec10:5efb3d447d7d 7f8ee44030fd The general attribute parser accepts the same attribute-free terminators when either shortcut declines.")]
            match input.as_bytes().get(self.pos + whitespace..) {
                Some([b'>', ..]) => {
                    self.bump(whitespace + 1);
                    let (name, expanded) =
                        self.finish_attribute_free_start_tag(raw_name, has_colon, false)?;
                    return Ok(XmlEvent::StartElement {
                        name,
                        expanded,
                        attributes,
                        namespaces: declared,
                        empty: false,
                    });
                }
                Some([b'/', b'>', ..]) => {
                    self.bump(whitespace + 2);
                    let (name, expanded) =
                        self.finish_attribute_free_start_tag(raw_name, has_colon, true)?;
                    return Ok(XmlEvent::StartElement {
                        name,
                        expanded,
                        attributes,
                        namespaces: declared,
                        empty: true,
                    });
                }
                _ => {}
            }
        }
        self.parse_start_tag_attributes(input, complete, raw_name, attributes, declared)
    }

    /// Finish a start tag that has no attributes and no DTD attribute declarations to apply, once
    /// the cursor is past its `>` or `/>`. Kept out of line, like the general parser below, so
    /// either kind of tag costs its caller one call.
    #[inline(never)]
    fn finish_attribute_free_start_tag(
        &mut self,
        raw_name: &str,
        has_colon: bool,
        empty: bool,
    ) -> ParseResult<(QName, ExpandedName)> {
        let (el_prefix_atom, el_local_atom) = if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "split_name on a colon-free name returns Some((None, raw_name)), yielding the same (None, try_intern(raw_name)?) result.")]
        has_colon {
            let (element_prefix, element_local) = self
                .split_name(raw_name)
                .ok_or_else(|| self.err_ctx(Error::invalid_name, raw_name))?;
            let prefix = element_prefix
                .map(|prefix| self.interner.try_intern(prefix))
                .transpose()?;
            (prefix, self.interner.try_intern(element_local)?)
        } else {
            (None, self.interner.try_intern(raw_name)?)
        };
        let el_ns = if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "resolve_prefix(None) returns Ok(None) when ns_stack is empty.")]
        el_prefix_atom.is_none() && self.ns_stack.is_empty() {
            None
        } else {
            self.resolve_prefix(el_prefix_atom)?
        };
        let el_name = QName {
            prefix: el_prefix_atom,
            local: el_local_atom,
        };
        let el_expanded = ExpandedName::new(el_ns, el_local_atom);

        self.depth += 1;
        if self.depth > self.options.max_depth() {
            return Err(self.err(Error::depth_limit_exceeded).into());
        }
        self.saw_root = true;
        if self.is_validating() {
            let el_full_atom = self.interner.try_intern(raw_name)?;
            self.validate_element_start(el_full_atom, &[])?;
        }
        self.open.push(OpenElem {
            name: el_name,
            expanded: el_expanded,
            ns_count: 0,
            xml_space: self.xml_space,
            end_key: EndTagKey::new(raw_name.as_bytes()),
        });
        if empty {
            self.pending_end = Some((el_name, el_expanded));
        }
        Ok((el_name, el_expanded))
    }

    /// The general start-tag path: attributes, DTD defaults, and namespace declarations. Kept out
    /// of line so the attribute-free fast path above does not pay for this path's large frame.
    #[inline(never)]
    #[expect(
        clippy::too_many_lines,
        reason = "start tag parsing keeps namespace, attribute, and scope handling together"
    )]
    fn parse_start_tag_attributes<'b>(
        &mut self,
        input: &'b str,
        complete: bool,
        raw_name: &'b str,
        mut attributes: Vec<Attribute<'b>>,
        mut declared: Vec<NamespaceBinding>,
    ) -> ParseResult<XmlEvent<'b>> {
        let attrs_start = self.pos;
        let budget_before = self.entity_budget.get();
        let namespaces = self.options.namespaces();
        let mut raw_attrs: SmallVec<[RawAttr<'b>; 16]> = SmallVec::new();
        // WFC Unique Att Spec is checked on the literal name. Past `LINEAR_SCAN_LIMIT`
        // attributes the pairwise scan becomes quadratic, so switch to an indexed set; below it the
        // scan is faster and allocates nothing (the overwhelmingly common case).
        let mut seen_names: Option<SecureSet<&'b str>> = None;
        // One bit per fingerprint hash of the names seen so far. A clear bit proves a name is new,
        // so most attributes skip the pairwise scan.
        let mut seen_fingerprints =
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "An extra fingerprint bit triggers an exact name comparison, never an unconditional duplicate error.")]
            0_u64;
        let mut declared_count = 0;
        let mut has_explicit_xml_space =
            // #[gamma::skip(literal.bool_flip, tag="equivalent", reason="An extra XML-space resolution still searches actual attributes and returns the inherited policy when no xml:space is present.")]
            false;
        let mut empty = false;
        loop {
            let before_ws = self.pos;
            self.skip_ws(input);
            let had_ws = self.pos != before_ws;
            match self.cur(input) {
                Some(b'>') => {
                    self.bump(1);
                    break;
                }
                Some(b'/') => {
                    if self.eat(input, "/>") {
                        empty = true;
                        break;
                    }
                    if !complete && "/>".starts_with(self.rest(input)) {
                        return Err(ParseFailure::NeedMore);
                    }
                    if self.options.recover() {
                        // A stray `/` not forming `/>`: drop it and keep scanning attributes.
                        // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "Recovery must consume the stray slash before scanning another attribute.")]
                        self.bump(
                            // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "A zero recovery stride repeats the stray slash.")]
                            1,
                        );
                        continue;
                    }
                    return Err(self.err(Error::malformed_tag).into());
                }
                None => {
                    // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "On complete input this extra scan record is followed immediately by a terminal EOF error and is never resumed.")]
                    if !complete {
                        self.wait_for_scan(input, self.pos, ScanKind::Whitespace);
                    }
                    return Err(self.eof_or(Error::unexpected_eof, complete));
                }
                Some(_) => {
                    if !had_ws && !self.options.recover() {
                        return Err(self
                            .err_ctx(Error::malformed_tag, "missing whitespace before attribute")
                            .into());
                    }
                    if raw_attrs.len() >= self.options.max_attributes_per_element() {
                        return Err(self
                            .err_ctx(Error::resource_limit, "attribute count limit exceeded")
                            .into());
                    }
                    let full = match self.read_name(input, complete) {
                        Ok(name) => name,
                        Err(ParseFailure::NeedMore) => return Err(ParseFailure::NeedMore),
                        Err(ParseFailure::Error(error))
                            if self.options.recover()
                                && error.category() != crate::ErrorCategory::ResourceLimit =>
                        {
                            let step =
                                // #[gamma::skip(fallback.map_or_to_default, tag = "equivalent", reason = "This branch is entered at a present attribute-start byte; the first character exists, so the fallback is unreachable.")]
                                self.rest(input).chars().next().map_or(
                                    // #[gamma::skip(literal.int_decrement, literal.int_increment, tag = "equivalent", reason = "This recovery branch has a present first character; only its actual UTF-8 length is used.")]
                                    1, char::len_utf8);
                            // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "Attribute recovery must consume the rejected character.")]
                            self.bump(step);
                            continue;
                        }
                        Err(e) => return Err(e),
                    };
                    if
                    // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Dec10:a6422ce367b4 These guards only skip an optional whitespace scan when already on '=' or a quote. Always scanning consumes zero bytes at those non-whitespace delimiters.")]
                    self.cur(input) !=
                    // #[gamma::skip(option.some_to_none, tag = "equivalent", reason = "Dec10:d9121517ceb8 These guards only skip an optional whitespace scan when already on '=' or a quote. Always scanning consumes zero bytes at those non-whitespace delimiters.")]
                    Some(
                    // #[gamma::skip(literal.byte_to_distinct, tag = "equivalent", reason = "Dec10:b07a6aa842ef These guards only skip an optional whitespace scan when already on '=' or a quote. Always scanning consumes zero bytes at those non-whitespace delimiters.")]
                    // #[gamma::skip(literal.byte_to_nul, tag = "equivalent", reason = "Dec10:00ec9f242087 These guards only skip an optional whitespace scan when already on '=' or a quote. Always scanning consumes zero bytes at those non-whitespace delimiters.")]
                    b'=')
                    {
                        self.skip_ws(input);
                    }
                    if !complete && self.cur(input).is_none() {
                        self.wait_for_scan(input, self.pos, ScanKind::Whitespace);
                        return Err(ParseFailure::NeedMore);
                    }
                    let (value_raw, needs_decode) = if self.cur(input) == Some(b'=') {
                        self.bump(1);
                        if
                        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Dec10:36a901617a5d These guards only skip an optional whitespace scan when already on '=' or a quote. Always scanning consumes zero bytes at those non-whitespace delimiters.")]
                        !matches!(self.cur(input), Some(b'"' | b'\'')) {
                            self.skip_ws(input);
                        }
                        self.read_attr_value_scanned(input, complete)?
                    } else if self.options.recover() {
                        (
                            "",
                            // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "Decoding an empty recovered value returns the same empty value and consumes no entity budget.")]
                            false,
                        )
                    } else {
                        return Err(self.err(Error::malformed_tag).into());
                    };
                    if (
                        // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "Every less-than byte sets needs_decode in the attribute scanner, so the value predicate already implies that flag.")]
                        needs_decode && value_raw.contains('<')
                    ) && !self.options.recover()
                    {
                        return Err(self
                            .err_ctx(Error::malformed_tag, "'<' in attribute value")
                            .into());
                    }
                    let Some((prefix, local)) = self.split_name(full) else {
                        if self.options.recover() {
                            continue;
                        }
                        return Err(self.err_ctx(Error::invalid_name, full).into());
                    };
                    // WFC Unique Att Spec, checked on the literal name so duplicate namespace
                    // declarations (which skip the expanded-name check below) are also caught.
                    let fingerprint =
                        // #[gamma::skip(call.replace_with_default, call_result.default, tag = "equivalent", reason = "A constant fingerprint only adds collisions; the exact full-name comparison still distinguishes every attribute.")]
                        literal_fingerprint(full);
                    let fingerprint_bit = 1_u64
                        << (fingerprint.wrapping_mul(
                        // #[gamma::skip(literal.int_decrement, literal.int_increment, literal.int_to_one, literal.int_to_zero, tag = "equivalent", reason = "Changing this hash multiplier only changes collisions; equal names still share a nonzero filter bit and exact string comparison decides duplicates.")]
                        0x9E37_79B9) >>
                            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Shifting by 27 restricts the hash to fewer nonzero filter bits, adding only collisions before exact comparison.")]
                            26);
                    let possible_duplicate =
                        // #[gamma::skip(bitwise.and_to_or, tag = "equivalent", reason = "OR only adds candidate hits before the unchanged exact name comparison.")]
                        seen_fingerprints & fingerprint_bit != 0;
                    seen_fingerprints |= fingerprint_bit;
                    let duplicate = if
                    // #[gamma::skip(cond.always_false, cond.always_true, cond.negate, relational.gt_to_ge, relational.gt_to_lt, tag = "equivalent", reason = "The set and linear full-name comparisons recognize the same previous attribute names.")]
                    raw_attrs.len() > LINEAR_SCAN_LIMIT {
                        let seen_names = seen_names.get_or_insert_with(SecureSet::default);
                        if
                        // #[gamma::skip(cond.always_true, relational.lt_to_le, tag = "equivalent", reason = "Extending a set again with already-present names is idempotent before inserting the next name.")]
                        seen_names.len() < raw_attrs.len() {
                            seen_names
                                .extend(raw_attrs.iter().filter_map(Self::borrowed_full_name));
                        }
                        !seen_names.insert(full)
                    } else {
                        // Compare packed fingerprints first: `str` equality hands every
                        // same-length pair to `memcmp`, whose call overhead dwarfs the byte or two
                        // it then looks at, and attribute names on one element overwhelmingly
                        // differ in length or in a boundary byte.
                        // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "Comparing every previous full name only removes the optional fingerprint-filter shortcut.")]
                        possible_duplicate
                            && raw_attrs.iter().any(|existing| {
                                matches!(
                                    existing,
                                    RawAttr::Input { fingerprint: seen, full: name, .. }
                                        if *seen == fingerprint && *name == full
                                )
                            })
                    };
                    if duplicate {
                        if self.options.recover() {
                            // Keep the first occurrence; drop the duplicate.
                            continue;
                        }
                        return Err(self.err_ctx(Error::duplicate_attribute, full).into());
                    }
                    let namespace_declaration =
                        prefix == Some("xmlns") || (prefix.is_none() && local == "xmlns");
                    declared_count += usize::from(
                        // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "Counting ordinary attributes only lowers preallocation and visits a namespace loop that still filters exact declarations; ns_count is measured from actual pushed bindings.")]
                        namespaces && namespace_declaration,
                    );
                    has_explicit_xml_space |=
                        // #[gamma::skip(logical.and_remove_left, logical.and_remove_right, logical.and_to_or, tag = "equivalent", reason = "A broader flag only invokes resolve_xml_space more often; that resolver still recognizes only the actual xml:space attribute.")]
                        prefix == Some("xml") && local == "space";
                    raw_attrs.push(RawAttr::Input {
                        prefix,
                        full,
                        value: value_raw,
                        needs_decode,
                        namespace_declaration,
                        fingerprint,
                    });
                }
            }
        }

        let (element_prefix, element_local) = self
            .split_name(raw_name)
            .ok_or_else(|| self.err_ctx(Error::invalid_name, raw_name))?;
        // Defaults that are all unprefixed CDATA attributes can bypass `RawAttr`: they cannot
        // affect namespace scope, require normalization, or collide after namespace expansion.
        // This avoids building and then immediately decoding an intermediate list for the common
        // large-DTD case where an element supplies only defaults.
        let direct_defaults = (
            // #[gamma::skip(unary.remove_not, tag = "equivalent", reason = "Nonempty declarations fall back to the same general default decoder; an empty table contributes zero direct defaults and needs no normalization.")]
            !self.att_decls.is_empty()
        )
        .then(|| self.can_push_default_attributes_directly(&raw_attrs, raw_name))
        .flatten();
        if direct_defaults.is_some_and(|count| count > self.options.max_attributes_per_element()) {
            return Err(self
                .err_ctx(Error::resource_limit, "attribute count limit exceeded")
                .into());
        }
        // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "Applying an empty declaration table is a no-op and recounts the same literal namespace declarations.")]
        if direct_defaults.is_none() && !self.att_decls.is_empty() {
            let before_len = raw_attrs.len();
            self.apply_default_raw_attrs(&mut raw_attrs, raw_name)?;
            if namespaces
                &&
                // #[gamma::skip(relational.gt_to_ge, tag = "equivalent", reason = "When raw_attrs.len() == before_len, the slice raw_attrs[before_len..] is empty and adds 0 to declared_count.")]
                raw_attrs.len() > before_len
            {
                declared_count += raw_attrs[before_len..]
                    .iter()
                    .filter(|attr| Self::is_namespace_declaration(attr))
                    .count();
            }
        }

        let scope_start = self.ns_stack.len();
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Vec::push creates the same namespace bindings without preallocation.")]
        declared.reserve_exact(declared_count);
        if declared_count != 0 {
            for a in &raw_attrs {
                let Some((prefix, local, uri)) = self.namespace_declaration(raw_name, a)? else {
                    continue;
                };
                if prefix == Some(Atom::XMLNS) {
                    // Namespace-constraint checks for a prefixed declaration `xmlns:local`.
                    if local == Atom::XMLNS {
                        return Err(self
                            .err_ctx(
                                Error::well_formedness,
                                "the 'xmlns' prefix must not be declared",
                            )
                            .into());
                    }
                    if local == Atom::XML && uri != XML_NS_URI {
                        return Err(self
                            .err_ctx(
                                Error::well_formedness,
                                "the 'xml' prefix must bind to the XML namespace",
                            )
                            .into());
                    }
                    if local != Atom::XML && uri == XML_NS_URI {
                        return Err(self
                            .err_ctx(
                                Error::well_formedness,
                                "the XML namespace may only bind to the 'xml' prefix",
                            )
                            .into());
                    }
                    if uri == XMLNS_NS_URI {
                        return Err(self
                            .err_ctx(
                                Error::well_formedness,
                                "the xmlns namespace must not be bound to a prefix",
                            )
                            .into());
                    }
                    if uri.is_empty() {
                        // Namespaces 1.1 allows unbinding a prefix with an empty value; 1.0 does not.
                        if !self.doc_is_11 {
                            return Err(self
                                .err_ctx(Error::well_formedness, "empty namespace name for prefix")
                                .into());
                        }
                        self.ns_push(Some(local), Atom::EMPTY);
                        declared.push(NamespaceBinding {
                            prefix: Some(local),
                            uri: Atom::EMPTY,
                        });
                        continue;
                    }
                    let uri_atom = self.interner.try_intern(&uri)?;
                    self.ns_push(Some(local), uri_atom);
                    declared.push(NamespaceBinding {
                        prefix: Some(local),
                        uri: uri_atom,
                    });
                } else {
                    if uri == XML_NS_URI || uri == XMLNS_NS_URI {
                        return Err(self
                            .err_ctx(
                                Error::well_formedness,
                                "reserved namespace used as the default namespace",
                            )
                            .into());
                    }
                    let uri_atom = self.interner.try_intern(&uri)?;
                    self.ns_push(None, uri_atom);
                    declared.push(NamespaceBinding {
                        prefix: None,
                        uri: uri_atom,
                    });
                }
            }
        }
        let ns_count = self.ns_stack.len() - scope_start;

        let el_prefix_atom = element_prefix
            .map(|p| self.interner.try_intern(p))
            .transpose()?;
        let el_local_atom = self.interner.try_intern(element_local)?;
        let el_ns = self.resolve_prefix(el_prefix_atom)?;
        let el_name = QName {
            prefix: el_prefix_atom,
            local: el_local_atom,
        };
        let el_expanded = ExpandedName::new(el_ns, el_local_atom);

        // The final count is known once the start tag has been scanned, so size once instead of
        // growing through 1 -> 2 -> 4 -> 8. Sized to the *exact* count rather than `raw_attrs.len()`
        // deliberately: the `xmlns` declarations are filtered out below, so on namespace-heavy
        // documents the upper bound would allocate for elements that end up with no attributes at
        // all -- measurably worse than starting empty, since `Vec::new()` does not allocate.
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Vec::push creates the same attributes without this preallocation.")]
        attributes.reserve_exact(
            // #[gamma::skip(arith.add_to_mul, tag = "equivalent", reason = "This total only preallocates attribute capacity; push still creates the same complete attribute sequence.")]
            (
                // #[gamma::skip(arith.sub_to_add, tag = "equivalent", reason = "Counting namespace declarations too only allocates spare attribute capacity.")]
                raw_attrs.len() - declared_count
            ) + direct_defaults.unwrap_or(
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "An extra fallback slot only allocates spare attribute capacity.")]
                0,
            ),
        );
        let mut seen_expanded: Option<SecureSet<(Option<Atom>, Atom)>> = None;
        for a in &raw_attrs {
            if declared_count != 0 && Self::is_namespace_declaration(a) {
                continue;
            }
            match a {
                RawAttr::Input {
                    prefix,
                    full,
                    value,
                    needs_decode,
                    ..
                } => self.push_attribute(
                    &mut attributes,
                    &mut seen_expanded,
                    *prefix,
                    prefix.map_or(*full, |prefix| &full[prefix.len() + 1..]),
                    full,
                    value,
                    *needs_decode,
                )?,
                RawAttr::Default {
                    declaration,
                    prefix,
                    local,
                } => self.push_default_attribute(
                    input,
                    &mut attributes,
                    &mut seen_expanded,
                    *declaration,
                    *prefix,
                    *local,
                )?,
            }
        }
        if direct_defaults.is_some() {
            self.push_default_attributes_directly(input, &mut attributes, raw_name)?;
        }
        // Tokenized-value normalization and default-attribute injection are only meaningful
        // when the DTD declared attributes; skip both calls entirely otherwise (the common
        // no-DTD case), avoiding a per-element call and its empty-collection scan.
        if
        // #[gamma::skip(cond.always_true, logical.and_remove_left, logical.and_remove_right, logical.and_to_or, tag = "equivalent", reason = "With no declarations normalization has nothing to do; direct defaults are all CDATA and already need no tokenized normalization.")]
        !self.att_decls.is_empty() && direct_defaults.is_none() {
            self.normalize_tokenized_attributes(&mut attributes, raw_name)?;
        }

        self.depth += 1;
        if self.depth > self.options.max_depth() {
            return Err(self.err(Error::depth_limit_exceeded).into());
        }
        self.saw_root = true;
        let new_xml_space = if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Resolving xml:space when absent returns the same inherited mode.")]
        has_explicit_xml_space
            || (
                // #[gamma::skip(logical.and_remove_left, logical.and_remove_right, logical.and_to_or, tag = "equivalent", reason = "Broader resolution only adds empty-declaration or direct-unprefixed-CDATA cases, neither of which contains xml:space.")]
                !self.att_decls.is_empty() && direct_defaults.is_none()
            ) {
            self.resolve_xml_space(&attributes)
        } else {
            self.xml_space
        };
        self.xml_space = new_xml_space;
        if self.is_validating() {
            let el_full_atom = self.interner.try_intern(raw_name)?;
            self.validate_element_start(el_full_atom, &attributes)?;
        }
        self.open.push(OpenElem {
            name: el_name,
            expanded: el_expanded,
            ns_count,
            xml_space: new_xml_space,
            end_key: EndTagKey::new(raw_name.as_bytes()),
        });

        if empty {
            self.pending_end = Some((el_name, el_expanded));
        }

        // Without general entity expansion, XML normalization and character/predefined references
        // never lengthen an attribute value or namespace URI beyond the raw attribute byte span;
        // DTD default attribute values are bounded by `max_text_len` when decoded.
        if
        // #[gamma::skip(cond.always_true, logical.or_remove_right, relational.gt_to_ge, tag = "equivalent", reason = "Decoded/entity-expanded, namespace, and DTD-default attribute values are already bounded by max_text_len during decoding; raw undecoded values exceeding max_text_len always exceed it in attrs_start..self.pos too, and calling check_start_tag_value_lengths extra times is a no-op when all values fit.")]
        self.pos.saturating_sub(attrs_start) > self.options.max_text_len()
            ||
            // #[gamma::skip(relational.ne_to_eq, tag = "equivalent", reason = "Entity-expanded values are already bounded by max_text_len in decode_impl, and calling check_start_tag_value_lengths when the budget did not change is a no-op when all values fit.")]
            self.entity_budget.get() != budget_before
        {
            self.check_start_tag_value_lengths(&attributes, &declared)?;
        }

        Ok(XmlEvent::StartElement {
            name: el_name,
            expanded: el_expanded,
            attributes,
            namespaces: declared,
            empty,
        })
    }

    /// Decode a namespace-declaration value, applying tokenized (non-`CDATA`) attribute-value
    /// normalization when the `xmlns` declaration is declared with such a type in the DTD, so
    /// two prefixes bound through differently-typed but value-equal declarations compare equal
    /// (Namespaces §declaration; rmt-ns10-012).
    fn namespace_declaration<'b>(
        &mut self,
        elem_full: &str,
        attr: &RawAttr<'b>,
    ) -> ParseResult<Option<NamespaceDeclaration<'b>>> {
        match attr {
            RawAttr::Input {
                prefix: Some(_),
                full,
                value,
                needs_decode,
                namespace_declaration: true,
                ..
            } => {
                let uri = self.ns_binding_value(elem_full, full, value, *needs_decode)?;
                let local = self.interner.try_intern(&full["xmlns:".len()..])?;
                Ok(Some((Some(Atom::XMLNS), local, uri)))
            }
            RawAttr::Input {
                prefix: None,
                full,
                value,
                needs_decode,
                namespace_declaration: true,
                ..
            } => {
                let uri = self.ns_binding_value(elem_full, full, value, *needs_decode)?;
                Ok(Some((None, Atom::XMLNS, uri)))
            }
            RawAttr::Default {
                declaration,
                prefix,
                local,
            } if *prefix == Some(Atom::XMLNS) || (prefix.is_none() && *local == Atom::XMLNS) => {
                let value = self.att_decls[*declaration]
                    .value
                    .as_ref()
                    .expect("default raw attributes reference declarations with values");
                Ok(Some((
                    *prefix,
                    *local,
                    Cow::Owned(String::from(value.as_ref())),
                )))
            }
            _ => Ok(None),
        }
    }

    fn ns_binding_value<'b>(
        &mut self,
        elem_full: &str,
        attr_full: &str,
        value: &'b str,
        needs_decode: bool,
    ) -> ParseResult<Cow<'b, str>> {
        let mut uri = if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "needs_decode=false proves there are no references/normalizable line characters; decoding again preserves the URI. Looking up an empty declaration table and owning an unchanged collapsed URI also preserve its bytes. Campaign: 5acdec148278.")]
        needs_decode {
            self.decode_impl(value, true)?
        } else {
            Cow::Borrowed(value)
        };
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "needs_decode=false proves there are no references/normalizable line characters; decoding again preserves the URI. Looking up an empty declaration table and owning an unchanged collapsed URI also preserve its bytes. Campaign: 4d00ed9e0c05.")]
        !self.att_decls.is_empty() {
            let tokenized = {
                let Self {
                    att_decls, tables, ..
                } = self;
                tables
                    .att_decls
                    .find(att_decls, elem_full, attr_full)
                    .is_some_and(|i| att_decls[i].tokenized)
            };
            if tokenized {
                let collapsed = collapse_spaces(&uri);
                if
                // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "needs_decode=false proves there are no references/normalizable line characters; decoding again preserves the URI. Looking up an empty declaration table and owning an unchanged collapsed URI also preserve its bytes. Campaign: 0b5459af2196.")]
                collapsed != uri.as_ref() {
                    uri = Cow::Owned(collapsed);
                }
            }
        }
        if uri.len() > self.options.max_text_len() {
            return Err(self
                .err_ctx(
                    Error::resource_limit,
                    "attribute value length limit exceeded",
                )
                .into());
        }
        Ok(uri)
    }

    /// Return the number of defaults that can be appended straight to the final attribute vector.
    ///
    /// This deliberately accepts only the narrow shape for which the intermediate `RawAttr`
    /// representation contributes no observable work: no explicit attributes, and every default
    /// is unprefixed `CDATA` other than `xmlns`. Other shapes retain the general path so namespace
    /// declarations, tokenized normalization, duplicate expanded-name detection, and standalone
    /// validation keep their existing behavior.
    fn can_push_default_attributes_directly(
        &mut self,
        attrs: &[RawAttr<'_>],
        elem_full: &str,
    ) -> Option<usize> {
        if !attrs.is_empty() {
            return None;
        }
        let standalone_validation =
            // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "Treating non-standalone validation conservatively only declines the direct-default shortcut; the general path validates the actual standalone flag.")]
            self.standalone && self.options.dtd() == DtdPolicy::Validate;
        let is_direct = |decl: &crate::reader::att_decl::AttDecl| {
            (
                // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "Both indexed defaults and the linear default iterator contain only declarations with a value.")]
                decl.value.is_some() && !decl.tokenized
            ) && !decl.attribute_full.contains(':')
                && decl.attribute != Atom::XMLNS
                && !(
                    // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "Declining all standalone defaults only uses the general path, which checks external provenance identically.")]
                    standalone_validation && decl.external
                )
        };
        let Self {
            att_decls, tables, ..
        } = self;
        match tables.att_decls.get(att_decls, elem_full) {
            Some(entry)
                if
                    // #[gamma::skip(logical.and_remove_left, match_guard.always_false, tag = "equivalent", reason = "An empty default list adds zero attributes; otherwise declining the shortcut uses the same general default path.")]
                    (
                        // #[gamma::skip(unary.remove_not, tag = "equivalent", reason = "Declining nonempty lists uses the general path; accepting an empty list adds zero attributes.")]
                        !entry.defaults.is_empty()
                    )
                    && entry
                        .defaults
                        .iter()
                        .all(|&index| is_direct(&att_decls[index])) =>
            {
                // #[gamma::skip(option.some_to_none, tag = "equivalent", reason = "Declining the direct-default shortcut uses the same general default construction and validation.")]
                Some(entry.defaults.len())
            }
            Some(_) => None,
            None => {
                let mut count = 0;
                for decl in att_decls
                    .iter()
                    .filter(|decl|
                        // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "Including valueless declarations only makes is_direct decline; the general path adds the same actual defaults.")]
                        decl.element_full.as_ref() == elem_full && decl.value.is_some())
                {
                    if !is_direct(decl) {
                        return None;
                    }
                    count += 1;
                }
                (count != 0).then_some(count)
            }
        }
    }

    /// Append defaults accepted by [`Self::can_push_default_attributes_directly`].
    ///
    /// The predicate proves that each name is distinct, unprefixed, and non-tokenized, so the
    /// regular raw-attribute processing would only reconstruct these exact values.
    fn push_default_attributes_directly<'b>(
        &mut self,
        input: &'b str,
        attributes: &mut Vec<Attribute<'b>>,
        elem_full: &str,
    ) -> ParseResult<()> {
        let mut defaults: SmallVec<[usize; 8]> = SmallVec::new();
        let amount = {
            let Self {
                att_decls, tables, ..
            } = self;
            if let Some(entry) = tables.att_decls.get(att_decls, elem_full) {
                defaults.extend_from_slice(&entry.defaults);
                entry.default_cost
            } else {
                let mut total = 0_usize;
                for (index, decl) in att_decls.iter().enumerate() {
                    if decl.element_full.as_ref() == elem_full {
                        total = total.saturating_add(decl.default_cost());
                        if decl.value.is_some() {
                            defaults.push(index);
                        }
                    }
                }
                total
            }
        };
        self.charge_entity_expansion(amount)?;
        for index in defaults {
            let decl = &self.att_decls[index];
            attributes.push(Attribute {
                name: QName::local(decl.attribute),
                expanded: ExpandedName::new(None, decl.attribute),
                value: decl
                    .default_text(input)
                    .expect("direct default attributes carry values"),
            });
        }
        Ok(())
    }

    pub(super) fn apply_default_raw_attrs(
        &mut self,
        attrs: &mut SmallVec<[RawAttr<'_>; 16]>,
        elem_full: &str,
    ) -> ParseResult<()> {
        // Gather this element's defaulting declarations first; scanning the whole table per start
        // tag would be quadratic in declaration and element counts.
        let mut candidates: SmallVec<[usize; 8]> = SmallVec::new();
        {
            let Self {
                att_decls, tables, ..
            } = self;
            match tables.att_decls.get(att_decls, elem_full) {
                Some(entry) => candidates.extend_from_slice(&entry.defaults),
                None => candidates.extend(
                    att_decls
                        .iter()
                        .enumerate()
                        .filter(|(_, d)|
                            // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "default_raw_attr returns None for valueless declarations, so including them adds no attribute.")]
                            d.value.is_some() && d.element_full.as_ref() == elem_full)
                        .map(|(i, _)| i),
                ),
            }
        }
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "No candidates adds no defaults. The specified-name set and linear borrowed-name scan test identical exact attribute names when both indexed decisions use the same threshold. Campaign: 03722d0ff240.")]
        candidates.is_empty() {
            return Ok(());
        }
        // Decide which defaults actually apply before touching `attrs`, so the "is this
        // attribute already specified?" test can use an index instead of scanning every
        // attribute for every declaration. Declarations are deduplicated at parse time, so the
        // selected defaults are guaranteed to have distinct names.
        let mut apply: SmallVec<[usize; 8]> = SmallVec::new();
        {
            let specified: SecureSet<&str> = if
            // #[gamma::skip(cond.always_true, relational.gt_to_ge, tag = "equivalent", reason = "No candidates adds no defaults. The specified-name set and linear borrowed-name scan test identical exact attribute names when both indexed decisions use the same threshold. Campaign: 51c4126151bc 7bd0d6312826.")]
            attrs.len() > LINEAR_SCAN_LIMIT {
                attrs.iter().filter_map(Self::borrowed_full_name).collect()
            } else {
                SecureSet::default()
            };
            for &index in &candidates {
                let decl = &self.att_decls[index];
                let present = if
                // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "No candidates adds no defaults. The specified-name set and linear borrowed-name scan test identical exact attribute names when both indexed decisions use the same threshold. Campaign: bd3b2c45265f.")]
                attrs.len() > LINEAR_SCAN_LIMIT {
                    specified.contains(decl.attribute_full.as_ref())
                } else {
                    attrs
                        .iter()
                        .filter_map(Self::borrowed_full_name)
                        .any(|name| name == decl.attribute_full.as_ref())
                };
                if present {
                    continue;
                }
                // The attribute is absent, so its default applies. Standalone Document
                // Declaration VC (§2.9): a standalone=yes document must not require an attribute
                // default declared in the external subset (W3C inv-not-sa04).
                if self.standalone && decl.external && self.options.dtd() == DtdPolicy::Validate {
                    return Err(self
                        .err_ctx(
                            Error::well_formedness,
                            "standalone document defaults an attribute declared externally",
                        )
                        .into());
                }
                apply.push(index);
            }
        }
        for index in apply {
            if let Some(attr) = self.default_raw_attr(index)? {
                if attrs.len() >= self.options.max_attributes_per_element() {
                    return Err(self
                        .err_ctx(Error::resource_limit, "attribute count limit exceeded")
                        .into());
                }
                let amount = self.att_decls[index].default_cost();
                self.charge_entity_expansion(amount)?;
                attrs.push(attr);
            }
        }
        Ok(())
    }

    /// Build the `RawAttr` for one applied default declaration, or `None` if it cannot be
    /// applied.
    ///
    /// Returns `None` when the declaration has no default value or its name cannot be split.
    fn default_raw_attr<'b>(&mut self, declaration: usize) -> ParseResult<Option<RawAttr<'b>>> {
        let namespaces = self.options.namespaces();
        let Self {
            att_decls,
            interner,
            ..
        } = self;
        let decl = &att_decls[declaration];
        let prefix = if namespaces {
            let Some((prefix, _)) = split_qname(&decl.attribute_full) else {
                return Ok(None);
            };
            prefix
                .map(|prefix| interner.try_intern(prefix))
                .transpose()?
        } else {
            None
        };
        if decl.value.is_none() {
            return Ok(None);
        }
        Ok(Some(RawAttr::Default {
            declaration,
            prefix,
            local: decl.attribute,
        }))
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "attribute construction carries the parse scan's decode metadata"
    )]
    fn push_attribute<'b>(
        &mut self,
        attributes: &mut Vec<Attribute<'b>>,
        seen: &mut Option<SecureSet<(Option<Atom>, Atom)>>,
        prefix: Option<&str>,
        local: &str,
        full: &str,
        value: &'b str,
        needs_decode: bool,
    ) -> ParseResult<()> {
        let prefix_atom = prefix.map(|p| self.interner.try_intern(p)).transpose()?;
        let local_atom = self.interner.try_intern(local)?;
        let ns = if prefix_atom.is_some() {
            self.resolve_prefix(prefix_atom)?
        } else {
            None
        };
        let name = QName {
            prefix: prefix_atom,
            local: local_atom,
        };
        let expanded = ExpandedName::new(ns, local_atom);
        // WFC Unique Att Spec again, this time on the *expanded* name so two different prefixes
        // bound to the same namespace collide. Indexed past `LINEAR_SCAN_LIMIT` attributes;
        // below that the pairwise scan is cheaper and allocation-free.
        let duplicate = if attributes.len() > LINEAR_SCAN_LIMIT {
            let seen = seen.get_or_insert_with(SecureSet::default);
            if
            // #[gamma::skip(cond.always_true, relational.lt_to_le, tag = "equivalent", reason = "Reinserting existing expanded names into the set is idempotent before checking the next attribute.")]
            seen.len() < attributes.len() {
                seen.extend(
                    attributes
                        .iter()
                        .map(|a| (a.expanded.namespace, a.expanded.local)),
                );
            }
            !seen.insert((expanded.namespace, expanded.local))
        } else {
            // Only prefixed attributes can collide here. Every prefixed name resolves to a
            // namespace and no unprefixed one does, and equal unprefixed names already failed the
            // literal-name check. Equal qualified names also have equal expanded names.
            // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "Equal unprefixed names already failed literal duplicate validation; an unprefixed name cannot collide with a namespaced expanded name.")]
            prefix_atom.is_some()
                && attributes
                    .iter()
                    .any(|existing| existing.expanded == expanded)
        };
        if duplicate {
            return Err(self.err_ctx(Error::duplicate_attribute, full).into());
        }
        let value = if self.options.entity_references_as_events() {
            self.raw_attribute_value(value, needs_decode)?
        } else if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "The decoder copies a trigger-free attribute unchanged and charges no entity-reference expansion.")]
        !needs_decode {
            XmlText::Borrowed(value)
        } else {
            self.decode(value, true)?
        };
        attributes.push(Attribute {
            name,
            expanded,
            value,
        });
        Ok(())
    }

    /// An attribute value that keeps its references literal and normalizes only its line ends
    /// (XML §2.11). A value without the decode flag holds no `\r` and, in XML 1.1, no NEL or LSEP.
    ///
    /// Kept out of line so that raw mode does not grow the common attribute path.
    #[inline(never)]
    fn raw_attribute_value<'b>(
        &mut self,
        value: &'b str,
        needs_decode: bool,
    ) -> ParseResult<XmlText<'b>> {
        self.validate_references_in_attr_raw(value)?;
        Ok(
            if
            // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "The changed shortcut either normalizes an already normalized value, iterates an empty declaration table, falls back to the same absent default namespace, or changes only a collision prefilter followed by exact name comparison. Campaign: 4228d8abd3ba.")]
            needs_decode {
                self.normalize_borrowed(value)
            } else {
                XmlText::Borrowed(value)
            },
        )
    }

    fn push_default_attribute<'b>(
        &self,
        input: &'b str,
        attributes: &mut Vec<Attribute<'b>>,
        seen: &mut Option<SecureSet<(Option<Atom>, Atom)>>,
        declaration: usize,
        prefix: Option<Atom>,
        local: Atom,
    ) -> ParseResult<()> {
        let ns = if prefix.is_some() {
            self.resolve_prefix(prefix)?
        } else {
            None
        };
        let name = QName { prefix, local };
        let expanded = ExpandedName::new(ns, local);
        let duplicate = if attributes.len() > LINEAR_SCAN_LIMIT {
            let seen = seen.get_or_insert_with(SecureSet::default);
            if
            // #[gamma::skip(cond.always_true, relational.lt_to_le, tag = "equivalent", reason = "Reinserting already-seen expanded names does not alter a set. Identical lexical names resolve through the same current binding and therefore already have identical expanded names. Campaign: af66a06ce19f 6bb1b47bdbf4.")]
            seen.len() < attributes.len() {
                seen.extend(
                    attributes
                        .iter()
                        .map(|a| (a.expanded.namespace, a.expanded.local)),
                );
            }
            !seen.insert((expanded.namespace, expanded.local))
        } else {
            attributes.iter().any(|existing|
                // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "Reinserting already-seen expanded names does not alter a set. Identical lexical names resolve through the same current binding and therefore already have identical expanded names. Campaign: e4a25f975026.")]
                existing.name == name || existing.expanded == expanded)
        };
        let decl = &self.att_decls[declaration];
        if duplicate {
            return Err(self
                .err_ctx(Error::duplicate_attribute, decl.attribute_full.as_ref())
                .into());
        }
        let value = decl
            .default_text(input)
            .expect("default raw attributes reference declarations with values");
        attributes.push(Attribute {
            name,
            expanded,
            value,
        });
        Ok(())
    }

    /// Apply tokenized (non-`CDATA`) attribute-value normalization to explicitly-specified
    /// attributes declared with a non-`CDATA` type in the internal subset: collapse runs of
    /// spaces to one and strip leading/trailing spaces (per XML §3.3.3).
    pub(super) fn normalize_tokenized_attributes(
        &mut self,
        attributes: &mut [Attribute<'_>],
        elem_full: &str,
    ) -> ParseResult<()> {
        if
        // #[gamma::skip(cond.always_false, logical.or_remove_left, logical.or_remove_right, logical.or_to_and, tag = "equivalent", reason = "The changed shortcut either normalizes an already normalized value, iterates an empty declaration table or empty attribute slice, falls back to the same absent default namespace, or changes only a collision prefilter followed by exact name comparison. Campaign: cf60652d1462.")]
        self.att_decls.is_empty() || attributes.is_empty() {
            return Ok(());
        }
        let mut small_tokenized: SmallVec<[usize; 8]> = SmallVec::new();
        let mut matched_large: SmallVec<[(usize, bool); 8]> = SmallVec::new();
        let indexed = {
            let Self {
                att_decls,
                tables,
                interner,
                ..
            } = self;
            if let Some(entry) = tables.att_decls.get(att_decls, elem_full) {
                if
                // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "When entry.tokenized is empty, small_tokenized and matched_large stay empty and the indexed path returns Ok(()) without touching any attribute.")]
                entry.tokenized.is_empty() {
                    return Ok(());
                }
                if
                // #[gamma::skip(cond.always_false, cond.always_true, cond.negate, relational.le_to_ge, relational.le_to_lt, tag = "equivalent", reason = "Both the small_tokenized scan and the by_attribute lookup normalize the exact same set of tokenized attributes with identical standalone error semantics.")]
                entry.tokenized.len() <= LINEAR_SCAN_LIMIT {
                    small_tokenized.extend_from_slice(&entry.tokenized);
                } else {
                    let mut scratch = String::new();
                    for (index, attr) in attributes.iter().enumerate() {
                        let key = match attr.name.prefix {
                            None => interner.resolve(attr.name.local),
                            Some(prefix) => {
                                scratch.clear();
                                scratch.push_str(interner.resolve(prefix));
                                scratch.push(':');
                                scratch.push_str(interner.resolve(attr.name.local));
                                scratch.as_str()
                            }
                        };
                        if let Some(&pos) = entry.by_attribute.get(key) {
                            let decl = &att_decls[pos];
                            if decl.tokenized {
                                matched_large.push((index, decl.external));
                            }
                        }
                    }
                }
                // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "Declarations are deduplicated per attribute at parse time, so the fallback linear scan visits the same tokenized attributes as the indexed path.")]
                true
            } else {
                false
            }
        };
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Declarations are deduplicated per attribute at parse time, so skipping the indexed fast path runs the identical linear-scan fallback below.")]
        indexed {
            if small_tokenized.is_empty() {
                for (index, external) in matched_large {
                    self.collapse_tokenized_value(&mut attributes[index], external)?;
                }
            } else {
                for position in small_tokenized {
                    let decl = &self.att_decls[position];
                    if let Some(attr) = attributes
                        .iter_mut()
                        .find(|a| self.qname_matches(a.name, decl.attribute_full.as_ref()))
                    {
                        self.collapse_tokenized_value(attr, decl.external)?;
                    }
                }
            }
            return Ok(());
        }
        let tokenized: SmallVec<[usize; 4]> = self
            .att_decls
            .iter()
            .enumerate()
            .filter(|(_, decl)| decl.tokenized && decl.element_full.as_ref() == elem_full)
            .map(|(position, _)| position)
            .collect();
        // Each binding declaration names a distinct attribute, and a start tag carries each
        // attribute at most once, so this visits every explicit tokenized attribute once.
        for position in tokenized {
            let decl = &self.att_decls[position];
            if let Some(attr) = attributes
                .iter_mut()
                .find(|a| self.qname_matches(a.name, decl.attribute_full.as_ref()))
            {
                self.collapse_tokenized_value(attr, decl.external)?;
            }
        }
        Ok(())
    }

    /// Collapse the spaces of a tokenized attribute's value in place, enforcing the standalone
    /// constraint when its declaration is `external`.
    fn collapse_tokenized_value(
        &self,
        attr: &mut Attribute<'_>,
        external: bool,
    ) -> ParseResult<()> {
        let Some(collapsed) = collapse_spaces_if_changed(attr.value.as_str()) else {
            return Ok(());
        };
        // Standalone Document Declaration VC (§2.9): in a standalone=yes document, a tokenized
        // attribute whose declaration is in the external subset must not have a value that changes
        // under normalization (W3C inv-not-sa05..13).
        if self.standalone && external && self.options.dtd() == DtdPolicy::Validate {
            return Err(self
                .err_ctx(
                    Error::well_formedness,
                    "standalone document requires normalizing an externally-declared attribute",
                )
                .into());
        }
        attr.value = XmlText::Owned(collapsed.into_boxed_str());
        Ok(())
    }

    fn resolve_xml_space(&self, attributes: &[Attribute<'_>]) -> XmlSpace {
        let mut value = self.xml_space;
        for a in attributes {
            if a.name.prefix == Some(Atom::XML) && self.interner.resolve(a.name.local) == "space" {
                // Per XML 1.0 §2.10 a value other than `default`/`preserve` is a (recoverable)
                // *error*, not a well-formedness violation — a non-validating processor accepts it.
                // Recover by treating any unrecognized policy as `default`.
                value = match a.value.as_str() {
                    "preserve" => XmlSpace::Preserve,
                    _ => XmlSpace::Default,
                };
            }
        }
        value
    }

    /// Split a name into an optional prefix and local part, honoring the `namespaces`
    /// option: when namespace processing is off, a colon is an ordinary name character and
    /// the whole (valid) `Name` becomes the local part.
    #[expect(
        clippy::inline_always,
        reason = "measured public pull-reader start-tag loop"
    )]
    #[inline(always)]
    pub(super) fn split_name<'b>(&self, name: &'b str) -> Option<(Option<&'b str>, &'b str)> {
        if !self.options.namespaces() {
            // `name` is already a valid Name (from `read_name`); no re-validation needed.
            return Some((None, name));
        }
        let bytes = name.as_bytes();
        let Some(colon) = bytes.iter().position(|&byte| byte == b':') else {
            // A validated XML `Name` containing no colon is already a valid `NCName`.
            return Some((None, name));
        };
        let local = &name[colon + 1..];
        if colon == 0 || local.is_empty() || local.bytes().any(|byte| byte == b':') {
            return None;
        }
        let first = local.as_bytes()[0];
        let valid_local_start = if
        // #[gamma::skip(cond.always_false, relational.lt_to_le, tag = "equivalent", reason = "The scalar Unicode and ASCII name-start predicates agree on ASCII; 0x80 cannot lead a UTF-8 character.")]
        first <
                // #[gamma::skip(literal.int_decrement, literal.int_increment, literal.int_to_one, literal.int_to_zero, tag = "equivalent", reason = "Rerouted ASCII has the same scalar name-start result; DEL fails both predicates and 0x80 or 0x81 cannot lead valid UTF-8.")]
                0x80
        {
            chars::is_ascii_name_start(first)
        } else {
            chars::is_name_start(local.chars().next().expect("byte >= 0x80 begins a char"))
        };
        valid_local_start.then_some((Some(&name[..colon]), local))
    }

    #[expect(
        clippy::inline_always,
        reason = "measured namespace-heavy pull-reader loop"
    )]
    #[inline(always)]
    pub(super) fn resolve_prefix(&self, prefix: Option<Atom>) -> Result<Option<Atom>> {
        match prefix {
            Some(p) if p == Atom::XML => return Ok(Some(Atom::XML_NS_URI)),
            Some(p) if p == Atom::XMLNS => {
                // `xmlns` is reserved for declarations (handled earlier) and is not a
                // usable name prefix.
                return Err(self.err(Error::well_formedness));
            }
            _ => {}
        }
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "The changed shortcut either normalizes an already normalized value, iterates an empty declaration table, falls back to the same absent default namespace, or changes only a collision prefilter followed by exact name comparison. Campaign: 0c775497f1be.")]
        prefix.is_none() && self.ns_stack.is_empty() {
            return Ok(None);
        }
        // An empty binding (Namespaces 1.1 prefix unbinding) leaves the prefix undeclared; for
        // the default namespace it means "no namespace", which is not an error.
        let bound = self.lookup_ns(prefix).filter(|uri| *uri != Atom::EMPTY);
        if prefix.is_some() && bound.is_none() {
            return Err(self.err(Error::undeclared_prefix));
        }
        Ok(bound)
    }

    fn qname_to_string(&self, name: QName) -> String {
        let mut out = String::new();
        self.write_qname(name, &mut out);
        out
    }

    /// Append the qualified form of `name` to `out`, so hot loops can reuse one buffer.
    fn write_qname(&self, name: QName, out: &mut String) {
        if let Some(prefix) = name.prefix {
            out.push_str(self.interner.resolve(prefix));
            out.push(':');
        }
        out.push_str(self.interner.resolve(name.local));
    }
}

/// Length and boundary bytes of a literal attribute name, packed for the pairwise duplicate
/// scan. Equal names always have equal fingerprints.
// #[gamma::skip(fn_value.one, tag = "equivalent", reason = "The changed shortcut either normalizes an already normalized value, iterates an empty declaration table, falls back to the same absent default namespace, or changes only a collision prefilter followed by exact name comparison. Campaign: ab3bf667705d.")]
// #[gamma::skip(fn_value.zero, tag = "equivalent", reason = "Dec10:93480c08b77f Literal fingerprints are followed by complete-name equality. Every production input is a validated nonempty name: its first/last UTF-8 bytes are nonzero and never 0xFF, so packed fingerprints are neither zero nor u32::MAX. +/-1 cannot panic.")]
fn literal_fingerprint(name: &str) -> u32 {
    let bytes = name.as_bytes();
    let first =
    // #[gamma::skip(iter.first_to_last, tag = "equivalent", reason = "Dec10:c24a78b0bae3 Literal fingerprints are followed by complete-name equality. Every production input is a validated nonempty name: its first/last UTF-8 bytes are nonzero and never 0xFF, so packed fingerprints are neither zero nor u32::MAX. +/-1 cannot panic.")]
    bytes.first().copied().unwrap_or_default();
    let last = bytes.last().copied().unwrap_or_default();
    let [low, high, ..] = bytes.len().to_le_bytes();
    // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "Dec10:e24f3e423cae Literal fingerprints are followed by complete-name equality. Every production input is a validated nonempty name: its first/last UTF-8 bytes are nonzero and never 0xFF, so packed fingerprints are neither zero nor u32::MAX. +/-1 cannot panic.")]
    // #[gamma::skip(expr.increment, tag = "equivalent", reason = "Dec10:cf7071e70b74 Literal fingerprints are followed by complete-name equality. Every production input is a validated nonempty name: its first/last UTF-8 bytes are nonzero and never 0xFF, so packed fingerprints are neither zero nor u32::MAX. +/-1 cannot panic.")]
    u32::from_le_bytes(
        // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "Dec10:7891b096f38a Literal fingerprints are followed by complete-name equality. Every production input is a validated nonempty name: its first/last UTF-8 bytes are nonzero and never 0xFF, so packed fingerprints are neither zero nor u32::MAX. +/-1 cannot panic.")]
        [last, first, low, high],
    )
}

#[cfg(test)]
mod gamma_element_complete_tests {
    #![expect(
        clippy::format_push_string,
        clippy::panic,
        clippy::too_many_lines,
        clippy::unwrap_used,
        reason = "deterministic mutation-test oracle"
    )]

    use super::*;
    use crate::stream::ReaderOptions;
    use alloc::boxed::Box;
    use alloc::format;
    use alloc::vec;
    use core::iter;
    use std::env;
    use std::fs;
    use std::path::Path;

    #[test]
    fn interrupted_campaign_specified_attributes_override_defaults_at_both_index_boundaries() {
        for count in [LINEAR_SCAN_LIMIT, LINEAR_SCAN_LIMIT + 1] {
            let mut parser = Parser::new(ReaderOptions::default());
            let default = declaration(&mut parser, "r", "a0", "CDATA", Some("default"));
            parser.att_decls.push(default);
            let mut input = String::from("<r");
            for index in 0..count {
                input.push_str(&format!(" a{index}='explicit'"));
            }
            input.push_str("/>");
            let Ok(XmlEvent::StartElement { attributes, .. }) =
                parser.parse_start_tag(&input, true)
            else {
                panic!("an explicit attribute suppresses its default at every index size")
            };
            assert_eq!(attributes.len(), count);
            assert!(
                attributes
                    .iter()
                    .all(|attribute| attribute.value.as_str() == "explicit")
            );
        }
    }

    #[test]
    fn interrupted_campaign_name_boundaries_and_partial_end_tags_keep_their_error_states() {
        assert_eq!(ncname_end("name:tail", 0), 4);
        assert_eq!(ncname_end("éname suffix", 0), "éname".len());
        for (input, complete, need_more) in [
            ("</root", false, true),
            ("</root", true, false),
            ("</root?", false, false),
        ] {
            let mut parser = Parser::new(ReaderOptions::default());
            let failure = parser
                .parse_end_tag(input, complete)
                .expect_err("unterminated or malformed end tag");
            assert_eq!(matches!(failure, ParseFailure::NeedMore), need_more);
        }
        let mut parser = Parser::new(ReaderOptions::default().with_recover(true));
        parser.interner.intern("p");
        parser.interner.intern("root");
        assert_eq!(parser.find_open_matching("missing:root"), None);
        assert_eq!(parser.find_open_matching("p:missing"), None);
    }

    #[test]
    fn interrupted_campaign_declared_id_index_retains_every_previously_seen_id() {
        let mut parser = Parser::new(ReaderOptions::default());
        let mut identifiers = vec![];
        for index in 0..LINEAR_SCAN_LIMIT + 2 {
            let identifier = parser.interner.intern(format!("id{index}"));
            assert!(parser.insert_declared_id(identifier));
            identifiers.push(identifier);
        }
        for identifier in identifiers {
            assert!(!parser.insert_declared_id(identifier));
        }
    }

    #[test]
    fn interrupted_campaign_sparse_attribute_bitmaps_do_not_invent_duplicates_or_leak_between_tags()
    {
        let mut parser = Parser::new(ReaderOptions::default());
        let mut selected = vec![];
        for index in 0..4096 {
            let name = format!("attribute{index}");
            let atom = parser.interner.intern(&name);
            if atom.index().is_multiple_of(64) {
                selected.push(name);
                if selected.len() == 40 {
                    break;
                }
            }
        }
        assert_eq!(selected.len(), 40);
        let mut tag = String::from("<r");
        for name in &selected {
            tag.push_str(&format!(" {name}='x'"));
        }
        tag.push_str("/>");
        let input = format!("<outer>{tag}{tag}</outer>");
        let mut checked = 0;
        loop {
            match parser.next_event(&input, true) {
                super::super::Step::Event(XmlEvent::StartElement { attributes, .. })
                    if attributes.len() == 40 =>
                {
                    checked += 1;
                }
                super::super::Step::Event(_) => {}
                super::super::Step::Done => break,
                _ => panic!("distinct sparse attribute names must remain distinct on both tags"),
            }
        }
        assert_eq!(checked, 2);
    }

    #[test]
    fn interrupted_campaign_attribute_fallbacks_keep_values_separators_and_default_xml_space() {
        let mut parser =
            Parser::new(ReaderOptions::default().with_entity_references_as_events(true));
        let Ok(XmlEvent::StartElement { attributes, .. }) =
            parser.parse_start_tag("<r a='one' b='two'>", true)
        else {
            panic!("ordinary attributes remain valid on the general parser path")
        };
        assert_eq!(
            attributes
                .iter()
                .map(|attribute| attribute.value.as_str())
                .collect::<Vec<_>>(),
            ["one", "two"]
        );
        let mut parser = Parser::new(ReaderOptions::default());
        assert!(matches!(
            parser.parse_start_tag("<r a='1' b='2' c='3'd='4'/>", true),
            Err(ParseFailure::Error(_))
        ));
        let mut parser = Parser::new(ReaderOptions::default());
        let default = declaration(&mut parser, "r", "xml:space", "CDATA", Some("preserve"));
        parser.att_decls.push(default);
        assert!(parser.parse_start_tag("<r a='b'/>", true).is_ok());
        assert_eq!(parser.xml_space, XmlSpace::Preserve);
    }

    #[test]
    fn interrupted_campaign_indexed_default_shortcuts_decline_mixed_attribute_shapes() {
        let mut parser = Parser::new(ReaderOptions::default());
        for index in 0..=LINEAR_SCAN_LIMIT {
            let padding = declaration(&mut parser, "other", &format!("a{index}"), "CDATA", None);
            parser.att_decls.push(padding);
        }
        let plain = declaration(&mut parser, "r", "plain", "CDATA", Some("value"));
        let tokenized = declaration(&mut parser, "r", "tokens", "NMTOKENS", Some("a b"));
        parser.att_decls.extend([plain, tokenized]);
        assert_eq!(parser.can_push_default_attributes_directly(&[], "r"), None);
    }

    #[test]
    fn interrupted_campaign_defaulted_xmlns_local_names_remain_ordinary_prefixed_attributes() {
        let mut parser = Parser::new(ReaderOptions::default());
        let default = declaration(&mut parser, "r", "p:xmlns", "CDATA", Some("value"));
        parser.att_decls.push(default);
        let Ok(XmlEvent::StartElement {
            attributes,
            namespaces,
            ..
        }) = parser.parse_start_tag("<r xmlns:p='urn:p'/>", true)
        else {
            panic!("a default with local name xmlns is an ordinary prefixed attribute")
        };
        assert_eq!(attributes.len(), 1);
        assert_eq!(
            attributes[0]
                .name
                .prefix
                .map(|p| parser.interner.resolve(p)),
            Some("p")
        );
        assert_eq!(parser.interner.resolve(attributes[0].name.local), "xmlns");
        assert_eq!(
            attributes[0]
                .expanded
                .namespace
                .map(|ns| parser.interner.resolve(ns)),
            Some("urn:p")
        );
        assert_eq!(namespaces.len(), 1);

        let mut parser = Parser::new(ReaderOptions::default());
        let default = declaration(&mut parser, "r", "value", "CDATA", Some("text"));
        parser.att_decls.push(default);
        let Ok(XmlEvent::StartElement { attributes, .. }) =
            parser.parse_start_tag("<r xmlns='urn:r' explicit='x'/>", true)
        else {
            panic!("the default namespace does not apply to attributes")
        };
        assert!(
            attributes
                .iter()
                .all(|attribute| attribute.expanded.namespace.is_none())
        );
    }

    #[test]
    fn interrupted_campaign_standalone_constraints_require_all_three_conditions() {
        for (standalone, external, validating) in [
            (false, true, true),
            (true, false, true),
            (true, true, false),
        ] {
            let policy = if validating {
                DtdPolicy::Validate
            } else {
                DtdPolicy::Parse
            };
            let mut parser = Parser::new(ReaderOptions::default().with_dtd(policy));
            parser.standalone = standalone;
            let mut default = declaration(&mut parser, "r", "value", "CDATA", Some("text"));
            default.external = external;
            parser.att_decls.push(default);
            let mut attributes = SmallVec::new();
            assert!(parser.apply_default_raw_attrs(&mut attributes, "r").is_ok());
            assert_eq!(attributes.len(), 1);
            let atom = parser.interner.intern("tokens");
            let mut attribute = Attribute {
                name: QName::local(atom),
                expanded: ExpandedName::no_namespace(atom),
                value: XmlText::Borrowed("a  b"),
            };
            assert!(
                parser
                    .collapse_tokenized_value(&mut attribute, external)
                    .is_ok()
            );
            assert_eq!(attribute.value.as_str(), "a b");
        }
    }

    #[test]
    fn interrupted_campaign_default_count_limits_and_namespace_decoding_return_precise_errors() {
        let mut parser = Parser::new(ReaderOptions::default().with_max_attributes_per_element(1));
        for name in ["first", "second"] {
            let default = declaration(&mut parser, "r", name, "CDATA", Some("value"));
            parser.att_decls.push(default);
        }
        let Err(ParseFailure::Error(error)) = parser.parse_start_tag("<r/>", true) else {
            panic!("two direct defaults exceed the one-attribute limit")
        };
        assert_eq!(error.context(), Some("attribute count limit exceeded"));
        let mut attributes = SmallVec::new();
        let Err(ParseFailure::Error(error)) = parser.apply_default_raw_attrs(&mut attributes, "r")
        else {
            panic!("the general default path enforces the same limit")
        };
        assert_eq!(error.context(), Some("attribute count limit exceeded"));

        for declaration in ["<r xmlns:p='&missing;'/>", "<r xmlns='&missing;'/>"] {
            let mut parser = Parser::new(ReaderOptions::default());
            assert!(matches!(
                parser.parse_start_tag(declaration, true),
                Err(ParseFailure::Error(_))
            ));
        }
        let mut parser = Parser::new(ReaderOptions::default());
        assert_eq!(
            parser
                .ns_binding_value("r", "xmlns:p", "urn:\t", true)
                .unwrap_or_else(|_| panic!("literal whitespace is legal in an attribute")),
            "urn: "
        );
    }

    #[test]
    fn interrupted_campaign_unicode_whitespace_does_not_skip_attributes_or_underflow_tag_offsets() {
        for (input, expected_attributes) in [("<root\u{85}a='>'>", 1), ("<r\u{2028}>", 0)] {
            let mut parser = Parser::new(ReaderOptions::default());
            parser.doc_is_11 = true;
            let Ok(XmlEvent::StartElement { attributes, .. }) =
                parser.parse_start_tag(input, false)
            else {
                panic!("XML 1.1 whitespace separates the name from attributes or the terminator")
            };
            assert_eq!(attributes.len(), expected_attributes);
            assert_eq!(parser.pos, input.len());
        }
    }

    #[test]
    fn interrupted_campaign_validating_qualified_attribute_free_names_propagate_capacity_errors() {
        let mut parser = Parser::new(ReaderOptions::default().with_dtd(DtdPolicy::Validate));
        parser.saw_doctype = true;
        parser.interner.set_capacity_limits(
            parser.interner.len() + 1,
            parser.interner.stored_bytes() + 1,
        );
        assert!(matches!(
            parser.parse_start_tag("<xml:r>", false),
            Err(ParseFailure::Error(error)) if error.is_capacity_exceeded()
        ));
    }

    #[test]
    fn replay_shaped_attributes_require_and_consume_each_separator() {
        let mut parser = Parser::new(ReaderOptions::default());
        let names = [
            (parser.interner.intern("a"), "a"),
            (parser.interner.intern("b"), "b"),
            (parser.interner.intern("c"), "c"),
        ];
        let mut shape = AttributeShape::default();
        shape.record("r", names.into_iter());
        for input in ["a='1' b='2' c='3'>", "a='1'\tb='2'\r\nc='3'/>"] {
            let mut attributes = Vec::new();
            assert_eq!(
                read_shaped_attributes(&shape, input, 0, &mut attributes, false, usize::MAX),
                Some((input.len(), input.ends_with("/>"))),
                "{input}"
            );
            assert_eq!(
                attributes
                    .iter()
                    .map(|a| a.value.as_str())
                    .collect::<Vec<_>>(),
                ["1", "2", "3"]
            );
        }
        assert!(
            read_shaped_attributes(
                &shape,
                "a='1'b='2' c='3'>",
                0,
                &mut Vec::new(),
                false,
                usize::MAX,
            )
            .is_none()
        );
        for input in [
            "a \t= \r\n'1' b='2' c='3'>",
            "a='1' b \t= \r\n'2' c='3'/>",
            "a='1' b='2' c \t= \r\n'3' >",
        ] {
            let mut attributes = Vec::new();
            assert_eq!(
                read_shaped_attributes(&shape, input, 0, &mut attributes, false, usize::MAX),
                Some((input.len(), input.ends_with("/>"))),
                "{input}"
            );
            assert_eq!(attributes.len(), 3);
            assert_eq!(
                attributes
                    .iter()
                    .map(|a| a.value.as_str())
                    .collect::<Vec<_>>(),
                ["1", "2", "3"]
            );
        }
        for input in [
            "x='1' b='2' c='3'>",
            "a '1' b='2' c='3'>",
            "a :'1' b='2' c='3'>",
            "a='1' b '2' c='3'>",
            "a='1' b='2' c=",
        ] {
            assert!(
                read_shaped_attributes(&shape, input, 0, &mut Vec::new(), false, usize::MAX)
                    .is_none()
            );
        }
        assert!(
            read_shaped_attributes(
                &shape,
                "a='12345' b='2' c='3'>",
                0,
                &mut Vec::new(),
                false,
                2
            )
            .is_none()
        );
        let mut long_shape = AttributeShape::default();
        long_shape.record(
            "r",
            core::iter::once((parser.interner.intern("longattr"), "longattr")),
        );
        assert!(
            read_shaped_attributes(&long_shape, "lon", 0, &mut Vec::new(), false, usize::MAX)
                .is_none()
        );
        let mut empty_tag_parser = Parser::new(ReaderOptions::default());
        assert!(matches!(
            empty_tag_parser.parse_start_tag("<", true),
            Err(ParseFailure::Error(_))
        ));
    }

    #[test]
    fn campaign_non_ascii_attribute_fallback_has_exact_boundaries_and_limits() {
        let parser = Parser::new(ReaderOptions::default().with_max_name_len(4));
        for input in ["éa='v'", "éa ='v'", "éa \t=\r\n'v'", "éab='v'", "xé='v'"] {
            let name_end = input.find([' ', '=', '\t']).unwrap();
            assert_eq!(
                parser.scan_non_ascii_attribute(input, 0),
                Some((&input[..name_end], "v", input.len())),
                "{input}"
            );
        }
        for input in ["é:a='v'", "éa 'v'", "éa?'v'", "éa=", "éabc='v'"] {
            assert_eq!(parser.scan_non_ascii_attribute(input, 0), None, "{input}");
        }
        for (input, start, end) in [("éa=", 0, 3), ("éa=", 2, 3), ("é:a", 0, 2)] {
            assert_eq!(ncname_end(input, start), end);
        }
    }

    #[test]
    fn campaign_general_attribute_path_preserves_namespaces_values_and_xml_space() {
        for (xml, expected, namespaces, xml_space) in [
            (
                "<r a='1' b = \"2\" c='3'>",
                vec![("a", "1"), ("b", "2"), ("c", "3")],
                0,
                XmlSpace::Default,
            ),
            (
                "<r xmlns:p='urn:p' p:a='&amp;' xml:space='preserve'>",
                vec![("a", "&"), ("space", "preserve")],
                1,
                XmlSpace::Preserve,
            ),
            (
                "<r xml:lang='en' space='preserve'>",
                vec![("lang", "en"), ("space", "preserve")],
                0,
                XmlSpace::Default,
            ),
            ("<r a='v'/>", vec![("a", "v")], 0, XmlSpace::Default),
        ] {
            let mut parser = Parser::new(ReaderOptions::default());
            parser.pos = 2;
            let event = parser
                .parse_start_tag_attributes(xml, true, "r", Vec::new(), Vec::new())
                .unwrap_or_else(|_| panic!("legal general attribute fixture must parse: {xml}"));
            match event {
                XmlEvent::StartElement {
                    attributes,
                    namespaces: bindings,
                    empty,
                    ..
                } => {
                    assert_eq!(bindings.len(), namespaces);
                    assert_eq!(empty, xml.ends_with("/>"));
                    assert_eq!(
                        attributes
                            .iter()
                            .map(|a| (parser.interner.resolve(a.name.local), a.value.as_str()))
                            .collect::<Vec<_>>(),
                        expected,
                        "{xml}"
                    );
                }

                other => panic!("expected a start element, got {other:?}"),
            }
            assert_eq!(parser.xml_space, xml_space);
            assert_eq!(parser.pos, xml.len());
        }
        for xml in [
            "<r a='1' a='2'>",
            "<r af='1' af='2'>",
            "<r bd='1' bd='2'>",
            "<r xmlns:p='urn:p' xmlns:q='urn:p' p:a='1' q:a='2'>",
            "<r a '1'>",
            "<r a=v>",
            "<r a='x<y'>",
            "<r xmlns:p='http://www.w3.org/2000/xmlns/'>",
            "<r xmlns='http://www.w3.org/2000/xmlns/'>",
        ] {
            let mut parser = Parser::new(ReaderOptions::default());
            parser.pos = 2;
            assert!(
                parser
                    .parse_start_tag_attributes(xml, true, "r", Vec::new(), Vec::new())
                    .is_err(),
                "{xml}"
            );
        }
        let mut parser = Parser::new(ReaderOptions::default().with_max_attributes_per_element(1));
        parser.pos = 2;
        let error = parser
            .parse_start_tag_attributes("<r a='1' b='2'>", true, "r", Vec::new(), Vec::new())
            .unwrap_err();
        assert!(
            matches!(error, ParseFailure::Error(error) if error.context() == Some("attribute count limit exceeded"))
        );
        let mut parser = Parser::new(ReaderOptions::default().with_max_distinct_names(1));
        parser.pos = 2;
        let error = parser
            .parse_start_tag_attributes("<r p:a='v'>", true, "r", Vec::new(), Vec::new())
            .unwrap_err();
        assert!(
            matches!(error, ParseFailure::Error(error) if error.context() == Some(crate::interner::DISTINCT_NAME_LIMIT))
        );
    }

    #[test]
    fn campaign_general_attribute_namespace_modes_and_validation_intern_failure() {
        for (xml, complete) in [("<r /x>", false), ("<r a='x<y'>", true)] {
            let mut parser = Parser::new(ReaderOptions::default().with_recover(true));
            parser.pos = 2;
            let event = parser
                .parse_start_tag_attributes(xml, complete, "r", Vec::new(), Vec::new())
                .unwrap_or_else(|_| {
                    panic!("recovering attributes must accept the recoverable malformed input")
                });
            assert!(
                matches!(event, XmlEvent::StartElement { ref attributes, .. } if attributes.len() == 1)
            );
        }
        let mut parser = Parser::new(ReaderOptions::default().with_recover(true));
        parser.pos = 2;
        assert!(matches!(
            parser.parse_start_tag_attributes("<r a ", true, "r", Vec::new(), Vec::new()),
            Err(ParseFailure::Error(_))
        ));
        let mut parser = Parser::new(ReaderOptions::default().with_dtd(DtdPolicy::Validate));
        parser.standalone = true;
        parser.provide_resource("model.dtd", Some("<!ELEMENT r (a*)><!ELEMENT a EMPTY>"));
        parser
            .parse_doctype("<!DOCTYPE r SYSTEM 'model.dtd'>", true)
            .unwrap_or_else(|_| panic!("external element declarations and DOCTYPE must parse"));
        parser.pos = 0;
        parser
            .parse_start_tag("<r>", true)
            .unwrap_or_else(|_| panic!("declared root must parse"));
        assert!(parser.validate_text("", false).is_ok());
        assert!(matches!(
            parser.validate_text(" ", false),
            Err(ParseFailure::Error(error)) if error.is_well_formedness()
        ));
        let mut parser = Parser::new(ReaderOptions::default());
        parser.doc_is_11 = true;
        parser.pos = 2;
        let event = parser
            .parse_start_tag_attributes(
                "<r xmlns:p='' xmlns:q='urn:q' q:a='v'>",
                true,
                "r",
                Vec::new(),
                Vec::new(),
            )
            .unwrap_or_else(|_| panic!("XML 1.1 prefix unbinding must retain later declarations"));
        assert!(
            matches!(event, XmlEvent::StartElement { ref namespaces, ref attributes, .. }
            if namespaces.len() == 2 && attributes.len() == 1)
        );

        let mut parser = Parser::new(
            ReaderOptions::default()
                .with_dtd(DtdPolicy::Validate)
                .with_max_distinct_names(3),
        );
        parser.pos = 4;
        let error = parser
            .parse_start_tag_attributes("<p:r xmlns:p='u'>", true, "p:r", Vec::new(), Vec::new())
            .unwrap_err();
        assert!(matches!(error, ParseFailure::Error(error)
            if error.context() == Some(crate::interner::DISTINCT_NAME_LIMIT)));

        let mut parser = Parser::new(ReaderOptions::default().with_namespaces(false));
        let default = declaration(&mut parser, "r", "xmlns", "NMTOKEN", Some("urn:plain"));
        parser.att_decls.push(default);
        parser.pos = 2;
        let event = parser
            .parse_start_tag_attributes("<r a='v'>", true, "r", Vec::new(), Vec::new())
            .unwrap_or_else(|_| {
                panic!("namespace declarations are ordinary attributes in disabled mode")
            });
        assert!(
            matches!(event, XmlEvent::StartElement { ref namespaces, ref attributes, .. }
            if namespaces.is_empty() && attributes.len() == 2)
        );
    }

    #[test]
    fn campaign_uncached_end_tag_shortcuts_require_prefixes_and_terminators() {
        for (start, end) in [
            ("<long_name>", "</wrong_nam>long_name"),
            ("<long_name>", "</long_name"),
            (
                "<prefix_long:r xmlns:prefix_long='urn:p'>",
                "</prefix_long:x>r",
            ),
            (
                "<prefix_long:r xmlns:prefix_long='urn:p'>",
                "</prefix_long:r",
            ),
        ] {
            let mut parser = Parser::new(ReaderOptions::default());
            parser
                .parse_start_tag(start, true)
                .unwrap_or_else(|_| panic!("legal opening tag must parse: {start}"));
            assert!(parser.open.last().unwrap().end_key.is_none());
            parser.pos = 0;
            assert!(parser.parse_end_tag_above(end, true, 0).is_err(), "{end}");
        }
    }

    #[test]
    fn campaign_default_xml_space_is_resolved_even_without_an_explicit_attribute() {
        let input = "<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r xml:space CDATA 'preserve'>]><r/>";
        let mut parser = Parser::new(ReaderOptions::default().with_dtd(DtdPolicy::Validate));
        let mut found = false;
        for _ in 0..8 {
            match parser.next_event_unresolved(input, true) {
                super::super::Step::Event(XmlEvent::StartElement { .. }) => {
                    found = true;
                    break;
                }
                super::super::Step::Event(_) => {}
                _ => panic!("valid defaulted xml:space document must reach its root"),
            }
        }
        assert!(found);
        assert_eq!(parser.xml_space, XmlSpace::Preserve);
    }

    #[test]
    fn full_simple_attribute_list_reports_the_count_limit_context() {
        let mut parser = Parser::new(ReaderOptions::default().with_max_attributes_per_element(2));
        let result = parser.parse_remaining_simple_attributes(
            "c='3'>",
            "r",
            0,
            [("a", "1"), ("b", "2")],
            &mut Vec::new(),
            &mut Vec::new(),
        );
        let Err(ParseFailure::Error(error)) = result else {
            panic!("the third attribute must exceed the count limit");
        };
        assert_eq!(error.context(), Some("attribute count limit exceeded"));
    }

    #[test]
    fn qualified_attribute_scan_declines_a_missing_separator() {
        let mut parser = Parser::new(ReaderOptions::default());
        assert!(matches!(
            parser.parse_simple_qualified_attributes(
                "xmlns:p='urn:p' p:a='1'p:b='2'>",
                "r",
                0,
                false,
                &mut Vec::new(),
                &mut Vec::new(),
            ),
            Ok(None)
        ));
    }

    #[test]
    fn campaign_simple_duplicate_filters_and_bitmap_cover_high_atom_words() {
        use core::fmt::Write as _;

        let mut parser = Parser::new(ReaderOptions::default());
        while parser.interner.len() < 64 {
            parser
                .interner
                .intern(format!("padding{}", parser.interner.len()));
        }
        parser.interner.intern("a");
        while parser.interner.len() < 128 {
            parser
                .interner
                .intern(format!("padding{}", parser.interner.len()));
        }
        parser.interner.intern("b");
        assert!(matches!(
            parser.parse_remaining_simple_attributes(
                "a='3'>",
                "r",
                0,
                [("a", "1"), ("b", "2")],
                &mut Vec::new(),
                &mut Vec::new()
            ),
            Err(ParseFailure::Error(_))
        ));
        let mut parser = Parser::new(ReaderOptions::default());
        while parser.interner.len() < 64 {
            parser
                .interner
                .intern(format!("padding{}", parser.interner.len()));
        }
        let mut input = String::new();
        for i in 2..19 {
            write!(input, "a{i}='v' ").expect("writing into a String must succeed");
        }
        input.push_str("a0='duplicate'>");
        assert!(matches!(
            parser.parse_remaining_simple_attributes(
                &input,
                "r",
                0,
                [("a0", "0"), ("a1", "1")],
                &mut Vec::new(),
                &mut Vec::new()
            ),
            Err(ParseFailure::Error(_))
        ));
    }

    #[test]
    fn qualified_attributes_resolve_current_bindings_and_recheck_expanded_duplicates() {
        let mut parser = Parser::new(ReaderOptions::default());
        for _ in 0..12 {
            parser.interner.intern("urn:cache:one");
            parser.interner.intern("urn:cache:two");
        }
        let first = "<p:r xmlns:p='urn:cache:one' xmlns:q='urn:cache:two' p:a='1' q:a='2'/>";
        parser
            .parse_simple_qualified_attributes(
                first,
                "p:r",
                5,
                true,
                &mut Vec::new(),
                &mut Vec::new(),
            )
            .unwrap_or_else(|_| panic!("first qualified tag"))
            .expect("simple qualified tag");
        parser.ns_pop(parser.ns_stack.len());
        parser.open.clear();
        parser.depth = 0;
        parser.pending_end = None;
        let second = "<p:r xmlns:p='urn:cache:three' xmlns:q='urn:cache:four' p:a='3' q:a='4'/>";
        let event = parser
            .parse_simple_qualified_attributes(
                second,
                "p:r",
                5,
                true,
                &mut Vec::new(),
                &mut Vec::new(),
            )
            .unwrap_or_else(|_| panic!("rebound qualified tag"))
            .expect("cached qualified tag");
        let XmlEvent::StartElement {
            expanded,
            attributes,
            ..
        } = event
        else {
            panic!("start tag");
        };
        assert_eq!(
            parser
                .interner
                .resolve(expanded.namespace.expect("root namespace")),
            "urn:cache:three"
        );
        assert_eq!(
            parser
                .interner
                .resolve(attributes[0].expanded.namespace.expect("p namespace")),
            "urn:cache:three"
        );
        assert_eq!(
            parser
                .interner
                .resolve(attributes[1].expanded.namespace.expect("q namespace")),
            "urn:cache:four"
        );
        assert_eq!(attributes[0].value.as_str(), "3");
        assert_eq!(attributes[1].value.as_str(), "4");
        parser.ns_pop(parser.ns_stack.len());
        parser.open.clear();
        parser.depth = 0;
        parser.pending_end = None;
        let duplicate = "<p:r xmlns:p='urn:cache:same' xmlns:q='urn:cache:same' p:a='5' q:a='6'/>";
        let mut attributes = Vec::new();
        let mut declared = Vec::new();
        assert!(
            parser
                .parse_simple_qualified_attributes(
                    duplicate,
                    "p:r",
                    5,
                    true,
                    &mut attributes,
                    &mut declared,
                )
                .unwrap_or_else(|_| panic!("duplicate declines to the general parser"))
                .is_none()
        );
        assert_eq!(attributes.len(), 0);
        assert_eq!(declared, []);
        assert_eq!(parser.ns_stack, []);
    }

    #[test]
    fn replay_qualified_attribute_scan_keeps_ncname_equals_and_exact_name_limits() {
        let parser = Parser::new(ReaderOptions::default().with_max_name_len(3));
        for (input, full, prefix_len) in [("abc = 'v'", "abc", 0), ("p:a\t=\r\n\"v\"", "p:a", 1)] {
            let (attribute, end) = parser
                .scan_simple_qualified_attribute(input, 0)
                .expect("an exact-limit qualified name with whitespace must scan");
            assert_eq!(attribute.full, full);
            assert_eq!(attribute.prefix_len, prefix_len);
            assert_eq!(attribute.value, "v");
            assert_eq!(end, input.len());
        }
        for input in [":a='v'", "p::='v'", "a?'v'", "abcd='v'", "a 'v'"] {
            assert!(
                parser.scan_simple_qualified_attribute(input, 0).is_none(),
                "{input}"
            );
        }
    }

    #[test]
    fn replay_qualified_eight_attribute_tag_can_clear_the_default_namespace() {
        let mut parser = Parser::new(ReaderOptions::default());
        let input = "<r xmlns='' a='0' b='1' c='2' d='3' e='4' f='5' g='6'>";
        let event = parser
            .parse_simple_qualified_attributes(
                input,
                "r",
                3,
                false,
                &mut Vec::new(),
                &mut Vec::new(),
            )
            .unwrap_or_else(|_| panic!("a legal namespace reset must parse"))
            .expect("eight attributes fit inline");
        match event {
            XmlEvent::StartElement {
                attributes,
                namespaces,
                expanded,
                empty,
                ..
            } => {
                assert_eq!(attributes.len(), 7);
                assert_eq!(namespaces.len(), 1);
                assert_eq!(namespaces[0].prefix, None);
                assert_eq!(namespaces[0].uri, Atom::EMPTY);
                assert_eq!(expanded.namespace, None);
                assert!(!empty);
            }
            other => panic!("expected a start tag, got {other:?}"),
        }
        assert_eq!(parser.pos, input.len());
    }

    #[test]
    fn replay_interner_failure_declines_before_attributes_and_still_reports_validating_capacity() {
        let mut parser = Parser::new(ReaderOptions::default());
        parser.set_name_capacity_limits(parser.interner.len(), usize::MAX);
        assert!(matches!(
            parser.parse_remaining_simple_attributes(
                "c='3'>",
                "r",
                0,
                [("a", "1"), ("b", "2")],
                &mut Vec::new(),
                &mut Vec::new(),
            ),
            Ok(None)
        ));
        assert!(parser.skips_declined_qualified("r"));

        let mut parser = Parser::new(ReaderOptions::default());
        parser.interner.intern("r");
        parser.set_name_capacity_limits(parser.interner.len(), usize::MAX);
        assert!(matches!(
            parser.parse_simple_qualified_attributes(
                "q:a='v'>",
                "r",
                0,
                false,
                &mut Vec::new(),
                &mut Vec::new(),
            ),
            Ok(None)
        ));
        assert_eq!(parser.ns_stack, []);

        let mut parser = Parser::new(ReaderOptions::default().with_dtd(DtdPolicy::Validate));
        let prefix = parser.interner.intern("p");
        let uri = parser.interner.intern("urn:p");
        parser.interner.intern("r");
        parser.interner.intern("a");
        parser.ns_push(Some(prefix), uri);
        parser.set_name_capacity_limits(parser.interner.len(), usize::MAX);
        let failure = parser
            .parse_simple_qualified_attributes(
                "p:a='v'>",
                "p:r",
                0,
                false,
                &mut Vec::new(),
                &mut Vec::new(),
            )
            .expect_err("interning the full validating element name exceeds capacity");
        assert!(matches!(failure, ParseFailure::Error(error) if error.is_capacity_exceeded()));
    }

    #[test]
    fn replay_uncached_prefixed_end_tags_require_the_entire_literal_qname() {
        for (open, end, valid) in [
            ("pp:r", "</pp:r>", true),
            ("pp:r", "</qp:r>", false),
            ("pp:r", "</ppXr>", false),
            ("pp:r", "</qp:r>pp", false),
            ("pp:p", "</pp:q>", false),
            ("pp:r", "</pp:r >", true),
        ] {
            let mut parser = Parser::new(ReaderOptions::default());
            let start = format!("<{open} xmlns:pp='urn:p'>");
            parser
                .parse_start_tag(&start, true)
                .unwrap_or_else(|_| panic!("the open tag must parse"));
            parser.open.last_mut().expect("one open element").end_key = EndTagKey::NONE;
            parser.pos = 0;
            let result = parser.parse_end_tag(end, true);
            if valid {
                assert!(
                    matches!(result, Ok(Some(XmlEvent::EndElement { .. }))),
                    "{end}"
                );
                assert!(parser.open.is_empty());
            } else {
                assert!(
                    matches!(result, Err(ParseFailure::Error(error)) if error.is_mismatched_end_tag()),
                    "{end}"
                );
                assert_eq!(parser.open.len(), 1);
            }
        }
    }

    #[test]
    fn replay_idrefs_colons_depend_on_namespace_processing() {
        for namespaces in [false, true] {
            let mut parser = Parser::new(ReaderOptions::default().with_namespaces(namespaces));
            let declaration = declaration(&mut parser, "r", "a", "IDREFS", None);
            let result = parser.validate_attribute_value(&declaration, "id other:name");
            if namespaces {
                assert!(result.is_err());
                assert_eq!(parser.idrefs.len(), 1);
            } else {
                result.unwrap_or_else(|_| {
                    panic!("a colon belongs to an XML Name when namespaces are disabled")
                });
                assert_eq!(parser.idrefs.len(), 2);
            }
        }
    }

    #[test]
    fn replay_complete_and_preflighted_tags_both_record_a_reusable_attribute_shape() {
        for complete in [false, true] {
            let mut parser = Parser::new(ReaderOptions::default());
            if !complete {
                parser.preflighted_tag.set(Some(0));
            }
            let input = "<r a='1' b='2' c='3'>";
            let event = parser
                .parse_start_tag(input, complete)
                .unwrap_or_else(|_| panic!("the complete tag parses"));
            assert!(
                matches!(event, XmlEvent::StartElement { attributes, .. } if attributes.len() == 3)
            );
            let shape = parser
                .attribute_shapes
                .as_mut()
                .expect("the simple tag records its shape")
                .entry("r");
            assert!(shape.is_for("r"));
            assert_eq!(
                shape.names().map(|(_, name)| name).collect::<Vec<_>>(),
                ["a", "b", "c"]
            );
        }
    }

    #[test]
    fn starts_with_short_and_simple_attribute_value_boundaries() {
        let full = b"abcdefghij";
        for len in 1..=full.len() {
            let needle = &full[..len];
            assert!(starts_with_short(needle, needle), "exact len {len}");
            assert!(
                !starts_with_short(&needle[..len - 1], needle),
                "short {len}"
            );

            let mut longer = Vec::from(needle);
            longer.push(b'z');
            assert!(starts_with_short(&longer, needle), "longer {len}");

            let mut diff_last = Vec::from(needle);
            diff_last[len - 1] = b'Z';
            assert!(!starts_with_short(&diff_last, needle), "diff last {len}");

            let mut diff_first = Vec::from(needle);
            diff_first[0] = b'Z';
            assert!(!starts_with_short(&diff_first, needle), "diff first {len}");
        }

        assert_eq!(
            read_simple_attribute_value("\"1234\"", 0, false, 4),
            Some(("1234", 6))
        );
        assert_eq!(
            read_simple_attribute_value("\"'1234'\"", 1, false, 4),
            Some(("1234", 7))
        );
        assert_eq!(read_simple_attribute_value("\"12345\"", 0, false, 4), None);

        let parser = Parser::new(ReaderOptions::default());
        assert_eq!(
            parser.scan_simple_unprefixed_attribute("<r a =\"1\"/>", 3),
            Some(("a", "1", 9))
        );
        let mut bad = Parser::new(ReaderOptions::default());
        let _ = bad.parse_start_tag("<r a =\"'1'>", true).unwrap_err();
    }

    #[test]
    fn read_shaped_attributes_separator_equals_limit_and_trailing_close_edges() {
        let mut parser = Parser::new(ReaderOptions::default());
        let names = [
            (parser.interner.intern("a"), "a"),
            (parser.interner.intern("b"), "b"),
            (parser.interner.intern("c"), "c"),
        ];
        let mut shape = AttributeShape::default();
        shape.record("r", names.into_iter());

        for invalid in [
            "a='1'xb='2' c='3'>",
            "a='1'x b='2' c='3'>",
            "ax='1' b='2' c='3'>",
        ] {
            assert!(
                read_shaped_attributes(&shape, invalid, 0, &mut Vec::new(), false, usize::MAX)
                    .is_none(),
                "{invalid}"
            );
        }

        for (input, empty) in [
            ("a='1'  b='2' c='3'>", false),
            ("a ='1' b='2' c='3'>", false),
            ("a='1' b='2' c='3' />", true),
        ] {
            let mut attributes = Vec::new();
            assert_eq!(
                read_shaped_attributes(&shape, input, 0, &mut attributes, false, usize::MAX),
                Some((input.len(), empty)),
                "{input}"
            );
            assert_eq!(
                attributes
                    .iter()
                    .map(|a| a.value.as_str())
                    .collect::<Vec<_>>(),
                ["1", "2", "3"],
                "{input}"
            );
        }

        let mut exact_limit = Vec::new();
        let exact_input = "a='12' b='2' c='3'>";
        assert_eq!(
            read_shaped_attributes(&shape, exact_input, 0, &mut exact_limit, false, 2),
            Some((exact_input.len(), false))
        );
        assert_eq!(exact_limit[0].value.as_str(), "12");
    }

    #[test]
    fn end_tag_and_start_tag_value_and_name_capacity_limits() {
        for (limit, end_tag, expected_ok) in [
            (5, "</ab>", true),
            (4, "</ab>", false),
            (6, "</ab >", true),
            (5, "</ab >", false),
        ] {
            let mut parser = Parser::new(ReaderOptions::default().with_max_lexical_len(limit));
            assert!(parser.parse_start_tag("<ab>", true).is_ok());
            parser.pos = 0;
            let result = parser.parse_end_tag(end_tag, true);
            if expected_ok {
                assert!(matches!(result, Ok(Some(XmlEvent::EndElement { .. }))));
            } else {
                assert!(matches!(
                    result,
                    Err(ParseFailure::Error(error))
                        if error.category() == crate::ErrorCategory::ResourceLimit
                ));
            }
        }

        let mut parser = Parser::new(ReaderOptions::default().with_max_text_len(4));
        let ok_uri = parser.interner.intern("1234");
        let long_uri = parser.interner.intern("12345");
        assert!(
            parser
                .check_start_tag_value_lengths(
                    &[],
                    &[NamespaceBinding {
                        prefix: None,
                        uri: ok_uri,
                    }],
                )
                .is_ok()
        );
        let err = parser
            .check_start_tag_value_lengths(
                &[],
                &[NamespaceBinding {
                    prefix: None,
                    uri: long_uri,
                }],
            )
            .expect_err("namespace URI exceeding max_text_len must fail");
        assert!(matches!(
            err,
            ParseFailure::Error(error)
                if error.category() == crate::ErrorCategory::ResourceLimit
                    && error.context() == Some("attribute value length limit exceeded")
        ));

        assert!(matches!(
            parser.ns_binding_value("r", "xmlns", "1234", false),
            Ok(uri) if uri.as_ref() == "1234"
        ));
        let ns_err = parser
            .ns_binding_value("r", "xmlns", "12345", false)
            .expect_err("namespace URI over max_text_len must fail");
        assert!(matches!(
            ns_err,
            ParseFailure::Error(error)
                if error.category() == crate::ErrorCategory::ResourceLimit
                    && error.context() == Some("attribute value length limit exceeded")
        ));

        let mut cap_parser = Parser::new(ReaderOptions::default());
        let prefix = cap_parser.interner.intern("p");
        let uri = cap_parser.interner.intern("urn:p");
        cap_parser.ns_push(Some(prefix), uri);
        cap_parser.set_name_capacity_limits(cap_parser.interner.len(), usize::MAX);
        let cap_err = cap_parser
            .finish_attribute_free_start_tag("p:local", true, true)
            .expect_err("interning element local name over capacity must fail");
        assert!(matches!(
            cap_err,
            ParseFailure::Error(error) if error.is_capacity_exceeded()
        ));
    }

    #[test]
    fn normalize_tokenized_attributes_handles_large_prefixed_and_standalone_errors() {
        let mut parser = Parser::new(ReaderOptions::default().with_dtd(DtdPolicy::Validate));
        let prefix = parser.interner.intern("p");
        let ns = parser.interner.intern("urn:p");
        for idx in 0..=LINEAR_SCAN_LIMIT {
            let name = format!("p:a{idx}");
            let mut decl = declaration(&mut parser, "r", &name, "NMTOKENS", None);
            decl.external = true;
            parser.att_decls.push(decl);
        }
        let a0 = parser.interner.intern("a0");
        let a1 = parser.interner.intern("a1");
        let mut attrs = [
            Attribute {
                name: QName {
                    prefix: Some(prefix),
                    local: a0,
                },
                expanded: ExpandedName::new(Some(ns), a0),
                value: XmlText::Borrowed("  x  "),
            },
            Attribute {
                name: QName {
                    prefix: Some(prefix),
                    local: a1,
                },
                expanded: ExpandedName::new(Some(ns), a1),
                value: XmlText::Borrowed("  y  "),
            },
        ];
        assert!(
            parser
                .normalize_tokenized_attributes(&mut attrs, "r")
                .is_ok()
        );
        assert_eq!(attrs[0].value.as_str(), "x");
        assert_eq!(attrs[1].value.as_str(), "y");

        parser.standalone = true;
        attrs[0].value = XmlText::Borrowed("  x  ");
        let large_err = parser
            .normalize_tokenized_attributes(&mut attrs[..1], "r")
            .expect_err("standalone external tokenized normalization must error in large branch");
        assert!(matches!(
            large_err,
            ParseFailure::Error(error) if error.is_well_formedness()
        ));

        let mut small_parser = Parser::new(ReaderOptions::default().with_dtd(DtdPolicy::Validate));
        small_parser.standalone = true;
        for idx in 0..LINEAR_SCAN_LIMIT {
            let name = format!("c{idx}");
            let decl = declaration(&mut small_parser, "r", &name, "CDATA", None);
            small_parser.att_decls.push(decl);
        }
        let mut tok = declaration(&mut small_parser, "r", "t0", "NMTOKENS", None);
        tok.external = true;
        small_parser.att_decls.push(tok);
        let t0 = small_parser.interner.intern("t0");
        let mut small_attrs = [Attribute {
            name: QName::local(t0),
            expanded: ExpandedName::no_namespace(t0),
            value: XmlText::Borrowed("  z  "),
        }];
        let small_err = small_parser
            .normalize_tokenized_attributes(&mut small_attrs, "r")
            .expect_err("standalone external tokenized normalization must error in small branch");
        assert!(matches!(
            small_err,
            ParseFailure::Error(error) if error.is_well_formedness()
        ));
    }

    // coverage:off -- the closed set of Error constructors is exhausted above; unknown kinds fail the test oracle.
    fn error_message(error: &Error) -> &'static str {
        if error.is_unexpected_eof() {
            "unexpected end of input"
        } else if error.is_malformed_tag() {
            "malformed tag"
        } else if error.is_mismatched_end_tag() {
            "mismatched end tag"
        } else if error.is_undeclared_prefix() {
            "undeclared namespace prefix"
        } else if error.is_duplicate_attribute() {
            "duplicate attribute"
        } else if error.is_invalid_char() {
            "invalid XML character"
        } else if error.is_invalid_encoding() {
            "invalid or unsupported encoding"
        } else if error.is_entity_limit_exceeded() {
            "entity expansion limit exceeded"
        } else if error.is_invalid_entity_reference() {
            "invalid entity reference"
        } else if error.is_invalid_xml_declaration() {
            "invalid XML declaration"
        } else if error.is_invalid_name() {
            "invalid XML name"
        } else if error.is_depth_limit_exceeded() {
            "maximum nesting depth exceeded"
        } else if error.is_not_single_root() {
            "document does not have a single root element"
        } else if error.is_malformed_doctype() {
            "malformed DOCTYPE"
        } else if error.is_dtd_prohibited() {
            "DTD processing is prohibited"
        } else if error.is_well_formedness() {
            "well-formedness constraint violated"
        } else if error.is_xinclude() {
            "XInclude processing error"
        } else if error.is_capacity_exceeded() {
            "document representation capacity exceeded"
        } else if error.category() == crate::ErrorCategory::ResourceLimit {
            "resource limit exceeded"
        } else {
            panic!("unknown error classification: {error:?}")
        }
    }
    // coverage:on

    /// A readable oracle record with one line per case: a label, the case's input, and its
    /// observable results. [`assert_transcript`] compares it with a committed expectation file.
    #[derive(Default)]
    struct Transcript(String);

    impl Transcript {
        fn new() -> Self {
            Self::default()
        }

        /// Start the line of a new case.
        fn case(&mut self, label: &str) {
            if !self.0.is_empty() {
                self.0.push('\n');
            }
            self.0.push_str(label);
            self.0.push(':');
        }

        fn raw(&mut self, token: &str) {
            if !self.0.ends_with('=') {
                self.0.push(' ');
            }
            self.0.push_str(token);
        }

        fn str(&mut self, value: &str) {
            self.raw(&word(value));
        }

        fn usize(&mut self, value: usize) {
            self.raw(&format!("{value}"));
        }

        fn bool(&mut self, value: bool) {
            self.raw(if value { "true" } else { "false" });
        }

        fn key(&mut self, key: &str) {
            self.raw(key);
            self.0.push('=');
        }
    }

    /// `value` bare when it is a nonempty run of name-like characters, otherwise quoted.
    fn word(value: &str) -> String {
        let bare = !value.is_empty()
            && value.chars().all(|c| {
                c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':' | '/' | '{' | '}')
            });
        if bare {
            String::from(value)
        } else {
            format!("{value:?}")
        }
    }

    fn list(items: impl Iterator<Item = String>) -> String {
        format!("[{}]", items.collect::<Vec<_>>().join(","))
    }

    /// Compare `transcript` with `tests/reader/data/element_oracles/{name}.txt` and name every
    /// case whose line differs. `EXEMEL_ELEMENT_ORACLE_BLESS=1` rewrites the file instead; review
    /// the resulting diff case by case before committing it.
    fn assert_transcript(name: &str, transcript: &Transcript) {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/reader/data/element_oracles")
            .join(format!("{name}.txt"));
        if env::var_os("EXEMEL_ELEMENT_ORACLE_BLESS").is_some() {
            fs::create_dir_all(path.parent().expect("the oracle file has a directory"))
                .expect("the oracle directory is writable");
            fs::write(&path, format!("{}\n", transcript.0)).expect("the oracle is writable");
            return;
        }
        let expected =
            fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        let mut expected_lines = expected.lines();
        let mut actual_lines = transcript.0.lines();
        let mut changed = Vec::new();
        let mut case = 0;
        loop {
            case += 1;
            let (expected, actual) = (expected_lines.next(), actual_lines.next());
            if expected.is_none() && actual.is_none() {
                break;
            }
            if expected != actual {
                changed.push(format!(
                    "case {case}\n  expected: {}\n  actual:   {}",
                    expected.unwrap_or("<no case>"),
                    actual.unwrap_or("<no case>")
                ));
            }
        }
        assert!(
            changed.is_empty(),
            "{name}: {} cases changed; the first are:\n{}",
            changed.len(),
            changed[..changed.len().min(8)].join("\n")
        );
    }

    fn record_failure(transcript: &mut Transcript, failure: &ParseFailure) {
        match failure {
            ParseFailure::Error(error) => {
                transcript.str("error");
                transcript.str(error_message(error));
                transcript.str(error.context().unwrap_or(""));
            }
            ParseFailure::NeedMore => transcript.str("more"),
            ParseFailure::NeedResource {
                public_id,
                system_id,
            } => {
                transcript.str("resource");
                transcript.str(public_id.as_deref().unwrap_or(""));
                transcript.str(system_id);
            }
        }
    }

    fn qname_text(parser: &Parser, name: QName) -> String {
        let local = parser.interner.resolve(name.local);
        name.prefix.map_or_else(
            || String::from(local),
            |prefix| format!("{}:{local}", parser.interner.resolve(prefix)),
        )
    }

    fn record_qname(transcript: &mut Transcript, parser: &Parser, name: QName) {
        transcript.str(&qname_text(parser, name));
    }

    fn record_expanded(
        transcript: &mut Transcript,
        parser: &Parser,
        namespace: Option<Atom>,
        local: Atom,
    ) {
        let local = parser.interner.resolve(local);
        match namespace {
            Some(namespace) => transcript.str(&format!(
                "{{{}}}{local}",
                parser.interner.resolve(namespace)
            )),
            None => transcript.str(local),
        }
    }

    fn raw_attr_text(parser: &Parser, attr: &RawAttr<'_>) -> String {
        match attr {
            RawAttr::Input { full, .. } => String::from(*full),
            RawAttr::Default {
                declaration,
                prefix,
                local,
            } => format!(
                "default#{declaration}:{}",
                qname_text(
                    parser,
                    QName {
                        prefix: *prefix,
                        local: *local,
                    }
                )
            ),
        }
    }

    fn record_event(transcript: &mut Transcript, parser: &Parser, event: &XmlEvent<'_>) {
        match event {
            XmlEvent::StartElement {
                name,
                expanded,
                attributes,
                namespaces,
                empty,
            } => {
                transcript.str("start");
                record_qname(transcript, parser, *name);
                record_expanded(transcript, parser, expanded.namespace, expanded.local);
                transcript.key("empty");
                transcript.bool(*empty);
                transcript.key("attributes");
                transcript.usize(attributes.len());
                for attribute in attributes {
                    record_qname(transcript, parser, attribute.name);
                    record_expanded(
                        transcript,
                        parser,
                        attribute.expanded.namespace,
                        attribute.expanded.local,
                    );
                    transcript.str(attribute.value.as_str());
                }
                transcript.key("namespaces");
                transcript.usize(namespaces.len());
                for namespace in namespaces {
                    transcript.str(
                        namespace
                            .prefix
                            .map_or("", |prefix| parser.interner.resolve(prefix)),
                    );
                    transcript.str(parser.interner.resolve(namespace.uri));
                }
            }
            XmlEvent::EndElement { name, expanded } => {
                transcript.str("end");
                record_qname(transcript, parser, *name);
                record_expanded(transcript, parser, expanded.namespace, expanded.local);
            }
            _ => transcript.str("other"),
        }
    }

    /// The parser state a later event depends on: the input consumed, the open-element stack
    /// with its `xml:space`, the in-scope bindings, queued events, and the ID bookkeeping.
    fn record_state(transcript: &mut Transcript, parser: &Parser) {
        let resolve = |atom: Atom| word(parser.interner.resolve(atom));
        transcript.key("pos");
        transcript.usize(parser.pos);
        transcript.key("depth");
        transcript.usize(parser.depth);
        transcript.key("root");
        transcript.bool(parser.saw_root);
        transcript.key("open");
        transcript.raw(&list(parser.open.iter().map(|open| {
            let name = word(&qname_text(parser, open.name));
            if open.xml_space == XmlSpace::Preserve {
                format!("{name}+preserve")
            } else {
                name
            }
        })));
        transcript.key("ns");
        transcript.raw(&list(parser.ns_stack.iter().map(|&(prefix, uri)| {
            format!(
                "{}={}",
                prefix.map_or_else(|| word(""), resolve),
                resolve(uri)
            )
        })));
        transcript.key("pending_end");
        transcript.bool(parser.pending_end.is_some());
        transcript.key("pending");
        transcript.usize(parser.pending.len());
        transcript.key("preserve");
        transcript.bool(parser.xml_space == XmlSpace::Preserve);
        transcript.key("ids");
        transcript.raw(&list(parser.ids_declared.iter().map(|&id| resolve(id))));
        transcript.key("idrefs");
        transcript.raw(&list(parser.idrefs.iter().map(|&idref| resolve(idref))));
        transcript.key("frames");
        transcript.usize(parser.validation_stack.len());
    }

    fn record_top_frame(transcript: &mut Transcript, parser: &Parser) {
        if let Some(frame) = parser.validation_stack.last() {
            for (key, value) in [
                ("declared", frame.declared),
                ("allows_text", frame.allows_text),
                ("empty", frame.is_empty),
                ("external", frame.external_element_content),
            ] {
                transcript.key(key);
                transcript.bool(value);
            }
        }
    }

    fn record_start(
        transcript: &mut Transcript,
        parser: &mut Parser,
        label: &str,
        input: &str,
        complete: bool,
    ) {
        transcript.case(label);
        transcript.str(input);
        if !complete {
            transcript.str("partial");
        }
        match parser.parse_start_tag(input, complete) {
            Ok(event) => record_event(transcript, parser, &event),
            Err(failure) => record_failure(transcript, &failure),
        }
        record_state(transcript, parser);
    }

    fn declaration(
        parser: &mut Parser,
        element: &str,
        attribute: &str,
        ty: &str,
        value: Option<&str>,
    ) -> AttDecl {
        let element_qname = parser.interner.intern(element);
        let attribute_atom = parser.interner.intern(
            attribute
                .split_once(':')
                .map_or(attribute, |(_, local)| local),
        );
        AttDecl {
            element_full: Box::from(element),
            element_qname,
            element: element_qname,
            attribute_full: Box::from(attribute),
            attribute_qname: parser.interner.intern(attribute),
            attribute: attribute_atom,
            value: value.map(Box::from),
            value_offset: None,
            fixed: false,
            is_id: ty == "ID",
            tokenized: ty != "CDATA",
            att_type: AttDecl::type_name(ty),
            required: false,
            external: false,
        }
    }

    #[test]
    fn default_raw_attr_handles_missing_values_and_invalid_names() {
        let mut parser = Parser::new(ReaderOptions::default());
        let present = declaration(&mut parser, "r", "p:a", "CDATA", Some("v"));
        let missing = declaration(&mut parser, "r", "p:a", "CDATA", None);
        let invalid = declaration(&mut parser, "r", "p:", "CDATA", Some("v"));
        parser.att_decls.extend([present, missing, invalid]);

        assert!(matches!(
            parser.default_raw_attr(0),
            Ok(Some(RawAttr::Default { .. }))
        ));
        assert!(matches!(parser.default_raw_attr(1), Ok(None)));
        assert!(matches!(parser.default_raw_attr(2), Ok(None)));

        let mut no_namespaces = Parser::new(ReaderOptions::default().with_namespaces(false));
        let invalid = declaration(&mut no_namespaces, "r", "p:", "CDATA", Some("v"));
        no_namespaces.att_decls.push(invalid);
        assert!(matches!(
            no_namespaces.default_raw_attr(0),
            Ok(Some(RawAttr::Default { prefix: None, .. }))
        ));
    }

    #[test]
    fn simple_attribute_scanner_has_an_exact_dense_oracle() {
        let cases = [
            ("a='v'", 0),
            ("a=\"\"", 0),
            ("alpha_9-x.y = 'x y'", 0),
            (" a='v'", 1),
            ("a='<&'", 0),
            ("a='&amp;'", 0),
            ("a='\u{1f}'", 0),
            ("a='\u{7f}'", 0),
            ("a='~'", 0),
            ("a='v", 0),
            ("a=v", 0),
            ("a", 0),
            ("1a='v'", 0),
            (":a='v'", 0),
            ("a:b='v'", 0),
            ("xmlns='v'", 0),
            ("é='v'", 0),
            ("aé\u{b7}b='ü'", 0),
            ("a='x\u{85}é'", 0),
            ("\u{b7}a='v'", 0),
            ("a\u{d7}='v'", 0),
            ("aé\u{d7}='v'", 0),
            ("a\t=\r\n\"v\"", 0),
            ("a='v'x", 0),
        ];
        let mut transcript = Transcript::new();
        for (input, cursor) in cases {
            let parser = Parser::new(ReaderOptions::default());
            transcript.case("scan");
            transcript.str(input);
            transcript.key("cursor");
            transcript.usize(cursor);
            match parser.scan_simple_unprefixed_attribute(input, cursor) {
                Some((name, value, after)) => {
                    transcript.str("some");
                    transcript.str(name);
                    transcript.str(value);
                    transcript.usize(after);
                }
                None => transcript.str("none"),
            }
        }
        for input in ["é='v'", "a='é'", "a='\u{85}'"] {
            let mut parser = Parser::new(ReaderOptions::default());
            parser.doc_is_11 = true;
            transcript.case("scan XML 1.1");
            transcript.str(input);
            match parser.scan_simple_unprefixed_attribute(input, 0) {
                Some((name, value, after)) => {
                    transcript.str(name);
                    transcript.str(value);
                    transcript.usize(after);
                }
                None => transcript.str("none"),
            }
        }
        for limit in [0, 1, 2, 3, 4, 5, 6] {
            let parser = Parser::new(ReaderOptions::default().with_max_name_len(limit));
            transcript.case(&format!("scan max_name_len={limit}"));
            transcript.str("abc='z'");
            match parser.scan_simple_unprefixed_attribute("abc='z'", 0) {
                Some((name, value, after)) => {
                    transcript.str(name);
                    transcript.str(value);
                    transcript.usize(after);
                }
                None => transcript.str("none"),
            }
        }
        assert_transcript("simple_attribute_scanner", &transcript);
    }

    #[test]
    fn start_tag_paths_have_an_exact_dense_oracle() {
        let ordinary = [
            ("<r>", true),
            ("<r/>", true),
            ("<r >", true),
            ("<r   >", true),
            ("<r />", true),
            ("<r a='1'>", true),
            ("<r a = \"x y\"/>", true),
            ("<r a='1' b='2'>", true),
            ("<r aa='1' ba='2' ca='3'>", true),
            ("<r a='1' b='2'/>", true),
            ("<r a='1'a='2'>", true),
            ("<r a='1' a='2'>", true),
            ("<r a='&amp;'>", true),
            ("<r a='<'>", true),
            ("<r a='unterminated", true),
            ("<r a='unterminated", false),
            ("<r/", true),
            ("<r/", false),
            ("<r", true),
            ("<r", false),
            ("<p:r>", true),
            ("<r p:a='1'>", true),
            ("<r xmlns='urn:d'>", true),
            ("<p:r xmlns:p='urn:p' p:a='1'/>", true),
            ("<r xmlns:p='u' xmlns:q='u' p:a='1' q:a='2'/>", true),
            ("<r xmlns='http://www.w3.org/XML/1998/namespace'/>", true),
            ("<r xmlns:xml='wrong'/>", true),
            ("<r xmlns:xmlns='u'/>", true),
            ("<r xmlns:p='http://www.w3.org/2000/xmlns/'/>", true),
            ("<r xml:space='preserve'>", true),
            ("<r space='preserve'>", true),
        ];
        let mut transcript = Transcript::new();
        for (input, complete) in ordinary {
            let mut parser = Parser::new(ReaderOptions::default());
            record_start(&mut transcript, &mut parser, "default", input, complete);
        }

        for (input, complete) in ordinary {
            let mut parser =
                Parser::new(ReaderOptions::default().with_entity_references_as_events(true));
            record_start(
                &mut transcript,
                &mut parser,
                "entity_events",
                input,
                complete,
            );
        }

        for input in [
            "<r/>",
            "<r / >",
            "<r @ a='v'>",
            "<r a>",
            "<r a='1' a='2'>",
            "<r a='1'/junk>",
            "<r a='1' b='2'>",
        ] {
            let mut parser = Parser::new(ReaderOptions::default().with_recover(true));
            record_start(&mut transcript, &mut parser, "recover", input, true);
        }

        for limit in [0, 1, 2, 3] {
            let mut parser =
                Parser::new(ReaderOptions::default().with_max_attributes_per_element(limit));
            let label = format!("max_attributes={limit}");
            record_start(
                &mut transcript,
                &mut parser,
                &label,
                "<r a='1' b='2'>",
                true,
            );
        }
        for limit in [0, 1, 2, 3, 4] {
            let mut parser = Parser::new(ReaderOptions::default().with_max_name_len(limit));
            let label = format!("max_name_len={limit}");
            record_start(&mut transcript, &mut parser, &label, "<abc a='v'>", true);
        }
        for limit in [0, 1, 2] {
            let mut parser = Parser::new(ReaderOptions::default().with_max_depth(limit));
            let label = format!("max_depth={limit}");
            record_start(&mut transcript, &mut parser, &label, "<r>", true);
        }

        let many = format!(
            "<r {}/>",
            (0..=LINEAR_SCAN_LIMIT + 2)
                .map(|index| format!("a{index}='{index}'"))
                .collect::<Vec<_>>()
                .join(" ")
        );
        let mut parser =
            Parser::new(ReaderOptions::default().with_entity_references_as_events(true));
        record_start(&mut transcript, &mut parser, "many_attributes", &many, true);

        let many_distinct = format!(
            "<r {}/>",
            (0..=LINEAR_SCAN_LIMIT + 2)
                .map(|index| format!("n{index:02}x='{index}'"))
                .collect::<Vec<_>>()
                .join(" ")
        );
        let mut parser =
            Parser::new(ReaderOptions::default().with_entity_references_as_events(true));
        record_start(
            &mut transcript,
            &mut parser,
            "many_distinct_attributes",
            &many_distinct,
            true,
        );

        let duplicate = format!(
            "<r {} a0='duplicate'/>",
            (0..=LINEAR_SCAN_LIMIT + 1)
                .map(|index| format!("a{index}='{index}'"))
                .collect::<Vec<_>>()
                .join(" ")
        );
        let mut parser =
            Parser::new(ReaderOptions::default().with_entity_references_as_events(true));
        record_start(
            &mut transcript,
            &mut parser,
            "late_duplicate",
            &duplicate,
            true,
        );

        let expanded_duplicate = format!(
            "<r {} {}/>",
            (0..=LINEAR_SCAN_LIMIT + 1)
                .map(|index| format!("xmlns:p{index}='urn:same'"))
                .collect::<Vec<_>>()
                .join(" "),
            (0..=LINEAR_SCAN_LIMIT + 1)
                .map(|index| format!("p{index}:a{index}='{index}'"))
                .chain(iter::once(String::from("p0:a17='duplicate'")))
                .collect::<Vec<_>>()
                .join(" ")
        );
        let mut parser = Parser::new(ReaderOptions::default().with_max_attributes_per_element(128));
        record_start(
            &mut transcript,
            &mut parser,
            "expanded_duplicate",
            &expanded_duplicate,
            true,
        );

        assert_transcript("start_tag_paths", &transcript);
    }

    /// The single-pass parsers must give the general parser's event, error, and state for every
    /// namespaced tag. Entity-event mode never takes a single-pass parser, and without `&` or a
    /// tab in a value its results are otherwise the same, so it is the oracle here.
    #[test]
    fn qualified_start_tags_match_the_general_parser() {
        const ELEMENTS: [&str; 7] = ["r", "p:r", "q:r", "z:r", "xml:r", "xmlns:r", "p:r:s"];
        const PIECES: [&str; 32] = [
            "a='1'",
            "p:a='1'",
            "q:a='2'",
            "z:a='3'",
            "xml:a='4'",
            "xmlns:a='5'",
            "xmlns='urn:n'",
            "xmlns=''",
            "xmlns:p='urn:n'",
            "xmlns:p=''",
            "xmlns:q='urn:p'",
            "xmlns:z='urn:z'",
            "xmlns:xml='http://www.w3.org/XML/1998/namespace'",
            "xmlns:xml='urn:x'",
            "xmlns:x='http://www.w3.org/XML/1998/namespace'",
            "xmlns:xmlns='urn:x'",
            "xmlns:x='http://www.w3.org/2000/xmlns/'",
            "xmlns='http://www.w3.org/2000/xmlns/'",
            "xmlns='http://www.w3.org/XML/1998/namespace'",
            "xml:space='preserve'",
            "xml:space='default'",
            "xmlns:a:b='u'",
            "p:='1'",
            "p:1a='1'",
            "p:é='1'",
            "é:a='1'",
            "p:a = \"x y\"",
            "p:a='say \"hi\"'",
            "p:a='é'",
            "p:a='<'",
            "p:a",
            "p:a='1'q:b='2'",
        ];
        let contexts = [
            ("", false),
            ("<o xmlns:p='urn:p' xmlns:q='urn:p' xmlns='urn:d'>", false),
            ("<o xmlns:p='urn:p'><m xmlns:p=''>", true),
        ];
        let tags = ELEMENTS.iter().flat_map(|element| {
            let singles = PIECES.iter().map(|piece| vec![*piece]);
            let pairs = PIECES
                .iter()
                .flat_map(|first| PIECES.iter().map(move |second| vec![*first, *second]));
            singles.chain(pairs).flat_map(move |pieces| {
                let body = pieces.join(" ");
                [
                    format!("<{element} {body}>"),
                    format!("<{element} {body} />"),
                ]
            })
        });
        let mut cases = 0;
        for tag in tags {
            for (context, xml_11) in contexts {
                for version_11 in [false, true] {
                    if xml_11 && !version_11 {
                        continue;
                    }
                    let input = format!("{context}{tag}");
                    let parse = |options: ReaderOptions| {
                        let mut parser = Parser::new(options);
                        parser.doc_is_11 = version_11;
                        let mut transcript = Transcript::new();
                        while parser.pos < input.len() {
                            transcript.case("tag");
                            match parser.parse_start_tag(&input, true) {
                                Ok(event) => record_event(&mut transcript, &parser, &event),
                                Err(failure) => {
                                    record_failure(&mut transcript, &failure);
                                    record_state(&mut transcript, &parser);
                                    break;
                                }
                            }
                            record_state(&mut transcript, &parser);
                        }
                        transcript.0
                    };
                    let actual = parse(ReaderOptions::default());
                    let expected =
                        parse(ReaderOptions::default().with_entity_references_as_events(true));
                    assert_eq!(actual, expected, "{input} (XML 1.1: {version_11})");
                    cases += 1;
                }
            }
        }
        assert!(cases > 40_000, "{cases}");

        let nine = (0..9)
            .map(|index| format!("p:a{index}='{index}'"))
            .collect::<Vec<_>>()
            .join(" ");
        let limited = [
            (
                format!("<p:r xmlns:p='u' {nine}/>"),
                ReaderOptions::default().with_max_attributes_per_element(9),
            ),
            (
                format!("<p:r xmlns:p='u' {nine}/>"),
                ReaderOptions::default().with_max_attributes_per_element(10),
            ),
            (
                String::from("<p:r xmlns:p='u' p:a='1' p:b='2'/>"),
                ReaderOptions::default().with_max_attributes_per_element(2),
            ),
            (
                String::from("<p:r xmlns:p='u' p:abc='1'/>"),
                ReaderOptions::default().with_max_name_len(5),
            ),
            (
                String::from("<p:r xmlns:p='u' p:abc='1'/>"),
                ReaderOptions::default().with_max_name_len(4),
            ),
            (
                String::from("<p:r xmlns:p='u' p:a='1'/>"),
                ReaderOptions::default().with_max_depth(0),
            ),
            (
                String::from("<p:r xmlns:p='u' p:a='1'/>"),
                ReaderOptions::default().with_namespaces(false),
            ),
        ];
        for (input, options) in limited {
            let parse = |options: ReaderOptions| {
                let mut parser = Parser::new(options);
                let mut transcript = Transcript::new();
                match parser.parse_start_tag(&input, true) {
                    Ok(event) => record_event(&mut transcript, &parser, &event),
                    Err(failure) => record_failure(&mut transcript, &failure),
                }
                record_state(&mut transcript, &parser);
                transcript.0
            };
            let actual = parse(options);
            let expected = parse(options.with_entity_references_as_events(true));
            assert_eq!(actual, expected, "{input}");
        }
    }

    #[test]
    fn simple_start_tag_dispatch_has_an_exact_dense_oracle() {
        let mut transcript = Transcript::new();
        for (input, raw_name, pos) in [
            ("<r a='1'>", "r", 2),
            ("<r a='1'/>", "r", 2),
            ("<r  a='1'  >", "r", 2),
            ("<r\ta = \"x y\"\r\n/>", "r", 2),
            ("<r a='1' b='2'>", "r", 2),
            ("<r a='1' b='2'/>", "r", 2),
            ("<r a='1'b='2'>", "r", 2),
            ("<r a='1' b='2' c='3'>", "r", 2),
            ("<r é='ü' b='2' ö='日本'/>", "r", 2),
            ("<r a='&amp;'>", "r", 2),
            ("<r xmlns='u'>", "r", 2),
            ("<p:r a='1'>", "p:r", 4),
            ("<p:r xmlns:p='u' p:a='1'/>", "p:r", 4),
            ("<p:r xmlns:p='u' xml:space='preserve'>", "p:r", 4),
            ("<r xml:id='i' a='1'>", "r", 2),
            ("<r a='1' xml:lang='en'/>", "r", 2),
            ("<r xmlns:p='u' xmlns:q='u' p:a='1' q:a='2'/>", "r", 2),
            ("<p:r xmlns:p=''>", "p:r", 4),
            ("<p:r xmlns:p='u' p:a='&amp;'>", "p:r", 4),
            ("<r>", "r", 2),
            ("<r a='1' ?", "r", 2),
        ] {
            let mut parser = Parser::new(ReaderOptions::default());
            parser.pos = pos;
            let mut attributes = Vec::new();
            let mut declared = Vec::new();
            transcript.case("simple_attributes");
            transcript.str(input);
            let parsed = parser
                .parse_simple_unprefixed_attributes(
                    input,
                    raw_name,
                    raw_name.as_bytes().contains(&b':'),
                    &mut attributes,
                    &mut declared,
                )
                .ok()
                .expect("these attribute cases must parse");
            match parsed {
                Some(event) => record_event(&mut transcript, &parser, &event),
                None => transcript.str("none"),
            }
            record_state(&mut transcript, &parser);
        }

        for limit in [0, 1, 2] {
            let mut parser =
                Parser::new(ReaderOptions::default().with_max_attributes_per_element(limit));
            parser.pos = 2;
            let mut attributes = Vec::new();
            let mut declared = Vec::new();
            transcript.case(&format!("simple_attributes max_attributes={limit}"));
            transcript.str("<r a='1' b='2'>");
            match parser.parse_simple_unprefixed_attributes(
                "<r a='1' b='2'>",
                "r",
                false,
                &mut attributes,
                &mut declared,
            ) {
                Ok(Some(event)) => record_event(&mut transcript, &parser, &event),
                Ok(None) => transcript.str("none"),
                Err(failure) => record_failure(&mut transcript, &failure),
            }
            record_state(&mut transcript, &parser);
        }
        let mut parser = Parser::new(ReaderOptions::default().with_max_depth(0));
        parser.pos = 2;
        let mut attributes = Vec::new();
        let mut declared = Vec::new();
        let failure = parser
            .parse_simple_unprefixed_attributes(
                "<r a='1'>",
                "r",
                false,
                &mut attributes,
                &mut declared,
            )
            .expect_err("the depth limit must reject the start tag");
        transcript.case("simple_attributes max_depth=0");
        transcript.str("<r a='1'>");
        record_failure(&mut transcript, &failure);
        record_state(&mut transcript, &parser);

        for input in ["<r a='1' b='2'>", "<r a='1' b='2'/>"] {
            let mut parser = Parser::new(ReaderOptions::default());
            parser.pos = 2;
            let mut attributes = Vec::new();
            let mut declared = Vec::new();
            let event = parser
                .parse_simple_unprefixed_attributes(
                    input,
                    "r",
                    false,
                    &mut attributes,
                    &mut declared,
                )
                .ok()
                .flatten()
                .expect("remaining attributes must complete the start tag");
            transcript.case("simple_attributes remaining");
            transcript.str(input);
            record_event(&mut transcript, &parser, &event);
            record_state(&mut transcript, &parser);
        }

        let mut parser = Parser::new(ReaderOptions::default());
        let stale = parser.interner.intern("stale");
        let attributes = vec![Attribute {
            name: QName::local(stale),
            expanded: ExpandedName::no_namespace(stale),
            value: XmlText::Borrowed("stale"),
        }];
        let declared = vec![NamespaceBinding {
            prefix: Some(stale),
            uri: stale,
        }];
        let event = parser
            .parse_start_tag_reusing("<r/>", true, attributes, declared)
            .ok()
            .expect("stale reusable buffers must not prevent a valid start tag");
        transcript.case("reused_buffers");
        transcript.str("<r/>");
        record_event(&mut transcript, &parser, &event);
        record_state(&mut transcript, &parser);

        assert_transcript("simple_start_tag_dispatch", &transcript);
    }

    #[test]
    fn general_start_tag_reuses_both_output_buffers() {
        let mut parser = Parser::new(ReaderOptions::default());
        let attributes = Vec::with_capacity(8);
        let declared = Vec::with_capacity(8);
        let attribute_storage = attributes.as_ptr();
        let namespace_storage = declared.as_ptr();
        let event = parser
            .parse_start_tag_reusing(
                "<p:r xmlns:p='urn:test' p:key='value'/>",
                false,
                attributes,
                declared,
            )
            .ok()
            .expect("namespace-qualified start tag");
        let XmlEvent::StartElement {
            attributes,
            namespaces,
            ..
        } = event
        else {
            panic!("expected start element");
        };
        assert_eq!(attributes.len(), 1);
        assert_eq!(namespaces.len(), 1);
        assert_eq!(attributes.as_ptr(), attribute_storage);
        assert_eq!(namespaces.as_ptr(), namespace_storage);
    }

    #[test]
    fn attribute_shapes_skip_the_scan_for_repeated_names_and_retry_declined_elements() {
        fn parse(parser: &mut Parser, input: &str) -> Option<Vec<(String, String)>> {
            parser.pos = 2;
            let parsed = parser
                .parse_simple_unprefixed_attributes(
                    input,
                    "r",
                    false,
                    &mut Vec::new(),
                    &mut Vec::new(),
                )
                .ok()
                .expect("these start tags must parse");
            let Some(XmlEvent::StartElement { attributes, .. }) = parsed else {
                return None;
            };
            Some(
                attributes
                    .iter()
                    .map(|attribute| {
                        (
                            String::from(parser.interner.resolve(attribute.name.local)),
                            String::from(attribute.value.as_str()),
                        )
                    })
                    .collect(),
            )
        }
        fn shape(parser: &mut Parser) -> Option<Vec<String>> {
            let shape = parser.attribute_shapes.as_deref_mut()?.entry("r");
            shape
                .is_for("r")
                .then(|| shape.names().map(|(_, name)| String::from(name)).collect())
        }
        let pairs = |items: &[(&str, &str)]| {
            items
                .iter()
                .map(|&(name, value)| (String::from(name), String::from(value)))
                .collect::<Vec<_>>()
        };

        let mut parser = Parser::new(ReaderOptions::default());
        assert_eq!(
            parse(&mut parser, "<r a='1' b='2'/>"),
            Some(pairs(&[("a", "1"), ("b", "2")]))
        );
        assert!(parser.attribute_shapes.is_none());
        let three = Some(pairs(&[("a", "1"), ("b", "2"), ("c", "3")]));
        assert_eq!(parse(&mut parser, "<r a='1' b='2' c='3'/>"), three);
        assert_eq!(
            shape(&mut parser),
            Some(vec!["a".into(), "b".into(), "c".into()])
        );

        // A recorded shape supplies the atoms, so a planted one shows the scan was skipped.
        let planted = parser.interner.intern("planted");
        parser
            .attribute_shapes
            .as_deref_mut()
            .unwrap()
            .entry("r")
            .record("r", iter::once((planted, "a")));
        assert_eq!(
            parse(&mut parser, "<r a='x'>"),
            Some(pairs(&[("planted", "x")]))
        );
        assert_eq!(
            parse(&mut parser, "<r a='x' b='y'>"),
            Some(pairs(&[("a", "x"), ("b", "y")]))
        );
        assert_eq!(shape(&mut parser), None);

        assert_eq!(parse(&mut parser, "<r a='1' b='2' c='3'/>"), three);
        let four = Some(pairs(&[("a", "1"), ("b", "2"), ("c", "3"), ("d", "4")]));
        assert_eq!(parse(&mut parser, "<r a='1' b='2' c='3' d='4'/>"), four);
        assert_eq!(parse(&mut parser, "<r a='1' b='2' c='3' d='4'/>"), four);
        assert_eq!(
            parse(&mut parser, "<r a='1' b='2' cd='3'/>"),
            Some(pairs(&[("a", "1"), ("b", "2"), ("cd", "3")]))
        );

        assert_eq!(parse(&mut parser, "<r a='1' b='2' p:c='3'/>"), None);
        assert_eq!(shape(&mut parser), Some(Vec::new()));
        for _ in 0..crate::reader::attribute_shape::DECLINED_SKIPS {
            assert_eq!(parse(&mut parser, "<r a='1' b='2' c='3'/>"), None);
        }
        assert_eq!(parse(&mut parser, "<r a='1' b='2' c='3'/>"), three);
        assert_eq!(
            shape(&mut parser),
            Some(vec!["a".into(), "b".into(), "c".into()])
        );

        let many: Vec<_> = (0..=128)
            .map(|index| (parser.interner.intern(format!("n{index}")), "n"))
            .collect();
        let entry = parser.attribute_shapes.as_deref_mut().unwrap().entry("r");
        entry.record("r", many.iter().copied());
        assert!(!entry.is_for("r"));
        let long = "n".repeat(4097);
        entry.record("r", iter::once((planted, long.as_str())));
        assert!(!entry.is_for("r"));
        entry.record("r", many[..128].iter().copied());
        assert_eq!(entry.names().len(), 128);
    }

    #[test]
    fn a_qualified_decline_sends_the_next_tags_of_that_name_to_the_general_parser() {
        fn single_pass(parser: &mut Parser, input: &str, raw_name: &str) -> bool {
            parser.pos = raw_name.len() + 1;
            parser
                .parse_simple_unprefixed_attributes(
                    input,
                    raw_name,
                    raw_name.as_bytes().contains(&b':'),
                    &mut Vec::new(),
                    &mut Vec::new(),
                )
                .ok()
                .expect("these start tags must parse")
                .is_some()
        }
        for (raw_name, declined, simple) in [
            (
                "p:r",
                "<p:r xmlns:p='u' a='&amp;'>",
                "<p:r xmlns:p='u' a='1'>",
            ),
            (
                "p:r",
                "<p:r xmlns:p='u' xmlns:q=''>",
                "<p:r xmlns:p='u' a='1'>",
            ),
            (
                "r",
                "<r xmlns:p='u' a='1' b='2' c='3' d='4' e='5' f='6' g='7' p:h='8'>",
                "<r xmlns:p='u' p:a='1'>",
            ),
        ] {
            let mut parser = Parser::new(ReaderOptions::default());
            assert!(single_pass(&mut parser, simple, raw_name), "{raw_name}");
            assert!(!single_pass(&mut parser, declined, raw_name), "{raw_name}");
            for _ in 0..crate::reader::attribute_shape::DECLINED_SKIPS {
                assert!(!single_pass(&mut parser, simple, raw_name), "{raw_name}");
            }
            assert!(single_pass(&mut parser, simple, raw_name), "{raw_name}");
        }
    }

    #[test]
    fn two_literal_attributes_keep_complex_continuations_and_limit_errors() {
        for (input, values, namespace) in [
            ("<r a='1' b='2' c='&amp;'/>", &["1", "2", "&"][..], None),
            (
                "<r a='1' b='2' xmlns='urn:test'/>",
                &["1", "2"][..],
                Some("urn:test"),
            ),
            (
                "<r a='1' b='2' p:c='3' xmlns:p='urn:test'/>",
                &["1", "2", "3"][..],
                None,
            ),
        ] {
            let mut parser = Parser::new(ReaderOptions::default());
            let event = parser
                .parse_start_tag_reusing(input, true, Vec::new(), Vec::new())
                .ok()
                .expect("complex attributes must preserve the general parse path");
            let XmlEvent::StartElement {
                attributes,
                expanded,
                ..
            } = event
            else {
                panic!("expected a start element");
            };
            assert_eq!(
                attributes
                    .iter()
                    .map(|attribute| attribute.value.as_str())
                    .collect::<Vec<_>>(),
                values
            );
            assert_eq!(
                expanded.namespace.map(|atom| parser.interner.resolve(atom)),
                namespace
            );
        }
        for input in ["<r a='1' a='2'/>", "<r a='1' b='2' a='3'/>"] {
            let mut parser = Parser::new(ReaderOptions::default());
            let ParseFailure::Error(error) = parser
                .parse_start_tag_reusing(input, true, Vec::new(), Vec::new())
                .unwrap_err()
            else {
                panic!("expected a duplicate attribute error");
            };
            assert!(error.is_duplicate_attribute());
        }
        // The general path's fingerprint filter must still find a duplicate of each earlier name.
        for count in 1..=12 {
            let mut attrs = String::new();
            for i in 0..count {
                attrs.push_str(&format!(" n{i}='v'"));
            }
            let input = format!("<r xmlns:p='u'{attrs}/>");
            let mut parser = Parser::new(ReaderOptions::default());
            assert!(
                parser
                    .parse_start_tag_reusing(&input, true, Vec::new(), Vec::new())
                    .is_ok(),
                "{input}"
            );
            for duplicate in 0..count {
                let input = format!("<r xmlns:p='u'{attrs} n{duplicate}='w'/>");
                let mut parser = Parser::new(ReaderOptions::default());
                let ParseFailure::Error(error) = parser
                    .parse_start_tag_reusing(&input, true, Vec::new(), Vec::new())
                    .unwrap_err()
                else {
                    panic!("expected a duplicate attribute error for {input}");
                };
                assert!(error.is_duplicate_attribute(), "{input}");
            }
        }
        let input = "<r xmlns:p='u' a = 'v' b= 'w' c\t='x'/>";
        let mut parser = Parser::new(ReaderOptions::default());
        let XmlEvent::StartElement { attributes, .. } = parser
            .parse_start_tag_reusing(input, true, Vec::new(), Vec::new())
            .ok()
            .expect("whitespace around '=' must parse")
        else {
            panic!("expected a start element");
        };
        assert_eq!(
            attributes
                .iter()
                .map(|attribute| attribute.value.as_str())
                .collect::<Vec<_>>(),
            ["v", "w", "x"]
        );
        let input = "<r a='1' b='2' c='&amp;'/>";
        let mut parser = Parser::new(ReaderOptions::default().with_max_attributes_per_element(2));
        let ParseFailure::Error(error) = parser
            .parse_start_tag_reusing(input, true, Vec::new(), Vec::new())
            .unwrap_err()
        else {
            panic!("expected an attribute limit error");
        };
        assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
        assert_eq!(parser.pos, input.find("c=").unwrap());
    }

    #[test]
    fn keyed_end_tags_match_only_the_exact_open_name() {
        let outcome = |start: &str, end: &str| -> &'static str {
            let mut parser = Parser::new(ReaderOptions::default());
            assert!(parser.parse_start_tag(start, true).is_ok(), "{start}");
            parser.pos = 0;
            match parser.parse_end_tag(end, true) {
                Ok(Some(XmlEvent::EndElement { .. })) => "end",
                Err(ParseFailure::Error(error)) if error.is_mismatched_end_tag() => "mismatched",
                Ok(_) => "other event",
                Err(_) => "other error",
            }
        };
        // Names on both sides of the eight-byte key, through each start-tag path that opens an
        // element, with end tags at the end of the input and followed by more content.
        for len in 1..=10_u8 {
            let name: String = (0..len).map(|i| char::from(b'a' + i)).collect();
            let mut wrong = name.clone();
            wrong.pop();
            wrong.push('z');
            for start in [
                format!("<{name}>"),
                format!("<{name} a='v'>"),
                format!("<{name} xmlns:p='u' p:a='v'>"),
                format!("<p:{name} xmlns:p='u'>"),
            ] {
                let open = start[1..].split([' ', '>']).next().unwrap();
                let wrong = open.replace(&name, &wrong);
                for (end, expected) in [
                    (format!("</{open}>"), "end"),
                    (format!("</{open}>trailing text"), "end"),
                    (format!("</{wrong}>"), "mismatched"),
                    (format!("</{wrong}>trailing text"), "mismatched"),
                    (format!("</{open}z>"), "mismatched"),
                ] {
                    assert_eq!(outcome(&start, &end), expected, "{start}{end}");
                }
            }
        }
        assert_ne!(outcome("<abcdefghij>", "</>"), "end");
    }

    #[test]
    fn end_tag_and_scope_paths_have_an_exact_dense_oracle() {
        let mut transcript = Transcript::new();
        for (start, end, recover, complete) in [
            ("<a>", "</a>", false, true),
            ("<a>", "</a >", false, true),
            ("<a>", "</a junk>", false, true),
            ("<a>", "</b>", false, true),
            ("<a>", "</a", false, true),
            ("<a>", "</a", false, false),
            ("<p:a xmlns:p='u'>", "</p:a>", false, true),
            ("<p:a xmlns:p='u'>", "</q:a>", false, true),
            ("<a>", "</xa>", false, true),
            ("<a>", "</ab>", false, true),
            ("<a>", "</a junk>", true, true),
            ("<a>", "</stray>", true, true),
        ] {
            let mut parser = Parser::new(ReaderOptions::default().with_recover(recover));
            let label = if recover {
                "end_tag recover"
            } else {
                "end_tag"
            };
            record_start(&mut transcript, &mut parser, label, start, true);
            parser.pos = 0;
            transcript.str(end);
            if !complete {
                transcript.str("partial");
            }
            match parser.parse_end_tag(end, complete) {
                Ok(Some(event)) => record_event(&mut transcript, &parser, &event),
                Ok(None) => transcript.str("none"),
                Err(failure) => record_failure(&mut transcript, &failure),
            }
            record_state(&mut transcript, &parser);
        }

        let mut parser = Parser::new(ReaderOptions::default());
        let failure = parser
            .parse_end_tag("</stray>", true)
            .expect_err("a stray end tag must fail in strict mode");
        transcript.case("end_tag stray");
        transcript.str("</stray>");
        record_failure(&mut transcript, &failure);

        let mut parser = Parser::new(
            ReaderOptions::default()
                .with_recover(true)
                .with_dtd(DtdPolicy::Validate),
        );
        let root = parser.interner.intern("r");
        parser.open.push(OpenElem {
            name: QName::local(root),
            expanded: ExpandedName::no_namespace(root),
            ns_count: 0,
            xml_space: XmlSpace::Default,
            end_key: EndTagKey::NONE,
        });
        parser.depth = 1;
        parser.validation_stack.push(ValidationFrame {
            name: root,
            children: Vec::new(),
            declared: false,
            allows_text: true,
            is_empty: false,
            external_element_content: false,
            records_children: true,
        });
        let failure = parser
            .parse_end_tag("</r>", true)
            .expect_err("validating an undeclared root must fail");
        transcript.case("end_tag recover validate undeclared_root");
        transcript.str("</r>");
        record_failure(&mut transcript, &failure);

        for (end, min_open_len) in [
            ("</a>", 0),
            ("</a>", 1),
            ("</b>", 0),
            ("</b>", 2),
            ("</c>", 0),
            ("</c >", 0),
        ] {
            let mut parser = Parser::new(ReaderOptions::default().with_recover(true));
            for start in ["<a>", "<b>", "<c>"] {
                parser.pos = 0;
                assert!(parser.parse_start_tag(start, true).is_ok());
            }
            parser.pos = 0;
            transcript.case("end_tag_above recover after <a><b><c>");
            transcript.str(end);
            transcript.key("min_open_len");
            transcript.usize(min_open_len);
            let event = parser
                .parse_end_tag_above(end, true, min_open_len)
                .ok()
                .expect("recovering end tags must not fail");
            match event {
                Some(event) => record_event(&mut transcript, &parser, &event),
                None => transcript.str("none"),
            }
            while let Some(event) = parser.pending.pop_front() {
                record_event(&mut transcript, &parser, &event.event);
            }
            record_state(&mut transcript, &parser);
        }

        let mut parser = Parser::new(ReaderOptions::default().with_recover(true));
        record_start(&mut transcript, &mut parser, "synth_close", "<a>", true);
        parser.pos = 0;
        let first = parser
            .synth_close(1)
            .ok()
            .expect("one open element must synthesize one close");
        record_event(&mut transcript, &parser, &first);
        record_state(&mut transcript, &parser);

        let mut parser = Parser::new(ReaderOptions::default());
        for start in ["<outer>", "<inner>"] {
            parser.pos = 0;
            assert!(parser.parse_start_tag(start, true).is_ok());
        }
        parser.pos = 0;
        let failure = parser
            .parse_end_tag("</outer>", true)
            .expect_err("strict mode must reject a mismatched end tag");
        transcript.case("end_tag mismatched");
        transcript.str("<outer><inner></outer>");
        record_failure(&mut transcript, &failure);
        record_state(&mut transcript, &parser);

        let mut parser = Parser::new(ReaderOptions::default());
        let parent = parser.interner.intern("parent");
        let child = parser.interner.intern("child");
        parser.open.push(OpenElem {
            name: QName::local(parent),
            expanded: ExpandedName::no_namespace(parent),
            ns_count: 0,
            xml_space: XmlSpace::Preserve,
            end_key: EndTagKey::NONE,
        });
        parser.open.push(OpenElem {
            name: QName::local(child),
            expanded: ExpandedName::no_namespace(child),
            ns_count: 0,
            xml_space: XmlSpace::Default,
            end_key: EndTagKey::NONE,
        });
        parser.depth = 2;
        parser.xml_space = XmlSpace::Default;
        assert!(parser.close_element_scope().is_ok());
        transcript.case("close_scope parent+preserve child");
        record_state(&mut transcript, &parser);

        let mut parser = Parser::new(ReaderOptions::default());
        let grandparent = parser.interner.intern("grandparent");
        let parent = parser.interner.intern("parent");
        let child = parser.interner.intern("child");
        for (name, xml_space) in [
            (grandparent, XmlSpace::Default),
            (parent, XmlSpace::Preserve),
            (child, XmlSpace::Default),
        ] {
            parser.open.push(OpenElem {
                name: QName::local(name),
                expanded: ExpandedName::no_namespace(name),
                ns_count: 0,
                xml_space,
                end_key: EndTagKey::NONE,
            });
        }
        parser.depth = 3;
        assert!(parser.close_element_scope().is_ok());
        transcript.case("close_scope grandparent parent+preserve child");
        record_state(&mut transcript, &parser);

        let mut parser = Parser::new(ReaderOptions::default());
        parser.open.push(OpenElem {
            name: QName::local(Atom::XML),
            expanded: ExpandedName::no_namespace(Atom::XML),
            ns_count: 0,
            xml_space: XmlSpace::Default,
            end_key: EndTagKey::NONE,
        });
        parser.depth = 1;
        parser.validation_stack.push(ValidationFrame {
            name: Atom::XML,
            children: Vec::new(),
            declared: false,
            allows_text: true,
            is_empty: false,
            external_element_content: false,
            records_children: true,
        });
        assert!(parser.close_element_scope().is_ok());
        transcript.case("close_scope validated xml");
        record_state(&mut transcript, &parser);

        assert_transcript("end_tag_and_scope_paths", &transcript);
    }

    #[test]
    fn qname_namespace_and_xml_space_helpers_have_an_exact_dense_oracle() {
        let mut transcript = Transcript::new();
        let mut parser = Parser::new(ReaderOptions::default());
        let p = parser.interner.intern("p");
        let a = parser.interner.intern("a");
        let x = parser.interner.intern("x");
        for qname in [
            QName::local(a),
            QName {
                prefix: Some(p),
                local: a,
            },
        ] {
            for candidate in [
                "", "a", "aa", "p:a", "p:", "p:aa", "x:a", "pa", "pXa", "xp:a",
            ] {
                transcript.case("qname_matches");
                record_qname(&mut transcript, &parser, qname);
                transcript.str(candidate);
                transcript.bool(parser.qname_matches(qname, candidate));
            }
        }
        parser.open.extend([
            OpenElem {
                name: QName::local(x),
                expanded: ExpandedName::no_namespace(x),
                ns_count: 0,
                xml_space: XmlSpace::Default,
                end_key: EndTagKey::NONE,
            },
            OpenElem {
                name: QName {
                    prefix: Some(p),
                    local: a,
                },
                expanded: ExpandedName::no_namespace(a),
                ns_count: 0,
                xml_space: XmlSpace::Preserve,
                end_key: EndTagKey::NONE,
            },
            OpenElem {
                name: QName::local(a),
                expanded: ExpandedName::no_namespace(a),
                ns_count: 0,
                xml_space: XmlSpace::Default,
                end_key: EndTagKey::NONE,
            },
        ]);
        for candidate in ["a", "p:a", "x", "missing", "pXa"] {
            transcript.case("find_open_matching in x,p:a,a");
            transcript.str(candidate);
            match parser.find_open_matching(candidate) {
                Some(index) => transcript.usize(index),
                None => transcript.str("none"),
            }
        }

        for attr in [
            RawAttr::Input {
                prefix: Some("xmlns"),
                full: "xmlns:p",
                value: "u",
                needs_decode: false,
                namespace_declaration: true,
                fingerprint: 0,
            },
            RawAttr::Input {
                prefix: None,
                full: "xmlns",
                value: "u",
                needs_decode: false,
                namespace_declaration: true,
                fingerprint: 0,
            },
            RawAttr::Input {
                prefix: Some("p"),
                full: "p:xmlns",
                value: "u",
                needs_decode: false,
                namespace_declaration: false,
                fingerprint: 0,
            },
            RawAttr::Input {
                prefix: None,
                full: "a",
                value: "u",
                needs_decode: false,
                namespace_declaration: false,
                fingerprint: 0,
            },
            RawAttr::Default {
                declaration: 0,
                prefix: Some(Atom::XMLNS),
                local: p,
            },
            RawAttr::Default {
                declaration: 0,
                prefix: None,
                local: Atom::XMLNS,
            },
        ] {
            transcript.case("is_namespace_declaration");
            transcript.str(&raw_attr_text(&parser, &attr));
            transcript.bool(Parser::is_namespace_declaration(&attr));
        }

        let space = parser.interner.intern("space");
        let other = parser.interner.intern("other");
        for inherited in [XmlSpace::Default, XmlSpace::Preserve] {
            for (prefix, local, value) in [
                (Some(Atom::XML), space, "preserve"),
                (Some(Atom::XML), space, "default"),
                (Some(Atom::XML), space, "other"),
                (None, space, "preserve"),
                (Some(Atom::XML), other, "preserve"),
            ] {
                parser.xml_space = inherited;
                let attributes = [Attribute {
                    name: QName { prefix, local },
                    expanded: ExpandedName::no_namespace(local),
                    value: XmlText::Borrowed(value),
                }];
                transcript.case(if inherited == XmlSpace::Preserve {
                    "xml_space inherited=preserve"
                } else {
                    "xml_space"
                });
                record_qname(&mut transcript, &parser, QName { prefix, local });
                transcript.str(value);
                transcript.bool(parser.resolve_xml_space(&attributes) == XmlSpace::Preserve);
            }
        }

        assert_transcript("qname_namespace_and_xml_space_helpers", &transcript);
    }

    #[test]
    fn validation_and_index_paths_have_an_exact_dense_oracle() {
        let mut transcript = Transcript::new();
        for namespaces in [false, true] {
            for (ty, value) in [
                ("CDATA", ""),
                ("ID", "id"),
                ("ID", "p:id"),
                ("ID", "1bad"),
                ("IDREF", "ref"),
                ("IDREF", "p:ref"),
                ("IDREFS", ""),
                ("IDREFS", "a b"),
                ("IDREFS", "a  1bad"),
                ("ENTITY", "u"),
                ("ENTITY", "missing"),
                ("ENTITIES", ""),
                ("ENTITIES", "u v"),
                ("ENTITIES", "u missing"),
                ("NMTOKEN", ""),
                ("NMTOKEN", " good "),
                ("NMTOKEN", "a:b"),
                ("NMTOKEN", "bad?"),
                ("NMTOKENS", ""),
                ("NMTOKENS", "a b:c"),
                ("NMTOKENS", "a\tb"),
                ("(red|green)", "red"),
                ("(red|green)", "blue"),
                ("NOTATION (gif | jpg)", "jpg"),
                ("NOTATION (gif | jpg)", "png"),
            ] {
                let mut parser = Parser::new(ReaderOptions::default().with_namespaces(namespaces));
                parser.unparsed_entities.extend([
                    (Box::from("u"), Box::from("s")),
                    (Box::from("v"), Box::from("s")),
                ]);
                let decl = declaration(&mut parser, "r", "a", ty, None);
                transcript.case(if namespaces {
                    "validate_attribute namespaces"
                } else {
                    "validate_attribute"
                });
                transcript.str(ty);
                transcript.str(value);
                match parser.validate_attribute_value(&decl, value) {
                    Ok(()) => transcript.str("ok"),
                    Err(failure) => record_failure(&mut transcript, &failure),
                }
                record_state(&mut transcript, &parser);
            }
        }
        let mut parser = Parser::new(ReaderOptions::default());
        let id_decl = declaration(&mut parser, "r", "id", "ID", None);
        for value in ["duplicate", "duplicate"] {
            transcript.case("validate_attribute repeated_id");
            transcript.str(value);
            match parser.validate_attribute_value(&id_decl, value) {
                Ok(()) => transcript.str("id-ok"),
                Err(failure) => record_failure(&mut transcript, &failure),
            }
        }

        let mut parser = Parser::new(ReaderOptions::default());
        let ids: Vec<_> = (0..=LINEAR_SCAN_LIMIT + 4)
            .map(|index| parser.interner.intern(format!("id{index}")))
            .collect();
        for &id in &ids {
            transcript.case("insert_declared_id");
            transcript.str(parser.interner.resolve(id));
            transcript.bool(parser.insert_declared_id(id));
            record_state(&mut transcript, &parser);
        }
        for &index in &[LINEAR_SCAN_LIMIT + 2, LINEAR_SCAN_LIMIT, 2, 2, 0] {
            parser.truncate_declared_ids(index);
            transcript.case(&format!("truncate_declared_ids {index}"));
            record_state(&mut transcript, &parser);
            transcript.key("reinserted");
            transcript.bool(parser.insert_declared_id(ids[index.min(ids.len() - 1)]));
        }
        for (declared, referenced) in [
            (&["a"][..], &["a"][..]),
            (&["a"][..], &["b"][..]),
            (&["a", "b"][..], &["b", "a"][..]),
        ] {
            let mut parser = Parser::new(ReaderOptions::default());
            for &value in declared {
                let atom = parser.interner.intern(value);
                let _ = parser.insert_declared_id(atom);
            }
            for &value in referenced {
                let atom = parser.interner.intern(value);
                parser.idrefs.push(atom);
            }
            transcript.case("validate_document_end");
            transcript.str(&declared.join(" "));
            transcript.str(&referenced.join(" "));
            match parser.validate_document_end() {
                Ok(()) => transcript.str("refs-ok"),
                Err(failure) => record_failure(&mut transcript, &failure),
            }
            record_state(&mut transcript, &parser);
        }

        for (empty, allows_text, external, standalone, doc11, raw, from_reference) in [
            (false, true, false, false, false, "", false),
            (false, true, false, false, false, "x", false),
            (true, false, false, false, false, "", false),
            (true, false, false, false, false, " ", false),
            (false, false, false, false, false, " \t\r\n", false),
            (false, false, false, false, false, "x", false),
            (false, false, false, false, true, "\u{85}\u{2028}", false),
            (false, false, false, false, true, "\u{85}", true),
            (false, false, true, true, false, " ", false),
            (false, false, true, false, false, " ", false),
        ] {
            let mut parser = Parser::new(ReaderOptions::default().with_dtd(DtdPolicy::Validate));
            parser.standalone = standalone;
            parser.doc_is_11 = doc11;
            parser.validation_stack.push(ValidationFrame {
                name: Atom::EMPTY,
                children: Vec::new(),
                declared: true,
                allows_text,
                is_empty: empty,
                external_element_content: external,
                records_children: true,
            });
            transcript.case("validate_text");
            for (key, value) in [
                ("empty", empty),
                ("allows_text", allows_text),
                ("external", external),
                ("standalone", standalone),
                ("xml11", doc11),
                ("from_reference", from_reference),
            ] {
                transcript.key(key);
                transcript.bool(value);
            }
            transcript.str(raw);
            match parser.validate_text(raw, from_reference) {
                Ok(()) => transcript.str("ok"),
                Err(failure) => record_failure(&mut transcript, &failure),
            }
        }

        assert_transcript("validation_and_index_paths", &transcript);
    }

    #[test]
    fn attribute_and_element_validation_have_an_exact_dense_oracle() {
        let mut transcript = Transcript::new();
        for (doctype, elem) in [(Some("r"), "x"), (None, "r")] {
            transcript.case("validate_element_start doctype");
            transcript.str(doctype.unwrap_or(""));
            transcript.str(elem);
            let mut parser = Parser::new(ReaderOptions::default().with_dtd(DtdPolicy::Validate));
            parser.doctype_name = doctype.map(|name| parser.interner.intern(name));
            let elem = parser.interner.intern(elem);
            let failure = parser
                .validate_element_start(elem, &[])
                .expect_err("doctype mismatch must fail");
            record_failure(&mut transcript, &failure);
        }

        for (required, fixed, declared_value, supplied, expected_element) in [
            (true, false, None, None, "r"),
            (false, true, Some("fixed"), Some("fixed"), "r"),
            (false, true, Some("fixed"), Some("other"), "r"),
            (false, false, None, Some("value"), "r"),
            (false, false, None, Some("value"), "other"),
        ] {
            let mut parser = Parser::new(ReaderOptions::default().with_dtd(DtdPolicy::Validate));
            let root = parser.interner.intern("r");
            let attr_atom = parser.interner.intern("a");
            parser.doctype_name = Some(root);
            parser.element_models.push((root, ContentModel::Any, false));
            let mut decl = declaration(&mut parser, expected_element, "a", "CDATA", declared_value);
            decl.required = required;
            decl.fixed = fixed;
            parser.att_decls.push(decl);
            let attributes = supplied.map_or_else(Vec::new, |value| {
                vec![Attribute {
                    name: QName::local(attr_atom),
                    expanded: ExpandedName::no_namespace(attr_atom),
                    value: XmlText::Borrowed(value),
                }]
            });
            transcript.case("validate_element_start attribute");
            transcript.key("required");
            transcript.bool(required);
            transcript.key("fixed");
            transcript.bool(fixed);
            transcript.str(declared_value.unwrap_or(""));
            transcript.str(supplied.unwrap_or(""));
            transcript.str(expected_element);
            match parser.validate_element_start(root, &attributes) {
                Ok(()) => transcript.str("ok"),
                Err(failure) => record_failure(&mut transcript, &failure),
            }
            record_state(&mut transcript, &parser);
        }

        let mut parser = Parser::new(ReaderOptions::default().with_dtd(DtdPolicy::Validate));
        let root = parser.interner.intern("r");
        let fixed_atom = parser.interner.intern("fixed");
        let extra_atom = parser.interner.intern("extra");
        parser.doctype_name = Some(root);
        parser.element_models.push((root, ContentModel::Any, false));
        let mut decl = declaration(&mut parser, "r", "fixed", "CDATA", Some("required"));
        decl.fixed = true;
        parser.att_decls.push(decl);
        let attributes = [
            Attribute {
                name: QName::local(fixed_atom),
                expanded: ExpandedName::no_namespace(fixed_atom),
                value: XmlText::Borrowed("wrong"),
            },
            Attribute {
                name: QName::local(extra_atom),
                expanded: ExpandedName::no_namespace(extra_atom),
                value: XmlText::Borrowed("value"),
            },
        ];
        let failure = parser
            .validate_element_start(root, &attributes)
            .expect_err("a fixed attribute with the wrong value must fail");
        transcript.case("validate_element_start fixed=wrong extra=value");
        record_failure(&mut transcript, &failure);

        for model in [
            ContentModel::Empty,
            ContentModel::Any,
            ContentModel::Mixed(Vec::new()),
        ] {
            for external in [false, true] {
                let mut parser =
                    Parser::new(ReaderOptions::default().with_dtd(DtdPolicy::Validate));
                let root = parser.interner.intern("r");
                parser.doctype_name = Some(root);
                parser.element_models.push((root, model.clone(), external));
                assert!(parser.validate_element_start(root, &[]).is_ok());
                transcript.case(&format!("content_model {model:?} external={external}"));
                record_top_frame(&mut transcript, &parser);

                let mut parser =
                    Parser::new(ReaderOptions::default().with_dtd(DtdPolicy::Validate));
                let root = parser.interner.intern("r");
                let child = parser.interner.intern("child");
                parser
                    .element_models
                    .push((root, ContentModel::Empty, false));
                parser.validation_stack.push(ValidationFrame {
                    name: root,
                    children: vec![child],
                    declared: true,
                    allows_text: false,
                    is_empty: true,
                    external_element_content: false,
                    records_children: true,
                });
                let failure = parser
                    .validate_element_end()
                    .expect_err("EMPTY content cannot contain a child");
                record_failure(&mut transcript, &failure);

                let mut parser =
                    Parser::new(ReaderOptions::default().with_dtd(DtdPolicy::Validate));
                parser.validation_stack.extend([
                    ValidationFrame {
                        name: root,
                        children: Vec::new(),
                        declared: true,
                        allows_text: false,
                        is_empty: true,
                        external_element_content: false,
                        records_children: true,
                    },
                    ValidationFrame {
                        name: child,
                        children: Vec::new(),
                        declared: true,
                        allows_text: true,
                        is_empty: false,
                        external_element_content: false,
                        records_children: true,
                    },
                ]);
                assert!(parser.validate_text("x", false).is_ok());
                transcript.str("text_ok");
                record_top_frame(&mut transcript, &parser);
                assert!(parser.validate_element_end().is_ok());
                transcript.str("end-ok");
            }
        }

        let mut parser = Parser::new(ReaderOptions::default().with_dtd(DtdPolicy::Validate));
        let root = parser.interner.intern("r");
        parser.doctype_name = Some(root);
        assert!(parser.validate_element_start(root, &[]).is_ok());
        transcript.case("validate_element undeclared_root");
        record_top_frame(&mut transcript, &parser);
        parser.validation_stack.push(ValidationFrame {
            name: root,
            children: Vec::new(),
            declared: false,
            allows_text: true,
            is_empty: false,
            external_element_content: false,
            records_children: true,
        });
        let failure = parser
            .validate_element_end()
            .expect_err("undeclared element must fail validation");
        record_failure(&mut transcript, &failure);

        let mut parser = Parser::new(ReaderOptions::default().with_dtd(DtdPolicy::Validate));
        let mut dtd = String::from("<!ATTLIST r");
        for index in 0..=LINEAR_SCAN_LIMIT + 2 {
            dtd.push_str(&format!(" a{index} NMTOKEN #IMPLIED"));
        }
        dtd.push('>');
        assert!(parser.parse_attlist_decl(&dtd, true).is_ok());
        let root = parser.interner.intern("r");
        parser.doctype_name = Some(root);
        parser.element_models.push((root, ContentModel::Any, false));
        let attributes: Vec<_> = (0..=LINEAR_SCAN_LIMIT + 2)
            .map(|index| {
                let atom = parser.interner.intern(format!("a{index}"));
                Attribute {
                    name: QName::local(atom),
                    expanded: ExpandedName::no_namespace(atom),
                    value: XmlText::Borrowed("token"),
                }
            })
            .collect();
        assert!(parser.validate_element_start(root, &attributes).is_ok());
        transcript.case("validate_element_start many_nmtoken_attributes");
        record_state(&mut transcript, &parser);

        assert_transcript("attribute_and_element_validation", &transcript);
    }

    #[test]
    fn declarations_defaults_namespaces_and_qnames_have_an_exact_dense_oracle() {
        let mut transcript = Transcript::new();
        for name in [
            "", "a", ":a", "a:", "a:b", "a:b:c", "a:\u{80}", "a:é", "é:a",
        ] {
            for namespaces in [false, true] {
                let parser = Parser::new(ReaderOptions::default().with_namespaces(namespaces));
                transcript.case(if namespaces {
                    "split_name namespaces"
                } else {
                    "split_name"
                });
                transcript.str(name);
                match parser.split_name(name) {
                    Some((prefix, local)) => {
                        transcript.str("some");
                        transcript.str(prefix.unwrap_or(""));
                        transcript.str(local);
                    }
                    None => transcript.str("none"),
                }
            }
        }

        let mut parser = Parser::new(ReaderOptions::default());
        let p = parser.interner.intern("p");
        let u = parser.interner.intern("urn:u");
        parser.ns_push(Some(p), u);
        parser.ns_push(None, u);
        for prefix in [None, Some(p), Some(Atom::XML), Some(Atom::XMLNS)] {
            transcript.case("resolve_prefix");
            transcript.str(prefix.map_or("", |atom| parser.interner.resolve(atom)));
            match parser.resolve_prefix(prefix) {
                Ok(value) => {
                    transcript.str("ok");
                    transcript.str(value.map_or("", |atom| parser.interner.resolve(atom)));
                }
                Err(error) => {
                    transcript.str("error");
                    transcript.str(error_message(&error));
                }
            }
        }

        let mut parser = Parser::new(ReaderOptions::default());
        let missing = parser.interner.intern("missing");
        let error = parser
            .resolve_prefix(Some(missing))
            .expect_err("unbound prefix must fail resolution");
        transcript.case("resolve_prefix unbound");
        transcript.str("missing");
        transcript.str(error_message(&error));
        parser.ns_push(Some(missing), Atom::EMPTY);
        let error = parser
            .resolve_prefix(Some(missing))
            .expect_err("an empty namespace URI must not bind a prefix");
        transcript.case("resolve_prefix bound_to_empty");
        transcript.str("missing");
        transcript.str(error_message(&error));

        for shape in 0..6 {
            let mut parser = Parser::new(ReaderOptions::default());
            let mut decl = declaration(&mut parser, "r", "a", "CDATA", Some("v"));
            match shape {
                1 => decl.value = None,
                2 => decl.tokenized = true,
                3 => decl.attribute_full = Box::from("p:a"),
                4 => decl.attribute = Atom::XMLNS,
                5 => {
                    parser.standalone = true;
                    decl.external = true;
                }
                _ => {}
            }
            parser.att_decls.push(decl);
            transcript.case(&format!("direct_defaults shape={shape}"));
            match parser.can_push_default_attributes_directly(&[], "r") {
                Some(count) => {
                    transcript.str("some");
                    transcript.usize(count);
                }
                None => transcript.str("none"),
            }
            let explicit = [RawAttr::Input {
                prefix: None,
                full: "x",
                value: "y",
                needs_decode: false,
                namespace_declaration: false,
                fingerprint: 0,
            }];
            assert!(
                parser
                    .can_push_default_attributes_directly(&explicit, "r")
                    .is_none()
            );
            transcript.str("explicit-none");
        }

        for direct in [true, false] {
            let mut parser = Parser::new(ReaderOptions::default());
            let count = LINEAR_SCAN_LIMIT + 3;
            let mut dtd = String::from("<!ATTLIST r");
            for index in 0..count {
                if direct || index != count - 1 {
                    dtd.push_str(&format!(" a{index} CDATA 'v{index}'"));
                } else {
                    dtd.push_str(&format!(" a{index} NMTOKENS ' x  y '"));
                }
            }
            dtd.push('>');
            assert!(parser.parse_attlist_decl(&dtd, true).is_ok());
            parser.pos = 0;
            let label = if direct {
                "attlist_defaults direct"
            } else {
                "attlist_defaults tokenized_last"
            };
            record_start(&mut transcript, &mut parser, label, "<r/>", true);
        }

        let mut parser = Parser::new(ReaderOptions::default());
        let mut attributes = Vec::new();
        let mut seen = None;
        for index in 0..=LINEAR_SCAN_LIMIT + 2 {
            let name = format!("a{index}");
            assert!(
                parser
                    .push_attribute(&mut attributes, &mut seen, None, &name, &name, "v", false)
                    .is_ok()
            );
            transcript.case("push_attribute");
            transcript.str(&name);
            transcript.bool(seen.is_some());
            transcript.usize(seen.as_ref().map_or(0, SecureSet::len));
            transcript.usize(attributes.len());
        }
        let failure = parser
            .push_attribute(&mut attributes, &mut seen, None, "a0", "a0", "v", false)
            .expect_err("duplicate attribute must fail");
        transcript.case("push_attribute duplicate");
        transcript.str("a0");
        record_failure(&mut transcript, &failure);

        let mut parser = Parser::new(ReaderOptions::default());
        let mut attributes = Vec::new();
        let mut seen = None;
        for index in 0..=LINEAR_SCAN_LIMIT + 2 {
            let name = format!("d{index}");
            let decl = declaration(&mut parser, "r", &name, "CDATA", Some("v"));
            let atom = decl.attribute;
            parser.att_decls.push(decl);
            assert!(
                parser
                    .push_default_attribute("", &mut attributes, &mut seen, index, None, atom)
                    .is_ok()
            );
            transcript.case("push_default_attribute");
            transcript.str(&name);
            transcript.bool(seen.is_some());
            transcript.usize(seen.as_ref().map_or(0, SecureSet::len));
        }

        let mut parser = Parser::new(ReaderOptions::default());
        let prefix = parser.interner.intern("p");
        let local = parser.interner.intern("local");
        let mut written = String::from("seed/");
        parser.write_qname(
            QName {
                prefix: Some(prefix),
                local,
            },
            &mut written,
        );
        transcript.case("write_qname");
        transcript.str(&written);
        transcript.str(&parser.qname_to_string(QName::local(local)));

        let mut parser = Parser::new(ReaderOptions::default());
        let namespace_decl = declaration(&mut parser, "r", "xmlns:p", "CDATA", Some("urn:default"));
        parser.att_decls.push(namespace_decl);
        for attr in [
            RawAttr::Input {
                prefix: Some("xmlns"),
                full: "xmlns:p",
                value: "urn:input",
                needs_decode: false,
                namespace_declaration: true,
                fingerprint: 0,
            },
            RawAttr::Input {
                prefix: None,
                full: "xmlns",
                value: "urn:default-input",
                needs_decode: false,
                namespace_declaration: true,
                fingerprint: 0,
            },
            RawAttr::Default {
                declaration: 0,
                prefix: Some(Atom::XMLNS),
                local: prefix,
            },
            RawAttr::Default {
                declaration: 0,
                prefix: None,
                local: Atom::XMLNS,
            },
            RawAttr::Input {
                prefix: None,
                full: "a",
                value: "v",
                needs_decode: false,
                namespace_declaration: false,
                fingerprint: 0,
            },
        ] {
            transcript.case("namespace_declaration");
            transcript.str(&raw_attr_text(&parser, &attr));
            let declaration = parser
                .namespace_declaration("r", &attr)
                .ok()
                .expect("namespace declaration classification must succeed");
            match declaration {
                Some((kind, local, uri)) => {
                    transcript.str("binding");
                    transcript.str(kind.map_or("", |atom| parser.interner.resolve(atom)));
                    transcript.str(parser.interner.resolve(local));
                    transcript.str(&uri);
                }
                None => transcript.str("none"),
            }
        }

        let mut parser = Parser::new(ReaderOptions::default());
        let a = parser.interner.intern("a");
        let tokenized_decl = declaration(&mut parser, "r", "a", "NMTOKENS", None);
        parser.att_decls.push(tokenized_decl);
        let mut attributes = [Attribute {
            name: QName::local(a),
            expanded: ExpandedName::no_namespace(a),
            value: XmlText::Borrowed(" one   two "),
        }];
        assert!(
            parser
                .normalize_tokenized_attributes(&mut attributes, "r")
                .is_ok()
        );
        transcript.case("normalize_tokenized NMTOKENS");
        transcript.str(" one   two ");
        transcript.str(attributes[0].value.as_str());

        let mut parser = Parser::new(ReaderOptions::default().with_dtd(DtdPolicy::Validate));
        let root = parser.interner.intern("r");
        parser.doctype_name = Some(root);
        parser.element_models.push((root, ContentModel::Any, false));
        let mut required = declaration(&mut parser, "r", "a", "CDATA", None);
        required.required = true;
        parser.att_decls.push(required);
        let failure = parser
            .validate_element_start(root, &[])
            .expect_err("missing required attribute must fail");
        transcript.case("validate_element_start missing_required");
        record_failure(&mut transcript, &failure);

        let mut parser = Parser::new(ReaderOptions::default().with_dtd(DtdPolicy::Validate));
        let root = parser.interner.intern("r");
        parser.doctype_name = Some(root);
        parser
            .element_models
            .push((root, ContentModel::Empty, false));
        assert!(parser.validate_element_start(root, &[]).is_ok());
        transcript.case("validate_element EMPTY");
        transcript.str("start_ok");
        assert!(parser.validate_element_end().is_ok());
        transcript.str("end-ok");
        record_state(&mut transcript, &parser);

        assert_transcript("declarations_defaults_namespaces_and_qnames", &transcript);
    }

    // coverage:off -- an unknown attribute must yield a concrete error, not suspension or success.
    #[test]
    fn indexed_attribute_validation_checks_present_and_undeclared_attributes() {
        let mut parser = Parser::new(ReaderOptions::default().with_dtd(DtdPolicy::Validate));
        let mut declaration = String::from("<!ATTLIST r");
        for index in 0..=LINEAR_SCAN_LIMIT {
            declaration.push_str(&format!(" a{index} NMTOKEN #IMPLIED"));
        }
        declaration.push('>');
        assert!(parser.parse_attlist_decl(&declaration, true).is_ok());
        let root = parser.interner.intern("r");
        let known = parser.interner.intern("a16");
        let unknown = parser.interner.intern("unknown");
        let attr = |local| Attribute {
            name: QName::local(local),
            expanded: ExpandedName::no_namespace(local),
            value: XmlText::Borrowed("token"),
        };
        assert!(parser.validate_attributes(root, &[attr(known)]).is_ok());
        let error = parser
            .validate_attributes(root, &[attr(unknown)])
            .err()
            .and_then(|failure| match failure {
                ParseFailure::Error(error) => Some(error),
                ParseFailure::NeedMore | ParseFailure::NeedResource { .. } => None,
            })
            .expect("unknown attribute must fail validation");
        assert_eq!(error.context(), Some("attribute is not declared"));
    }
    // coverage:on

    #[test]
    fn diagnostic_transcript_distinguishes_every_error_kind_and_resource_identifier() {
        use crate::Position;

        type ErrorCase = (fn(Position) -> Error, &'static str);
        let cases: &[ErrorCase] = &[
            (Error::unexpected_eof, "unexpected end of input"),
            (Error::malformed_tag, "malformed tag"),
            (Error::mismatched_end_tag, "mismatched end tag"),
            (Error::undeclared_prefix, "undeclared namespace prefix"),
            (Error::duplicate_attribute, "duplicate attribute"),
            (Error::invalid_char, "invalid XML character"),
            (Error::invalid_encoding, "invalid or unsupported encoding"),
            (
                Error::entity_limit_exceeded,
                "entity expansion limit exceeded",
            ),
            (Error::invalid_entity_reference, "invalid entity reference"),
            (Error::invalid_xml_declaration, "invalid XML declaration"),
            (Error::invalid_name, "invalid XML name"),
            (
                Error::depth_limit_exceeded,
                "maximum nesting depth exceeded",
            ),
            (
                Error::not_single_root,
                "document does not have a single root element",
            ),
            (Error::malformed_doctype, "malformed DOCTYPE"),
            (Error::dtd_prohibited, "DTD processing is prohibited"),
            (
                Error::well_formedness,
                "well-formedness constraint violated",
            ),
            (Error::xinclude, "XInclude processing error"),
            (
                Error::capacity_exceeded,
                "document representation capacity exceeded",
            ),
        ];
        for &(construct, expected) in cases {
            let error = construct(Position::START);
            assert_eq!(error_message(&error), expected);
            let mut observed = Transcript::new();
            record_failure(&mut observed, &error.with_context("context").into());
            let mut wanted = Transcript::new();
            wanted.str("error");
            wanted.str(expected);
            wanted.str("context");
            assert_eq!(observed.0, wanted.0, "{expected}");
        }

        for public_id in [None, Some("public")] {
            let mut observed = Transcript::new();
            record_failure(
                &mut observed,
                &ParseFailure::NeedResource {
                    public_id: public_id.map(Box::from),
                    system_id: Box::from("external.dtd"),
                },
            );
            let mut wanted = Transcript::new();
            wanted.str("resource");
            wanted.str(public_id.unwrap_or(""));
            wanted.str("external.dtd");
            assert_eq!(observed.0, wanted.0);
        }
        let mut observed = Transcript::new();
        record_event(
            &mut observed,
            &Parser::new(ReaderOptions::default()),
            &XmlEvent::EndDocument,
        );
        let mut wanted = Transcript::new();
        wanted.str("other");
        assert_eq!(observed.0, wanted.0);
    }
}

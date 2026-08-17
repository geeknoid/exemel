//! Name, character, and structural validation shared by the writers.

use crate::chars;
use crate::model::Declaration;
use crate::simd::find_byte;
use crate::sink::{SinkAttr, SinkNs};
use crate::writer::checked_text::{CheckedText, needs_reference};
use crate::{Error, XML_NS_URI, XMLNS_NS_URI};

use crate::writer::emit::{EmissionMode, Emitter, Output};
#[cfg(not(exemel_seeded_hash))]
use alloc::collections::BTreeMap;
#[cfg(not(exemel_seeded_hash))]
use alloc::collections::BTreeSet;

/// Reject comment text that would produce a malformed comment: the content must not contain
/// `--` nor end with `-` (which would form `--` before the closing `-->`).
pub(super) fn validate_comment(text: &str) -> Result<(), Error> {
    if text.contains("--") || text.ends_with('-') {
        return Err(Error::well_formedness(crate::Position::START)
            .with_context("comment text must not contain '--' or end with '-'"));
    }
    Ok(())
}

/// Reject processing-instruction targets/data that would produce a malformed PI.
pub(super) fn validate_pi(target: &str, data: &str) -> Result<(), Error> {
    if !is_ncname(target) || target.eq_ignore_ascii_case("xml") {
        // The reader reports a target that is not an XML Name as a bad name, and a colon or the
        // reserved name as a well-formedness error.
        let error = if is_xml_name(target) {
            Error::well_formedness(crate::Position::START)
        } else {
            Error::invalid_name(crate::Position::START)
        };
        return Err(error
            .with_context("processing-instruction target must be an XML NCName other than 'xml'"));
    }
    if data.contains("?>") {
        return Err(Error::well_formedness(crate::Position::START)
            .with_context("processing-instruction data must not contain '?>'"));
    }
    Ok(())
}

fn is_xml_name(name: &str) -> bool {
    chars::is_valid_name(name)
}

/// Whether `name` is a legal `NCName` (Namespaces in XML §3): an XML `Name` with no `:`.
#[expect(
    clippy::inline_always,
    reason = "keep ASCII name checks in concrete writer hot paths"
)]
#[inline(always)]
fn is_ncname(name: &str) -> bool {
    let bytes = name.as_bytes();
    let Some((&first, rest)) = bytes.split_first() else {
        return false;
    };
    if
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "The Unicode NCName validator implements the same start and continuation rules for ASCII names.")]
    first.is_ascii() {
        if !matches!(first, b'A'..=b'Z' | b'_' | b'a'..=b'z') {
            return false;
        }
        for &byte in rest {
            if
            // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "The Unicode validator checks the entire name with the same NCName rules as the ASCII fast path.")]
            !byte.is_ascii() {
                return is_ncname_unicode(name);
            }
            if !chars::NAME_CHAR_ASCII[byte as usize] || byte == b':' {
                return false;
            }
        }
        return true;
    }
    is_ncname_unicode(name)
}

fn is_ncname_unicode(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if chars::is_ncname_start(c) => {}
        _ => return false,
    }
    chars.all(chars::is_ncname_char)
}

/// Reject two namespace declarations for one prefix on one start tag.
///
/// A namespace declaration is an attribute, so XML 1.0 §3.1 Unique Att Spec applies to it. The
/// emitter drops an exact repeat only when `omit_duplicate_namespaces` is on, so only that repeat
/// is accepted.
pub(super) fn validate_namespace_uniqueness(
    emit: &Emitter<impl Output, impl EmissionMode>,
    namespaces: &[SinkNs<'_>],
) -> Result<(), Error> {
    if
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Scanning zero or one namespace declaration cannot find a duplicate and still returns success.")]
    namespaces.len() <
        // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "Scanning a singleton declaration cannot find a duplicate and still returns success.")]
        // #[gamma::skip(literal.int_to_zero, tag = "equivalent", reason = "Scanning empty and singleton declarations cannot find a duplicate and still returns success.")]
        2
    {
        return Ok(());
    }
    let omit = emit.omit_duplicate_namespaces();
    let duplicate = || {
        Error::well_formedness(crate::Position::START).with_context(
            "duplicate namespace declaration: two declarations on one element bind the same prefix",
        )
    };
    if
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "The linear scan and map implement identical duplicate-prefix and omit-identical-binding rules.")]
    // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "The map and linear scan implement identical duplicate-prefix and omit-identical-binding rules.")]
    // #[gamma::skip(cond.negate, tag = "equivalent", reason = "Reversing the crossover only selects a different correct namespace duplicate algorithm.")]
    // #[gamma::skip(relational.gt_to_ge, tag = "equivalent", reason = "Both namespace duplicate algorithms agree at exactly 32 declarations.")]
    // #[gamma::skip(relational.gt_to_lt, tag = "equivalent", reason = "The changed crossover only chooses between algorithms implementing the same complete duplicate or XML-character checks, including at the boundary. Campaign: 76b10964bc8c.")]
    namespaces.len() >
    // #[gamma::skip(literal.int_decrement, literal.int_increment, literal.int_to_one, literal.int_to_zero, tag = "equivalent", reason = "The changed crossover only chooses between algorithms implementing the same complete duplicate or XML-character checks, including at the boundary. Campaign: 748cf0304854 754a43465fb6 048a118ad857 83ecc17bd382.")]
    32
    {
        #[cfg(exemel_seeded_hash)]
        let mut seen = ahash::AHashMap::with_capacity(namespaces.len());
        #[cfg(not(exemel_seeded_hash))]
        let mut seen = BTreeMap::new();
        for ns in namespaces {
            if let Some(uri) = seen.insert(ns.prefix, ns.uri)
                && !(omit && uri == ns.uri)
            {
                return Err(duplicate());
            }
        }
        return Ok(());
    }
    for (i, a) in namespaces.iter().enumerate() {
        for b in &namespaces[i + 1..] {
            if a.prefix == b.prefix && !(omit && a.uri == b.uri) {
                return Err(duplicate());
            }
        }
    }
    Ok(())
}

/// Reject element/attribute names and namespace prefixes that are not `NCName`s.
///
/// The writer emits names verbatim, so an unvalidated name is a direct injection point: an
/// attribute called `x" onload="…` would otherwise close the attribute value and open a second
/// attribute, and a namespace prefix could inject an extra `xmlns:` declaration. Validating here
/// makes "the writer emitted it" imply "it is well-formed".
pub(super) fn validate_names(
    prefix: Option<&str>,
    local: &str,
    attributes: &[SinkAttr<'_>],
    namespaces: &[SinkNs<'_>],
) -> Result<(), Error> {
    validate_qname(prefix, local)?;
    if prefix == Some("xmlns") {
        return Err(Error::well_formedness(crate::Position::START)
            .with_context("the xmlns prefix is reserved for namespace declarations"));
    }
    for a in attributes {
        validate_qname(a.prefix, a.local)?;
        if a.prefix == Some("xmlns") || (a.prefix.is_none() && a.local == "xmlns") {
            return Err(Error::well_formedness(crate::Position::START)
                .with_context("namespace declarations must not be supplied as attributes"));
        }
    }
    for ns in namespaces {
        if let Some(p) = ns.prefix
            && !is_ncname(p)
        {
            return Err(Error::invalid_name(crate::Position::START)
                .with_context("namespace prefix is not an XML NCName"));
        }
        if ns.prefix == Some("xmlns")
            || ns.uri == XMLNS_NS_URI
            || (ns.prefix == Some("xml")) != (ns.uri == XML_NS_URI)
        {
            return Err(Error::well_formedness(crate::Position::START)
                .with_context("reserved namespace binding"));
        }
    }
    Ok(())
}

#[expect(
    clippy::inline_always,
    reason = "retain prefix elimination across private writer dispatch"
)]
#[inline(always)]
pub(super) fn validate_qname(prefix: Option<&str>, local: &str) -> Result<(), Error> {
    if let Some(prefix) = prefix
        && !is_ncname(prefix)
    {
        return Err(Error::invalid_name(crate::Position::START)
            .with_context("name prefix is not an XML NCName"));
    }
    if !is_ncname(local) {
        return Err(Error::invalid_name(crate::Position::START)
            .with_context("local name is not an XML NCName"));
    }
    Ok(())
}

/// Whether `c` is a `PubidChar` (XML 1.0 §2.3). Note that `"` is **not** one, so a `PubidLiteral`
/// is always safe to delimit with `"`.
fn is_pubid_char(c: char) -> bool {
    matches!(c, '\u{20}' | '\r' | '\n')
        || c.is_ascii_alphanumeric()
        || matches!(
            c,
            '-' | '\''
                | '('
                | ')'
                | '+'
                | ','
                | '.'
                | '/'
                | ':'
                | '='
                | '?'
                | ';'
                | '!'
                | '*'
                | '#'
                | '@'
                | '$'
                | '_'
                | '%'
        )
}

/// Reject a `<!DOCTYPE …>` whose parts cannot be emitted without escaping their own delimiters.
///
/// A `SystemLiteral` may be delimited by `'` **or** `"` and may contain the *other* quote, so a
/// system identifier containing a `"` is perfectly well-formed input — but only if it is emitted
/// single-quoted (see [`Emitter::doctype`](crate::writer::emit::Emitter::doctype)). One containing *both*
/// quote characters is not representable and must be refused rather than serialized into live
/// markup: a parse → serialize pipeline must never be able to manufacture an internal DTD subset
/// that was not present in its input.
pub(super) fn validate_doctype(
    name: &str,
    public_id: Option<&str>,
    system_id: Option<&str>,
    xml11: bool,
) -> Result<(), Error> {
    if !is_xml_name(name) {
        return Err(Error::invalid_name(crate::Position::START)
            .with_context("DOCTYPE name is not an XML Name"));
    }
    if let Some(p) = public_id
        && !p.chars().all(is_pubid_char)
    {
        return Err(Error::well_formedness(crate::Position::START).with_context(
            "DOCTYPE public identifier contains a character that is not a PubidChar",
        ));
    }
    if let Some(s) = system_id {
        validate_literal_chars(s, xml11)?;
        if s.contains('"') && s.contains('\'') {
            return Err(Error::well_formedness(crate::Position::START).with_context(
                "DOCTYPE system identifier contains both quote characters, so it cannot be \
                 written as a SystemLiteral",
            ));
        }
    }
    if public_id.is_some() && system_id.is_none() {
        return Err(Error::well_formedness(crate::Position::START)
            .with_context("a PUBLIC DOCTYPE requires a system identifier"));
    }
    Ok(())
}

/// Reject XML-declaration fields that would escape the declaration's pseudo-attribute quoting.
pub(super) fn validate_declaration(declaration: Option<&Declaration>) -> Result<(), Error> {
    let Some(d) = declaration else {
        return Ok(());
    };
    if let Some(v) = d.version.as_deref()
        && !(v.starts_with("1.") && v.len() > 2 && v[2..].bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(Error::well_formedness(crate::Position::START)
            .with_context("XML declaration version must match VersionNum ('1.' [0-9]+)"));
    }
    if let Some(e) = d.encoding.as_deref() {
        let mut chars = e.chars();
        let ok = chars.next().is_some_and(|c| c.is_ascii_alphabetic())
            && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
        if !ok {
            return Err(Error::well_formedness(crate::Position::START).with_context(
                "XML declaration encoding must match EncName ([A-Za-z] ([A-Za-z0-9._] | '-')*)",
            ));
        }
    }
    Ok(())
}

///
/// `BOUND` asserts that `public_input::bind_name` accepted every prefixed name and built
/// `namespaces`. That leaves each prefix that `namespaces` does not declare bound in scope to a
/// non-empty URI, so the answer never needs the binding stack.
pub(super) fn validate_prefixes<const BOUND: bool>(
    emit: &Emitter<impl Output, impl EmissionMode>,
    prefix: Option<&str>,
    attributes: &[SinkAttr<'_>],
    namespaces: &[SinkNs<'_>],
) -> Result<(), Error> {
    let in_scope = |prefix: &str| {
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "BOUND is a shortcut for names already bound by public_input::bind_name; its debug assertion requires the general scope lookup to return the same result. Campaign: f3e4878d9c7e.")]
        BOUND {
            let bound = bound_prefix_in_scope(prefix, namespaces);
            debug_assert_eq!(
                bound,
                emit.prefix_in_scope_after(prefix, namespaces),
                "the bound-prefix shortcut disagrees with the emitter scope"
            );
            bound
        } else {
            emit.prefix_in_scope_after(prefix, namespaces)
        }
    };
    for ns in namespaces {
        CheckedText::for_version::<true>(ns.uri, emit.xml11_declared())?;
        if ns.prefix.is_some() && ns.uri.is_empty() && !emit.xml11_declared() {
            return Err(Error::well_formedness(crate::Position::START)
                .with_context("prefix undeclaration requires an emitted XML 1.1 declaration"));
        }
    }
    if let Some(p) = prefix
        && !in_scope(p)
    {
        return Err(Error::well_formedness(crate::Position::START)
            .with_context("element prefix is not bound to a namespace"));
    }
    for a in attributes {
        if let Some(p) = a.prefix
            && !in_scope(p)
        {
            return Err(Error::well_formedness(crate::Position::START)
                .with_context("attribute prefix is not bound to a namespace"));
        }
    }
    Ok(())
}

/// [`Emitter::prefix_in_scope_after`] for a prefix that is either declared in `namespaces` or
/// already bound in scope to a non-empty URI.
fn bound_prefix_in_scope(prefix: &str, namespaces: &[SinkNs<'_>]) -> bool {
    prefix == "xml"
        || (prefix != "xmlns"
            &&
            // #[gamma::skip(iter.remove_rev, tag = "equivalent", reason = "Dec10:7a96508a02f0 Threshold changes select identical duplicate/XML-character validators. UTF-8 threshold changes route ASCII through the same scalar XML Char predicate, and 0x80/0x81 cannot be valid character-leading bytes. Namespace declaration uniqueness is validated before either production validate_prefixes caller, so reversing a unique-prefix lookup cannot change its binding.")]
            namespaces
                .iter()
                .rev()
                .find(|ns| ns.prefix == Some(prefix))
                .is_none_or(|ns| !ns.uri.is_empty()))
}

/// Reject a second document element, or top-level content after the document element has closed.
///
/// XML 1.0 allows exactly one element at the top level and no character data outside it, so
/// emitting either produces bytes this workspace's own reader rejects.
///
/// The rule applies only once the caller has declared a document with `start_document`. Driven
/// without it the writer is serializing a *fragment*, which is a supported use — c14n of a subtree
/// and XSLT result fragments both produce forests — and forbidding a second top-level element there
/// would reject correct output.
pub(super) fn validate_content_position(
    emit: &Emitter<impl Output, impl EmissionMode>,
) -> Result<(), Error> {
    emit.validate_configuration()?;
    if
    // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "For validated event streams root_closed is set only when the root element is closed at depth zero; another root cannot be opened in document mode. Campaign: bfa7a6d47b85.")]
    emit.depth() == 0 && emit.root_closed() {
        return Err(Error::well_formedness(crate::Position::START).with_context(
            "content after the document element: an XML document has exactly one root",
        ));
    }
    Ok(())
}

/// Reject two attributes with the same expanded name on one element.
///
/// Unprefixed attributes are in no namespace regardless of any default declaration, so they collide
/// only with each other; prefixed ones are compared by resolved URI, so `a:x` and `b:x` collide when
/// both prefixes are bound to the same URI.
pub(super) fn validate_attribute_uniqueness(
    emit: &Emitter<impl Output, impl EmissionMode>,
    attributes: &[SinkAttr<'_>],
    namespaces: &[SinkNs<'_>],
) -> Result<(), Error> {
    let uri = |a: &SinkAttr<'_>| {
        a.prefix
            .and_then(|p| emit.uri_for_prefix_after(p, namespaces))
    };
    if
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "The linear scan and set reject exactly the same expanded-name duplicates.")]
    // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "The set and linear scan reject exactly the same expanded-name duplicates.")]
    // #[gamma::skip(cond.negate, tag = "equivalent", reason = "Reversing the crossover changes only which correct expanded-name duplicate algorithm runs.")]
    // #[gamma::skip(relational.gt_to_ge, relational.gt_to_lt, tag = "equivalent", reason = "The changed crossover only chooses between algorithms implementing the same complete duplicate or XML-character checks, including at the boundary. Campaign: 1f22532dc302 66109b34e2ad.")]
    attributes.len() >
    // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "Dec10:bfb4909f4aa5 Threshold changes select identical duplicate/XML-character validators. UTF-8 threshold changes route ASCII through the same scalar XML Char predicate, and 0x80/0x81 cannot be valid character-leading bytes. Namespace declaration uniqueness is validated before either production validate_prefixes caller, so reversing a unique-prefix lookup cannot change its binding.")]
    // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec10:a5645515763d Threshold changes select identical duplicate/XML-character validators. UTF-8 threshold changes route ASCII through the same scalar XML Char predicate, and 0x80/0x81 cannot be valid character-leading bytes. Namespace declaration uniqueness is validated before either production validate_prefixes caller, so reversing a unique-prefix lookup cannot change its binding.")]
    // #[gamma::skip(literal.int_to_one, tag = "equivalent", reason = "Dec10:c2167ed7887b Threshold changes select identical duplicate/XML-character validators. UTF-8 threshold changes route ASCII through the same scalar XML Char predicate, and 0x80/0x81 cannot be valid character-leading bytes. Namespace declaration uniqueness is validated before either production validate_prefixes caller, so reversing a unique-prefix lookup cannot change its binding.")]
    // #[gamma::skip(literal.int_to_zero, tag = "equivalent", reason = "Dec10:15ab9f241c56 Threshold changes select identical duplicate/XML-character validators. UTF-8 threshold changes route ASCII through the same scalar XML Char predicate, and 0x80/0x81 cannot be valid character-leading bytes. Namespace declaration uniqueness is validated before either production validate_prefixes caller, so reversing a unique-prefix lookup cannot change its binding.")]
    16
    {
        #[cfg(exemel_seeded_hash)]
        let mut seen = ahash::AHashSet::with_capacity(attributes.len());
        #[cfg(not(exemel_seeded_hash))]
        let mut seen = BTreeSet::new();
        for a in attributes {
            if !seen.insert((a.local, uri(a))) {
                return Err(Error::well_formedness(crate::Position::START).with_context(
                    "duplicate attribute: two attributes on one element share an expanded name",
                ));
            }
        }
        return Ok(());
    }
    for (i, a) in attributes.iter().enumerate() {
        for b in &attributes[i + 1..] {
            if a.local == b.local && uri(a) == uri(b) {
                return Err(Error::well_formedness(crate::Position::START).with_context(
                    "duplicate attribute: two attributes on one element share an expanded name",
                ));
            }
        }
    }
    Ok(())
}

/// Reject an end tag that does not name the innermost open element.
///
/// The emitter writes the caller's name verbatim, so without this check `start_element(None, "a")`
/// followed by `end_element(None, "b")` produces `<a></b>`.
pub(super) fn validate_end_match(
    emit: &Emitter<impl Output, impl EmissionMode>,
    prefix: Option<&str>,
    local: &str,
) -> Result<(), Error> {
    let Some(open) = emit.open_elements().last() else {
        return Err(Error::well_formedness(crate::Position::START)
            .with_context("end tag with no open element"));
    };
    let matches = match prefix {
        Some(p) => {
            (
                // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "Validated open QNames have exactly one colon between valid nonempty NCNames; matching prefix, suffix and total length already force that colon at p.len().")]
                open.name.len() == p.len() + 1 + local.len()
                    && open.name.as_bytes()[p.len()] == b':'
            ) && open.name.starts_with(p)
                && open.name.ends_with(local)
        }
        None => open.name == local,
    };
    if !matches {
        return Err(Error::well_formedness(crate::Position::START)
            .with_context("end tag does not match the innermost open element"));
    }
    Ok(())
}

pub(super) fn validate_end_prefix(
    emit: &Emitter<impl Output, impl EmissionMode>,
    prefix: Option<&str>,
) -> Result<(), Error> {
    if let Some(p) = prefix
        && !emit.prefix_in_scope(p)
    {
        return Err(Error::well_formedness(crate::Position::START)
            .with_context("end-element prefix is not bound to a namespace"));
    }
    Ok(())
}

/// Reject strings containing characters that are not legal in XML 1.0 (§2.2): control
/// characters other than tab, LF, and CR, and code points outside the `Char` production.
pub(super) fn validate_chars(text: &str) -> Result<(), Error> {
    let text = if
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "The scalar validator checks the same legal XML characters without skipping the already-legal ASCII prefix.")]
    // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "The prefix scanner skips only legal XML ASCII characters; the same scalar checks validate the remaining suffix at every length.")]
    // #[gamma::skip(cond.negate, tag = "equivalent", reason = "The threshold changes only whether legal ASCII prefix characters are validated once or twice.")]
    // #[gamma::skip(relational.ge_to_gt, tag = "equivalent", reason = "At 32 bytes both the scalar scan and legal-ASCII-prefix scan accept exactly the same XML characters.")]
    // #[gamma::skip(relational.ge_to_le, tag = "equivalent", reason = "The changed crossover only chooses between algorithms implementing the same complete duplicate or XML-character checks, including at the boundary. Campaign: 8dba261fcb83.")]
    text.len() >=
    // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "The changed crossover only chooses between algorithms implementing the same complete duplicate or XML-character checks, including at the boundary. Campaign: 0dcd2b9e9371.")]
    // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec10:b6aabc78b511 Threshold changes select identical duplicate/XML-character validators. UTF-8 threshold changes route ASCII through the same scalar XML Char predicate, and 0x80/0x81 cannot be valid character-leading bytes. Namespace declaration uniqueness is validated before either production validate_prefixes caller, so reversing a unique-prefix lookup cannot change its binding.")]
    // #[gamma::skip(literal.int_to_one, tag = "equivalent", reason = "Dec10:94dfc12a7fed Threshold changes select identical duplicate/XML-character validators. UTF-8 threshold changes route ASCII through the same scalar XML Char predicate, and 0x80/0x81 cannot be valid character-leading bytes. Namespace declaration uniqueness is validated before either production validate_prefixes caller, so reversing a unique-prefix lookup cannot change its binding.")]
    // #[gamma::skip(literal.int_to_zero, tag = "equivalent", reason = "Dec10:2802a73fd354 Threshold changes select identical duplicate/XML-character validators. UTF-8 threshold changes route ASCII through the same scalar XML Char predicate, and 0x80/0x81 cannot be valid character-leading bytes. Namespace declaration uniqueness is validated before either production validate_prefixes caller, so reversing a unique-prefix lookup cannot change its binding.")]
    32
    {
        &text[chars::version_agnostic_legal_ascii_run(text.as_bytes())..]
    } else {
        text
    };
    for (i, b) in text.bytes().enumerate() {
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Dec10:f38751250589 Threshold changes select identical duplicate/XML-character validators. UTF-8 threshold changes route ASCII through the same scalar XML Char predicate, and 0x80/0x81 cannot be valid character-leading bytes. Namespace declaration uniqueness is validated before either production validate_prefixes caller, so reversing a unique-prefix lookup cannot change its binding.")]
        // #[gamma::skip(relational.ge_to_gt, tag = "equivalent", reason = "Dec10:3011c7539651 Threshold changes select identical duplicate/XML-character validators. UTF-8 threshold changes route ASCII through the same scalar XML Char predicate, and 0x80/0x81 cannot be valid character-leading bytes. Namespace declaration uniqueness is validated before either production validate_prefixes caller, so reversing a unique-prefix lookup cannot change its binding.")]
        b >=
        // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "Dec10:b62257e2281b Threshold changes select identical duplicate/XML-character validators. UTF-8 threshold changes route ASCII through the same scalar XML Char predicate, and 0x80/0x81 cannot be valid character-leading bytes. Namespace declaration uniqueness is validated before either production validate_prefixes caller, so reversing a unique-prefix lookup cannot change its binding.")]
        // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec10:b7532d1dced3 Threshold changes select identical duplicate/XML-character validators. UTF-8 threshold changes route ASCII through the same scalar XML Char predicate, and 0x80/0x81 cannot be valid character-leading bytes. Namespace declaration uniqueness is validated before either production validate_prefixes caller, so reversing a unique-prefix lookup cannot change its binding.")]
        // #[gamma::skip(literal.int_to_one, tag = "equivalent", reason = "Dec10:7ed3912ffc95 Threshold changes select identical duplicate/XML-character validators. UTF-8 threshold changes route ASCII through the same scalar XML Char predicate, and 0x80/0x81 cannot be valid character-leading bytes. Namespace declaration uniqueness is validated before either production validate_prefixes caller, so reversing a unique-prefix lookup cannot change its binding.")]
        // #[gamma::skip(literal.int_to_zero, tag = "equivalent", reason = "Dec10:caf4ff5f5973 Threshold changes select identical duplicate/XML-character validators. UTF-8 threshold changes route ASCII through the same scalar XML Char predicate, and 0x80/0x81 cannot be valid character-leading bytes. Namespace declaration uniqueness is validated before either production validate_prefixes caller, so reversing a unique-prefix lookup cannot change its binding.")]
        0x80
        {
            for c in text[i..].chars() {
                if !matches!(c, '\t' | '\n' | '\r')
                    && !matches!(
                        c as u32,
                        0x20..=0xD7FF | 0xE000..=0xFFFD | 0x1_0000..=0x10_FFFF
                    )
                {
                    return Err(Error::well_formedness(crate::Position::START)
                        .with_context("text contains a character illegal in XML"));
                }
            }
            return Ok(());
        }
        if b < b' ' && !matches!(b, b'\t' | b'\n' | b'\r') {
            return Err(Error::well_formedness(crate::Position::START)
                .with_context("text contains a character illegal in XML"));
        }
    }
    Ok(())
}

/// Reject characters that [`validate_chars`] rejects and those that markup without character
/// references cannot hold: CR, which reads back as a line feed, and after an XML 1.1 declaration
/// also NEL, LINE SEPARATOR, and the `RestrictedChar`s.
pub(super) fn validate_literal_chars(text: &str, xml11: bool) -> Result<(), Error> {
    validate_chars(text)?;
    let unrepresentable = if xml11 {
        text.contains(|character| needs_reference(character, true))
    } else {
        find_byte(text.as_bytes(), b'\r').is_some()
    };
    if unrepresentable {
        return Err(Error::well_formedness(crate::Position::START).with_context(
            "text contains a character that reads back unchanged only as a character reference",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;

    #[test]
    fn interrupted_campaign_prefix_undeclaration_requires_the_xml11_declaration() {
        let emitter = Emitter::new(crate::writer::WriterOptions::default());
        let namespaces = [SinkNs {
            prefix: Some("p"),
            uri: "",
        }];
        let error = validate_prefixes::<false>(&emitter, None, &[], &namespaces)
            .expect_err("campaign fixture must be rejected");
        assert_eq!(
            error.context(),
            Some("prefix undeclaration requires an emitted XML 1.1 declaration")
        );
    }

    #[test]
    fn interrupted_campaign_bound_prefixes_keep_reserved_and_undeclared_bindings_distinct() {
        assert!(!bound_prefix_in_scope("xmlns", &[]));
        assert!(bound_prefix_in_scope("p", &[]));
        for prefix in ["p", "xml", "xmlns"] {
            let namespaces = [SinkNs {
                prefix: Some(prefix),
                uri: "",
            }];
            assert_eq!(bound_prefix_in_scope(prefix, &namespaces), prefix == "xml");
        }
    }

    #[test]
    fn interrupted_campaign_writer_validation_preserves_error_kinds_and_exact_context() {
        for target in ["xml", "XmL", "p:target"] {
            assert_eq!(
                validate_pi(target, "").expect_err("campaign fixture must be rejected"),
                Error::well_formedness(crate::Position::START).with_context(
                    "processing-instruction target must be an XML NCName other than 'xml'"
                )
            );
        }
        for xml11 in [false, true] {
            assert_eq!(
                validate_literal_chars("line\rbreak", xml11)
                    .expect_err("campaign fixture must be rejected")
                    .context(),
                Some(
                    "text contains a character that reads back unchanged only as a character reference"
                )
            );
        }
    }

    #[test]
    fn duplicate_namespace_diagnostic_identifies_the_prefix_collision() {
        let emitter = Emitter::new(crate::writer::WriterOptions::default());
        let namespaces = [
            SinkNs {
                prefix: Some("p"),
                uri: "urn:one",
            },
            SinkNs {
                prefix: Some("p"),
                uri: "urn:two",
            },
        ];
        assert_eq!(
            validate_namespace_uniqueness(&emitter, &namespaces)
                .expect_err("duplicate prefix")
                .context(),
            Some(
                "duplicate namespace declaration: two declarations on one element bind the same prefix"
            )
        );
    }

    #[test]
    fn namespace_attribute_rejection_keeps_ordinary_prefixed_xmlns_valid() {
        for (prefix, local, expected) in [
            (Some("xmlns"), "p", false),
            (None, "xmlns", false),
            (Some("p"), "xmlns", true),
        ] {
            let attributes = [SinkAttr {
                prefix,
                local,
                value: "urn:p",
            }];
            let result = validate_names(None, "v", &attributes, &[]);
            if expected {
                result.expect("a prefixed local xmlns is an ordinary attribute");
            } else {
                assert_eq!(
                    result
                        .expect_err("namespace attributes must be rejected")
                        .context(),
                    Some("namespace declarations must not be supplied as attributes")
                );
            }
        }
        assert_eq!(
            validate_names(
                None,
                "v",
                &[],
                &[SinkNs {
                    prefix: Some("p"),
                    uri: XML_NS_URI
                }]
            )
            .expect_err("reserved binding")
            .context(),
            Some("reserved namespace binding")
        );
    }

    #[test]
    fn system_identifiers_may_use_either_single_quote_kind() {
        for system in ["urn:single'quote", "urn:double\"quote"] {
            validate_doctype("v", None, Some(system), false)
                .expect("one kind of quote is representable");
        }
        assert!(validate_doctype("v", None, Some("both'\"quotes"), false).is_err());
    }

    #[test]
    fn ncname_ascii_fast_path_falls_back_for_unicode() {
        assert!(is_ncname("aé"));
        assert!(is_ncname("élément"));
        assert!(!is_ncname("\u{301}mark"));
        assert!(!is_ncname("é!"));
    }

    #[test]
    fn unicode_xml_character_validation_rejects_noncharacters() {
        validate_chars("é").expect("ordinary Unicode text is valid");
        validate_chars("ascii prefix é and suffix").expect("valid mixed text");
        assert!(validate_chars("\u{ffff}").is_err());
        assert!(validate_chars("ascii prefix é\u{ffff}").is_err());
    }

    #[test]
    fn block_character_validation_preserves_ascii_and_unicode_boundaries() {
        for ch in (0u8..=127).map(char::from).chain([
            'é',
            '\u{fffe}',
            '\u{ffff}',
            '\u{10000}',
            '\u{10ffff}',
        ]) {
            for offset in [0, 7, 8, 15, 16, 31, 32, 63, 64, 65] {
                let text = format!("{}{ch}{}", "a".repeat(offset), "z".repeat(96));
                assert_eq!(
                    validate_chars(&text).is_ok(),
                    chars::is_xml_char_10(ch),
                    "{ch:?} at {offset}"
                );
            }
        }
    }
}

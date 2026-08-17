//! Parsing the `ds:Signature` and XML Signature 1.1 `KeyInfo` structures into compiled models.

use crate::dom::LegacyNavigator;
use alloc::borrow::Cow;

use crate::dom::NodeSource;
use crate::dom::{Navigator, NodeHandle, NodeRef};
use crate::{Error, Position, Result};
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::NodeKind;
use crate::dsig::base64;
use crate::dsig::transform_budget::Meter;
use crate::dsig::validate_key_info;
use crate::dsig::{
    C14N_1_0, C14N_1_0_COMMENTS, C14N_1_1, C14N_1_1_COMMENTS, C14N_EXCLUSIVE,
    C14N_EXCLUSIVE_COMMENTS, DSIG_NS, DSIG11_NS, EXC_C14N_NS, TRANSFORM_BASE64,
    TRANSFORM_ENVELOPED, TRANSFORM_XPATH, TRANSFORM_XSLT, digest_name, hmac_output_bits,
};
use crate::sync::OnceSlot;
use alloc::boxed::Box;
use alloc::format;
use base64::Decoder;
use base64::Validator;
use compact_str::CompactString;

/// XSLT 1.0 namespace URI required on embedded `<xsl:stylesheet>` / `<xsl:transform>` elements.
pub(super) const XSLT_NS: &str = "http://www.w3.org/1999/XSL/Transform";

/// Pre-authentication cap on binary, key, URI, and algorithm metadata read from one signature,
/// matching `SignedInfo`'s 1 MiB cap. Transform entries also consume one unit each.
const MAX_METADATA_BYTES: usize = 1 << 20;

pub(super) const MAX_REFERENCES: usize = 1024;

/// The maximum number of transforms in one `ds:Reference` chain.
///
/// Attackers control transforms, and individual transforms such as `XPath` and `XSLT` can be expensive.
/// This limit bounds chain length. Real signatures use one to three transforms.
/// This cap is far above any legitimate use.
const MAX_TRANSFORMS: usize = 32;

/// Tracks the 1 MiB per-signature metadata byte cap and optional aggregate `operation_budget`
/// meter before allocating or decoding signature metadata.
pub(super) struct MetadataBudget<'a> {
    remaining: usize,
    meter: Option<&'a Meter>,
}

impl<'a> MetadataBudget<'a> {
    pub(super) const fn new(meter: Option<&'a Meter>) -> Self {
        Self {
            remaining: MAX_METADATA_BYTES,
            meter,
        }
    }

    pub(super) fn charge(&mut self, bytes: usize) -> Result<()> {
        if bytes > self.remaining {
            return Err(Error::resource_limit(Position::START)
                .with_context("signature metadata exceeds 1 MiB"));
        }
        self.remaining -= bytes;
        if let Some(meter) = self.meter
            &&
                // #[gamma::skip(relational.gt_to_ge, tag = "equivalent", reason = "Meter::charge(0) is a no-op returning Ok(()) even when remaining == 0")]
                (bytes > 0)
        {
            meter.charge(bytes as u64)?;
        }
        Ok(())
    }
}

/// Charge the text bytes of a leaf metadata element (e.g. `KeyName`, `X509SubjectName`) against
/// `budget` without allocating a concatenated string first.
pub(super) fn charge_leaf_text(
    node: NodeRef<'_, impl Navigator + ?Sized>,
    budget: &mut MetadataBudget<'_>,
) -> Result<()> {
    for descendant in node.descendants() {
        if matches!(descendant.kind(), NodeKind::Text | NodeKind::CData) {
            budget.charge(descendant.string_value().len())?;
        }
    }
    Ok(())
}

/// Reject child elements inside a binary base64 leaf element and charge its direct text/CDATA
/// bytes against `budget` before allocating or decoding. Returns the non-whitespace base64 byte
/// count for exact capacity sizing.
fn measure_binary_leaf(
    node: NodeRef<'_, impl Navigator + ?Sized>,
    what: &str,
    budget: &mut MetadataBudget<'_>,
) -> Result<usize> {
    let mut encoded_len = 0usize;
    for child in node.children() {
        match child.kind() {
            NodeKind::Element => {
                return Err(err(&format!("{what} must not contain child elements")));
            }
            NodeKind::Text | NodeKind::CData => {
                let text = child.string_value();
                budget.charge(text.len())?;
                encoded_len += text.bytes().filter(|b| !b.is_ascii_whitespace()).count();
            }
            _ => {}
        }
    }
    Ok(encoded_len)
}

/// Decode a base64 binary leaf element under `budget` without allocating an intermediate
/// concatenated `String`.
pub(super) fn decode_binary_leaf(
    node: NodeRef<'_, impl Navigator + ?Sized>,
    what: &str,
    budget: &mut MetadataBudget<'_>,
) -> Result<Vec<u8>> {
    let encoded_len = measure_binary_leaf(node, what, budget)?;
    if
    // #[gamma::skip(cond.always_false, literal.int_to_one, tag = "equivalent", reason = "fast-path length guard before Decoder; when encoded_len % 4 != 0, Decoder::update or Decoder::finish returns the identical base64 error without altering budget")]
    !encoded_len.is_multiple_of(4) {
        return Err(err(&format!("{what} is not valid base64")));
    }
    let mut decoder = Decoder::with_encoded_capacity(encoded_len);
    for child in node.children() {
        if matches!(child.kind(), NodeKind::Text | NodeKind::CData)
            && !decoder.update(child.string_value().as_ref())
        {
            return Err(err(&format!("{what} is not valid base64")));
        }
    }
    decoder
        .finish()
        .ok_or_else(|| err(&format!("{what} is not valid base64")))
}

/// Validate a base64 binary leaf element under `budget` without allocating a decoded buffer.
pub(super) fn validate_binary_leaf(
    node: NodeRef<'_, impl Navigator + ?Sized>,
    what: &str,
    budget: &mut MetadataBudget<'_>,
) -> Result<()> {
    let encoded_len = measure_binary_leaf(node, what, budget)?;
    if
    // #[gamma::skip(cond.always_false, literal.int_to_one, tag = "equivalent", reason = "fast-path length guard before Validator; when encoded_len % 4 != 0, Validator::update or Validator::finish returns the identical base64 error without allocating or altering budget")]
    !encoded_len.is_multiple_of(4) {
        return Err(err(&format!("{what} is not valid base64")));
    }
    let mut validator = Validator::default();
    for child in node.children() {
        if matches!(child.kind(), NodeKind::Text | NodeKind::CData)
            && !validator.update(child.string_value().as_ref())
        {
            return Err(err(&format!("{what} is not valid base64")));
        }
    }
    if !validator.finish() {
        return Err(err(&format!("{what} is not valid base64")));
    }
    Ok(())
}

/// Validate the child elements of a `ds:CanonicalizationMethod` or C14N `ds:Transform` element,
/// failing closed on unrecognized children or parameters inapplicable to `alg`.
pub(super) fn validate_c14n_children(
    node: NodeRef<'_, impl Navigator + ?Sized>,
    alg: &str,
) -> Result<()> {
    if matches!(alg, C14N_EXCLUSIVE | C14N_EXCLUSIVE_COMMENTS) {
        let inclusive = child_in_namespace(node, EXC_C14N_NS, "InclusiveNamespaces")?;
        if node.child_elements().count() > usize::from(inclusive.is_some()) {
            return Err(Error::unsupported_feature(Position::START)
                .with_context("unrecognized CanonicalizationMethod parameter"));
        }
    } else if node.child_elements().next().is_some() {
        return Err(Error::unsupported_feature(Position::START).with_context(
            "CanonicalizationMethod parameters are not supported for this algorithm",
        ));
    }
    Ok(())
}

/// Validate the child elements of a `ds:Transform` element against its declared `Algorithm` URI.
fn validate_transform_children(
    node: NodeRef<'_, impl Navigator + ?Sized>,
    alg: &str,
) -> Result<()> {
    match alg {
        C14N_EXCLUSIVE | C14N_EXCLUSIVE_COMMENTS => validate_c14n_children(node, alg),
        C14N_1_0 | C14N_1_0_COMMENTS | C14N_1_1 | C14N_1_1_COMMENTS | TRANSFORM_ENVELOPED
        | TRANSFORM_BASE64 => {
            if node.child_elements().next().is_some() {
                return Err(Error::unsupported_feature(Position::START)
                    .with_context("Transform parameters are not supported for this algorithm"));
            }
            Ok(())
        }
        TRANSFORM_XPATH => {
            let xpath = child(node, "XPath")?;
            if node.child_elements().count() > usize::from(xpath.is_some()) {
                return Err(Error::unsupported_feature(Position::START)
                    .with_context("unrecognized XPath Transform parameter"));
            }
            Ok(())
        }
        TRANSFORM_XSLT => {
            let mut sheets = 0usize;
            for c in node.child_elements() {
                if c.namespace_uri() == Some(XSLT_NS)
                    && matches!(c.local_name(), "stylesheet" | "transform")
                {
                    sheets += 1;
                    if sheets > 1 {
                        return Err(err("duplicate XSLT stylesheet element"));
                    }
                } else {
                    return Err(Error::unsupported_feature(Position::START)
                        .with_context("unrecognized XSLT Transform parameter"));
                }
            }
            Ok(())
        }
        _ => {
            child(node, "XPath")?;
            child_in_namespace(node, EXC_C14N_NS, "InclusiveNamespaces")?;
            Ok(())
        }
    }
}

/// Build a well-formedness error with `msg` as context.
pub(super) fn err(msg: &str) -> Error {
    Error::well_formedness(Position::START).with_context(msg.to_string())
}

/// Whether `n` is the `XML-DSig` element with local name `local`.
pub(super) fn is_dsig(n: NodeRef<'_, impl Navigator + ?Sized>, local: &str) -> bool {
    n.namespace_uri() == Some(DSIG_NS) && n.local_name() == Some(local)
}

/// Whether `n` is the XML Signature 1.1 element with local name `local`.
pub(super) fn is_dsig11(n: NodeRef<'_, impl Navigator + ?Sized>, local: &str) -> bool {
    n.namespace_uri() == Some(DSIG11_NS) && n.local_name() == Some(local)
}

/// The unique `XML-DSig` child of `parent` with local name `local`.
pub(super) fn child<'a, N: Navigator + ?Sized>(
    parent: NodeRef<'a, N>,
    local: &str,
) -> Result<Option<NodeRef<'a, N>>> {
    child_in_namespace(parent, DSIG_NS, local)
}

pub(super) fn child_in_namespace<'a, N: Navigator + ?Sized>(
    parent: NodeRef<'a, N>,
    namespace: &str,
    local: &str,
) -> Result<Option<NodeRef<'a, N>>> {
    let mut children = parent
        .child_elements()
        .filter(|&c| c.namespace_uri() == Some(namespace) && c.local_name() == local);
    let first = children.next().map(crate::dom::ElementRef::as_node);
    if children.next().is_some() {
        return Err(err(&format!("duplicate {local} element")));
    }
    Ok(first)
}

pub(super) fn attribute<'a>(
    node: NodeRef<'a, impl Navigator + ?Sized>,
    local: &str,
) -> Option<Cow<'a, str>> {
    node.as_element()?.attribute(local)
}

/// Resolve same-document `#id` fragments by an attribute whose local name is `id`, ignoring case.
/// Examples include `Id`/`ID`/`id`, as used across `XML-DSig`.
/// `XML-DSig` does not require the DTD to declare the ID attribute.
/// A value on more than one element is ambiguous and resolves to nothing.
///
/// Signing or authenticated verification builds this on the first actual ID lookup.
/// One immutable verification operation shares it across references and signatures.
/// Scanning the document separately for each reference makes work grow quadratically with the reference count.
/// Real documents can have one reference per element.
pub(super) struct IdIndex {
    by_value: OnceSlot<IdValues>,
}

/// Every ID value of a document, concatenated in one string, and the element that each value
/// names, sorted by value. A sorted vector rather than a hash map, because the values come from the
/// attacker.
#[derive(Default)]
struct IdValues {
    text: String,
    /// The byte range of a value in `text`, and its element. `None` marks a value seen on more
    /// than one element.
    entries: Vec<(usize, usize, Option<NodeHandle>)>,
}

impl IdValues {
    /// The element that `id` names, or `None` when no element or more than one carries it.
    fn get(&self, id: &str) -> Option<NodeHandle> {
        let index = self
            .entries
            .binary_search_by(|&(start, end, _)| self.text[start..end].cmp(id))
            .ok()?;
        self.entries[index].2
    }
}

impl IdIndex {
    pub(super) const fn new() -> Self {
        Self {
            by_value: OnceSlot::new(),
        }
    }

    fn scan(doc: &(impl Navigator + ?Sized)) -> IdValues {
        let mut by_value = IdValues::default();
        // Every local name equal to `id` ignoring ASCII case, as atoms of this document.
        let interner = doc.interner();
        let names =
            // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "names is consulted only by all(is_none) and contains; permutation preserves both predicates")]
            ["id", "iD", "Id", "ID"].map(|name| interner.get(name));
        if names.iter().all(Option::is_none) {
            return by_value;
        }
        for n in NodeRef::from_position(doc, doc.storage_root()).descendants() {
            #[cfg(all(test, feature = "std"))]
            crate::dom::campaign_work::record(crate::dom::campaign_work::Work::SignatureIdScan);
            let Some(element) = n.as_element() else {
                continue;
            };
            for a in element.attributes() {
                if !names.contains(&Some(a.raw_expanded_name().local)) {
                    continue;
                }
                let start = by_value.text.len();
                by_value.text.push_str(&a.value());
                by_value
                    .entries
                    .push((start, by_value.text.len(), Some(n.handle())));
            }
        }
        let IdValues { text, entries } = &mut by_value;
        entries.sort_unstable_by(|&(a, b, _), &(c, d, _)| text[a..b].cmp(&text[c..d]));
        // Several `id`-named attributes on the *same* element (`id` and `ID`, say) address that one
        // element, not two — only a different element is ambiguity.
        entries.dedup_by(|next, kept| {
            let same = text[next.0..next.1] == text[kept.0..kept.1];
            if same && next.2 != kept.2 {
                kept.2 = None;
            }
            same
        });
        by_value
    }

    fn resolve(&self, doc: &(impl Navigator + ?Sized), id: &str) -> Option<NodeHandle> {
        self.by_value.get_or_init(|| Self::scan(doc)).get(id)
    }
}

/// Parse the `id('x')` child sequence of an `XPointer`, returning the id.
fn parse_xpointer_id(inner: &str) -> Option<String> {
    let rest = inner.trim().strip_prefix("id(")?.trim_start();
    let quote = rest.chars().next().filter(|&c| c == '\'' || c == '"')?;
    let rest = &rest[1..];
    let end = rest.find(quote)?;
    if rest[end + 1..].trim() != ")" {
        return None;
    }
    Some(rest[..end].to_string())
}

/// Resolve a same-document `Reference` URI to its selected node and whether that reference form retains comment nodes.
/// Return `Ok(None)` for an external URI. This function never fetches external resources, preventing XXE through reference resolution.
///
/// The reference form controls comment retention, not the canonicalization algorithm.
/// A null or bare-name reference omits comments, while the `xpointer()` scheme keeps them (§4.4.3.2).
/// Both signing and verification use this function to agree on the node-set.
/// Disagreement produces signatures that this implementation cannot verify after signing them.
pub(super) fn same_document_reference(
    doc: &(impl Navigator + ?Sized),
    ids: &IdIndex,
    uri: &str,
) -> Result<Option<(NodeHandle, bool)>> {
    let resolved = match uri {
        "" => (doc.root_handle(), false),
        u if u.starts_with('#') => {
            let frag = &u[1..];
            if let Some(inner) = frag.strip_prefix("xpointer(") {
                let inner = inner.strip_suffix(')').ok_or_else(|| {
                    crate::Error::unsupported_feature(crate::Position::START)
                        .with_context("unsupported XPointer expression")
                })?;
                let inner = inner.trim();
                if inner == "/" {
                    (doc.root_handle(), true)
                } else if let Some(id) = parse_xpointer_id(inner) {
                    (
                        ids.resolve(doc, &id)
                            .ok_or_else(|| err("XPointer id() does not match any element"))?,
                        true,
                    )
                } else {
                    return Err(crate::Error::unsupported_feature(crate::Position::START)
                        .with_context("unsupported XPointer expression"));
                }
            } else {
                (
                    ids.resolve(doc, frag).ok_or_else(|| {
                        err("Reference URI fragment does not match any element id")
                    })?,
                    false,
                )
            }
        }
        _ => return Ok(None),
    };
    Ok(Some(resolved))
}

/// The `Algorithm` attribute of a method element (`CanonicalizationMethod`/`SignatureMethod`/
/// `DigestMethod`), charged against `budget` before allocating.
fn algorithm_with_budget(
    node: Option<NodeRef<'_, impl Navigator + ?Sized>>,
    budget: &mut MetadataBudget<'_>,
) -> Result<Box<str>> {
    let uri = algorithm_uri(node)?;
    budget.charge(uri.len().saturating_add(1))?;
    Ok(Box::from(uri))
}

fn algorithm_uri(node: Option<NodeRef<'_, impl Navigator + ?Sized>>) -> Result<Cow<'_, str>> {
    let node = node.ok_or_else(|| err("missing a required method element"))?;
    attribute(node, "Algorithm")
        .ok_or_else(|| err("a method element is missing its Algorithm attribute"))
}

/// One parsed `ds:Reference`.
pub(super) struct Reference {
    /// The explicit same-document `URI` attribute (`""` for the whole document or `"#id"`).
    pub(super) uri: CompactString,
    /// Each transform as `(Algorithm URI, Transform element node)`, in application order. The node
    /// is retained so parameterized transforms (`ds:XPath`, embedded XSLT `<xsl:stylesheet>`) can
    /// read their content.
    pub(super) transforms: Vec<(Box<str>, NodeHandle)>,
    /// The `DigestMethod` `Algorithm` URI.
    pub(super) digest_method: CompactString,
    /// The decoded `DigestValue`.
    pub(super) digest_value: Vec<u8>,
}

/// A parsed `ds:Signature`.
pub(super) struct Signature {
    /// The `SignedInfo` element node (canonicalized for the signature check).
    pub(super) signed_info: NodeHandle,
    /// The `CanonicalizationMethod` `Algorithm` URI applied to `SignedInfo`.
    pub(super) canon_method: Box<str>,
    /// The `CanonicalizationMethod` element node, retained so its parameters (the exclusive-c14n
    /// `ec:InclusiveNamespaces/@PrefixList`) can be read.
    pub(super) canon_node: NodeHandle,
    /// The `SignatureMethod` `Algorithm` URI.
    pub(super) sig_method: Box<str>,
    /// The checked truncated HMAC length in bits, or `None` to compare the full output.
    pub(super) hmac_output_length: Option<u32>,
    /// The references, in document order.
    pub(super) references: Vec<Reference>,
    /// The decoded `SignatureValue`.
    pub(super) value: Vec<u8>,
}

/// Parse the `ds:Signature` element `sig` with the default 1 MiB metadata cap.
pub(super) fn parse(sig: NodeRef<'_, impl Navigator + ?Sized>) -> Result<Signature> {
    parse_with_budget(sig, None)
}

/// Parse the `ds:Signature` element `sig`, enforcing the 1 MiB metadata cap and charging metadata
/// bytes against `aggregate` (`operation_budget`) before allocating or decoding.
pub(super) fn parse_with_budget(
    sig: NodeRef<'_, impl Navigator + ?Sized>,
    aggregate: Option<&Meter>,
) -> Result<Signature> {
    if !is_dsig(sig, "Signature") {
        return Err(err("node is not a ds:Signature element"));
    }
    let mut budget = MetadataBudget::new(aggregate);
    let signed_info =
        child(sig, "SignedInfo")?.ok_or_else(|| err("Signature missing SignedInfo"))?;
    for node in signed_info.descendants() {
        budget.charge(1)?;
        if is_dsig(node, "Signature") {
            return Err(err("ds:Signature inside SignedInfo is not supported"));
        }
    }
    let canon_node = child(signed_info, "CanonicalizationMethod")?
        .ok_or_else(|| err("SignedInfo missing CanonicalizationMethod"))?;
    let canon_method = algorithm_with_budget(Some(canon_node), &mut budget)?;
    validate_c14n_children(canon_node, &canon_method)?;
    let sig_node = child(signed_info, "SignatureMethod")?
        .ok_or_else(|| err("missing a required method element"))?;
    let sig_method = algorithm_with_budget(Some(sig_node), &mut budget)?;
    let output_length = declared_hmac_output_length(sig_node, &mut budget)?;

    let mut references = Vec::new();
    for r in signed_info
        .child_elements()
        .filter(|&c| is_dsig(c.as_node(), "Reference"))
    {
        check_reference_count(references.len())?;
        references.push(parse_reference_with_budget(r.as_node(), &mut budget)?);
    }
    if references.is_empty() {
        return Err(err("SignedInfo has no Reference"));
    }

    let sv =
        child(sig, "SignatureValue")?.ok_or_else(|| err("Signature missing SignatureValue"))?;
    let value = decode_binary_leaf(sv, "SignatureValue", &mut budget)?;
    let hmac_output_length = output_length
        .map(|bits| checked_hmac_output_length(&sig_method, bits, value.len()))
        .transpose()?
        .flatten();
    validate_key_info(sig, &mut budget)?;

    Ok(Signature {
        signed_info: signed_info.handle(),
        canon_method,
        canon_node: canon_node.handle(),
        sig_method,
        hmac_output_length,
        references,
        value,
    })
}

/// The `ds:HMACOutputLength` parameter of the `SignatureMethod` element `method`, in bits.
/// Rejects every other parameter.
fn declared_hmac_output_length(
    method: NodeRef<'_, impl Navigator + ?Sized>,
    budget: &mut MetadataBudget<'_>,
) -> Result<Option<u32>> {
    let parameter = child(method, "HMACOutputLength")?;
    let mut child_elements = 0usize;
    for node in method.children() {
        budget.charge(1)?;
        match node.kind() {
            NodeKind::Element => child_elements += 1,
            NodeKind::Text | NodeKind::CData => {
                let text = node.string_value();
                budget.charge(text.len())?;
                if !text.trim().is_empty() {
                    return Err(Error::unsupported_feature(Position::START)
                        .with_context("SignatureMethod parameters are not supported"));
                }
            }
            _ => {}
        }
    }
    if child_elements > usize::from(parameter.is_some()) {
        return Err(Error::unsupported_feature(Position::START)
            .with_context("SignatureMethod parameters are not supported"));
    }
    let Some(parameter) = parameter else {
        return Ok(None);
    };
    for node in parameter.children() {
        budget.charge(1)?;
        match node.kind() {
            NodeKind::Element => {
                return Err(err("HMACOutputLength must contain only an integer"));
            }
            NodeKind::Text | NodeKind::CData => {
                budget.charge(node.string_value().len())?;
            }
            _ => {}
        }
    }
    parameter
        .string_value()
        .trim()
        .parse()
        .map(Some)
        .map_err(|_parse| err("HMACOutputLength must be a non-negative integer"))
}

/// Check the truncated HMAC length `bits` against the signature method `method` and the
/// `value_len` bytes of the decoded `SignatureValue`. Returns `None` when `bits` is the full
/// output length, because then no truncation applies.
///
/// XML Signature 1.1 §4.4.2 deems a signature invalid when `bits` is below the larger of half the
/// hash output and 80 bits. A forged short length is CVE-2009-0217.
fn checked_hmac_output_length(method: &str, bits: u32, value_len: usize) -> Result<Option<u32>> {
    let full = hmac_output_bits(method).ok_or_else(|| {
        Error::unsupported_feature(Position::START)
            .with_context("HMACOutputLength requires an HMAC signature method")
    })?;
    if !bits.is_multiple_of(8) {
        return Err(err("HMACOutputLength must be a multiple of 8"));
    }
    if bits
        < (full / 2).max(
            // #[gamma::skip(literal.int_to_one, literal.int_to_zero, literal.int_decrement, tag = "equivalent", reason = "supported HMAC methods have at least 160 output bits; full/2 is at least 80, so lowering this max operand never changes the minimum")]
            80,
        )
    {
        return Err(err(
            "HMACOutputLength is below the minimum for its HMAC method",
        ));
    }
    if bits > full {
        return Err(err(
            "HMACOutputLength exceeds the output length of its HMAC method",
        ));
    }
    if u32::try_from(value_len)
        .ok()
        .and_then(|len| len.checked_mul(8))
        != Some(bits)
    {
        return Err(err("SignatureValue length does not match HMACOutputLength"));
    }
    Ok((bits < full).then_some(bits))
}

#[cfg(test)]
fn parse_reference(r: NodeRef<'_, impl Navigator + ?Sized>) -> Result<Reference> {
    let mut budget = MetadataBudget::new(None);
    parse_reference_with_budget(r, &mut budget)
}

pub(super) fn check_reference_count(existing: usize) -> Result<()> {
    if existing >= MAX_REFERENCES {
        return Err(Error::resource_limit(Position::START)
            .with_context("signature or manifest exceeds 1024 references"));
    }
    Ok(())
}

pub(super) fn parse_reference_with_budget(
    r: NodeRef<'_, impl Navigator + ?Sized>,
    budget: &mut MetadataBudget<'_>,
) -> Result<Reference> {
    let uri = attribute(r, "URI").ok_or_else(|| {
        crate::Error::unsupported_feature(crate::Position::START).with_context(
            "Reference missing URI; implicit application-defined references are not supported",
        )
    })?;
    budget.charge(uri.len())?;
    let uri = CompactString::from(uri);
    let mut transforms = Vec::new();
    if let Some(ts) = child(r, "Transforms")? {
        for t in ts.child_elements() {
            if !is_dsig(t.as_node(), "Transform") {
                return Err(Error::unsupported_feature(Position::START)
                    .with_context("Transforms may contain only ds:Transform elements"));
            }
            if transforms.len() >= MAX_TRANSFORMS {
                return Err(Error::resource_limit(Position::START)
                    .with_context("Reference chains too many transforms"));
            }
            let a = attribute(t.as_node(), "Algorithm")
                .ok_or_else(|| err("Transform missing Algorithm"))?;
            budget.charge(a.len().saturating_add(1))?;
            validate_transform_children(t.as_node(), &a)?;
            transforms.push((Box::from(a), t.as_node().handle()));
        }
    }
    let digest_node = child(r, "DigestMethod")?;
    if let Some(node) = digest_node
        && let Some(algorithm) = attribute(node, "Algorithm")
    {
        budget.charge(algorithm.len())?;
    }
    if let Some(node) = digest_node
        && node.child_elements().next().is_some()
    {
        return Err(Error::unsupported_feature(Position::START)
            .with_context("DigestMethod parameters are not supported"));
    }
    let digest_method = digest_name(&algorithm_uri(digest_node)?);
    let dv = child(r, "DigestValue")?.ok_or_else(|| err("Reference missing DigestValue"))?;
    let digest_value = decode_binary_leaf(dv, "DigestValue", budget)?;
    Ok(Reference {
        uri,
        transforms,
        digest_method,
        digest_value,
    })
}

#[cfg(test)]
mod tests {

    #![expect(clippy::unwrap_used, reason = "test code")]

    use alloc::format;
    use alloc::string::ToString;

    use super::{
        C14N_1_0, DSIG_NS, IdIndex, MAX_REFERENCES, parse, parse_xpointer_id,
        same_document_reference,
    };
    use crate::dom::Document;
    use crate::stream::adapters::StringEventReader;
    use core::ptr;

    #[test]
    fn signed_info_reference_count_is_bounded_before_collecting_another_reference() {
        let reference = "<Reference URI='urn:external'><DigestMethod Algorithm='urn:digest'/><DigestValue>AA==</DigestValue></Reference>";
        for count in [MAX_REFERENCES, MAX_REFERENCES + 1] {
            let xml = format!(
                "<Signature xmlns='{DSIG_NS}'><SignedInfo>\
                 <CanonicalizationMethod Algorithm='{C14N_1_0}'/>\
                 <SignatureMethod Algorithm='urn:signature'/>{}</SignedInfo>\
                 <SignatureValue>AA==</SignatureValue></Signature>",
                reference.repeat(count),
            );
            let document = Document::parse_str_internal(&xml).unwrap();
            let result = parse(document.document_element().unwrap().as_node());
            if count == MAX_REFERENCES {
                assert_eq!(result.unwrap().references.len(), count);
            } else {
                assert_eq!(
                    result.err().unwrap().category(),
                    crate::ErrorCategory::ResourceLimit
                );
            }
        }
    }

    #[test]
    fn attribute_lookup_on_real_non_element_nodes_is_absent() {
        let doc = Document::parse_str_internal("<r>text<!--note--></r>").unwrap();
        assert_eq!(super::attribute(doc.root().as_node(), "Id"), None);
        for node in doc.document_element().unwrap().as_node().children() {
            assert_eq!(super::attribute(node, "Id"), None);
        }
    }

    #[test]
    fn full_sha256_and_sha384_hmac_outputs_are_not_treated_as_truncated() {
        for (uri, full, bytes) in [
            (
                "http://www.w3.org/2001/04/xmldsig-more#hmac-sha256",
                256,
                32,
            ),
            (
                "http://www.w3.org/2001/04/xmldsig-more#hmac-sha384",
                384,
                48,
            ),
        ] {
            assert_eq!(
                super::checked_hmac_output_length(uri, full, bytes).unwrap(),
                None,
            );
            assert_eq!(
                super::checked_hmac_output_length(uri, full / 2, bytes / 2).unwrap(),
                Some(full / 2),
            );
            assert_eq!(
                super::checked_hmac_output_length(uri, full + 8, bytes + 1)
                    .unwrap_err()
                    .context(),
                Some("HMACOutputLength exceeds the output length of its HMAC method"),
            );
        }
    }

    #[test]
    fn mixed_case_ids_with_prefix_values_keep_exact_lookup_order() {
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r id='a' iD='a0'/>",
        ))
        .unwrap();
        let owner = document.document_element().unwrap().as_node().handle();
        let ids = IdIndex::new();
        for reference in ["#a", "#a0"] {
            assert_eq!(
                same_document_reference(&document, &ids, reference).unwrap(),
                Some((owner, false)),
            );
        }
    }

    #[test]
    fn truncated_xpointer_literals_are_rejected_without_panicking() {
        for inner in ["id('unclosed)", "id(\"unclosed)", "id('", "id(\""] {
            assert_eq!(parse_xpointer_id(inner), None, "{inner}");
        }
    }

    #[test]
    fn sha224_hmac_accepts_full_length_and_enforces_half_output_minimum() {
        let uri = "http://www.w3.org/2001/04/xmldsig-more#hmac-sha224";
        assert_eq!(
            super::checked_hmac_output_length(uri, 224, 28).unwrap(),
            None
        );
        assert_eq!(
            super::checked_hmac_output_length(uri, 112, 14).unwrap(),
            Some(112)
        );
        assert_eq!(
            super::checked_hmac_output_length(uri, 104, 13)
                .unwrap_err()
                .context(),
            Some("HMACOutputLength is below the minimum for its HMAC method"),
        );
        assert_eq!(
            super::checked_hmac_output_length(uri, 224, 27)
                .unwrap_err()
                .context(),
            Some("SignatureValue length does not match HMACOutputLength"),
        );
    }

    #[test]
    fn transform_parameter_duplicates_are_errors_for_both_parameter_names() {
        for (namespace, name) in [
            (super::super::DSIG_NS, "XPath"),
            (super::super::EXC_C14N_NS, "InclusiveNamespaces"),
        ] {
            let xml = format!(
                "<Reference xmlns='{}' URI=''><Transforms><Transform Algorithm='urn:transform'>\
                 <p:{name} xmlns:p='{namespace}'/><p:{name} xmlns:p='{namespace}'/>\
                 </Transform></Transforms><DigestMethod Algorithm='urn:digest'/>\
                 <DigestValue>AA==</DigestValue></Reference>",
                super::super::DSIG_NS,
            );
            let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(&xml))
                .unwrap();
            let root = doc.root().as_node().child_elements().next().unwrap();
            let error = super::parse_reference(root.as_node()).err().unwrap();
            assert!(error.context().unwrap().contains(name), "{error}");
        }
    }

    #[test]
    fn parse_xpointer_id_accepts_single_and_double_quotes() {
        assert_eq!(parse_xpointer_id("id('foo')"), Some("foo".to_string()));
        assert_eq!(parse_xpointer_id("id(\"bar\")"), Some("bar".to_string()));
        assert_eq!(
            parse_xpointer_id("id(   'spaced')"),
            Some("spaced".to_string())
        );
        assert_eq!(parse_xpointer_id("  id('baz') "), Some("baz".to_string()));
        assert_eq!(parse_xpointer_id("count(//x)"), None);
        assert_eq!(parse_xpointer_id("id(foo)"), None);
    }

    #[test]
    fn signature_parser_rejects_non_signature_node() {
        let doc = Document::parse(StringEventReader::from_str("<root><child/></root>")).unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let err = parse(crate::dom::NodeRef::new(&doc, root))
            .err()
            .expect("root is not a signature");
        assert_eq!(err.context(), Some("node is not a ds:Signature element"));
    }

    #[test]
    fn id_index_ignores_non_id_attributes_and_scans_to_a_later_id() {
        let doc = Document::parse(StringEventReader::from_str(
            r#"<root><wrong name="target"/><right noise="x" Id="target"/></root>"#,
        ))
        .unwrap();
        let right = doc
            .cursor_descendants(doc.root_handle().as_node())
            .find(|&node| doc.local_name(node) == Some("right"))
            .unwrap();
        let ids = IdIndex::new();

        assert_eq!(
            same_document_reference(&doc, &ids, "#target").unwrap(),
            Some((right, false))
        );
        let err =
            same_document_reference(&doc, &ids, "#x").expect_err("ordinary attributes are not IDs");
        assert_eq!(
            err.context(),
            Some("Reference URI fragment does not match any element id")
        );
    }

    #[cfg(feature = "std")]
    #[test]
    fn absent_id_name_domains_do_not_walk_large_attribute_forests() {
        let document = Document::parse_str_internal(format!(
            "<r>{}</r>",
            "<item a='value' b='other'/>".repeat(256)
        ))
        .unwrap();
        let ((), work) = crate::dom::campaign_work::observe(|| {
            assert!(IdIndex::new().resolve(&document, "missing").is_none());
        });
        assert!(!work.contains_key(&crate::dom::campaign_work::Work::SignatureIdScan));
    }

    #[test]
    fn id_index_initializes_only_for_supported_id_lookups() {
        let doc = Document::parse(StringEventReader::from_str(
            "<root><item Id='one' ID='one'/><a Id='duplicate'/><b id='duplicate'/></root>",
        ))
        .unwrap();
        let ids = IdIndex::new();
        for uri in ["", "#xpointer(/)", "https://example.test/external"] {
            same_document_reference(&doc, &ids, uri).unwrap();
            assert!(ids.by_value.get().is_none(), "{uri}");
        }
        for uri in [
            "#xpointer(id('one')/child)",
            "#xpointer(id('one')",
            "#xpointer(count(//item))",
        ] {
            same_document_reference(&doc, &ids, uri).expect_err("unsupported XPointer");
            assert!(ids.by_value.get().is_none(), "{uri}");
        }
        let first = same_document_reference(&doc, &ids, "#one").unwrap();
        let entries = ids.by_value.get().unwrap();
        assert_eq!(entries.entries.len(), 2);
        assert_eq!(entries.get("duplicate"), None);
        assert_eq!(
            same_document_reference(&doc, &ids, "#xpointer(id('one'))")
                .unwrap()
                .map(|(node, _)| node),
            first.map(|(node, _)| node),
        );
        assert!(ptr::eq(entries, ids.by_value.get().unwrap()));
        assert_eq!(
            same_document_reference(&doc, &ids, "#duplicate")
                .unwrap_err()
                .context(),
            Some("Reference URI fragment does not match any element id"),
        );
    }

    #[test]
    fn reference_forms_report_their_comment_semantics_and_exact_errors() {
        let doc = Document::parse(StringEventReader::from_str(
            r#"<root><item Id="x"/></root>"#,
        ))
        .unwrap();
        let ids = IdIndex::new();
        let item = doc
            .cursor_descendants(doc.root_handle().as_node())
            .find(|&node| doc.local_name(node) == Some("item"))
            .unwrap();

        assert_eq!(
            same_document_reference(&doc, &ids, "").unwrap(),
            Some((doc.root_handle().as_node(), false))
        );
        assert_eq!(
            same_document_reference(&doc, &ids, "#x").unwrap(),
            Some((item, false))
        );
        assert_eq!(
            same_document_reference(&doc, &ids, "#xpointer(/)").unwrap(),
            Some((doc.root_handle().as_node(), true))
        );
        assert_eq!(
            same_document_reference(&doc, &ids, "#xpointer(id(  'x'))").unwrap(),
            Some((item, true))
        );
        assert_eq!(
            same_document_reference(&doc, &ids, "https://example.test/key").unwrap(),
            None
        );

        let unsupported = same_document_reference(&doc, &ids, "#xpointer(count(//item))")
            .expect_err("unsupported xpointer");
        assert_eq!(
            unsupported.context(),
            Some("unsupported XPointer expression")
        );
        let missing = same_document_reference(&doc, &ids, "#xpointer(id('missing'))")
            .expect_err("missing xpointer id");
        assert_eq!(
            missing.context(),
            Some("XPointer id() does not match any element")
        );
    }

    #[test]
    fn signature_structure_errors_name_the_missing_component() {
        const NS: &str = "http://www.w3.org/2000/09/xmldsig#";
        for (body, expected) in [
            ("", "Signature missing SignedInfo"),
            ("<SignedInfo/>", "SignedInfo missing CanonicalizationMethod"),
            (
                "<SignedInfo><CanonicalizationMethod/></SignedInfo>",
                "a method element is missing its Algorithm attribute",
            ),
            (
                "<SignedInfo><CanonicalizationMethod Algorithm=\"c\"/></SignedInfo>",
                "missing a required method element",
            ),
            (
                "<SignedInfo><CanonicalizationMethod Algorithm=\"c\"/><SignatureMethod/></SignedInfo>",
                "a method element is missing its Algorithm attribute",
            ),
            (
                "<SignedInfo><CanonicalizationMethod Algorithm=\"c\"/><SignatureMethod Algorithm=\"s\"/></SignedInfo>",
                "SignedInfo has no Reference",
            ),
            (
                "<SignedInfo><CanonicalizationMethod Algorithm=\"c\"/><SignatureMethod Algorithm=\"s\"/><Reference URI=\"\"><DigestMethod Algorithm=\"d\"/><DigestValue>AA==</DigestValue></Reference></SignedInfo>",
                "Signature missing SignatureValue",
            ),
            (
                "<SignedInfo><CanonicalizationMethod Algorithm=\"c\"/><SignatureMethod Algorithm=\"s\"/><Reference URI=\"\"><DigestMethod Algorithm=\"d\"/><DigestValue>AA==</DigestValue></Reference></SignedInfo><SignatureValue>@@</SignatureValue>",
                "SignatureValue is not valid base64",
            ),
        ] {
            let doc = Document::parse(StringEventReader::from_str(
                &(format!(r#"<Signature xmlns="{NS}">{body}</Signature>"#)),
            ))
            .unwrap();
            let err = parse(crate::dom::NodeRef::new(
                &doc,
                doc.document_element_handle()
                    .map(crate::dom::ElementHandle::as_node)
                    .unwrap(),
            ))
            .err()
            .expect("malformed signature must fail");
            assert_eq!(err.context(), Some(expected), "body: {body}");
        }
    }

    #[test]
    fn canonicalization_parameters_allow_one_inclusive_namespace_list_but_reject_duplicates() {
        const PARAMETER: &str = "<ec:InclusiveNamespaces PrefixList='p'/>";
        for copies in [0, 1, 2] {
            let xml = format!(
                "<Signature xmlns='http://www.w3.org/2000/09/xmldsig#' \
                     xmlns:ec='http://www.w3.org/2001/10/xml-exc-c14n#'><SignedInfo>\
                     <CanonicalizationMethod Algorithm='http://www.w3.org/2001/10/xml-exc-c14n#'>\
                     {}</CanonicalizationMethod>\
                     <SignatureMethod Algorithm='http://www.w3.org/2001/04/xmldsig-more#rsa-sha256'/>\
                     <Reference URI=''><DigestMethod Algorithm='http://www.w3.org/2001/04/xmlenc#sha256'/>\
                     <DigestValue>AQ==</DigestValue></Reference></SignedInfo>\
                     <SignatureValue>AQ==</SignatureValue></Signature>",
                PARAMETER.repeat(copies)
            );
            let document = Document::parse(StringEventReader::from_str(&xml)).unwrap();
            let result = parse(crate::dom::NodeRef::new(
                &document,
                document.document_element_handle().unwrap().as_node(),
            ));
            if copies == 2 {
                let error = result.err().expect("duplicate canonicalization parameter");
                assert_eq!(
                    error.context(),
                    Some("duplicate InclusiveNamespaces element")
                );
            } else {
                assert!(result.is_ok(), "zero or one parameter is admitted");
            }
        }
    }

    #[test]
    fn reference_structure_errors_name_the_missing_component() {
        const HEAD: &str = concat!(
            r#"<Signature xmlns="http://www.w3.org/2000/09/xmldsig#"><SignedInfo>"#,
            r#"<CanonicalizationMethod Algorithm="c"/><SignatureMethod Algorithm="s"/>"#,
        );
        for (reference, expected) in [
            (
                "<Reference><DigestMethod Algorithm=\"d\"/><DigestValue>AA==</DigestValue></Reference>",
                "Reference missing URI; implicit application-defined references are not supported",
            ),
            (
                "<Reference URI=\"\"><Transforms><Transform/></Transforms><DigestMethod Algorithm=\"d\"/><DigestValue>AA==</DigestValue></Reference>",
                "Transform missing Algorithm",
            ),
            (
                "<Reference URI=\"\"><DigestValue>AA==</DigestValue></Reference>",
                "missing a required method element",
            ),
            (
                "<Reference URI=\"\"><DigestMethod Algorithm=\"d\"/></Reference>",
                "Reference missing DigestValue",
            ),
            (
                "<Reference URI=\"\"><DigestMethod Algorithm=\"d\"/><DigestValue>@@</DigestValue></Reference>",
                "DigestValue is not valid base64",
            ),
        ] {
            let xml = format!(
                "{HEAD}{reference}</SignedInfo><SignatureValue>AA==</SignatureValue></Signature>"
            );
            let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
            let err = parse(crate::dom::NodeRef::new(
                &doc,
                doc.document_element_handle()
                    .map(crate::dom::ElementHandle::as_node)
                    .unwrap(),
            ))
            .err()
            .expect("malformed reference must fail");
            assert_eq!(err.context(), Some(expected), "reference: {reference}");
        }
    }

    #[test]
    fn metadata_budget_binary_leaf_and_leaf_text_enforce_exact_bounds() {
        // Exact 1 MiB boundary succeeds, then 1 more byte fails with exact message.
        let mut budget = super::MetadataBudget::new(None);
        budget.charge(super::MAX_METADATA_BYTES).unwrap();
        let err = budget.charge(1).unwrap_err();
        assert_eq!(err.category(), crate::ErrorCategory::ResourceLimit);
        assert_eq!(err.context(), Some("signature metadata exceeds 1 MiB"));

        // charge_leaf_text must charge only Text/CData descendants, skipping Comments/Elements.
        let doc = Document::parse_str_internal("<leaf>ab<!--comment-->cd</leaf>").unwrap();
        let leaf = doc.document_element().unwrap().as_node();
        let meter = super::Meter::new(crate::dsig::TransformBudget::new(4));
        let mut budget = super::MetadataBudget::new(Some(&meter));
        super::charge_leaf_text(leaf, &mut budget).unwrap();
        assert_eq!(meter.remaining(), Some(0));

        // decode_binary_leaf must size its Vec capacity from measured non-whitespace length.
        let input = b"0123456789abcdefgh";
        let encoded = super::base64::encode(input);
        assert_eq!(encoded.len(), 24);
        let b64_doc = Document::parse_str_internal(format!("<b64>{encoded}</b64>")).unwrap();
        let mut budget = super::MetadataBudget::new(None);
        let decoded = super::decode_binary_leaf(
            b64_doc.document_element().unwrap().as_node(),
            "X",
            &mut budget,
        )
        .unwrap();
        assert_eq!(decoded, input);
        assert_eq!(decoded.capacity(), 18);

        // validate_binary_leaf must ignore non-Text/CData children such as comments containing '!'.
        let comment_doc = Document::parse_str_internal("<b64>AQ==<!-- !@# --></b64>").unwrap();
        let mut budget = super::MetadataBudget::new(None);
        super::validate_binary_leaf(
            comment_doc.document_element().unwrap().as_node(),
            "X",
            &mut budget,
        )
        .unwrap();
    }

    #[test]
    fn c14n_transform_reference_and_digest_parameter_errors_report_exact_context() {
        let doc = Document::parse_str_internal("<el><bogus/></el>").unwrap();
        let el = doc.document_element().unwrap().as_node();

        // Exclusive C14N rejects unrecognized child element.
        assert_eq!(
            super::validate_c14n_children(el, super::C14N_EXCLUSIVE)
                .unwrap_err()
                .context(),
            Some("unrecognized CanonicalizationMethod parameter"),
        );
        // Inclusive C14N rejects any child element.
        assert_eq!(
            super::validate_c14n_children(el, super::C14N_1_0)
                .unwrap_err()
                .context(),
            Some("CanonicalizationMethod parameters are not supported for this algorithm"),
        );
        // Exclusive C14N inside Transform dispatches to validate_c14n_children.
        assert_eq!(
            super::validate_transform_children(el, super::C14N_EXCLUSIVE)
                .unwrap_err()
                .context(),
            Some("unrecognized CanonicalizationMethod parameter"),
        );
        // Enveloped transform rejects parameters.
        assert_eq!(
            super::validate_transform_children(el, super::TRANSFORM_ENVELOPED)
                .unwrap_err()
                .context(),
            Some("Transform parameters are not supported for this algorithm"),
        );
        // XPath transform rejects unrecognized parameter AND propagates duplicate XPath error.
        assert_eq!(
            super::validate_transform_children(el, super::TRANSFORM_XPATH)
                .unwrap_err()
                .context(),
            Some("unrecognized XPath Transform parameter"),
        );
        let dup_xpath_doc = Document::parse_str_internal(format!(
            "<Transform xmlns='{DSIG_NS}'><XPath>true()</XPath><XPath>false()</XPath></Transform>"
        ))
        .unwrap();
        let dup_err = super::validate_transform_children(
            dup_xpath_doc.document_element().unwrap().as_node(),
            super::TRANSFORM_XPATH,
        )
        .unwrap_err();
        assert_eq!(dup_err.context(), Some("duplicate XPath element"));

        // XSLT transform rejects an element in the XSLT namespace whose local name is not stylesheet/transform.
        let bad_xslt_doc = Document::parse_str_internal(format!(
            "<Transform xmlns:xsl='{}'><xsl:bogus/></Transform>",
            super::XSLT_NS
        ))
        .unwrap();
        assert_eq!(
            super::validate_transform_children(
                bad_xslt_doc.document_element().unwrap().as_node(),
                super::TRANSFORM_XSLT,
            )
            .unwrap_err()
            .context(),
            Some("unrecognized XSLT Transform parameter"),
        );

        // check_reference_count exact error context.
        assert_eq!(
            super::check_reference_count(MAX_REFERENCES)
                .unwrap_err()
                .context(),
            Some("signature or manifest exceeds 1024 references"),
        );

        // Transforms non-Transform child and DigestMethod parameter errors.
        let bad_transforms_doc = Document::parse_str_internal(format!(
            "<Reference xmlns='{DSIG_NS}' URI=''><Transforms><bogus/></Transforms>\
             <DigestMethod Algorithm='urn:d'/><DigestValue>AQ==</DigestValue></Reference>"
        ))
        .unwrap();
        assert_eq!(
            super::parse_reference(bad_transforms_doc.document_element().unwrap().as_node())
                .err()
                .unwrap()
                .context(),
            Some("Transforms may contain only ds:Transform elements"),
        );
        let bad_digest_doc = Document::parse_str_internal(format!(
            "<Reference xmlns='{DSIG_NS}' URI=''>\
             <DigestMethod Algorithm='urn:d'><bogus/></DigestMethod>\
             <DigestValue>AQ==</DigestValue></Reference>"
        ))
        .unwrap();
        assert_eq!(
            super::parse_reference(bad_digest_doc.document_element().unwrap().as_node())
                .err()
                .unwrap()
                .context(),
            Some("DigestMethod parameters are not supported"),
        );
    }

    #[test]
    fn declared_hmac_output_length_and_parse_reference_charge_exact_metadata_budgets() {
        // SignatureMethod with HMACOutputLength child ("128") and whitespace text ("   "):
        // method children: Element(1) + Text(1 + 3) = 5; parameter children: Text(1 + 3) = 4 => total 9.
        let method_xml = format!(
            "<SignatureMethod xmlns='{DSIG_NS}'><HMACOutputLength>128</HMACOutputLength>   </SignatureMethod>"
        );
        let method_doc = Document::parse_str_internal(&method_xml).unwrap();
        let method = method_doc.document_element().unwrap().as_node();
        for budget in 0..9u64 {
            let meter = super::Meter::new(crate::dsig::TransformBudget::new(budget));
            let mut mb = super::MetadataBudget::new(Some(&meter));
            let err = super::declared_hmac_output_length(method, &mut mb).unwrap_err();
            assert_eq!(err.category(), crate::ErrorCategory::ResourceLimit);
        }
        let meter = super::Meter::new(crate::dsig::TransformBudget::new(9));
        let mut mb = super::MetadataBudget::new(Some(&meter));
        assert_eq!(
            super::declared_hmac_output_length(method, &mut mb).unwrap(),
            Some(128)
        );
        assert_eq!(meter.remaining(), Some(0));

        // Reference with URI ("#abc": 4), Transform Algorithm (enveloped: 56 + 1 = 57),
        // DigestMethod Algorithm ("urn:digest": 10), DigestValue ("AQ==": 4) => total 75.
        let ref_xml = format!(
            "<Reference xmlns='{DSIG_NS}' URI='#abc'>\
             <Transforms><Transform Algorithm='{}'/></Transforms>\
             <DigestMethod Algorithm='urn:digest'/>\
             <DigestValue>AQ==</DigestValue></Reference>",
            super::TRANSFORM_ENVELOPED
        );
        let ref_doc = Document::parse_str_internal(&ref_xml).unwrap();
        let ref_node = ref_doc.document_element().unwrap().as_node();
        let expected =
            4u64 + (super::TRANSFORM_ENVELOPED.len() as u64 + 1) + "urn:digest".len() as u64 + 4;
        for budget in 0..expected {
            let meter = super::Meter::new(crate::dsig::TransformBudget::new(budget));
            let mut mb = super::MetadataBudget::new(Some(&meter));
            let err = super::parse_reference_with_budget(ref_node, &mut mb)
                .err()
                .expect("budget below exact charge must fail");
            assert_eq!(err.category(), crate::ErrorCategory::ResourceLimit);
        }
        let meter = super::Meter::new(crate::dsig::TransformBudget::new(expected));
        let mut mb = super::MetadataBudget::new(Some(&meter));
        super::parse_reference_with_budget(ref_node, &mut mb)
            .map(|_| ())
            .expect("exact budget must succeed");
        assert_eq!(meter.remaining(), Some(0));
    }
}

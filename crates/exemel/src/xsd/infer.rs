//! Writes a draft schema from what one instance document contains.

use alloc::borrow::Cow;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt::Write as _;

use crate::dom::Navigator;
use crate::{Error, NodeKind, Position, Result};
use alloc::vec;

/// Writes a draft XSD schema, as text, that accepts the given instance document.
///
/// Use this function when you have only example XML and need a first schema. Review the draft
/// before you use it to accept other documents. The draft accepts the example document. It does
/// not find the business rules that define valid data.
///
/// # What inference can and cannot tell you
///
/// - The document element must have no namespace. Lax `##other` wildcards accept the elements
///   and attributes that have a namespace. The draft has no declarations for them.
/// - The function merges elements without a namespace by local name, in the whole document.
///   This is also true below an element with a namespace, and under different parents with
///   different roles. Only the elements that the document element can reach through the draft
///   get global declarations.
/// - A simple value gets the narrowest type that fits all its examples: `boolean`, `int`,
///   `long`, `integer`, `decimal`, or `double`. Otherwise it gets `string`. A valid value in a
///   later document can need a wider type.
/// - The same child order without repetition in every occurrence gives an `xs:sequence`. Other
///   child lists give an unbounded `xs:choice` that accepts any order. The draft can then
///   accept combinations and counts that the example does not contain.
/// - An attribute on every occurrence of an element is required. Other attributes are optional.
/// - One example cannot show which content is optional in other documents. It cannot list all
///   valid values, and it cannot find assertions, keys, or links to other schemas.
///
/// The function borrows any navigator, such as a [`ReadOnlyDocument`]. It does not compile the
/// draft, and it does not validate other documents. Compile the draft with [`Schema::compile`].
///
/// # Examples
///
/// ```
/// use exemel::dom::ReadOnlyDocument;
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::xsd::{infer, Schema};
///
/// let example = ReadOnlyDocument::parse(StringEventReader::from_str(
///     r#"<order id="7"><item>pen</item><qty>2</qty></order>"#,
/// ))?;
/// let xsd = infer(&example)?;
/// assert!(xsd.contains(r#"<xs:element name="qty" type="xs:int"/>"#));
/// assert!(xsd.contains(r#"<xs:attribute name="id" type="xs:int" use="required"/>"#));
///
/// // The draft is a normal schema.
/// let schema = Schema::compile(ReadOnlyDocument::parse(StringEventReader::from_str(&xsd))?)?
///     .into_result()?;
/// assert!(schema.validate(&example)?.is_valid());
///
/// let other = ReadOnlyDocument::parse(StringEventReader::from_str(
///     r#"<order id="8"><item>book</item><qty>5</qty></order>"#,
/// ))?;
/// assert!(schema.validate(&other)?.is_valid());
///
/// let wrong = ReadOnlyDocument::parse(StringEventReader::from_str(
///     r#"<order id="9"><item>ink</item><qty>five</qty></order>"#,
/// ))?;
/// assert!(!schema.validate(&wrong)?.is_valid());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Errors
///
/// Returns an [`Error`] when `doc` has no document element, or when the document element has a
/// namespace. The draft can declare only elements without a namespace.
///
/// [`ReadOnlyDocument`]: crate::dom::ReadOnlyDocument
/// [`Schema::compile`]: crate::xsd::Schema::compile
pub fn infer(doc: &(impl Navigator + ?Sized)) -> Result<String> {
    let root = doc
        .root()
        .child_elements()
        .next()
        .map(crate::dom::ElementRef::as_node)
        .ok_or_else(|| Error::well_formedness(Position::START))?;
    if root.namespace_uri().is_some() {
        return Err(Error::well_formedness(Position::START)
            .with_context("XSD inference does not support a namespaced document element"));
    }
    let mut models: BTreeMap<String, ElemModel> = BTreeMap::new();
    collect(root, &mut models);
    let mut pending = vec![root.child_elements()];
    while let Some(current) = pending.last_mut() {
        if let Some(elem) = current.next() {
            if elem.namespace_uri().is_none() {
                collect(elem.as_node(), &mut models);
            }
            // Lax assessment can reach a no-namespace global through foreign wrappers.
            pending.push(elem.as_node().child_elements());
        } else {
            // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "The exhausted traversal frame must be removed to terminate.")]
            pending.pop();
        }
    }
    let root_name = root
        .local_name()
        .unwrap_or(
            // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "The checked document ElementRef has an expanded name, so this fallback is unreachable.")]
            "",
        )
        .to_string();
    Ok(emit(&root_name, &models))
}

/// Accumulated observations for one element name, merged across every occurrence in the instance.
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent observations accumulated over occurrences, not a configuration struct"
)]
#[derive(Default)]
struct ElemModel {
    count: u32,
    text_type: InferredType,
    has_children: bool,
    child_sequence: ChildSequence,
    children: BTreeMap<String, usize>,
    empty_child_sequence: bool,
    attrs: BTreeMap<String, AttrModel>,
    /// Whether any occurrence had an attribute in a namespace, such as `xml:lang` or a prefixed
    /// attribute. Inference ignores namespaces and merges by local name. For attributes, this is
    /// wrong, not only imprecise. An unqualified `xs:attribute` declaration does not match an
    /// attribute in a namespace. The draft then rejects the instance that it came from. A lax
    /// wildcard covers these attributes instead.
    foreign_attrs: bool,
    /// Whether any occurrence had a child element in a namespace. Same reasoning as
    /// [`ElemModel::foreign_attrs`]: an unqualified `xs:element ref` does not match a namespaced
    /// element, so such children are covered by a lax element wildcard rather than declared.
    foreign_children: bool,
    /// Whether an occurrence had text that is only whitespace. Type narrowing does not use this
    /// text as a value. An empty content type rejects it, so the inferred type must accept it.
    ws_text: bool,
    /// Whether an occurrence had no children and no text. Like [`ElemModel::ws_text`], type
    /// narrowing does not use it as a value. The inferred type must still accept the empty string.
    /// Otherwise the draft rejects that occurrence.
    empty_content: bool,
}

#[derive(Default)]
struct AttrModel {
    present: u32,
    inferred: InferredType,
}

#[derive(Default)]
enum ChildSequence {
    #[default]
    Empty,
    Fixed(Vec<String>),
    Choice,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
enum NumericType {
    #[default]
    Empty,
    Int,
    Long,
    Integer,
    Decimal,
    Double,
    String,
}

#[derive(Default)]
struct InferredType {
    numeric: NumericType,
    not_boolean: bool,
    boolean_word: bool,
}

impl InferredType {
    fn observe(&mut self, value: &str) {
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Once numeric is String and not_boolean is true, every remaining branch in observe leaves not_boolean true and assigns String.")]
        self.numeric == NumericType::String && self.not_boolean {
            return;
        }
        let value = value.trim_matches(
            // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "trim_matches checks set membership over the character array, so element order does not affect the result.")]
            [' ', '\t', '\r', '\n'],
        );
        if !self.not_boolean {
            self.not_boolean = !is_bool(value);
            self.boolean_word |= matches!(value, "true" | "false");
        }
        if self.numeric <= NumericType::Long
            && let Some(number) = parse_int(value)
        {
            self.numeric = self.numeric.max(if i32::try_from(number).is_ok() {
                NumericType::Int
            } else {
                NumericType::Long
            });
        } else if self.numeric <= NumericType::Integer && is_integer(value) {
            self.numeric = NumericType::Integer;
        } else if self.numeric <= NumericType::Decimal && is_decimal(value) {
            self.numeric = NumericType::Decimal;
        } else if self.numeric <= NumericType::Double
            && crate::xsd::validate::built_in::is_xsd_double(value)
        {
            self.numeric = NumericType::Double;
        } else {
            self.numeric = NumericType::String;
        }
    }

    fn observed(&self) -> bool {
        self.numeric != NumericType::Empty
    }

    fn name(&self) -> &'static str {
        if self.boolean_word && !self.not_boolean {
            return "boolean";
        }
        match self.numeric {
            NumericType::Empty | NumericType::String => "string",
            NumericType::Int => "int",
            NumericType::Long => "long",
            NumericType::Integer => "integer",
            NumericType::Decimal => "decimal",
            NumericType::Double => "double",
        }
    }
}

fn model<'a, T: Default>(models: &'a mut BTreeMap<String, T>, name: &str) -> &'a mut T {
    if !models.contains_key(name) {
        models.insert(name.to_string(), T::default());
    }
    models.get_mut(name).expect("an observed model exists")
}

impl ElemModel {
    fn observe_child(&mut self, name: &str, first_sequence: bool, index: usize) {
        let new = !self.children.contains_key(name);
        if new {
            self.children.insert(name.to_string(), self.children.len());
        }
        if first_sequence {
            match &mut self.child_sequence {
                ChildSequence::Empty => {
                    self.child_sequence = ChildSequence::Fixed(vec![name.to_string()]);
                }
                ChildSequence::Fixed(sequence) if new => sequence.push(name.to_string()),
                ChildSequence::Fixed(_) => self.child_sequence = ChildSequence::Choice,
                ChildSequence::Choice => {}
            }
        } else if let ChildSequence::Fixed(sequence) = &self.child_sequence
            && sequence.get(index).map(String::as_str) != Some(name)
        {
            self.child_sequence = ChildSequence::Choice;
        }
    }
}

fn collect<N: Navigator + ?Sized>(
    elem: crate::dom::NodeRef<'_, N>,
    models: &mut BTreeMap<String, ElemModel>,
) {
    let name = elem.local_name().unwrap_or(
        // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "collect is called only with a validated ElementRef view, whose local name is present.")]
        "",
    );
    let m = model(models, name);
    m.count += 1;

    for (a, aname) in elem
        .as_element()
        .into_iter()
        .flat_map(|element| element.attributes().map(crate::dom::AttributeRef::as_node))
        .filter_map(|a| a.local_name().map(|aname| (a, aname)))
    {
        if a.namespace_uri().is_some() {
            m.foreign_attrs = true;
            continue;
        }
        let am = model(&mut m.attrs, aname);
        am.present += 1;
        am.inferred.observe(&a.string_value());
    }

    let first_sequence = matches!(m.child_sequence, ChildSequence::Empty);
    let mut child_count = 0;
    let mut has_children = false;
    let mut foreign_children = false;
    let mut saw_text_node = false;
    let mut text: Cow<'_, str> = Cow::Borrowed("");
    for c in elem.children() {
        match c.kind() {
            NodeKind::Element => {
                has_children = true;
                if c.namespace_uri().is_some() {
                    foreign_children = true;
                } else {
                    m.observe_child(c.local_name().unwrap_or(""), first_sequence, child_count);
                    child_count += 1;
                }
            }
            NodeKind::Text | NodeKind::CData => {
                let t = c.string_value();
                if !t.is_empty() {
                    saw_text_node = true;
                    if
                    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "When text is empty, text = t and text.to_mut().push_str(&t) produce identical string content.")]
                    text.is_empty() {
                        text = t;
                    } else {
                        text.to_mut().push_str(&t);
                    }
                }
            }
            _ => {}
        }
    }
    if !text.is_empty() {
        if text.chars().all(crate::chars::is_whitespace) {
            m.ws_text = true;
        } else {
            m.text_type.observe(&text);
        }
    }
    if has_children {
        m.has_children = true;
    }
    if foreign_children {
        m.foreign_children = true;
    }
    if
    // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "Every added observation has children and sets sticky has_children; that emission branch never reads empty_content, while leaf models remain unchanged.")]
    !has_children && !saw_text_node {
        m.empty_content = true;
    }
    if child_count == 0 {
        m.empty_child_sequence = true;
    } else if !first_sequence
        && let ChildSequence::Fixed(sequence) = &m.child_sequence
        && sequence.len() != child_count
    {
        m.child_sequence = ChildSequence::Choice;
    }
    if m.foreign_children {
        m.child_sequence = ChildSequence::Choice;
    }
}

fn emit(root_name: &str, models: &BTreeMap<String, ElemModel>) -> String {
    let mut reachable = BTreeSet::from([root_name]);
    let mut pending = vec![root_name];
    while let Some(name) = pending.pop() {
        for child in models
            .get(name)
            .into_iter()
            .flat_map(|model| model.children.keys())
        {
            if reachable.insert(child.as_str()) {
                pending.push(child.as_str());
            }
        }
    }
    let mut s = String::new();
    s.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    s.push_str("<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\">\n");
    // The document element first, then the remaining element declarations in name order.
    let others = models
        .iter()
        .filter(|(name, _)| name.as_str() != root_name && reachable.contains(name.as_str()));
    for (name, m) in models.get_key_value(root_name).into_iter().chain(others) {
        emit_element(&mut s, name, m);
    }
    s.push_str("</xs:schema>\n");
    s
}

fn emit_element(s: &mut String, name: &str, m: &ElemModel) {
    if m.has_children {
        // Mixed content is text observed anywhere alongside children -- including the
        // cross-occurrence case, where one occurrence had children and a different one had text,
        // since the merged type must admit both.
        let mixed = if m.text_type.observed() {
            " mixed=\"true\""
        } else {
            ""
        };
        let _ = writeln!(s, "  <xs:element name=\"{name}\">");
        let _ = writeln!(s, "    <xs:complexType{mixed}>");
        emit_content_model(s, m);
        emit_attributes(s, m, 6);
        s.push_str("    </xs:complexType>\n");
        s.push_str("  </xs:element>\n");
    } else if m.text_type.observed() || m.ws_text {
        // Whitespace-only content forces `string`: it is not a value the narrowing looks at, but
        // `int` and friends reject it, and an empty content type rejects it as well.
        let ty = if m.ws_text || m.empty_content {
            "string"
        } else {
            m.text_type.name()
        };
        if m.attrs.is_empty() && !m.foreign_attrs {
            let _ = writeln!(s, "  <xs:element name=\"{name}\" type=\"xs:{ty}\"/>");
        } else {
            let _ = writeln!(s, "  <xs:element name=\"{name}\">");
            s.push_str("    <xs:complexType>\n      <xs:simpleContent>\n");
            let _ = writeln!(s, "        <xs:extension base=\"xs:{ty}\">");
            emit_attributes(s, m, 10);
            s.push_str("        </xs:extension>\n      </xs:simpleContent>\n");
            s.push_str("    </xs:complexType>\n  </xs:element>\n");
        }
    } else if m.attrs.is_empty() && !m.foreign_attrs {
        // Empty element with no attributes: an empty complex type.
        let _ = writeln!(
            s,
            "  <xs:element name=\"{name}\"><xs:complexType/></xs:element>"
        );
    } else {
        let _ = writeln!(s, "  <xs:element name=\"{name}\">");
        s.push_str("    <xs:complexType>\n");
        emit_attributes(s, m, 6);
        s.push_str("    </xs:complexType>\n  </xs:element>\n");
    }
}

fn emit_content_model(s: &mut String, m: &ElemModel) {
    if m.children.is_empty() {
        // Reached only with children observed (the caller checks `has_children`) and none of them
        // unqualified -- an unqualified child would have produced a non-empty sequence -- so the
        // whole content model is the wildcard that covers namespaced children.
        s.push_str("      <xs:sequence>\n");
        emit_foreign_child_wildcard(s);
        s.push_str("      </xs:sequence>\n");
        return;
    }
    if let ChildSequence::Fixed(sequence) = &m.child_sequence {
        let min = if m.empty_child_sequence {
            " minOccurs=\"0\""
        } else {
            ""
        };
        let _ = writeln!(s, "      <xs:sequence{min}>");
        for child in sequence {
            let _ = writeln!(s, "        <xs:element ref=\"{child}\"/>");
        }
        s.push_str("      </xs:sequence>\n");
    } else {
        // Permissive: any order and repetition of the observed child elements.
        s.push_str("      <xs:choice minOccurs=\"0\" maxOccurs=\"unbounded\">\n");
        let mut children: Vec<_> = m.children.iter().collect();
        children.sort_unstable_by_key(|(_, order)| **order);
        for (child, _) in children {
            let _ = writeln!(
                s,
                "        <xs:element ref=\"{child}\" minOccurs=\"0\" maxOccurs=\"unbounded\"/>"
            );
        }
        if m.foreign_children {
            emit_foreign_child_wildcard(s);
        }
        s.push_str("      </xs:choice>\n");
    }
}

/// The particle covering child elements in a namespace. See [`ElemModel::foreign_children`].
fn emit_foreign_child_wildcard(s: &mut String) {
    s.push_str(
        "        <xs:any namespace=\"##other\" processContents=\"lax\" minOccurs=\"0\" maxOccurs=\"unbounded\"/>\n",
    );
}

fn emit_attributes(s: &mut String, m: &ElemModel, indent: usize) {
    let pad = " ".repeat(indent);
    for (name, am) in &m.attrs {
        let ty = am.inferred.name();
        let use_ = if am.present == m.count {
            "required"
        } else {
            "optional"
        };
        let _ = writeln!(
            s,
            "{pad}<xs:attribute name=\"{name}\" type=\"xs:{ty}\" use=\"{use_}\"/>"
        );
    }
    if m.foreign_attrs {
        // `##other` is "any namespace other than the target namespace"; the inferred schema has no
        // target namespace, so this admits exactly the namespaced attributes and leaves the
        // unqualified ones to the declarations above. `lax` because inference makes no claim about
        // types it has not seen declared.
        let _ = writeln!(
            s,
            "{pad}<xs:anyAttribute namespace=\"##other\" processContents=\"lax\"/>"
        );
    }
}

#[cfg(test)]
fn has_duplicate(seq: &[String]) -> bool {
    // Set-based, so an element with many distinct children stays linear instead of quadratic.
    let mut seen: BTreeSet<&String> = BTreeSet::new();
    seq.iter().any(|name| !seen.insert(name))
}

#[cfg(test)]
fn ordered_union(seqs: &[Vec<String>]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut seen: BTreeSet<&String> = BTreeSet::new();
    for seq in seqs {
        for name in seq {
            if seen.insert(name) {
                out.push(name.clone());
            }
        }
    }
    out
}

/// Narrow a set of observed lexical values to the most specific of a small, validator-safe set of
/// built-in types (falling back to `string`).
/// Retained as a batch oracle for the online summary.
#[cfg(test)]
fn infer_simple_type(values: &[String]) -> &'static str {
    if values.is_empty() {
        return "string";
    }
    let trimmed: Vec<&str> = values
        .iter()
        .map(|v| v.trim_matches([' ', '\t', '\r', '\n']))
        .collect();
    if trimmed.iter().all(|v| is_bool(v)) && trimmed.iter().any(|v| *v == "true" || *v == "false") {
        return "boolean";
    }
    if trimmed.iter().all(|v| parse_int(v).is_some()) {
        let all_i32 = trimmed
            .iter()
            .all(|v| parse_int(v).is_some_and(|n| i32::try_from(n).is_ok()));
        return if all_i32 { "int" } else { "long" };
    }
    if trimmed.iter().all(|v| is_integer(v)) {
        return "integer";
    }
    if trimmed.iter().all(|v| is_decimal(v)) {
        return "decimal";
    }
    if trimmed
        .iter()
        .all(|v| crate::xsd::validate::built_in::is_xsd_double(v))
    {
        return "double";
    }
    "string"
}

fn is_bool(s: &str) -> bool {
    matches!(s, "true" | "false" | "0" | "1")
}

fn parse_int(s: &str) -> Option<i64> {
    s.parse::<i64>().ok()
}

fn is_integer(s: &str) -> bool {
    let body = s
        .strip_prefix('-')
        .or_else(|| s.strip_prefix('+'))
        .unwrap_or(s);
    !body.is_empty() && body.bytes().all(|b| b.is_ascii_digit())
}

fn is_decimal(s: &str) -> bool {
    let body = s
        .strip_prefix('-')
        .or_else(|| s.strip_prefix('+'))
        .unwrap_or(s);
    // An empty body reaches the end with `digit` still false, so it needs no separate check.
    let mut dot = false;
    let mut digit = false;
    for b in body.bytes() {
        match b {
            b'0'..=b'9' => digit = true,
            b'.' if !dot => dot = true,
            _ => return false,
        }
    }
    digit
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::ReadOnlyDocument as Document;
    use crate::stream::adapters::StringEventReader;
    use crate::xsd::schema_size_mutation_provider::SchemaProvider;
    use alloc::format;
    use bolero::check;

    #[test]
    fn online_types_preserve_boolean_overlap_and_numeric_boundaries() {
        let cases: &[(&[&str], &str)] = &[
            (&[], "string"),
            (&["0", "1"], "int"),
            (&["true", "0", "false", "1"], "boolean"),
            (&["true", "2"], "string"),
            (&["false", "-0"], "string"),
            (&["2147483647", "-2147483648"], "int"),
            (&["2147483648", "-2147483649"], "long"),
            (&["9223372036854775807", "-9223372036854775808"], "long"),
            (&["9223372036854775808", "-9223372036854775809"], "integer"),
            (&["1", ".5", "-0.25"], "decimal"),
            (&["1", "3e2"], "double"),
            (&["INF", "-INF", "NaN"], "double"),
            (&["", "1"], "string"),
            (&["\r12\r", "\t3\n"], "int"),
        ];
        for &(values, expected) in cases {
            let mut observed = InferredType::default();
            for value in values {
                observed.observe(value);
            }
            assert_eq!(observed.name(), expected, "{values:?}");
        }
    }

    #[test]
    fn generated_online_types_match_batch_classification() {
        check!()
            .with_type::<Vec<Vec<u8>>>()
            .for_each(|seeds: &Vec<Vec<u8>>| {
                let values: Vec<_> = seeds
                    .iter()
                    .take(32)
                    .map(|seed| {
                        let digits: String = seed
                            .iter()
                            .skip(1)
                            .take(24)
                            .map(|byte| char::from(b'0' + byte % 10))
                            .collect();
                        match seed.first().copied().unwrap_or_default() % 8 {
                            0 => digits,
                            1 => format!("-{digits}"),
                            2 => format!("{digits}.5"),
                            3 => format!("{digits}e+{}", seed.len() % 8),
                            4 => if seed.len() % 2 == 0 { "true" } else { "false" }.to_string(),
                            5 => ["INF", "-INF", "NaN"][seed.len() % 3].to_string(),
                            6 => format!(" \r{digits}\t"),
                            _ => format!("value{digits}"),
                        }
                    })
                    .collect();
                let mut observed = InferredType::default();
                for value in &values {
                    observed.observe(value);
                }
                assert_eq!(observed.name(), infer_simple_type(&values), "{values:?}");
                assert_eq!(observed.observed(), !values.is_empty());
            });
    }

    fn batch_content_model(sequences: &[Vec<String>], foreign: bool) -> String {
        let mut output = String::new();
        let Some(first) = sequences.iter().find(|sequence| !sequence.is_empty()) else {
            output.push_str("      <xs:sequence>\n");
            emit_foreign_child_wildcard(&mut output);
            output.push_str("      </xs:sequence>\n");
            return output;
        };
        if !foreign
            && !has_duplicate(first)
            && sequences
                .iter()
                .all(|sequence| sequence.is_empty() || sequence == first)
        {
            let min = if sequences.iter().any(Vec::is_empty) {
                " minOccurs=\"0\""
            } else {
                ""
            };
            writeln!(output, "      <xs:sequence{min}>").expect("write sequence");
            for child in first {
                writeln!(output, "        <xs:element ref=\"{child}\"/>").expect("write element");
            }
            output.push_str("      </xs:sequence>\n");
        } else {
            output.push_str("      <xs:choice minOccurs=\"0\" maxOccurs=\"unbounded\">\n");
            for child in ordered_union(sequences) {
                writeln!(
                    output,
                    "        <xs:element ref=\"{child}\" minOccurs=\"0\" maxOccurs=\"unbounded\"/>"
                )
                .expect("write repeated element");
            }
            if foreign {
                emit_foreign_child_wildcard(&mut output);
            }
            output.push_str("      </xs:choice>\n");
        }
        output
    }

    #[test]
    fn generated_child_summaries_match_batch_content_models() {
        check!().with_type::<(Vec<Vec<u8>>, bool)>().for_each(
            |(records, foreign): &(Vec<Vec<u8>>, bool)| {
                let mut sequences: Vec<Vec<String>> = records
                    .iter()
                    .take(16)
                    .map(|record| {
                        record
                            .iter()
                            .take(8)
                            .map(|byte| char::from(b'a' + byte % 5).to_string())
                            .collect()
                    })
                    .collect();
                if sequences.is_empty() {
                    sequences.push(Vec::new());
                }
                let mut xml = String::from("<r xmlns:p='urn:foreign'>");
                for (index, sequence) in sequences.iter().enumerate() {
                    xml.push_str("<v>");
                    if *foreign && index == 0 {
                        xml.push_str("<p:other/>");
                    }
                    for child in sequence {
                        write!(xml, "<{child}/>").expect("write generated child");
                    }
                    xml.push_str("</v>");
                }
                xml.push_str("</r>");
                let document = Document::parse(StringEventReader::from_str(&xml))
                    .expect("parse generated child model");
                let mut models = BTreeMap::new();
                for record in document
                    .document_element()
                    .expect("generated document has a root")
                    .as_node()
                    .child_elements()
                {
                    collect(record.as_node(), &mut models);
                }
                let model = &models["v"];
                let has_children =
                    *foreign || sequences.iter().any(|sequence| !sequence.is_empty());
                assert_eq!(model.has_children, has_children);
                if has_children {
                    let mut actual = String::new();
                    emit_content_model(&mut actual, model);
                    assert_eq!(
                        actual,
                        batch_content_model(&sequences, *foreign),
                        "{sequences:?}, foreign={foreign}"
                    );
                }
            },
        );
    }

    #[test]
    fn campaign_scalar_inference_recognizes_signed_unbounded_numbers() {
        for value in ["-9223372036854775809", "+9223372036854775808"] {
            assert!(is_integer(value), "{value}");
            assert_eq!(parse_int(value), None);
            assert!(is_decimal(value), "{value}");
        }
        assert!(is_decimal("-0.125"));
        assert!(!is_integer("-0.125"));
        for value in ["", "+", "-", "++1", "--1"] {
            assert!(!is_integer(value), "{value:?}");
            assert!(!is_decimal(value), "{value:?}");
        }
    }

    #[test]
    fn mutation_scalar_inference_trims_all_xml_whitespace() {
        for (value, ty) in [
            ("\r12\r", "int"),
            ("\t12\r", "int"),
            (" \rtrue\n", "boolean"),
            ("\r12.5\r", "decimal"),
        ] {
            assert_eq!(infer_simple_type(&[value.to_string()]), ty, "{value:?}");
        }
    }

    fn infer_xml(xml: &str) -> Result<String> {
        infer(&Document::parse(StringEventReader::from_str(xml))?)
    }

    #[test]
    fn inference_does_not_invent_a_name_for_an_external_nameless_child() {
        let document = crate::dom::SourceDocument::new(SchemaProvider::new(9))
            .expect("external schema provider");
        let schema = infer(&document).expect("inferred external schema");
        assert!(schema.contains("<xs:element ref=\"\""));
        assert!(!schema.contains("xyzzy"));
        assert!(!schema.contains("<xs:element name=\"\""));
    }

    #[test]
    fn inference_private_edges_cover_empty_and_non_element_nodes() {
        assert_eq!(infer_simple_type(&[]), "string");
        assert!(!is_decimal(""));

        let xml = r#"<?pi test?><root xmlns:p="urn:p" p:a="1"><!--c--><![CDATA[text]]></root>"#;
        let xsd = infer_xml(xml).expect("inferred schema");
        // `p:a` is namespaced, so it must *not* become an unqualified `name="a"` declaration --
        // that declaration would not match it, and the schema would reject its own source.
        assert!(!xsd.contains("name=\"a\""));
        assert!(xsd.contains("<xs:anyAttribute namespace=\"##other\" processContents=\"lax\"/>"));
        assert!(xsd.contains("root"));
    }

    #[test]
    #[cfg(feature = "readwrite-dom")]
    fn inference_preserves_empty_text_as_empty_content() {
        use crate::dom::Document;
        let mut document =
            Document::parse(StringEventReader::from_str("<root/>")).expect("instance document");
        let root = document
            .document_element_handle()
            .expect("root element")
            .as_node();
        let empty = document.create_text_handle("").expect("empty text node");
        document.append_child(root, empty);
        let mut models = BTreeMap::new();
        collect(crate::dom::NodeRef::new(&document, root), &mut models);
        assert!(models["root"].empty_content);
    }

    #[test]
    fn has_duplicate_returns_false_for_unique_elements() {
        let seq = ["a", "b", "c"].map(String::from).to_vec();
        assert!(!has_duplicate(&seq));
    }

    #[test]
    fn has_duplicate_returns_true_for_actual_duplicate() {
        let seq = ["a", "b", "a"].map(String::from).to_vec();
        assert!(has_duplicate(&seq));
    }

    #[test]
    fn has_duplicate_start_index_is_addition_not_multiplication() {
        let seq = ["only"].map(String::from).to_vec();
        assert!(!has_duplicate(&seq));
        let seq2 = ["x", "y"].map(String::from).to_vec();
        assert!(!has_duplicate(&seq2));
    }

    #[test]
    fn is_bool_returns_false_for_non_bool_string() {
        assert!(!is_bool("hello"));
        assert!(!is_bool("2"));
        assert!(!is_bool("yes"));
    }

    #[test]
    fn is_decimal_rejects_multiple_dots() {
        assert!(!is_decimal("1.2.3"));
        assert!(!is_decimal(".."));
        assert!(is_decimal("1.5"));
        assert!(is_decimal("3.14"));
    }

    #[test]
    fn inference_accepts_an_empty_body_only_as_non_decimal() {
        assert!(!is_decimal("+"));
        assert!(!is_decimal("-"));
        assert!(!is_decimal("."));
        assert!(!is_decimal("-."));
        assert!(is_decimal("+12.0"));
    }
}

//! Writes Rust struct definitions for a small subset of XSD.
//!
//! See [`crate::xsd::generate`] for the entry point.

use crate::dom::Navigator;
use alloc::borrow::Cow;

use crate::xsd::XSD_NS;
use crate::{Error, Position, Result, local_name};
use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

/// The Rust source, the struct names, and the issues that [`generate`] returns.
///
/// Read [`Self::issues`] before you write [`Self::source`] to a file or use it in a build. A
/// successful call can return usable source that also omits or approximates parts of the schema.
/// Success does not show that the schema is valid. It also does not show that the source keeps
/// every detail of the schema. See [`generate`] for the type mapping and the build-time steps.
///
/// # Examples
///
/// ```
/// use exemel::dom::ReadOnlyDocument;
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::xsd::generate;
///
/// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
///   <xs:element name="book"><xs:complexType><xs:sequence>
///     <xs:element name="title" type="xs:string"/>
///     <xs:element name="pages" type="xs:long" minOccurs="0"/>
///     <xs:element name="author" type="xs:string" minOccurs="0" maxOccurs="unbounded"/>
///   </xs:sequence></xs:complexType></xs:element>
/// </xs:schema>"#;
/// let code = generate(&ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?)?;
///
/// assert!(code.is_complete());
/// assert_eq!(code.type_names, ["Book"]);
/// assert!(code.source.contains("pub struct Book"));
/// assert!(code.source.contains("pub title: String"));
/// assert!(code.source.contains("pub pages: Option<i64>"));
/// assert!(code.source.contains("pub author: Vec<String>"));
/// # Ok::<(), exemel::Error>(())
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[must_use]
#[non_exhaustive]
pub struct GeneratedCode {
    /// The Rust source text. It contains struct definitions that derive `ToXmlElement` and
    /// `FromXmlElement`. Read [`Self::issues`] before you use it in another crate.
    pub source: String,
    /// The names of the structs, in the order that they have in `source`.
    pub type_names: Vec<String>,
    /// The schema constructs that the source omits or approximates, in a fixed document order.
    ///
    /// The generator reports an omitted subtree one time, at its root. It does not report each
    /// descendant.
    pub issues: Vec<GenerationIssue>,
}

impl GeneratedCode {
    /// Returns `true` when the generator reported no issues.
    ///
    /// A complete result covers only the subset of XSD that the generator supports. It does not
    /// show that the schema is valid, and the generated code does not validate XML when it reads
    /// it. A schema without elements is complete and gives no types. Review generated code before
    /// you use it.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xsd::generate;
    ///
    /// // `xs:int` becomes `i64`, which is wider. The generator reports this.
    /// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
    ///   <xs:element name="size"><xs:complexType><xs:sequence>
    ///     <xs:element name="width" type="xs:int"/>
    ///   </xs:sequence></xs:complexType></xs:element>
    /// </xs:schema>"#;
    /// let code = generate(&ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?)?;
    /// assert!(!code.is_complete());
    ///
    /// let empty = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"/>"#;
    /// let code = generate(&ReadOnlyDocument::parse(StringEventReader::from_str(empty))?)?;
    /// assert!(code.is_complete());
    /// assert!(code.type_names.is_empty());
    /// # Ok::<(), exemel::Error>(())
    /// ```
    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.issues.is_empty()
    }
}

/// The category of a [`GenerationIssue`].
///
/// Use the category to accept or reject generated code without parsing the text of the reason.
/// Later versions can add categories, so a `match` needs a wildcard arm.
///
/// # Examples
///
/// ```
/// use exemel::dom::ReadOnlyDocument;
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::xsd::{generate, GenerationIssueKind};
///
/// // This policy accepts wider numeric types and rejects all other issues.
/// let acceptable = |kind: GenerationIssueKind| match kind {
///     GenerationIssueKind::LossyType => true,
///     _ => false,
/// };
///
/// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
///   <xs:simpleType name="Code"><xs:restriction base="xs:string"/></xs:simpleType>
///   <xs:element name="item"><xs:complexType><xs:sequence>
///     <xs:element name="count" type="xs:int"/>
///   </xs:sequence></xs:complexType></xs:element>
/// </xs:schema>"#;
/// let code = generate(&ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?)?;
///
/// let kinds: Vec<_> = code.issues.iter().map(|issue| issue.kind).collect();
/// assert_eq!(
///     kinds,
///     [GenerationIssueKind::OmittedDeclaration, GenerationIssueKind::LossyType]
/// );
/// assert!(!code.issues.iter().all(|issue| acceptable(issue.kind)));
/// # Ok::<(), exemel::Error>(())
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum GenerationIssueKind {
    /// A top-level declaration, with all its content, that gave no Rust type.
    OmittedDeclaration,
    /// Content inside a generated declaration that the source does not represent.
    OmittedConstruct,
    /// A schema attribute whose meaning the source does not represent.
    IgnoredAttribute,
    /// A schema type that the source approximates or replaces with a fallback type.
    LossyType,
    /// Occurrence limits that `T`, `Option<T>`, or `Vec<T>` does not fully represent.
    LossyOccurrence,
    /// Namespace rules that the generated types do not represent.
    NamespaceNotRepresented,
    /// Two XML names that give the same Rust name, or a struct name that is also `String`,
    /// `Option`, or `Vec`.
    NameCollision,
    /// An XML name that gives no usable Rust field name.
    InvalidIdentifier,
}

/// A limit of the generated code that [`generate`] reports. The call does not fail.
///
/// Read the kind and the reason. Find the construct through the declaration and the path. Then
/// decide whether to reject the code or to change it by hand. These issues describe the limits of
/// the generator. They are not findings about the validity of the schema.
///
/// # Examples
///
/// ```
/// use exemel::dom::ReadOnlyDocument;
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::xsd::{generate, GenerationIssueKind};
///
/// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
///   <xs:element name="item"><xs:complexType>
///     <xs:sequence><xs:element name="name" type="xs:string"/></xs:sequence>
///     <xs:attribute name="id" type="xs:string"/>
///   </xs:complexType></xs:element>
/// </xs:schema>"#;
/// let code = generate(&ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?)?;
///
/// // The struct has a `name` field, but no field for the attribute.
/// assert_eq!(code.type_names, ["Item"]);
/// let [issue] = code.issues.as_slice() else {
///     return Err("expected one issue".into());
/// };
/// assert_eq!(issue.kind, GenerationIssueKind::OmittedConstruct);
/// assert_eq!(issue.declaration.as_deref(), Some("item"));
/// assert_eq!(issue.path, "/xs:schema/xs:element[1]/xs:complexType[1]/xs:attribute[2]");
/// assert!(!issue.reason.is_empty());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct GenerationIssue {
    /// The category of the issue. Use it instead of the text in `reason`.
    pub kind: GenerationIssueKind,
    /// The XML name of the top-level declaration that contains the construct, if it has a name.
    pub declaration: Option<String>,
    /// The path to the construct in the schema document.
    ///
    /// Each step is an element name with a one-based position, such as `xs:element[2]`. XSD
    /// names always use the `xs:` prefix. Other names with a namespace use the form
    /// `{namespace-uri}local`. An attribute adds an `@name` step at the end. A position counts
    /// all sibling elements, not only the siblings with the same name. The path helps people
    /// find the construct. It is not an `XPath` expression that you can run.
    pub path: String,
    /// A description of the omission or approximation, for people to read.
    pub reason: String,
}

impl fmt::Display for GenerationIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.path, self.reason)
    }
}

/// Writes Rust struct definitions for the simple elements of an XSD schema.
///
/// Use this function to get typed Rust fields for a known schema, instead of code that walks the
/// XML by hand. The function borrows any navigator, such as a [`ReadOnlyDocument`]. The source
/// does not need to be `Send`, `Sync`, or `'static`. The function does not load other schema
/// documents. The result contains source text, struct names, and issues. It is not a compiled
/// schema and not a parsed value.
///
/// # Supported subset
///
/// Only a named top-level `xs:element` with an inline `xs:complexType` that contains an
/// `xs:sequence` gives a struct. The struct name is the element name in `PascalCase`, so
/// `purchase-order` gives `PurchaseOrder`. Each struct derives `serialization::ToXmlElement` and
/// `serialization::FromXmlElement`. It can thus write itself as an element and read itself from
/// XML through the DOM.
///
/// Each named `xs:element` in the sequence becomes a public field:
///
/// - The field name is the XML name. Each character that is not an ASCII letter, an ASCII digit,
///   or `_` becomes `_`. A Rust keyword gets a `_` suffix. When the field name is not the XML
///   name, the field gets `#[xml(rename = "...")]`.
/// - `minOccurs="0"` gives `Option<T>`. A `maxOccurs` of `unbounded` or more than 1 gives
///   `Vec<T>`.
/// - The `type` attribute selects `T` from this table:
///
/// | XSD type | Rust type | Issue |
/// |---|---|---|
/// | `string` | `String` | none |
/// | `boolean` | `bool` | none |
/// | `long` | `i64` | none |
/// | `int`, `short`, `integer` | `i64` | `LossyType` |
/// | `unsignedInt`, `unsignedLong`, `nonNegativeInteger`, `positiveInteger` | `u64` | `LossyType` |
/// | `double` | `f64` | none |
/// | `float`, `decimal` | `f64` | `LossyType` |
/// | other built-in types | `String` | `LossyType` |
/// | a type outside the XSD namespace | chosen by the local name | `LossyType` |
/// | no `type` attribute | `String` | `LossyType` |
///
/// The source does not contain attributes, nested particles, inline types, element references,
/// restrictions, identity constraints, or namespace qualification.
///
/// # Issues
///
/// The generator skips the constructs that it does not support. It reports each omission or
/// approximation in [`GeneratedCode::issues`], also inside generated structs. Annotations,
/// comments, and the `id`, `version`, and `xml:lang` attributes do not cause issues. Check
/// [`GeneratedCode::is_complete`] before you accept the output.
///
/// A common policy accepts only complete output. Another policy accepts some
/// [`GenerationIssueKind`] values after a person reviews them. A `NameCollision` or an
/// `InvalidIdentifier` issue can make the source fail to compile.
///
/// # Use at build time
///
/// Enable the `xsd` feature of `exemel` in the build dependency. Enable `readwrite-dom` and
/// `derive` in the normal dependency. In `build.rs`, review the issues and write
/// `generated.source` to a file in `OUT_DIR`. Then include it in your crate with
/// `include!(concat!(env!("OUT_DIR"), "/schema.rs"));`. The file
/// `examples/xsd/generate_file.rs` shows how to write the source to a file.
///
/// # Validation
///
/// The function does not validate the schema. The generated code does not apply XSD rules when it
/// reads XML. A complete result does not replace validation. To check documents against a
/// schema, use [`Schema::compile`] and [`Schema::validate`].
///
/// # Examples
///
/// Generate a struct for a `<purchase-order>` element:
///
/// ```
/// use exemel::dom::ReadOnlyDocument;
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::xsd::{generate, GenerationIssueKind};
///
/// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
///   <xs:element name="purchase-order"><xs:complexType><xs:sequence>
///     <xs:element name="quantity" type="xs:int"/>
///   </xs:sequence></xs:complexType></xs:element>
/// </xs:schema>"#;
/// let schema = ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?;
/// let generated = generate(&schema)?;
/// assert_eq!(generated.type_names, ["PurchaseOrder"]);
/// assert!(generated.source.contains("pub struct PurchaseOrder"));
/// assert!(generated.source.contains("pub quantity: i64"));
///
/// // `i64` is wider than `xs:int`. It does not keep the limits of `xs:int`.
/// assert!(!generated.is_complete());
/// assert_eq!(generated.issues[0].kind, GenerationIssueKind::LossyType);
/// for issue in &generated.issues {
///     println!("{:?} at {}: {}", issue.kind, issue.path, issue.reason);
/// }
/// # Ok::<(), exemel::Error>(())
/// ```
///
/// Include the generated `PurchaseOrder` in your crate. Then your code can read and write it.
/// Bring `FromXmlElement` and `ToXmlElement` into scope. These need the `derive` and
/// `readwrite-dom` features:
///
/// ```rust,standalone_crate
/// # #[cfg(all(feature = "derive", feature = "readwrite-dom"))]
/// # use exemel::{dom, serialization, model};
/// # use exemel::serialization::{FromXmlValue, ToXmlValue};
/// # #[cfg(all(feature = "derive", feature = "readwrite-dom"))]
/// # #[derive(Debug, Clone, exemel::serialization::ToXmlElement, exemel::serialization::FromXmlElement)]
/// # pub struct PurchaseOrder {
/// #     pub quantity: i64,
/// # }
/// # #[cfg(all(feature = "derive", feature = "readwrite-dom"))]
/// use {exemel::serialization::FromXmlElement, exemel::serialization::ToXmlElement};
///
/// # #[cfg(all(feature = "derive", feature = "readwrite-dom"))]
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let order = PurchaseOrder::from_xml(
///     "<purchase-order><quantity>3</quantity></purchase-order>",
/// )?;
/// assert_eq!(order.quantity, 3);
/// let xml = order.to_xml_element_string(exemel::model::XmlName::new("purchase-order"))?;
/// assert!(xml.contains("<quantity>3</quantity>"));
/// # Ok(())
/// # }
/// # #[cfg(not(all(feature = "derive", feature = "readwrite-dom")))]
/// # fn main() {}
/// ```
///
/// # Errors
///
/// Returns an [`Error`] when the document has no document element, or when the document element
/// is not `xs:schema`. An unsupported construct usually gives an issue in a successful result,
/// not an error.
///
/// [`ReadOnlyDocument`]: crate::dom::ReadOnlyDocument
/// [`Schema::compile`]: crate::xsd::Schema::compile
/// [`Schema::validate`]: crate::xsd::Schema::validate
pub fn generate(doc: &(impl Navigator + ?Sized)) -> Result<GeneratedCode> {
    let root = doc
        .root()
        .child_elements()
        .next()
        .map(crate::dom::ElementRef::as_node)
        .ok_or_else(|| Error::well_formedness(Position::START))?;
    if root.namespace_uri() != Some(XSD_NS) || root.local_name() != Some("schema") {
        return Err(Error::well_formedness(Position::START).with_context("root is not xs:schema"));
    }
    let mut out = String::from("// Generated by exemel. Do not edit by hand.\n\n");
    let mut type_names = Vec::new();
    let mut issues = Vec::new();
    let root_path = "/xs:schema";
    report_attributes(root, root_path, None, AttributeContext::Schema, &mut issues);
    for (index, el) in root.child_elements().enumerate() {
        let path = child_path(el.as_node(), root_path, index);
        if is_xsd(el.as_node(), "annotation") {
            continue;
        }
        let declaration = el.attribute("name").map(Cow::into_owned);
        if is_xsd(el.as_node(), "element")
            && let Some(name) = declaration.as_deref()
            && let Some(ct) = xsd_child(el.as_node(), "complexType")
            && let Some(seq) = xsd_child(ct, "sequence")
        {
            let type_name = pascal_case(name);
            if type_names.contains(&type_name)
                || matches!(type_name.as_str(), "String" | "Option" | "Vec")
            {
                issue(
                    &mut issues,
                    GenerationIssueKind::NameCollision,
                    Some(name),
                    &format!("{path}/@name"),
                    &format!(
                        "Rust type {type_name} collides with another declaration or a support type used by generated fields"
                    ),
                );
            }
            report_attributes(
                el.as_node(),
                &path,
                Some(name),
                AttributeContext::Declaration,
                &mut issues,
            );
            let ct_path = report_children(el.as_node(), ct, &path, name, &mut issues);
            report_attributes(
                ct,
                &ct_path,
                Some(name),
                AttributeContext::ComplexType,
                &mut issues,
            );
            let seq_path = report_children(ct, seq, &ct_path, name, &mut issues);
            report_attributes(
                seq,
                &seq_path,
                Some(name),
                AttributeContext::Sequence,
                &mut issues,
            );
            out.push_str(&emit_struct(&type_name, seq, &seq_path, name, &mut issues));
            out.push('\n');
            type_names.push(type_name);
        } else {
            issue(
                &mut issues,
                GenerationIssueKind::OmittedDeclaration,
                declaration.as_deref(),
                &path,
                "only named top-level elements with an inline complexType/sequence emit structs; this entire subtree is omitted",
            );
        }
    }
    Ok(GeneratedCode {
        source: out,
        type_names,
        issues,
    })
}

fn is_xsd(node: crate::dom::NodeRef<'_, impl Navigator + ?Sized>, local: &str) -> bool {
    node.namespace_uri() == Some(XSD_NS) && node.local_name() == Some(local)
}

fn xsd_child<'a, N: Navigator + ?Sized>(
    node: crate::dom::NodeRef<'a, N>,
    local: &str,
) -> Option<crate::dom::NodeRef<'a, N>> {
    node.child_elements()
        .find(|&c| is_xsd(c.as_node(), local))
        .map(crate::dom::ElementRef::as_node)
}

fn emit_struct(
    type_name: &str,
    sequence: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
    path: &str,
    declaration: &str,
    issues: &mut Vec<GenerationIssue>,
) -> String {
    let mut s = String::new();
    let mut field_names = BTreeSet::new();
    s.push_str("#[derive(Debug, Clone, exemel::serialization::ToXmlElement, exemel::serialization::FromXmlElement)]\n");
    s.push_str("pub struct ");
    s.push_str(type_name);
    s.push_str(" {\n");
    for (index, particle) in sequence.child_elements().enumerate() {
        let node = particle.as_node();
        let particle_path = child_path(node, path, index);
        if is_xsd(node, "annotation") {
            continue;
        }
        if !is_xsd(node, "element") {
            issue(
                issues,
                GenerationIssueKind::OmittedConstruct,
                Some(declaration),
                &particle_path,
                "only named element particles become fields; this entire subtree is omitted",
            );
            continue;
        }
        let Some(fname) = particle.attribute("name") else {
            issue(
                issues,
                GenerationIssueKind::OmittedConstruct,
                Some(declaration),
                &particle_path,
                "element references and unnamed element particles do not become fields",
            );
            continue;
        };
        report_attributes(
            node,
            &particle_path,
            Some(declaration),
            AttributeContext::Field,
            issues,
        );
        for (child_index, child) in particle.as_node().child_elements().enumerate() {
            if !is_xsd(child.as_node(), "annotation") {
                issue(
                    issues,
                    GenerationIssueKind::OmittedConstruct,
                    Some(declaration),
                    &child_path(child.as_node(), &particle_path, child_index),
                    "field content, including inline types and identity constraints, is not emitted",
                );
            }
        }
        report_type(node, &particle_path, declaration, issues);
        report_occurrences(node, &particle_path, declaration, issues);
        let ident = sanitize_ident(&fname);
        if ident == "_" {
            issue(
                issues,
                GenerationIssueKind::InvalidIdentifier,
                Some(declaration),
                &format!("{particle_path}/@name"),
                "this XML name becomes the unusable Rust field identifier _",
            );
        }
        if !field_names.insert(ident.clone()) {
            issue(
                issues,
                GenerationIssueKind::NameCollision,
                Some(declaration),
                &format!("{particle_path}/@name"),
                &format!("another field also emits Rust identifier {ident}"),
            );
        }
        let base = particle
            .attribute("type")
            .map_or("String", |t| map_type(&t));
        let ty = if particle
            .attribute("maxOccurs")
            .as_deref()
            .is_some_and(is_repeated_max)
        {
            format!("Vec<{base}>")
        } else if particle.attribute("minOccurs").as_deref() == Some("0") {
            format!("Option<{base}>")
        } else {
            base.to_string()
        };
        s.push_str(&rename_attr(&fname));
        s.push_str("    pub ");
        s.push_str(&ident);
        s.push_str(": ");
        s.push_str(&ty);
        s.push_str(",\n");
    }
    s.push_str("}\n");
    s
}

fn issue(
    issues: &mut Vec<GenerationIssue>,
    kind: GenerationIssueKind,
    declaration: Option<&str>,
    path: &str,
    reason: &str,
) {
    issues.push(GenerationIssue {
        kind,
        declaration: declaration.map(ToString::to_string),
        path: path.to_string(),
        reason: reason.to_string(),
    });
}

fn node_label(node: crate::dom::NodeRef<'_, impl Navigator + ?Sized>) -> String {
    let local = node.local_name().unwrap_or(
        // #[gamma::skip(literal.str_to_empty, literal.str_to_xyzzy, tag = "equivalent", reason = "Checked ElementRef and AttributeRef views require a valid expanded name, so this fallback is unreachable.")]
        "?",
    );
    match node.namespace_uri() {
        Some(XSD_NS) => format!("xs:{local}"),
        Some(uri) if !uri.is_empty() => format!("{{{uri}}}{local}"),
        _ => local.to_string(),
    }
}

fn child_path(
    node: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
    parent_path: &str,
    index: usize,
) -> String {
    format!("{parent_path}/{}[{}]", node_label(node), index + 1)
}

fn report_children<'a, N: Navigator + ?Sized>(
    parent: crate::dom::NodeRef<'a, N>,
    supported: crate::dom::NodeRef<'a, N>,
    path: &str,
    declaration: &str,
    issues: &mut Vec<GenerationIssue>,
) -> String {
    let mut supported_path = String::new();
    for (index, child) in parent.child_elements().enumerate() {
        let path = child_path(child.as_node(), path, index);
        if child.as_node() == supported {
            supported_path = path;
        } else if !is_xsd(child.as_node(), "annotation") {
            issue(
                issues,
                GenerationIssueKind::OmittedConstruct,
                Some(declaration),
                &path,
                "content outside the selected inline complexType/sequence is not emitted; this entire subtree is omitted",
            );
        }
    }
    supported_path
}

#[derive(Clone, Copy)]
enum AttributeContext {
    Schema,
    Declaration,
    ComplexType,
    Sequence,
    Field,
}

#[cfg(test)]
mod dec10_attribute_tests {
    use super::*;
    use crate::dom::ReadOnlyDocument;
    use crate::stream::adapters::StringEventReader;

    #[test]
    fn dec10_attribute_reporting_distinguishes_context_namespace_and_value() {
        let names = [
            "id",
            "version",
            "targetNamespace",
            "elementFormDefault",
            "attributeFormDefault",
            "name",
            "type",
            "abstract",
            "mixed",
            "nillable",
            "minOccurs",
            "maxOccurs",
            "form",
            "other",
        ];
        let contexts = [
            AttributeContext::Schema,
            AttributeContext::Declaration,
            AttributeContext::ComplexType,
            AttributeContext::Sequence,
            AttributeContext::Field,
        ];
        for (index, context) in contexts.into_iter().enumerate() {
            for name in names {
                for value in [
                    "",
                    "0",
                    "1",
                    "false",
                    "true",
                    "unqualified",
                    "qualified",
                    "xyzzy",
                ] {
                    for prefix in ["", "p:"] {
                        let source =
                            format!("<r xmlns:p='urn:extension' {prefix}{name}='{value}'/>");
                        let document =
                            ReadOnlyDocument::parse(StringEventReader::from_str(&source))
                                .expect("attribute fixture");
                        let root = document.document_element().expect("root").as_node();
                        let mut issues = Vec::new();
                        report_attributes(root, "/r", Some("r"), context, &mut issues);
                        let accepted = prefix.is_empty()
                            && (name == "id"
                                || match index {
                                    0 => {
                                        name == "version"
                                            || (["elementFormDefault", "attributeFormDefault"]
                                                .contains(&name)
                                                && value == "unqualified")
                                            || (name == "targetNamespace" && value.is_empty())
                                    }
                                    1 => {
                                        name == "name"
                                            || (["abstract", "nillable"].contains(&name)
                                                && ["false", "0"].contains(&value))
                                    }
                                    2 => {
                                        ["mixed", "abstract"].contains(&name)
                                            && ["false", "0"].contains(&value)
                                    }
                                    3 => ["minOccurs", "maxOccurs"].contains(&name) && value == "1",
                                    _ => {
                                        ["name", "type", "minOccurs", "maxOccurs"].contains(&name)
                                            || (name == "form" && value == "unqualified")
                                            || (name == "nillable"
                                                && ["false", "0"].contains(&value))
                                    }
                                });
                        assert_eq!(issues.len(), usize::from(!accepted), "{index}: {source}");
                        if !accepted {
                            let expected = if prefix.is_empty()
                                && ((index == 0
                                    && [
                                        "targetNamespace",
                                        "elementFormDefault",
                                        "attributeFormDefault",
                                    ]
                                    .contains(&name))
                                    || (index == 4 && name == "form"))
                            {
                                GenerationIssueKind::NamespaceNotRepresented
                            } else if prefix.is_empty()
                                && index == 3
                                && ["minOccurs", "maxOccurs"].contains(&name)
                            {
                                GenerationIssueKind::LossyOccurrence
                            } else {
                                GenerationIssueKind::IgnoredAttribute
                            };
                            assert_eq!(issues[0].kind, expected, "{index}: {source}");
                        }
                    }
                }
            }
        }
    }
}

fn report_attributes(
    node: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
    path: &str,
    declaration: Option<&str>,
    context: AttributeContext,
    issues: &mut Vec<GenerationIssue>,
) {
    let mut attributes: Vec<_> = node
        .as_element()
        .into_iter()
        .flat_map(|element| element.attributes().map(crate::dom::AttributeRef::as_node))
        .collect();
    attributes.sort_by_cached_key(|&attribute| node_label(attribute));
    for attribute in attributes {
        let label = node_label(attribute);
        let value = attribute.string_value();
        let no_namespace = attribute.namespace_uri().is_none_or(str::is_empty);
        if attribute.namespace_uri() == Some(crate::XML_NS_URI)
            && attribute.local_name() == Some("lang")
        {
            continue;
        }
        let supported_label = label == "id"
            || match context {
                AttributeContext::Schema => {
                    label == "version"
                        || matches!(
                            label.as_str(),
                            "elementFormDefault" | "attributeFormDefault"
                        ) && value == "unqualified"
                        || label == "targetNamespace" && value.is_empty()
                }
                AttributeContext::Declaration => {
                    label == "name"
                        || matches!(label.as_str(), "abstract" | "nillable")
                            && matches!(value.as_ref(), "false" | "0")
                }
                AttributeContext::ComplexType => {
                    matches!(label.as_str(), "mixed" | "abstract")
                        && matches!(value.as_ref(), "false" | "0")
                }
                AttributeContext::Sequence => {
                    matches!(label.as_str(), "minOccurs" | "maxOccurs") && value == "1"
                }
                AttributeContext::Field => {
                    matches!(label.as_str(), "name" | "type" | "minOccurs" | "maxOccurs")
                        || label == "form" && value == "unqualified"
                        || label == "nillable" && matches!(value.as_ref(), "false" | "0")
                }
            };
        let supported =
            // #[gamma::skip(logical.and_remove_left, tag="equivalent", reason="node_label decorates every nonempty namespace with xs: or {uri}; none of those labels can match the bare supported names, so supported_label already implies no_namespace.")]
            no_namespace && supported_label;
        if supported {
            continue;
        }
        let namespace_issue = matches!(context, AttributeContext::Schema)
            && matches!(
                label.as_str(),
                "targetNamespace" | "elementFormDefault" | "attributeFormDefault"
            )
            || matches!(context, AttributeContext::Field) && label == "form";
        let kind = if
        // #[gamma::skip(logical.and_remove_left, tag="equivalent", reason="Every namespace-issue label is a bare name; node_label decorates namespaced attributes, so namespace_issue already implies no_namespace.")]
        no_namespace && namespace_issue {
            GenerationIssueKind::NamespaceNotRepresented
        } else if (
            // #[gamma::skip(logical.and_remove_left, tag="equivalent", reason="The enclosing conjunction still requires the bare minOccurs/maxOccurs label, which node_label emits only for no-namespace attributes.")]
            no_namespace && matches!(context, AttributeContext::Sequence)
        ) && matches!(label.as_str(), "minOccurs" | "maxOccurs")
        {
            GenerationIssueKind::LossyOccurrence
        } else {
            GenerationIssueKind::IgnoredAttribute
        };
        issue(
            issues,
            kind,
            declaration,
            &format!("{path}/@{label}"),
            &format!("attribute {label}={value:?} is not represented in generated Rust"),
        );
    }
}

fn report_type(
    particle: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
    path: &str,
    declaration: &str,
    issues: &mut Vec<GenerationIssue>,
) {
    let Some(ty) = particle
        .as_element()
        .and_then(|element| element.attribute("type"))
        .map(Cow::into_owned)
    else {
        issue(
            issues,
            GenerationIssueKind::LossyType,
            Some(declaration),
            path,
            "a field without an explicit supported built-in type uses String, not its inline type or the XSD anyType default",
        );
        return;
    };
    let (prefix, local) = ty
        .split_once(':')
        .map_or((None, ty.as_str()), |(prefix, local)| (Some(prefix), local));
    let reason = if particle
        .as_element()
        .and_then(|element| element.namespace_for_prefix(prefix))
        == Some(XSD_NS)
    {
        match local {
            "string" | "boolean" | "long" | "double" => None,
            "unsignedLong" => Some(
                "Rust unsigned integer conversion does not accept the XSD integer lexical form -0",
            ),
            "int" | "short" | "unsignedInt" => {
                Some("the Rust integer type is wider and does not retain the XSD type's bounds")
            }
            "integer" | "nonNegativeInteger" | "positiveInteger" => Some(
                "an unbounded XSD integer is stored in a bounded Rust integer; additional value constraints are not retained",
            ),
            "decimal" => Some("XSD decimal is stored in f64, losing decimal precision and range"),
            "float" => Some("XSD float is widened to f64 without retaining its 32-bit value space"),
            _ => Some(
                "this XSD type falls back to String without its value-space or lexical constraints",
            ),
        }
    } else {
        Some(
            "the type QName is not an XSD built-in; its local name alone determines a fallback Rust type",
        )
    };
    if let Some(reason) = reason {
        issue(
            issues,
            GenerationIssueKind::LossyType,
            Some(declaration),
            &format!("{path}/@type"),
            reason,
        );
    }
}

fn report_occurrences(
    particle: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
    path: &str,
    declaration: &str,
    issues: &mut Vec<GenerationIssue>,
) {
    let min = particle
        .as_element()
        .and_then(|element| element.attribute("minOccurs"))
        .map(Cow::into_owned);
    let max = particle
        .as_element()
        .and_then(|element| element.attribute("maxOccurs"))
        .map(Cow::into_owned);
    let min = min.as_deref().unwrap_or("1");
    let max = max.as_deref().unwrap_or("1");
    if is_repeated_max(max) {
        if min != "0" {
            issue(
                issues,
                GenerationIssueKind::LossyOccurrence,
                Some(declaration),
                &format!("{path}/@minOccurs"),
                "Vec permits zero occurrences and does not retain the schema's minimum (default 1)",
            );
        }
        if max != "unbounded" {
            issue(
                issues,
                GenerationIssueKind::LossyOccurrence,
                Some(declaration),
                &format!("{path}/@maxOccurs"),
                "Vec does not retain a finite maximum occurrence count",
            );
        }
    } else {
        if !matches!(min, "0" | "1") {
            issue(
                issues,
                GenerationIssueKind::LossyOccurrence,
                Some(declaration),
                &format!("{path}/@minOccurs"),
                "only minimum occurrence counts 0 and 1 are represented for scalar fields",
            );
        }
        if max != "1" {
            issue(
                issues,
                GenerationIssueKind::LossyOccurrence,
                Some(declaration),
                &format!("{path}/@maxOccurs"),
                "this maximum is not represented; the field is emitted as a scalar",
            );
        }
    }
}

/// Whether a `maxOccurs` value allows more than one occurrence. Such a field becomes a `Vec`.
fn is_repeated_max(max: &str) -> bool {
    max == "unbounded" || max.parse::<u32>().is_ok_and(|n| n > 1)
}

fn map_type(xsd_type: &str) -> &'static str {
    // Strip an optional `xs:` prefix.
    let t = local_name(xsd_type);
    match t {
        "boolean" => "bool",
        "int" | "integer" | "long" | "short" => "i64",
        "unsignedInt" | "unsignedLong" | "nonNegativeInteger" | "positiveInteger" => "u64",
        "decimal" | "double" | "float" => "f64",
        _ => "String",
    }
}

fn pascal_case(s: &str) -> String {
    let mut out = String::new();
    let mut upper = true;
    for c in s.chars() {
        if c == '_' || c == '-' || c == '.' {
            upper = true;
        } else if upper {
            out.extend(c.to_uppercase());
            upper =
                // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original value")]
                false;
        } else {
            out.push(c);
        }
    }
    // A type identifier cannot start with a digit (or be empty).
    if out.is_empty() {
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "An empty identifier sanitizes to underscore and the final fallback still returns X")]
        out.push(
            // #[gamma::skip(literal.char_to_nul, tag = "equivalent", reason = "NUL sanitizes to underscore and the final fallback still returns X")]
            'X',
        );
    } else if
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "sanitize_ident independently prefixes an underscore to every leading digit")]
    out.as_bytes()[0].is_ascii_digit() {
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "sanitize_ident independently prefixes an underscore to every leading digit")]
        out.insert(
            0,
            // #[gamma::skip(literal.char_to_nul, tag = "equivalent", reason = "The inserted NUL sanitizes to the same leading underscore")]
            '_',
        );
    }
    let ident = sanitize_ident(&out);
    if ident == "_" {
        String::from("X")
    } else {
        ident
    }
}

fn sanitize_ident(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if
        // #[gamma::skip(logical.or_remove_right, tag = "equivalent", reason = "An underscore rejected by this condition is replaced by the identical underscore in the else branch")]
        c.is_ascii_alphanumeric()
            || c ==
            // #[gamma::skip(literal.char_to_distinct, tag = "equivalent", reason = "The distinct character x is already alphanumeric; underscore falls back to the identical underscore")]
            '_'
        {
            out.push(c);
        } else {
            out.push('_');
        }
    }
    // A field identifier cannot start with a digit (or be empty).
    if out.is_empty() {
        out.push('_');
    } else if out.as_bytes()[0].is_ascii_digit() {
        out.insert(0, '_');
    }
    // A Rust keyword cannot be a bare field name; suffix it with `_`.
    if is_rust_keyword(&out) {
        out.push('_');
    }
    out
}

/// Whether `s` is a Rust keyword (strict, reserved, or weak) that cannot be used as a bare
/// field identifier.
fn is_rust_keyword(s: &str) -> bool {
    matches!(
        s,
        "as" | "break"
            | "const"
            | "continue"
            | "crate"
            | "dyn"
            | "else"
            | "enum"
            | "extern"
            | "false"
            | "fn"
            | "for"
            | "if"
            | "impl"
            | "in"
            | "let"
            | "loop"
            | "match"
            | "mod"
            | "move"
            | "mut"
            | "pub"
            | "ref"
            | "return"
            | "self"
            | "Self"
            | "static"
            | "struct"
            | "super"
            | "trait"
            | "true"
            | "type"
            | "unsafe"
            | "use"
            | "where"
            | "while"
            | "async"
            | "await"
            | "abstract"
            | "become"
            | "box"
            | "do"
            | "final"
            | "macro"
            | "override"
            | "priv"
            | "typeof"
            | "unsized"
            | "virtual"
            | "yield"
            | "try"
            | "union"
            | "gen"
    )
}

/// Emit a `#[xml(rename = "...")]` line when the sanitized field identifier differs from the
/// original XML name, so the generated reader/writer still uses the real name.
fn rename_attr(original: &str) -> String {
    if sanitize_ident(original) == original {
        String::new()
    } else {
        format!("    #[xml(rename = {original:?})]\n")
    }
}

#[cfg(test)]
mod tests {
    use crate::stream::adapters::StringEventReader;
    use core::cmp::Ordering;
    use core::marker::PhantomData;
    use core::result;

    #[test]
    fn campaign_generation_diagnostics_treat_empty_uris_as_absent() {
        let source = crate::xsd::schema_size::mutation_source(25);
        let root = source
            .root()
            .child_elements()
            .next()
            .expect("root")
            .as_node();
        let attribute = root.attribute_nodes().next().expect("version attribute");
        assert_eq!(attribute.namespace_uri(), Some(""));
        let mut issues = Vec::new();
        super::report_attributes(
            root,
            "/xs:schema",
            None,
            super::AttributeContext::Schema,
            &mut issues,
        );
        assert_eq!(issues.len(), 0);
    }
    use super::*;
    use crate::dom::NodeSource;
    use alloc::vec;

    #[test]
    fn campaign_schema_attribute_reports_keep_supported_defaults_and_namespace_findings() {
        use GenerationIssueKind::{IgnoredAttribute, NamespaceNotRepresented};
        for (attributes, expected) in [
            (
                "id='s' version='1.1' elementFormDefault='unqualified' attributeFormDefault='unqualified' targetNamespace='' xml:lang='en'",
                vec![],
            ),
            (
                "id='s' version='1.1' elementFormDefault='qualified' attributeFormDefault='qualified' targetNamespace='urn:t' custom='unqualified' xmlns:p='urn:x' p:id='other'",
                vec![
                    ("attributeFormDefault", NamespaceNotRepresented),
                    ("custom", IgnoredAttribute),
                    ("elementFormDefault", NamespaceNotRepresented),
                    ("targetNamespace", NamespaceNotRepresented),
                    ("{urn:x}id", IgnoredAttribute),
                ],
            ),
        ] {
            let xml = format!("<schema {attributes}/>");
            let doc = crate::dom::ReadOnlyDocument::parse(StringEventReader::from_str(&xml))
                .expect("attribute fixture");
            let node = doc
                .root()
                .as_node()
                .child_elements()
                .next()
                .expect("root")
                .as_node();
            let mut issues = Vec::new();
            report_attributes(node, "/schema", None, AttributeContext::Schema, &mut issues);
            let actual: Vec<_> = issues
                .iter()
                .map(|issue| {
                    (
                        issue
                            .path
                            .strip_prefix("/schema/@")
                            .expect("attribute path"),
                        issue.kind,
                    )
                })
                .collect();
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn campaign_nested_omissions_and_sequence_limits_keep_their_declaration() {
        let generated = generate_schema(
            r#"<xs:element name="record"><xs:complexType><xs:sequence minOccurs="2"><xs:element name="name" type="xs:string"/></xs:sequence><xs:attribute name="lost"/></xs:complexType></xs:element>"#,
        );
        assert_eq!(generated.issues.len(), 2);
        assert_eq!(
            generated.issues[0].kind,
            GenerationIssueKind::OmittedConstruct
        );
        assert!(generated.issues[0].path.ends_with("/xs:attribute[2]"));
        assert!(generated.issues[0].reason.contains("subtree"));
        assert_eq!(
            generated.issues[1].kind,
            GenerationIssueKind::LossyOccurrence
        );
        assert!(generated.issues[1].path.ends_with("/@minOccurs"));
        assert!(
            generated
                .issues
                .iter()
                .all(|issue| issue.declaration.as_deref() == Some("record"))
        );
    }

    #[test]
    fn latest_identifier_sanitization_never_preserves_control_characters() {
        assert_eq!(sanitize_ident("a\0b"), "a_b");
        assert_eq!(sanitize_ident("a_b"), "a_b");
        assert_eq!(sanitize_ident("axb"), "axb");
    }

    fn generate_schema(body: &str) -> GeneratedCode {
        let source = format!(
            r#"<xs:schema xmlns:xs="{XSD_NS}" xmlns:custom="urn:custom">{body}</xs:schema>"#
        );
        let doc = crate::dom::ReadOnlyDocument::parse(StringEventReader::from_str(&source))
            .expect("parse test schema");
        generate(&doc).expect("generate test schema")
    }

    #[test]
    fn mutation_ignored_declaration_attributes_keep_their_owner_and_path() {
        let generated = generate_schema(
            r#"<xs:element name="left" nillable="true"><xs:complexType><xs:sequence/></xs:complexType></xs:element><xs:element name="right" fixed="value"><xs:complexType><xs:sequence/></xs:complexType></xs:element>"#,
        );
        assert!(!generated.is_complete());
        assert_eq!(generated.type_names, ["Left", "Right"]);
        assert_eq!(generated.issues.len(), 2);
        for (issue, declaration, path) in [
            (
                &generated.issues[0],
                "left",
                "/xs:schema/xs:element[1]/@nillable",
            ),
            (
                &generated.issues[1],
                "right",
                "/xs:schema/xs:element[2]/@fixed",
            ),
        ] {
            assert_eq!(issue.kind, GenerationIssueKind::IgnoredAttribute);
            assert_eq!(issue.declaration.as_deref(), Some(declaration));
            assert_eq!(issue.path, path);
        }
    }

    #[test]
    fn supported_subset_is_complete_including_boolean_lexical_conversion() {
        let generated = generate_schema(
            r#"<xs:annotation><xs:documentation>metadata</xs:documentation></xs:annotation>
            <xs:element name="record"><xs:complexType mixed="false"><xs:sequence>
              <xs:element name="first-name" type="xs:string"/>
              <xs:element name="active" type="xs:boolean" minOccurs="0"/>
              <xs:element name="count" type="xs:long"/>
              <xs:element name="ratio" type="xs:double"/>
              <xs:element name="tags" type="xs:string" minOccurs="0" maxOccurs="unbounded"/>
            </xs:sequence></xs:complexType></xs:element>"#,
        );
        assert!(generated.is_complete(), "{:?}", generated.issues);
        assert_eq!(generated.type_names, ["Record"]);
        assert!(generated.source.contains("pub active: Option<bool>"));
        assert!(generated.source.contains("pub tags: Vec<String>"));
        assert!(
            generated
                .source
                .contains(r#"#[xml(rename = "first-name")]"#)
        );
        assert!(generate_schema("").is_complete());
    }

    #[test]
    fn lossiness_in_supported_fields_has_structured_paths() {
        let generated = generate_schema(
            r#"<xs:element name="record"><xs:complexType><xs:sequence>
              <xs:element name="inline"><xs:simpleType><xs:restriction base="xs:string">
                <xs:enumeration value="only"/>
              </xs:restriction></xs:simpleType></xs:element>
              <xs:element name="custom" type="custom:int"/>
              <xs:element name="integer" type="xs:integer"/>
              <xs:element name="bounded" type="xs:int"/>
              <xs:element name="decimal" type="xs:decimal"/>
              <xs:element name="date" type="xs:date"/>
              <xs:element name="required-many" type="xs:string" maxOccurs="unbounded"/>
              <xs:element name="pair" type="xs:string" minOccurs="0" maxOccurs="2"/>
              <xs:element name="unsigned" type="xs:unsignedLong"/>
            </xs:sequence></xs:complexType></xs:element>"#,
        );
        assert!(!generated.is_complete());
        assert_eq!(generated.issues.len(), 10);
        assert_eq!(
            generated
                .issues
                .iter()
                .filter(|issue| issue.kind == GenerationIssueKind::LossyType)
                .count(),
            7
        );
        assert!(generated.issues.iter().any(|issue| {
            issue.kind == GenerationIssueKind::OmittedConstruct
                && issue.path.ends_with("/xs:element[1]/xs:simpleType[1]")
        }));
        assert!(generated.issues.iter().any(|issue| {
            issue.kind == GenerationIssueKind::LossyOccurrence
                && issue.path.ends_with("/xs:element[7]/@minOccurs")
        }));
        assert!(generated.issues.iter().any(|issue| {
            issue.kind == GenerationIssueKind::LossyOccurrence
                && issue.path.ends_with("/xs:element[8]/@maxOccurs")
        }));
        assert!(
            generated
                .issues
                .iter()
                .all(|issue| issue.declaration.as_deref() == Some("record"))
        );
        // Preserve the previous emitter, but explicitly report its QName-local-name fallback.
        assert!(generated.source.contains("pub custom: i64"));
        assert!(generated.source.contains("pub inline: String"));
    }

    #[test]
    fn ignored_attributes_namespaces_and_occurrence_defaults_are_reported() {
        let doc = crate::dom::ReadOnlyDocument::parse(StringEventReader::from_str(&(format!(
            r#"<xs:schema xmlns:xs="{XSD_NS}" targetNamespace="urn:records" elementFormDefault="qualified">
              <xs:element name="record" nillable="true"><xs:complexType mixed="true">
                <xs:sequence minOccurs="0">
                  <xs:element name="value" type="xs:string" default="fixed" maxOccurs="0"/>
                  <xs:element name="invalid" type="xs:string" minOccurs="2" maxOccurs="huge"/>
                </xs:sequence>
                <xs:attribute name="extra" type="xs:string"/>
              </xs:complexType></xs:element>
            </xs:schema>"#
        )))).expect("parse schema");
        let generated = generate(&doc).expect("generate schema");
        assert!(!generated.is_complete());
        let cases = [
            (
                "/@targetNamespace",
                GenerationIssueKind::NamespaceNotRepresented,
            ),
            (
                "/@elementFormDefault",
                GenerationIssueKind::NamespaceNotRepresented,
            ),
            ("/@nillable", GenerationIssueKind::IgnoredAttribute),
            ("/@mixed", GenerationIssueKind::IgnoredAttribute),
            (
                "/xs:sequence[1]/@minOccurs",
                GenerationIssueKind::LossyOccurrence,
            ),
            ("/xs:attribute[2]", GenerationIssueKind::OmittedConstruct),
            ("/@default", GenerationIssueKind::IgnoredAttribute),
            (
                "/xs:element[1]/@maxOccurs",
                GenerationIssueKind::LossyOccurrence,
            ),
            (
                "/xs:element[2]/@minOccurs",
                GenerationIssueKind::LossyOccurrence,
            ),
            (
                "/xs:element[2]/@maxOccurs",
                GenerationIssueKind::LossyOccurrence,
            ),
        ];
        assert_eq!(generated.issues.len(), cases.len());
        for (suffix, kind) in cases {
            assert!(
                generated
                    .issues
                    .iter()
                    .any(|issue| issue.path.ends_with(suffix) && issue.kind == kind),
                "{suffix}"
            );
        }
    }

    #[test]
    fn qname_resolution_supports_alternate_and_default_xsd_prefixes() {
        for (binding, ty) in [
            (r#"xmlns:b="http://www.w3.org/2001/XMLSchema""#, "b:string"),
            (r#"xmlns="http://www.w3.org/2001/XMLSchema""#, "string"),
        ] {
            let doc = crate::dom::ReadOnlyDocument::parse(StringEventReader::from_str(
                &(format!(
                    r#"<xs:schema xmlns:xs="{XSD_NS}" {binding}><xs:element name="record">
                  <xs:complexType><xs:sequence><xs:element name="value" type="{ty}"/>
                  </xs:sequence></xs:complexType></xs:element></xs:schema>"#
                )),
            ))
            .expect("parse schema");
            let generated = generate(&doc).expect("generate");
            assert!(generated.is_complete(), "{:?}", generated.issues);
        }
    }

    #[test]
    fn identifier_collisions_and_unusable_fields_are_not_reported_complete() {
        let generated = generate_schema(
            r#"<xs:element name="same-name"><xs:complexType><xs:sequence>
              <xs:element name="a-b" type="xs:string"/>
              <xs:element name="a_b" type="xs:string"/>
              <xs:element name="!" type="xs:string"/>
            </xs:sequence></xs:complexType></xs:element>
            <xs:element name="same_name"><xs:complexType><xs:sequence/></xs:complexType></xs:element>
            <xs:element name="string"><xs:complexType><xs:sequence/></xs:complexType></xs:element>"#,
        );
        assert!(!generated.is_complete());
        assert_eq!(generated.issues.len(), 4);
        assert_eq!(generated.issues[0].kind, GenerationIssueKind::NameCollision);
        assert_eq!(
            generated.issues[1].kind,
            GenerationIssueKind::InvalidIdentifier
        );
        assert_eq!(
            generated.issues[2].declaration.as_deref(),
            Some("same_name")
        );
        assert_eq!(generated.issues[3].declaration.as_deref(), Some("string"));
    }

    struct LocalNavigator<'a> {
        document: &'a crate::dom::ReadOnlyDocument,
        _local: PhantomData<std::sync::MutexGuard<'static, ()>>,
    }

    impl crate::dom::NodeStorage for LocalNavigator<'_> {
        fn local_len(&self) -> usize {
            self.document.storage_len()
        }
        #[cfg(all(test, feature = "readwrite-dom"))]
        fn local_same_node(&self, a: usize, b: usize) -> bool {
            self.document.storage_same_node(a, b)
        }
        fn local_resolve(
            &self,
            handle: crate::dom::NodeHandle,
        ) -> result::Result<usize, crate::dom::NodeAccessError> {
            self.document.storage_resolve(handle)
        }
        fn local_handle(&self, position: usize) -> crate::dom::NodeHandle {
            self.document.storage_handle(position)
        }

        fn local_root(&self) -> usize {
            self.document.storage_root()
        }
        fn local_kind(&self, c: usize) -> crate::NodeKind {
            self.document.storage_kind(c)
        }
        fn local_parent(&self, c: usize) -> Option<usize> {
            self.document.storage_parent(c)
        }
        fn local_first_child(&self, c: usize) -> Option<usize> {
            self.document.storage_first_child(c)
        }
        fn local_next_sibling(&self, c: usize) -> Option<usize> {
            self.document.storage_next_sibling(c)
        }
        fn local_prev_sibling(&self, c: usize) -> Option<usize> {
            self.document.storage_prev_sibling(c)
        }
        fn local_first_attribute(&self, c: usize) -> Option<usize> {
            self.document.storage_first_attribute(c)
        }
        fn local_next_attribute(&self, c: usize) -> Option<usize> {
            self.document.storage_next_attribute(c)
        }
        fn local_first_namespace(&self, c: usize) -> Option<usize> {
            self.document.storage_first_namespace(c)
        }
        fn local_next_namespace(&self, c: usize) -> Option<usize> {
            self.document.storage_next_namespace(c)
        }
        fn local_document_order(&self, a: usize, b: usize) -> Ordering {
            self.document.storage_document_order(a, b)
        }
        fn local_expanded_name(&self, c: usize) -> Option<crate::name::ExpandedName> {
            self.document.storage_expanded_name(c)
        }
        fn local_qname(&self, c: usize) -> Option<crate::name::QName> {
            self.document.storage_qname(c)
        }
        fn local_string_value(&self, c: usize) -> Cow<'_, str> {
            crate::dom::NodeSource::storage_string_value(self.document, c)
        }
        fn local_interner(&self) -> &crate::interner::Interner {
            self.document.interner()
        }
        fn local_pi_target(&self, c: usize) -> Option<&str> {
            self.document.storage_pi_target(c)
        }
        fn local_namespace_node_name(&self, c: usize) -> Option<&str> {
            self.document.storage_namespace_node_name(c)
        }
        fn local_namespace_binding(
            &self,
            c: usize,
        ) -> Option<(Option<crate::interner::Atom>, crate::interner::Atom)> {
            self.document.storage_namespace_binding(c)
        }
    }

    #[test]
    fn borrowed_non_send_non_static_trait_object_is_accepted() {
        let document = crate::dom::ReadOnlyDocument::parse(StringEventReader::from_str(
            &(format!(
                r#"<xs:schema xmlns:xs="{XSD_NS}"><xs:element name="record">
              <xs:complexType><xs:sequence><xs:element name="value" type="xs:string"/>
              </xs:sequence></xs:complexType></xs:element></xs:schema>"#
            )),
        ))
        .expect("parse schema");
        let navigator = LocalNavigator {
            document: &document,
            _local: PhantomData,
        };
        let borrowed: &dyn Navigator = &navigator;
        let generated = generate(borrowed).expect("generate through borrowed local navigator");
        assert!(generated.is_complete());
        assert_eq!(generated.type_names, ["Record"]);
        assert_eq!(
            navigator
                .document
                .document_element_handle()
                .map(crate::dom::ElementHandle::as_node),
            document
                .document_element_handle()
                .map(crate::dom::ElementHandle::as_node)
        );
    }

    #[test]
    fn map_type_floating_point_types_map_to_f64() {
        assert_eq!(map_type("xs:decimal"), "f64");
        assert_eq!(map_type("xs:double"), "f64");
        assert_eq!(map_type("xs:float"), "f64");
        assert_eq!(map_type("decimal"), "f64");
        assert_eq!(map_type("double"), "f64");
        assert_eq!(map_type("float"), "f64");
    }

    #[test]
    fn identifiers_without_rust_characters_use_a_valid_type_name() {
        assert_eq!(pascal_case("!"), "X");
    }

    /// A particle with no `type`, `minOccurs` or `maxOccurs` takes the XSD defaults, and each
    /// attribute independently decides the field's Rust type.
    #[test]
    fn xsd_particle_occurrence_and_type_defaults() {
        let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="root">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="untyped"/>
        <xs:element name="opt" type="xs:int" minOccurs="0"/>
        <xs:element name="many" type="xs:int" maxOccurs="unbounded"/>
        <xs:element name="pair" type="xs:int" maxOccurs="2"/>
        <xs:element name="one" type="xs:int" minOccurs="1" maxOccurs="1"/>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;
        let generated = crate::dom::ReadOnlyDocument::parse(StringEventReader::from_str(xsd))
            .and_then(|doc| generate(&doc))
            .expect("schema should generate")
            .source;
        assert!(generated.contains("pub untyped: String"), "{generated}");
        assert!(generated.contains("pub opt: Option<i64>"), "{generated}");
        assert!(generated.contains("pub many: Vec<i64>"), "{generated}");
        assert!(generated.contains("pub pair: Vec<i64>"), "{generated}");
        assert!(generated.contains("pub one: i64"), "{generated}");
    }

    #[test]
    fn is_repeated_max_admits_unbounded_and_counts_above_one() {
        assert!(is_repeated_max("unbounded"));
        assert!(is_repeated_max("2"));
        assert!(is_repeated_max("100"));
        assert!(!is_repeated_max("1"));
        assert!(!is_repeated_max("0"));
        assert!(!is_repeated_max(""));
        assert!(!is_repeated_max("many"));
    }
}

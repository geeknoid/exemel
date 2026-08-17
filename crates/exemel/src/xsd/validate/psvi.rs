use crate::dom::{AttributeHandle, ElementHandle, Navigator, NodeHandle};
use alloc::string::String;
use alloc::sync::Arc;

use super::element_annotations::ElementAnnotations;
use super::secure_collections::Map as SecureMap;
use alloc::vec::Vec;
use core::hash;

/// The kind of a schema type: simple or complex.
///
/// The kind describes the schema type, not the shape of the XML node. An element can have a type
/// of either kind. An attribute always has a simple type. A complex type can have simple content,
/// so `Complex` does not mean that the element has child elements.
///
/// # Examples
///
/// The `price` element has a complex type with simple content. Its `currency` attribute has a
/// simple type.
///
/// ```
/// use exemel::dom::ReadOnlyDocument;
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::xsd::{Schema, TypeKind};
///
/// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
///   <xs:element name="price"><xs:complexType><xs:simpleContent>
///     <xs:extension base="xs:decimal">
///       <xs:attribute name="currency" type="xs:string"/>
///     </xs:extension>
///   </xs:simpleContent></xs:complexType></xs:element>
/// </xs:schema>"#;
/// let schema = Schema::compile(ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?)?
///     .into_result()?;
///
/// let doc = ReadOnlyDocument::parse(StringEventReader::from_str(
///     r#"<price currency="EUR">9.50</price>"#,
/// ))?;
/// let price = doc.document_element().ok_or("no root")?;
/// let currency = price.first_attribute().ok_or("no attribute")?;
/// let psvi = schema.validate_psvi(&doc)?.into_result()?;
///
/// let price_type = psvi.element_type(price.handle()).ok_or("no element type")?;
/// assert_eq!(price_type.kind, TypeKind::Complex);
/// let currency_type = psvi.attribute_type(currency.handle()).ok_or("no attribute type")?;
/// assert_eq!(currency_type.kind, TypeKind::Simple);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TypeKind {
    /// A simple type. Atomic, list, and union types are simple types.
    Simple,
    /// A complex type. This includes a complex type with simple, empty, or mixed content.
    Complex,
}

/// The schema type that validation used for one element or attribute.
///
/// You get a `TypeInfo` from [`Psvi::element_type`] or [`Psvi::attribute_type`]. The name and
/// the namespace identify the type, not the element or the attribute. The type can be different
/// from the declared type of the element. An `xsi:type` attribute or a type alternative can
/// select a different type.
///
/// An anonymous type, which is a type defined inline without a name, has no name and no
/// namespace. Its [`kind`](Self::kind) is still set. This value does not contain the full type
/// definition or a converted XML value.
///
/// # Examples
///
/// ```
/// use exemel::dom::ReadOnlyDocument;
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::xsd::{Schema, TypeKind};
///
/// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
///     xmlns="urn:shop" targetNamespace="urn:shop">
///   <xs:simpleType name="Sku"><xs:restriction base="xs:string">
///     <xs:pattern value="[A-Z]{3}-[0-9]{3}"/>
///   </xs:restriction></xs:simpleType>
///   <xs:element name="sku" type="Sku"/>
/// </xs:schema>"#;
/// let schema = Schema::compile(ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?)?
///     .into_result()?;
///
/// let doc = ReadOnlyDocument::parse(StringEventReader::from_str(
///     r#"<sku xmlns="urn:shop">ABC-123</sku>"#,
/// ))?;
/// let root = doc.document_element().ok_or("no root")?;
/// let psvi = schema.validate_psvi(&doc)?.into_result()?;
///
/// let info = psvi.element_type(root.handle()).ok_or("no element type")?;
/// assert_eq!(info.name.as_deref(), Some("Sku"));
/// assert_eq!(info.namespace.as_deref(), Some("urn:shop"));
/// assert_eq!(info.kind, TypeKind::Simple);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct TypeInfo {
    /// The local name of the type, or `None` for an anonymous type.
    pub name: Option<String>,
    /// The namespace URI of the type, if any.
    ///
    /// `None` for a type without a namespace or an anonymous type.
    /// Built-in types use `http://www.w3.org/2001/XMLSchema`.
    pub namespace: Option<String>,
    /// The kind of the type: simple or complex.
    pub kind: TypeKind,
}

/// Type annotations that XSD validation adds to the elements and attributes of a document.
///
/// PSVI means post-schema-validation infoset. In the XSD standard, the PSVI is the information
/// that validation adds to a document. This type keeps one part of it: the schema type of each
/// element and attribute that validation checked. [`Schema::validate_psvi`] returns it, with an
/// annotation for each node handle.
///
/// - Only a valid report has a `Psvi`. Get it with [`ValidationReport::value`] or
///   [`ValidationReport::into_result`]. A report that is not valid has findings and no partial
///   annotations.
/// - The document does not change. Validation inserts no default values and converts no XML
///   values to Rust values.
/// - This type does not keep the other properties of the W3C PSVI.
///
/// Look up a node with a handle from the same document that you validated, without changes. A
/// handle from a different document does not identify a node in this value. A node without an
/// annotation gives `None`. Content that a wildcard skips can have no type information.
///
/// # Examples
///
/// Keep the document, so that you can use its handles to read the annotations:
///
/// ```
/// use exemel::dom::ReadOnlyDocument;
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::xsd::{Schema, TypeKind};
///
/// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
///   <xs:element name="invoice"><xs:complexType>
///     <xs:attribute name="currency" type="xs:string" use="required"/>
///   </xs:complexType></xs:element>
/// </xs:schema>"#;
/// let schema = Schema::compile(ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?)?
///     .into_result()?;
///
/// let document = ReadOnlyDocument::parse(StringEventReader::from_str("<invoice currency='USD'/>"))?;
/// let invoice = document.document_element().ok_or("no root")?;
/// let currency = invoice.first_attribute().ok_or("no attribute")?;
///
/// let report = schema.validate_psvi(&document)?;
/// let annotations = report.value().ok_or("the invoice is not valid")?;
///
/// let element_type = annotations.element_type(invoice.handle()).ok_or("no element type")?;
/// assert_eq!(element_type.kind, TypeKind::Complex);
/// // The inline complex type is anonymous.
/// assert_eq!(element_type.name, None);
///
/// let attribute_type = annotations.attribute_type(currency.handle()).ok_or("no attribute type")?;
/// assert_eq!(attribute_type.name.as_deref(), Some("string"));
/// assert_eq!(attribute_type.namespace.as_deref(), Some("http://www.w3.org/2001/XMLSchema"));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// [`Schema::validate_psvi`]: crate::xsd::Schema::validate_psvi
/// [`ValidationReport::value`]: crate::xsd::ValidationReport::value
/// [`ValidationReport::into_result`]: crate::xsd::ValidationReport::into_result
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Psvi {
    elements: ElementAnnotations,
    /// Attributes of one declaration share a single annotation.
    attributes: SecureMap<NodeHandle, Arc<TypeInfo>>,
}

impl hash::Hash for Psvi {
    fn hash<H: hash::Hasher>(&self, state: &mut H) {
        self.elements.hash(state);
        let mut attributes: Vec<_> = self.attributes.iter().collect();
        attributes.sort_unstable_by_key(|entry| *entry.0);
        attributes.hash(state);
    }
}

impl Psvi {
    /// Creates an empty set of type annotations.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub(super) fn for_document(doc: &(impl Navigator + ?Sized)) -> Self {
        #[cfg(exemel_seeded_hash)]
        {
            let owner = doc.root().handle();
            let (elements, attributes, maximum, same_owner) = doc.root().descendants().fold(
                (0, 0, 0, true),
                |(elements, attributes, maximum, same_owner), node| {
                    if let Some(element) = node.as_element() {
                        let handle = element.as_node().handle();
                        (
                            elements + 1,
                            attributes + element.attributes().count(),
                            maximum.max(handle.index()),
                            same_owner && handle.same_provenance(owner),
                        )
                    } else {
                        (elements, attributes, maximum, same_owner)
                    }
                },
            );
            Self {
                elements: ElementAnnotations::reserved(owner, elements, maximum, same_owner),
                attributes: SecureMap::with_capacity(attributes),
            }
        }
        #[cfg(not(exemel_seeded_hash))]
        {
            let _ = doc;
            Self::default()
        }
    }

    /// Returns the type that validation used for an element.
    ///
    /// Pass a handle from the document that you validated. Returns `None` when the element has
    /// no annotation. See the [type documentation](Self) for an example.
    ///
    /// An attribute handle does not compile here:
    ///
    /// ```compile_fail,E0308
    /// fn wrong_kind(psvi: &exemel::xsd::Psvi, attribute: exemel::dom::AttributeHandle) {
    ///     psvi.element_type(attribute);
    /// }
    /// ```
    #[must_use]
    pub fn element_type(&self, element: ElementHandle) -> Option<&TypeInfo> {
        self.elements.get(element.as_node())
    }

    /// Returns the type that validation used for an attribute.
    ///
    /// Pass a handle from the document that you validated. Returns `None` when the attribute has
    /// no annotation. See the [type documentation](Self) for an example.
    ///
    /// An element handle does not compile here:
    ///
    /// ```compile_fail,E0308
    /// fn wrong_kind(psvi: &exemel::xsd::Psvi, element: exemel::dom::ElementHandle) {
    ///     psvi.attribute_type(element);
    /// }
    /// ```
    #[must_use]
    pub fn attribute_type(&self, attribute: AttributeHandle) -> Option<&TypeInfo> {
        self.attributes.get(&attribute.as_node()).map(Arc::as_ref)
    }

    pub(super) fn record_element(&mut self, node: NodeHandle, info: Arc<TypeInfo>) {
        self.elements.insert(node, info);
    }

    pub(super) fn record_attribute(&mut self, node: NodeHandle, info: Arc<TypeInfo>) {
        self.attributes.insert(node, info);
    }

    pub(super) fn finish(&mut self) {
        self.elements.finish();
        #[cfg(exemel_seeded_hash)]
        self.attributes.shrink_to_fit();
    }
}

#[cfg(test)]
mod tests {
    use super::Psvi;
    use crate::stream::adapters::StringEventReader;
    #[cfg(exemel_seeded_hash)]
    use alloc::sync::Arc;
    #[test]
    #[cfg(exemel_seeded_hash)]
    fn zero_dec11_psvi_finish_releases_unannotated_dense_tail_without_losing_types() {
        let document = crate::dom::ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str("<r><a/><b/><c/></r>"),
        )
        .expect("document");
        let root = document.document_element().expect("root");
        let mut psvi = Psvi::for_document(&document);
        let info = Arc::new(super::TypeInfo {
            name: Some("T".into()),
            namespace: Some("urn:t".into()),
            kind: super::TypeKind::Complex,
        });
        psvi.record_element(root.as_node().handle(), Arc::clone(&info));
        let before = psvi.elements.retained_vector_bytes();
        psvi.finish();
        assert!(psvi.elements.retained_vector_bytes() < before);
        assert_eq!(psvi.element_type(root.handle()), Some(info.as_ref()));
        for child in root.as_node().child_elements() {
            assert!(psvi.element_type(child.handle()).is_none());
        }
    }
    use crate::dom::ReadOnlyDocument as Document;

    #[test]
    fn reserving_annotation_capacity_does_not_annotate_unassessed_nodes() {
        let document = Document::parse(StringEventReader::from_str(
            "<root a='1'><child b='2'/></root>",
        ))
        .expect("valid document");
        assert_eq!(Psvi::for_document(&document), Psvi::default());
        assert_eq!(
            Psvi::for_document(&Document::new().expect("document identity")),
            Psvi::default()
        );
    }

    #[test]
    fn finished_unassessed_psvi_releases_attribute_reservations() {
        let document = Document::parse(StringEventReader::from_str(
            "<root a='1'><child b='2'/></root>",
        ))
        .expect("valid document");
        let mut annotations = Psvi::for_document(&document);
        annotations.finish();
        assert_eq!(annotations, Psvi::default());
        #[cfg(exemel_seeded_hash)]
        assert_eq!(annotations.attributes.capacity(), 0);
    }

    #[test]
    fn psvi_hash_incorporates_both_elements_and_attributes() {
        use alloc::sync::Arc;
        use core::hash::{Hash, Hasher};

        let document = Document::parse(StringEventReader::from_str(
            "<root a0='0' a1='1' a2='2' a3='3' a4='4' a5='5' a6='6' a7='7' a8='8' a9='9' a10='10' a11='11' a12='12' a13='13' a14='14' a15='15'/>",
        ))
        .expect("valid XML parses");
        let root = document.document_element().expect("root element");
        let attrs: alloc::vec::Vec<_> = root
            .attributes()
            .map(|attr| attr.as_node().handle())
            .collect();
        assert_eq!(attrs.len(), 16);
        let info = Arc::new(super::TypeInfo {
            name: Some("T".into()),
            namespace: None,
            kind: super::TypeKind::Simple,
        });
        let hash_of = |psvi: &Psvi| {
            let mut hasher = std::hash::DefaultHasher::new();
            psvi.hash(&mut hasher);
            hasher.finish()
        };
        let empty = Psvi::default();
        let mut with_elem = Psvi::default();
        with_elem.record_element(root.as_node().handle(), Arc::clone(&info));
        let mut with_attr = Psvi::default();
        with_attr.record_attribute(attrs[0], Arc::clone(&info));
        assert_ne!(hash_of(&empty), hash_of(&with_elem));
        assert_ne!(hash_of(&empty), hash_of(&with_attr));
        assert_ne!(hash_of(&with_elem), hash_of(&with_attr));

        let mut psvi_fwd = Psvi::default();
        let mut psvi_rev = Psvi::default();
        for (idx, &handle) in attrs.iter().enumerate() {
            let entry = Arc::new(super::TypeInfo {
                name: Some(alloc::format!("T{idx}")),
                namespace: None,
                kind: super::TypeKind::Simple,
            });
            psvi_fwd.record_attribute(handle, entry);
        }
        for (idx, &handle) in attrs.iter().enumerate().rev() {
            let entry = Arc::new(super::TypeInfo {
                name: Some(alloc::format!("T{idx}")),
                namespace: None,
                kind: super::TypeKind::Simple,
            });
            psvi_rev.record_attribute(handle, entry);
        }
        assert_eq!(psvi_fwd, psvi_rev);
        assert_eq!(hash_of(&psvi_fwd), hash_of(&psvi_rev));
    }
}

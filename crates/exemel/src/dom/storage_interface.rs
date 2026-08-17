// Shared signatures for private storage and its capability-gated dispatch.
macro_rules! storage_interface {
    ($consumer:ident) => {
        $consumer! {
            storage {
                fn storage_len => __storage_len => local_len() -> usize;
                #[cfg_attr(not(any(feature = "readonly-dom", all(feature = "xinclude", feature = "readwrite-dom"))), expect(dead_code, reason = "used by packed read-only conversion"))]
                fn storage_copy_capacity => __storage_copy_capacity => local_copy_capacity() -> Option<(usize, usize)>;
                fn storage_resolve => __storage_resolve => local_resolve(handle: NodeHandle) -> Result<usize, NodeAccessError>;
                fn storage_handle => __storage_handle => local_handle(position: usize) -> NodeHandle;
                fn storage_to_bytes => __storage_to_bytes => local_to_bytes(position: usize, options: &crate::stream::WriterOptions) -> Option<crate::Result<Vec<u8>>>;
                fn storage_root => __storage_root => local_root() -> usize;
                fn storage_entity_origin => __storage_entity_origin => local_entity_origin(c: usize) -> Option<&str>;
                fn storage_doctype_info => __storage_doctype_info => local_doctype_info(c: usize) -> Option<(&str, Option<&str>, Option<&str>)>;
                fn storage_kind => __storage_kind => local_kind(c: usize) -> NodeKind;
                fn storage_parent => __storage_parent => local_parent(c: usize) -> Option<usize>;
                fn storage_first_child => __storage_first_child => local_first_child(c: usize) -> Option<usize>;
                fn storage_next_sibling => __storage_next_sibling => local_next_sibling(c: usize) -> Option<usize>;
                fn storage_prev_sibling => __storage_prev_sibling => local_prev_sibling(c: usize) -> Option<usize>;
                fn storage_first_attribute => __storage_first_attribute => local_first_attribute(c: usize) -> Option<usize>;
                fn storage_attribute_count => __storage_attribute_count => local_attribute_count(c: usize) -> usize;
                fn storage_next_attribute => __storage_next_attribute => local_next_attribute(c: usize) -> Option<usize>;
                fn storage_find_attribute => __storage_find_attribute => local_find_attribute(c: usize, namespace: Option<&str>, local: &str) -> Option<usize>;
                fn storage_first_namespace => __storage_first_namespace => local_first_namespace(c: usize) -> Option<usize>;
                fn storage_next_namespace => __storage_next_namespace => local_next_namespace(c: usize) -> Option<usize>;
                #[cfg_attr(not(any(all(test, feature = "readwrite-dom"), feature = "dsig", feature = "xsd", feature = "xslt", feature = "schematron")), expect(dead_code, reason = "used by optional processor adapters"))]
                fn storage_namespace_axis_nodes => __storage_namespace_axis_nodes => local_namespace_axis_nodes(c: usize) -> Option<SourceNodes<'_>>;
                fn storage_document_order => __storage_document_order => local_document_order(a: usize, b: usize) -> Ordering;
                fn storage_expanded_name => __storage_expanded_name => local_expanded_name(c: usize) -> Option<ExpandedName>;
                fn storage_qname => __storage_qname => local_qname(c: usize) -> Option<QName>;
                fn interner => __interner => local_interner() -> &Interner;
                fn raw_for_each_declared_id_attribute => __for_each_declared_id_attribute => local_for_each_declared_id_attribute(visit: &mut dyn FnMut(ExpandedName));
                fn storage_string_value => __storage_string_value => local_string_value(c: usize) -> Cow<'_, str>;
                #[cfg_attr(not(feature = "xpath"), expect(dead_code, reason = "used by XPath equality optimization"))]
                fn storage_has_stable_string_values => __storage_has_stable_string_values => local_has_stable_string_values() -> bool;
                fn storage_has_checked_names => __storage_has_checked_names => local_has_checked_names() -> bool;
                fn storage_pi_target => __storage_pi_target => local_pi_target(c: usize) -> Option<&str>;
                fn storage_namespace_node_name => __storage_namespace_node_name => local_namespace_node_name(c: usize) -> Option<&str>;
                fn storage_namespace_binding => __storage_namespace_binding => local_namespace_binding(c: usize) -> Option<(Option<Atom>, Atom)>;
                fn storage_namespace_uri => __storage_namespace_uri => local_namespace_uri(n: usize) -> Option<&str>;
                fn storage_local_name => __storage_local_name => local_local_name(n: usize) -> Option<&str>;
                fn storage_expanded_name_of_kind => __storage_expanded_name_of_kind => local_expanded_name_of_kind(n: usize, storage_kind: NodeKind) -> Option<ExpandedName>;
                fn storage_direct_text => __storage_direct_text => local_direct_text(n: usize) -> Cow<'_, str>;
                fn storage_display_name => __storage_display_name => local_display_name(n: usize) -> Option<String>;
                fn storage_namespaces_in_scope => __storage_namespaces_in_scope => local_namespaces_in_scope(n: usize) -> Vec<usize>;
                #[cfg_attr(not(any(all(test, feature = "readwrite-dom"), feature = "dsig", feature = "xsd", feature = "schematron", feature = "xpath")), expect(dead_code, reason = "used by signature, schema validation, and XPointer adapters"))]
                fn storage_implicit_xml_namespace_node => __storage_implicit_xml_namespace_node => local_implicit_xml_namespace_node() -> Option<usize>;
                fn storage_resolve_prefix => __storage_resolve_prefix => local_resolve_prefix(elem: usize, prefix: Option<&str>) -> Option<&str>;
                fn storage_document_element => __storage_document_element => local_document_element() -> Option<usize>;
                fn storage_for_each_descendant => __storage_for_each_descendant => local_for_each_descendant(n: usize, f: &mut dyn FnMut(usize));
                fn storage_for_each_descendant_with_attribute_count => __storage_for_each_descendant_with_attribute_count => local_for_each_descendant_with_attribute_count(n: usize, f: &mut dyn FnMut(NodeIndex, usize));
                fn storage_for_each_namespace_in_scope => __storage_for_each_namespace_in_scope => local_for_each_namespace_in_scope(n: usize, f: &mut dyn FnMut(usize));
                fn storage_element_by_id => __storage_element_by_id => local_element_by_id(id: &str) -> Option<usize>;
                fn storage_element_by_id_in => __storage_element_by_id_in => local_element_by_id_in(context: usize, id: &str) -> Option<usize>;
                #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
                fn storage_for_each_scoped_id_attribute => __storage_for_each_scoped_id_attribute => local_for_each_scoped_id_attribute(visit: &mut dyn FnMut(Atom, Atom));
                fn storage_descendant_nodes => __storage_descendant_nodes => local_descendant_nodes(c: usize) -> Option<SourceNodes<'_>>;
            }
            metadata {
                /// Returns the URI of the document source, if known.
                ///
                /// The reader or the load options supply this URI. It does not include
                /// inherited `xml:base` attributes or the origins of external entities.
                ///
                /// # Examples
                ///
                /// ```
                /// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
                /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
                /// # #[cfg(feature = "readwrite-dom")]
                /// use exemel::dom::Document;
                /// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
                /// # use exemel::dom::ReadOnlyDocument as Document;
                /// use exemel::dom::{DocumentLoadOptions, Navigator};
                /// use exemel::stream::adapters::StringEventReader;
                ///
                /// let options = DocumentLoadOptions::default().with_base_uri("https://example.test/a.xml");
                /// let doc = Document::parse_with_options(StringEventReader::from_str("<a/>"), &options, None)?;
                /// assert_eq!(Navigator::base_uri(&doc), Some("https://example.test/a.xml"));
                /// # Ok(())
                /// # }
                /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
                /// # fn main() {}
                /// ```
                fn base_uri => __base_uri => local_base_uri() -> Option<&str>;
                /// Returns the XML declaration of the document, if it has one.
                ///
                /// # Examples
                ///
                /// ```
                /// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
                /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
                /// # #[cfg(feature = "readwrite-dom")]
                /// use exemel::dom::Document;
                /// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
                /// # use exemel::dom::ReadOnlyDocument as Document;
                /// use exemel::dom::Navigator;
                /// use exemel::stream::adapters::StringEventReader;
                ///
                /// let xml = r#"<?xml version="1.0" encoding="UTF-8"?><a/>"#;
                /// let doc = Document::parse(StringEventReader::from_str(xml))?;
                /// let declaration = Navigator::declaration(&doc).ok_or("missing declaration")?;
                /// assert_eq!(declaration.version.as_deref(), Some("1.0"));
                /// assert_eq!(declaration.encoding.as_deref(), Some("UTF-8"));
                /// # Ok(())
                /// # }
                /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
                /// # fn main() {}
                /// ```
                fn declaration => __declaration => local_declaration() -> Option<&Declaration>;
                /// Returns `true` when the DTD declares `name` as an unparsed (`NDATA`) general entity.
                ///
                /// These names are the valid values of the `xs:ENTITY` and `xs:ENTITIES` types.
                /// A source without a DTD entity table returns `false`.
                ///
                /// # Examples
                ///
                /// ```
                /// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
                /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
                /// # #[cfg(feature = "readwrite-dom")]
                /// use exemel::dom::Document;
                /// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
                /// # use exemel::dom::ReadOnlyDocument as Document;
                /// use exemel::dom::Navigator;
                /// use exemel::stream::adapters::StringEventReader;
                ///
                /// let xml = r#"<!DOCTYPE r [
                ///   <!NOTATION gif SYSTEM "image/gif">
                ///   <!ENTITY logo SYSTEM "logo.gif" NDATA gif>
                /// ]><r/>"#;
                /// let doc = Document::parse(StringEventReader::from_str(xml))?;
                /// assert!(Navigator::is_unparsed_entity(&doc, "logo"));
                /// assert!(!Navigator::is_unparsed_entity(&doc, "banner"));
                /// # Ok(())
                /// # }
                /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
                /// # fn main() {}
                /// ```
                fn is_unparsed_entity => __is_unparsed_entity => local_is_unparsed_entity(name: &str) -> bool;
                /// Returns the system identifier of the unparsed entity `name`, if the DTD declares it.
                ///
                /// The `XSLT` function `unparsed-entity-uri()` uses this value.
                /// A source without a DTD entity table returns `None`.
                ///
                /// # Examples
                ///
                /// ```
                /// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
                /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
                /// # #[cfg(feature = "readwrite-dom")]
                /// use exemel::dom::Document;
                /// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
                /// # use exemel::dom::ReadOnlyDocument as Document;
                /// use exemel::dom::Navigator;
                /// use exemel::stream::adapters::StringEventReader;
                ///
                /// let xml = r#"<!DOCTYPE r [
                ///   <!NOTATION gif SYSTEM "image/gif">
                ///   <!ENTITY logo SYSTEM "logo.gif" NDATA gif>
                /// ]><r/>"#;
                /// let doc = Document::parse(StringEventReader::from_str(xml))?;
                /// assert_eq!(Navigator::unparsed_entity_uri(&doc, "logo"), Some("logo.gif"));
                /// assert_eq!(Navigator::unparsed_entity_uri(&doc, "banner"), None);
                /// # Ok(())
                /// # }
                /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
                /// # fn main() {}
                /// ```
                fn unparsed_entity_uri => __unparsed_entity_uri => local_unparsed_entity_uri(name: &str) -> Option<&str>;
                /// Visits each declared unparsed entity as a `(name, system_id)` pair.
                ///
                /// Copies use these pairs to keep the unparsed entity table.
                ///
                /// # Examples
                ///
                /// ```
                /// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
                /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
                /// # #[cfg(feature = "readwrite-dom")]
                /// use exemel::dom::Document;
                /// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
                /// # use exemel::dom::ReadOnlyDocument as Document;
                /// use exemel::dom::Navigator;
                /// use exemel::stream::adapters::StringEventReader;
                ///
                /// let xml = r#"<!DOCTYPE r [
                ///   <!NOTATION gif SYSTEM "image/gif">
                ///   <!ENTITY logo SYSTEM "logo.gif" NDATA gif>
                /// ]><r/>"#;
                /// let doc = Document::parse(StringEventReader::from_str(xml))?;
                /// let mut entities = Vec::new();
                /// doc.for_each_unparsed_entity(&mut |name, uri| entities.push((name.to_owned(), uri.to_owned())));
                /// assert_eq!(entities, [("logo".to_owned(), "logo.gif".to_owned())]);
                /// # Ok(())
                /// # }
                /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
                /// # fn main() {}
                /// ```
                fn for_each_unparsed_entity => __for_each_unparsed_entity => local_for_each_unparsed_entity(visit: &mut dyn FnMut(&str, &str));
                /// Returns `true` when this source can use an element name index for descendant searches.
                ///
                /// The index makes searches by element name faster. It does not change the results.
                fn has_element_name_index => __has_element_name_index => local_has_element_name_index() -> bool;
            }
        }
    };
}

pub(super) use storage_interface;

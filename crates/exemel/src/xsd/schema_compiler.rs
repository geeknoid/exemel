//! Caller-driven XSD referenced-schema loading.

use crate::CompilationStep;
use alloc::string::String;

use crate::DocumentRequest;
use crate::document_request::DocumentAnswer;
use crate::dom::Navigator;
use crate::xsd::validate::parse::{DocumentLoading, compile_loaded};
use crate::xsd::{CompilationError, CompilationResource, Schema, SchemaOptions};
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::ToString;
use alloc::sync::Arc;
use alloc::vec;
use core::fmt;

pub(super) struct SchemaCompiler {
    loading: DocumentLoading,
    options: SchemaOptions,
    hints_enqueued: bool,
    schema_bytes: usize,
    copy_source_bytes: BTreeMap<usize, usize>,
    schema_documents: usize,
    schema_requests: usize,
}

impl fmt::Debug for SchemaCompiler {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SchemaCompiler")
            .field("options", &self.options)
            .finish_non_exhaustive()
    }
}

impl SchemaCompiler {
    pub(super) fn with_options(
        doc: impl Navigator + Send + 'static,
        options: SchemaOptions,
    ) -> Result<Self, CompilationError> {
        Self::from_owned_document(Box::new(doc), options)
    }

    fn from_owned_document(
        doc: Box<dyn Navigator + Send + Sync>,
        options: SchemaOptions,
    ) -> Result<Self, CompilationError> {
        let (documents, bytes, _) = options.schema_limits();
        if documents == 0 {
            return Err(Self::limit(
                CompilationResource::SchemaDocuments,
                documents,
                None,
            ));
        }
        let schema_bytes = super::schema_size::serialized_size(doc.as_ref(), bytes)
            .map_err(|error| CompilationError::Navigator {
                location: None,
                error,
            })?
            .ok_or_else(|| Self::limit(CompilationResource::SchemaSerializedBytes, bytes, None))?;
        let mut loading = DocumentLoading::from_document(doc)
            .map_err(|diagnostic| CompilationError::Schema(vec![diagnostic]))?;
        loading.set_version(options.version());
        Ok(Self {
            loading,
            options,
            hints_enqueued: false,
            schema_bytes,
            copy_source_bytes: BTreeMap::new(),
            schema_documents: 1,
            schema_requests: 0,
        })
    }

    pub(super) fn advance(
        mut self,
    ) -> Result<CompilationStep<Schema, CompilationError>, CompilationError> {
        if self.discover_document()?.is_some() {
            let location = self.pending_location().to_string();
            let base_uri = self.loading.pending_base_uri().map(ToString::to_string);
            crate::uri::check_request_location(&location, base_uri.as_deref())
                .map_err(|error| CompilationError::Schema(error.diagnostics()))?;
            return Ok(CompilationStep::Document(
                DocumentRequest::<_, _>::new(
                    location,
                    Box::new(move |answer: DocumentAnswer| match answer {
                        Ok(doc) => {
                            self.answer_location(doc)?;
                            self.advance()
                        }
                        Err(error) => Err(CompilationError::Loading {
                            location: Some(self.pending_location().to_string()),
                            error,
                        }),
                    }),
                )
                .with_base_uri(base_uri),
            ));
        }
        compile_loaded(self.loading, self.options)
            .and_then(|(schema, upa_prechecked)| Schema::new(schema, upa_prechecked))
            .map(CompilationStep::Complete)
    }

    pub(super) fn pending_location(&self) -> &str {
        self.loading
            .pending_location()
            .expect("request handle requires a pending location")
    }

    fn discover_document(&mut self) -> Result<Option<&str>, CompilationError> {
        loop {
            if
            // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "Re-enqueued hints are Import requests and next_request discards every already-answered location, so each effective hint is still requested once")]
            self.loading.next_request().is_none() && !self.hints_enqueued {
                self.loading.enqueue_hints(self.options.hints());
                // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "Every repeated hint is an Import request for an already-recorded location, which next_request discards without another request or document charge")]
                self.hints_enqueued =
                    // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "Repeating hint enqueue is idempotent after next_request removes answered Import locations; no extra external request or document charge is produced")]
                    true;
            }
            if
            // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "The loop's preceding next_request normalizes pending work; an empty queue has no copy, and newly enqueued hints are Imports rather than chameleon-copy requests")]
            self.loading.next_request().is_none() || !self.loading.pending_copy() {
                // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "Continuing after discovery is exhausted repeats the loading loop indefinitely")]
                break;
            }
            let (documents, bytes, _) = self.options.schema_limits();
            if self.schema_documents >= documents {
                return Err(Self::limit(
                    CompilationResource::SchemaDocuments,
                    documents,
                    Some(self.pending_location().to_string()),
                ));
            }
            let (source_idx, source_doc) = self
                .loading
                .pending_copy_source()
                .expect("pending_copy guarantees a copy source");
            let remaining = bytes.saturating_sub(self.schema_bytes);
            let copy_size = if let Some(&cached) = self.copy_source_bytes.get(&source_idx) {
                if cached > remaining {
                    return Err(Self::limit(
                        CompilationResource::SchemaSerializedBytes,
                        bytes,
                        Some(self.pending_location().to_string()),
                    ));
                }
                cached
            } else {
                let measured = super::schema_size::serialized_size(source_doc, remaining)
                    .map_err(|error| CompilationError::Navigator {
                        location: Some(self.pending_location().to_string()),
                        error,
                    })?
                    .ok_or_else(|| {
                        Self::limit(
                            CompilationResource::SchemaSerializedBytes,
                            bytes,
                            Some(self.pending_location().to_string()),
                        )
                    })?;
                self.copy_source_bytes.insert(source_idx, measured);
                measured
            };
            self.schema_bytes += copy_size;
            self.schema_documents += 1;
            self.loading.supply_copy();
        }
        if self.loading.next_request().is_some() {
            let (_, _, limit) = self.options.schema_limits();
            if self.schema_requests >= limit {
                return Err(Self::limit(
                    CompilationResource::SchemaRequests,
                    limit,
                    Some(self.pending_location().to_string()),
                ));
            }
            self.schema_requests += 1;
        }
        Ok(self.loading.next_request())
    }

    fn answer_location(
        &mut self,
        document: Option<Arc<dyn Navigator + Send + Sync>>,
    ) -> Result<(), CompilationError> {
        if let Some(ref doc) = document {
            let (documents, bytes, _) = self.options.schema_limits();
            if self.schema_documents >= documents {
                return Err(Self::limit(
                    CompilationResource::SchemaDocuments,
                    documents,
                    Some(self.pending_location().to_string()),
                ));
            }
            let size = super::schema_size::serialized_size(
                doc.as_ref(),
                bytes.saturating_sub(self.schema_bytes),
            )
            .map_err(|error| CompilationError::Navigator {
                location: Some(self.pending_location().to_string()),
                error,
            })?
            .ok_or_else(|| {
                Self::limit(
                    CompilationResource::SchemaSerializedBytes,
                    bytes,
                    Some(self.pending_location().to_string()),
                )
            })?;
            self.schema_documents += 1;
            self.schema_bytes += size;
        }
        self.loading.supply_shared_document(document);
        Ok(())
    }

    fn limit(
        resource: CompilationResource,
        limit: usize,
        location: Option<String>,
    ) -> CompilationError {
        CompilationError::ResourceLimit {
            resource,
            limit,
            location,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::ReadOnlyDocument as Document;
    use crate::stream::adapters::StringEventReader;
    use alloc::format;

    #[test]
    fn dec10_late_supplied_document_limit_retains_the_pending_location() {
        let main = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'><xs:include schemaLocation='over-limit.xsd'/></xs:schema>",
        )).expect("main schema");
        let mut compiler = SchemaCompiler::with_options(
            main,
            SchemaOptions::default().with_max_schema_documents(1),
        )
        .expect("main fits");
        assert_eq!(
            compiler.discover_document().expect("request"),
            Some("over-limit.xsd")
        );
        let extra = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'/>",
        ))
        .expect("included schema");
        assert!(matches!(
            compiler.answer_location(Some(Arc::new(extra))),
            Err(CompilationError::ResourceLimit {
                resource: CompilationResource::SchemaDocuments,
                limit: 1,
                location: Some(location),
            }) if location == "over-limit.xsd"
        ));
    }

    #[test]
    fn campaign_loaded_navigator_failure_retains_the_requested_location() {
        let main = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:include schemaLocation="broken.xsd"/></xs:schema>"#,
        )).expect("main schema");
        let mut compiler =
            SchemaCompiler::with_options(main, SchemaOptions::default()).expect("compiler");
        assert_eq!(
            compiler.discover_document().expect("request"),
            Some("broken.xsd")
        );
        let error = compiler
            .answer_location(Some(Arc::new(super::super::schema_size::mutation_source(
                11,
            ))))
            .expect_err("invalid XML name prevents serialization");
        assert!(error.to_string().contains("broken.xsd"), "{error}");
        assert!(
            matches!(error, CompilationError::Navigator { location: Some(location), .. }
            if location == "broken.xsd")
        );
    }

    #[test]
    fn latest_chameleon_copy_has_an_exact_document_charge_and_failure_location() {
        let parse = |xml| Document::parse(StringEventReader::from_str(xml)).expect("fixture");
        let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:import namespace="urn:a" schemaLocation="a"/><xs:import namespace="urn:b" schemaLocation="b"/></xs:schema>"#;
        let a = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:a"><xs:include schemaLocation="c"/></xs:schema>"#;
        let b = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:b"><xs:include schemaLocation="c"/></xs:schema>"#;
        let c = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:simpleType name="T"><xs:restriction base="xs:string"/></xs:simpleType></xs:schema>"#;
        for limit in [4, 5] {
            let mut compiler = SchemaCompiler::with_options(
                parse(main),
                SchemaOptions::default().with_max_schema_documents(limit),
            )
            .expect("main is admitted");
            for (location, xml) in [("a", a), ("b", b), ("c", c)] {
                assert_eq!(
                    compiler.discover_document().expect("next request"),
                    Some(location)
                );
                compiler
                    .answer_location(Some(Arc::new(parse(xml))))
                    .expect("answer is admitted");
            }
            if limit == 4 {
                assert!(
                    matches!(compiler.discover_document(), Err(CompilationError::ResourceLimit { resource: CompilationResource::SchemaDocuments, limit: 4, location: Some(location) }) if location == "c")
                );
            } else {
                assert_eq!(compiler.discover_document().expect("the copy fits"), None);
                assert_eq!(compiler.schema_documents, 5);
            }
        }
    }

    struct FailOnCopy {
        identity: crate::dom::DocumentIdentity,
        fail: Arc<core::sync::atomic::AtomicBool>,
    }

    impl crate::dom::NodeProvider for FailOnCopy {
        fn visit_nodes(&self, visitor: &mut dyn FnMut(crate::dom::NodeHandle)) {
            for index in 0..3 {
                visitor(self.identity.handle(index).expect("node"));
            }
        }
        fn root_handle(&self) -> crate::dom::NodeHandle {
            self.identity.handle(0).expect("doc")
        }
        fn kind(
            &self,
            node: crate::dom::NodeHandle,
        ) -> Result<crate::model::NodeKind, crate::dom::NodeAccessError> {
            match self.identity.resolve(node, 3)? {
                0 => Ok(crate::model::NodeKind::Document),
                1 => Ok(crate::model::NodeKind::Element),
                _ => Ok(crate::model::NodeKind::Comment),
            }
        }
        fn parent(
            &self,
            node: crate::dom::NodeHandle,
        ) -> Result<Option<crate::dom::NodeHandle>, crate::dom::NodeAccessError> {
            match self.identity.resolve(node, 3)? {
                0 => Ok(None),
                1 => Ok(Some(self.identity.handle(0).expect("doc"))),
                _ => Ok(Some(self.identity.handle(1).expect("root"))),
            }
        }
        fn first_child(
            &self,
            node: crate::dom::NodeHandle,
        ) -> Result<Option<crate::dom::NodeHandle>, crate::dom::NodeAccessError> {
            match self.identity.resolve(node, 3)? {
                0 => Ok(Some(self.identity.handle(1).expect("root"))),
                1 => Ok(Some(self.identity.handle(2).expect("comment"))),
                _ => Ok(None),
            }
        }
        fn next_sibling(
            &self,
            node: crate::dom::NodeHandle,
        ) -> Result<Option<crate::dom::NodeHandle>, crate::dom::NodeAccessError> {
            self.identity.resolve(node, 3).map(|_| None)
        }
        fn prev_sibling(
            &self,
            node: crate::dom::NodeHandle,
        ) -> Result<Option<crate::dom::NodeHandle>, crate::dom::NodeAccessError> {
            self.identity.resolve(node, 3).map(|_| None)
        }
        fn first_attribute(
            &self,
            node: crate::dom::NodeHandle,
        ) -> Result<Option<crate::dom::NodeHandle>, crate::dom::NodeAccessError> {
            self.identity.resolve(node, 3).map(|_| None)
        }
        fn next_attribute(
            &self,
            node: crate::dom::NodeHandle,
        ) -> Result<Option<crate::dom::NodeHandle>, crate::dom::NodeAccessError> {
            self.identity.resolve(node, 3).map(|_| None)
        }
        fn first_namespace(
            &self,
            node: crate::dom::NodeHandle,
        ) -> Result<Option<crate::dom::NodeHandle>, crate::dom::NodeAccessError> {
            self.identity.resolve(node, 3).map(|_| None)
        }
        fn next_namespace(
            &self,
            node: crate::dom::NodeHandle,
        ) -> Result<Option<crate::dom::NodeHandle>, crate::dom::NodeAccessError> {
            self.identity.resolve(node, 3).map(|_| None)
        }
        fn qname(
            &self,
            node: crate::dom::NodeHandle,
        ) -> Result<Option<crate::model::QName<'_>>, crate::dom::NodeAccessError> {
            match self.identity.resolve(node, 3)? {
                1 => Ok(Some(crate::model::QName::prefixed("xs", "schema"))),
                _ => Ok(None),
            }
        }
        fn expanded_name(
            &self,
            node: crate::dom::NodeHandle,
        ) -> Result<Option<crate::model::ExpandedName<'_>>, crate::dom::NodeAccessError> {
            match self.identity.resolve(node, 3)? {
                1 => Ok(Some(crate::model::ExpandedName::new(
                    Some("http://www.w3.org/2001/XMLSchema"),
                    "schema",
                ))),
                _ => Ok(None),
            }
        }
        fn string_value(
            &self,
            node: crate::dom::NodeHandle,
        ) -> Result<alloc::borrow::Cow<'_, str>, crate::dom::NodeAccessError> {
            match self.identity.resolve(node, 3)? {
                2 if self.fail.load(core::sync::atomic::Ordering::Relaxed) => {
                    Ok(alloc::borrow::Cow::Borrowed("--"))
                }
                2 => Ok(alloc::borrow::Cow::Borrowed("ok")),
                _ => Ok(alloc::borrow::Cow::Borrowed("")),
            }
        }
        fn pi_target(
            &self,
            node: crate::dom::NodeHandle,
        ) -> Result<Option<&str>, crate::dom::NodeAccessError> {
            self.identity.resolve(node, 3).map(|_| None)
        }
        fn namespace_node_name(
            &self,
            node: crate::dom::NodeHandle,
        ) -> Result<Option<&str>, crate::dom::NodeAccessError> {
            self.identity.resolve(node, 3).map(|_| None)
        }
        fn namespace_binding(
            &self,
            node: crate::dom::NodeHandle,
        ) -> Result<Option<(Option<&str>, &str)>, crate::dom::NodeAccessError> {
            self.identity.resolve(node, 3).map(|_| None)
        }
    }

    #[test]
    fn chameleon_copy_propagates_navigator_error_with_location() {
        use crate::dom::{DocumentIdentity, SourceDocument};
        use core::sync::atomic::{AtomicBool, Ordering};

        let parse = |xml| Document::parse(StringEventReader::from_str(xml)).expect("fixture");
        let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:import namespace="urn:a" schemaLocation="a"/><xs:import namespace="urn:b" schemaLocation="b"/></xs:schema>"#;
        let a = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:a"><xs:include schemaLocation="c"/></xs:schema>"#;
        let b = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:b"><xs:include schemaLocation="c"/></xs:schema>"#;
        let fail = Arc::new(AtomicBool::new(false));
        let failing_c = SourceDocument::new(FailOnCopy {
            identity: DocumentIdentity::new().expect("id"),
            fail: Arc::clone(&fail),
        })
        .expect("source document");
        let mut compiler =
            SchemaCompiler::with_options(parse(main), SchemaOptions::default()).expect("main");
        assert_eq!(compiler.discover_document().expect("a"), Some("a"));
        compiler
            .answer_location(Some(Arc::new(parse(a))))
            .expect("a");
        assert_eq!(compiler.discover_document().expect("b"), Some("b"));
        compiler
            .answer_location(Some(Arc::new(parse(b))))
            .expect("b");
        assert_eq!(compiler.discover_document().expect("c"), Some("c"));
        compiler
            .answer_location(Some(Arc::new(failing_c)))
            .expect("initial c load");
        fail.store(true, Ordering::Relaxed);
        assert!(matches!(
            compiler.discover_document(),
            Err(CompilationError::Navigator {
                location: Some(loc),
                ..
            }) if loc == "c"
        ));
    }

    #[test]
    fn main_schema_byte_limit_reports_exact_budget_and_boundary() {
        let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"/>"#;
        let document = Document::parse(StringEventReader::from_str(xml)).expect("valid schema");
        let bytes = document.to_xml_string().expect("schema serializes").len();
        let compiler = SchemaCompiler::from_owned_document(
            Box::new(Document::parse(StringEventReader::from_str(xml)).expect("valid schema")),
            SchemaOptions::default().with_max_schema_serialized_bytes(bytes),
        )
        .expect("the exact byte budget accepts the main document");
        assert_eq!(compiler.schema_bytes, bytes);
        assert!(format!("{compiler:?}").starts_with("SchemaCompiler { options: "));
        assert!(matches!(
            compiler.advance().expect("schema compiles"),
            CompilationStep::Complete(_)
        ));

        let error = SchemaCompiler::from_owned_document(
            Box::new(document),
            SchemaOptions::default().with_max_schema_serialized_bytes(bytes - 1),
        )
        .expect_err("one byte below the serialized size rejects the main document");
        assert!(matches!(
            error,
            CompilationError::ResourceLimit {
                resource: CompilationResource::SchemaSerializedBytes,
                limit,
                location: None,
            } if limit == bytes - 1
        ));
    }

    #[test]
    fn repeated_chameleon_copies_reuse_cached_size_and_enforce_exact_remaining_bytes() {
        let parse = |xml| Document::parse(StringEventReader::from_str(xml)).expect("fixture");
        let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:import namespace="urn:a" schemaLocation="a"/><xs:import namespace="urn:b" schemaLocation="b"/><xs:import namespace="urn:d" schemaLocation="d"/></xs:schema>"#;
        let a = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:a"><xs:include schemaLocation="c"/></xs:schema>"#;
        let b = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:b"><xs:include schemaLocation="c"/></xs:schema>"#;
        let d = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:d"><xs:include schemaLocation="c"/></xs:schema>"#;
        let c = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="item" type="xs:string"/></xs:schema>"#;
        let size = |xml| parse(xml).to_xml_string().expect("size").len();
        let c_bytes = size(c);
        let exact = size(main) + size(a) + size(b) + size(d) + c_bytes * 3;

        let drive = |budget| {
            let mut compiler = SchemaCompiler::with_options(
                parse(main),
                SchemaOptions::default().with_max_schema_serialized_bytes(budget),
            )
            .expect("main");
            for (loc, xml) in [("a", a), ("b", b), ("d", d), ("c", c)] {
                assert_eq!(compiler.discover_document().expect(loc), Some(loc));
                compiler
                    .answer_location(Some(Arc::new(parse(xml))))
                    .expect(loc);
            }
            let next = compiler.discover_document()?.map(String::from);
            Ok((next, compiler))
        };

        let (next, compiler) = drive(exact).expect("exact budget admits cached second copy");
        assert_eq!(next, None);
        assert!(compiler.copy_source_bytes.values().any(|&v| v == c_bytes));

        let err = drive(exact - 1).expect_err("one byte under rejects cached second copy");
        assert!(matches!(
            err,
            CompilationError::ResourceLimit {
                resource: CompilationResource::SchemaSerializedBytes,
                limit,
                location: Some(loc),
            } if limit == exact - 1 && loc == "c"
        ));
    }
}

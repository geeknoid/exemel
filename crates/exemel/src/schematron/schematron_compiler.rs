//! Caller-driven compilation of owned Schematron navigators.

use super::compilation_error::{CompilationResult as Result, diagnostic_at};
use super::expansion_budget::ExpansionBudget;
use super::schematron_options::SchematronOptions;
use crate::CompilationStep;
use crate::DocumentRequest;
use crate::compile::CompilationDiagnostic;
use crate::dom::Navigator;
use crate::schematron::include::{
    MAX_INCLUDE_DEPTH, Reference, ReferenceKind, SchemaSources, SharedNavigator, document_size,
    referenced_documents,
};
use crate::schematron::schematron::{Schematron, is_schematron_ns};
use crate::schematron::{CompilationError, CompilationResource};
use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;

pub(super) struct SchematronCompiler {
    main: SharedNavigator,
    origin: Option<String>,
    pending: Vec<Reference>,
    awaiting: Option<Reference>,
    loaded: BTreeMap<String, SharedNavigator>,
    loaded_bytes: usize,
    scanned: BTreeSet<(String, ReferenceKind, usize)>,
    max_size: usize,
    max_referenced_serialized_bytes: usize,
    max_referenced_documents: usize,
    budget: ExpansionBudget,
}

impl fmt::Debug for SchematronCompiler {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SchematronCompiler")
            .field("max_size", &self.max_size)
            .field(
                "max_referenced_serialized_bytes",
                &self.max_referenced_serialized_bytes,
            )
            .field("max_referenced_documents", &self.max_referenced_documents)
            .field("loaded_resources", &self.loaded.len())
            .finish_non_exhaustive()
    }
}

impl SchematronCompiler {
    /// Take ownership of a parsed schema without copying its XML tree.
    ///
    /// # Errors
    /// Rejects an empty, foreign-root, or unsupported-query-binding schema.
    pub(super) fn from_document(
        doc: impl Navigator + Send + 'static,
        options: &SchematronOptions,
    ) -> Result<Self> {
        Self::from_document_with_origin(doc, options, None)
    }

    fn from_document_with_origin(
        doc: impl Navigator + Send + 'static,
        options: &SchematronOptions,
        origin: Option<String>,
    ) -> Result<Self> {
        Self::from_document_with_budget(doc, options, origin, ExpansionBudget::default())
    }

    fn from_document_with_budget(
        doc: impl Navigator + Send + 'static,
        options: &SchematronOptions,
        origin: Option<String>,
        budget: ExpansionBudget,
    ) -> Result<Self> {
        let root = doc
            .root()
            .child_elements()
            .next()
            .map(crate::dom::ElementRef::as_node)
            .ok_or_else(|| {
                CompilationError::Schema(vec![CompilationDiagnostic::new(
                    "empty Schematron schema",
                )])
            })?;
        if root.local_name() != Some("schema") || !is_schematron_ns(root.namespace_uri()) {
            return Err(CompilationError::Schema(vec![diagnostic_at(
                root,
                "root is not a Schematron <schema>",
            )]));
        }
        if let Some(binding) = root
            .as_element()
            .and_then(|element| element.attribute("queryBinding"))
            && !matches!(binding.as_ref(), "xpath" | "xslt")
        {
            return Err(CompilationError::Schema(vec![diagnostic_at(
                root,
                format!(
                    "unsupported queryBinding '{binding}': only the XPath 1.0 bindings ('xpath', 'xslt') are supported"
                ),
            )]));
        }
        let main_bytes = document_size(&doc, options.document_size).map_err(|error| {
            CompilationError::Navigator {
                location: None,
                error,
            }
        })?;
        if main_bytes.is_none() {
            return Err(CompilationError::ResourceLimit {
                resource: CompilationResource::MainDocumentSerializedBytes,
                limit: options.document_size,
                location: None,
            });
        }
        let pending = referenced_documents(root, origin.as_deref(), None, 0, &budget)?
            .into_iter()
            .rev()
            .collect();
        Ok(Self {
            main: Arc::new(doc),
            origin,
            pending,
            awaiting: None,
            loaded: BTreeMap::new(),
            loaded_bytes: 0,
            scanned: BTreeSet::new(),
            max_size: options.document_size,
            max_referenced_serialized_bytes: options.resource_bytes,
            max_referenced_documents: options.resources,
            budget,
        })
    }

    /// Consume the compiler to discover a document request or compile the schema.
    ///
    /// Duplicate locations are requested once, including across include/extends roles.
    /// A request owns the compiler until answered. Dropping it abandons compilation.
    ///
    /// # Errors
    /// Returns a document-budget, reference-cycle, or schema compilation error.
    pub(super) fn advance(mut self) -> Result<CompilationStep<Schematron, CompilationError>> {
        // Construction and every answered request leave nothing awaiting.
        while let Some(reference) = self.pending.pop() {
            if reference.depth >= MAX_INCLUDE_DEPTH {
                return Err(CompilationError::ResourceLimit {
                    resource: CompilationResource::ReferenceDepth,
                    limit: MAX_INCLUDE_DEPTH,
                    location: Some(reference.href),
                });
            }
            if let Some(source) = self.loaded.get(&reference.href) {
                if self
                    .scanned
                    .insert((reference.href.clone(), reference.kind, reference.depth))
                {
                    let root = source
                        .root()
                        .child_elements()
                        .next()
                        .expect("only answered documents with an element are loaded");
                    self.pending.extend(
                        referenced_documents(
                            root.as_node(),
                            Some(&reference.href),
                            Some(reference.kind),
                            reference.depth + 1,
                            &self.budget,
                        )?
                        .into_iter()
                        .rev(),
                    );
                }
            } else {
                if self.loaded.len() >= self.max_referenced_documents {
                    return Err(CompilationError::ResourceLimit {
                        resource: CompilationResource::ReferencedDocuments,
                        limit: self.max_referenced_documents,
                        location: Some(reference.href),
                    });
                }
                self.awaiting = Some(reference);
                break;
            }
        }
        if self.awaiting.is_some() {
            let location = self.request_location().to_string();
            let base_uri = self
                .awaiting
                .as_ref()
                .and_then(|reference| reference.base_uri.clone());
            crate::uri::check_request_location(&location, base_uri.as_deref())
                .map_err(|error| CompilationError::Schema(error.diagnostics()))?;
            let request: DocumentRequest<
                'static,
                CompilationStep<Schematron, CompilationError>,
                CompilationError,
            > = DocumentRequest::new(
                location,
                Box::new(move |answer| {
                    self.answer_referenced_document(answer)
                        .and_then(Self::advance)
                }),
            );
            Ok(CompilationStep::Document(request.with_base_uri(base_uri)))
        } else {
            Schematron::compile_sources(SchemaSources::new(
                self.main,
                self.loaded,
                self.budget,
                self.origin,
            )?)
            .map(CompilationStep::Complete)
        }
    }

    fn request_location(&self) -> &str {
        &self
            .awaiting
            .as_ref()
            .expect("a DocumentRequest always has a pending reference")
            .href
    }

    fn answer_referenced_document(
        mut self,
        answer: crate::Result<Option<SharedNavigator>>,
    ) -> Result<Self> {
        let reference = self
            .awaiting
            .take()
            .expect("a DocumentRequest always has a pending reference");
        let location = &reference.href;
        match answer {
            Ok(Some(doc)) => {
                let remaining = self
                    .max_referenced_serialized_bytes
                    .saturating_sub(self.loaded_bytes);
                let Some(size) = document_size(doc.as_ref(), remaining).map_err(|error| {
                    CompilationError::Navigator {
                        location: Some(location.clone()),
                        error,
                    }
                })?
                else {
                    return Err(CompilationError::ResourceLimit {
                        resource: CompilationResource::ReferencedSerializedBytes,
                        limit: self.max_referenced_serialized_bytes,
                        location: Some(location.clone()),
                    });
                };
                if doc.root().child_elements().next().is_none() {
                    return Err(CompilationError::Schema(vec![
                        CompilationDiagnostic::new("empty Schematron included document")
                            .with_location(location),
                    ]));
                }
                self.loaded_bytes += size;
                self.loaded.insert(location.clone(), doc);
                self.pending.push(reference);
            }
            Ok(None) => {
                let message = match reference.kind {
                    ReferenceKind::Include => "could not resolve a Schematron <include> href",
                    ReferenceKind::Extends => "could not resolve a Schematron <extends> href",
                };
                let diagnostic = CompilationDiagnostic::new(message).with_location(location);
                return Err(CompilationError::Schema(vec![diagnostic]));
            }
            Err(error) => {
                return Err(CompilationError::Loading {
                    location: Some(location.clone()),
                    error,
                });
            }
        }
        Ok(self)
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test assertions")]
mod tests {
    use super::{CompilationStep, SchematronCompiler, SchematronOptions};
    use crate::dom::ReadOnlyDocument as Document;
    use crate::stream::adapters::StringEventReader;
    use alloc::format;
    use alloc::string::String;
    use alloc::sync::Arc;
    use alloc::vec;

    #[test]
    fn constructor_returns_reference_discovery_work_exhaustion_without_panicking() {
        let document = Document::parse(StringEventReader::from_str(
            "<schema><pattern><include href='part.sch'/></pattern></schema>",
        ))
        .expect("document");
        let error = SchematronCompiler::from_document_with_budget(
            document,
            &SchematronOptions::default(),
            None,
            super::ExpansionBudget::with_work_allowance(1),
        )
        .map(|_| ())
        .expect_err("discovery must exceed its real budget");
        assert!(matches!(
            error,
            crate::schematron::CompilationError::ResourceLimit {
                resource: crate::schematron::CompilationResource::ExpansionWork,
                ..
            }
        ));
    }

    #[test]
    fn supplied_main_origin_resolves_relative_include_requests() {
        for (origin, expected) in [
            (
                Some("https://schema.test/dir/main.sch"),
                "https://schema.test/dir/part.sch",
            ),
            (None, "part.sch"),
        ] {
            let main = Document::parse(StringEventReader::from_str(
                "<schema><include href='part.sch'/></schema>",
            ))
            .expect("schema");
            let compiler = SchematronCompiler::from_document_with_origin(
                main,
                &SchematronOptions::new(),
                origin.map(String::from),
            )
            .expect("compiler");
            assert!(matches!(
                compiler.advance().expect("include request"),
                CompilationStep::Document(request) if request.location() == expected
            ));
        }
    }

    #[test]
    fn cached_extends_discovery_preserves_role_base_uri_and_request_order() {
        let main = Document::parse(StringEventReader::from_str("<schema/>")).unwrap();
        let mut compiler =
            SchematronCompiler::from_document(main, &SchematronOptions::new()).unwrap();
        let loaded = Document::parse(StringEventReader::from_str(
            "<extends href='ignored.sch'><include href='first.sch'/><include href='second.sch'/></extends>"
        )).unwrap();
        compiler
            .loaded
            .insert("dir/shared.sch".into(), Arc::new(loaded));
        compiler.pending.push(super::Reference {
            href: "dir/shared.sch".into(),
            base_uri: None,
            kind: super::ReferenceKind::Extends,
            depth: 0,
        });
        assert!(
            matches!(compiler.advance().unwrap(), CompilationStep::Document(request) if request.location() == "dir/first.sch")
        );
    }

    #[test]
    fn cached_source_is_not_charged_again_for_identical_role_and_depth() {
        let main = Document::parse(StringEventReader::from_str("<schema/>")).unwrap();
        let mut compiler =
            SchematronCompiler::from_document(main, &SchematronOptions::new()).unwrap();
        let loaded =
            Document::parse(StringEventReader::from_str("<schema><pattern/></schema>")).unwrap();
        compiler
            .loaded
            .insert("shared.sch".into(), Arc::new(loaded));
        compiler.pending = vec![
            super::Reference {
                href: "next.sch".into(),
                base_uri: None,
                kind: super::ReferenceKind::Include,
                depth: 0,
            },
            super::Reference {
                href: "shared.sch".into(),
                base_uri: None,
                kind: super::ReferenceKind::Include,
                depth: 0,
            },
            super::Reference {
                href: "shared.sch".into(),
                base_uri: None,
                kind: super::ReferenceKind::Include,
                depth: 0,
            },
        ];
        compiler.budget = super::super::expansion_budget::ExpansionBudget::with_work_allowance(2);
        assert!(
            matches!(compiler.advance().unwrap(), CompilationStep::Document(request) if request.location() == "next.sch")
        );
    }

    #[test]
    fn reference_depth_error_reports_the_rejected_location() {
        let main = Document::parse(StringEventReader::from_str("<schema/>")).unwrap();
        let mut compiler =
            SchematronCompiler::from_document(main, &SchematronOptions::new()).unwrap();
        compiler.pending.push(super::Reference {
            href: "rejected.sch".into(),
            base_uri: None,
            kind: super::ReferenceKind::Include,
            depth: super::MAX_INCLUDE_DEPTH,
        });
        assert!(
            matches!(compiler.advance(), Err(super::CompilationError::ResourceLimit {
            resource: super::super::CompilationResource::ReferenceDepth,
            limit: super::MAX_INCLUDE_DEPTH,
            location: Some(location),
        }) if location == "rejected.sch")
        );
    }

    #[test]
    #[expect(
        clippy::panic,
        reason = "an unexpected compilation phase fails the test"
    )]
    fn referenced_source_discovery_preserves_expansion_budget_errors() {
        for exhausted in [false, true] {
            let main = Document::parse(StringEventReader::from_str(
                "<schema><include href='included.sch'/></schema>",
            ))
            .unwrap();
            let compiler =
                SchematronCompiler::from_document(main, &SchematronOptions::new()).unwrap();
            if exhausted {
                while compiler.budget.charge(0).is_ok() {}
            }
            let CompilationStep::Document(request) = compiler.advance().unwrap() else {
                panic!("the referenced schema must be requested");
            };
            assert_eq!(request.location(), "included.sch");
            let included = Document::parse(StringEventReader::from_str(
                "<schema><pattern><rule context='root'>\
                 <assert test='true()'>ok</assert></rule></pattern></schema>",
            ))
            .unwrap();
            let result = request.provide(included);
            if exhausted {
                assert!(matches!(
                    result,
                    Err(super::CompilationError::ResourceLimit {
                        resource: super::super::CompilationResource::ExpansionWork,
                        limit: super::super::expansion_budget::MAX_EXPANSION_WORK,
                        location: None,
                    })
                ));
            } else {
                assert!(matches!(result.unwrap(), CompilationStep::Complete(_)));
            }
        }
    }

    #[test]
    fn debug_exposes_configured_limits_without_consuming_the_compiler() {
        let document = Document::parse(StringEventReader::from_str(
            "<schema xmlns='http://purl.oclc.org/dsdl/schematron'><pattern>\
             <rule context='root'><assert test='true()'>ok</assert></rule>\
             </pattern></schema>",
        ))
        .unwrap();
        let options = SchematronOptions::new()
            .with_max_main_document_serialized_bytes(800)
            .with_max_referenced_serialized_bytes(500)
            .with_max_referenced_documents(2);
        let compiler = SchematronCompiler::from_document(document, &options).unwrap();
        let debug = format!("{compiler:?}");
        for expected in [
            "SchematronCompiler",
            "max_size: 800",
            "max_referenced_serialized_bytes: 500",
            "max_referenced_documents: 2",
            "loaded_resources: 0",
        ] {
            assert!(debug.contains(expected), "{debug}");
        }
        assert!(matches!(
            compiler.advance().unwrap(),
            CompilationStep::Complete(_)
        ));
    }
}

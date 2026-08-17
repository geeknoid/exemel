use alloc::boxed::Box;
use alloc::vec;

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::CompilationStep;
use crate::dom::{NavigatorExt, NodeHandle};
use crate::schema_loading::node_base_uri;
use crate::xslt::helpers::{XSL_NS, count_pattern_alternatives, resolve_href};
use crate::xslt::stylesheet_document::{OwnedNavigator, StylesheetDocument};
use crate::xslt::template::Template;
use crate::xslt::{CompilationError, CompilationResource, Stylesheet, StylesheetOptions};
use crate::{DocumentRequest, Error, Position};
use alloc::format;
use core::result;

type Result<T> = result::Result<T, CompilationError>;

struct Frame {
    children: vec::IntoIter<NodeHandle>,
    seen_non_import: bool,
    body: Vec<NodeHandle>,
    low: i32,
    separate_precedence: bool,
}

struct PendingModule {
    location: String,
    is_import: bool,
}

pub(super) struct StylesheetCompiler {
    doc: StylesheetDocument,
    source: OwnedNavigator,
    options: StylesheetOptions,
    frames: Vec<Frame>,
    pending: Option<PendingModule>,
    loads: usize,
    next_precedence: i32,
}

impl StylesheetCompiler {
    pub(super) fn new(source: OwnedNavigator, options: StylesheetOptions) -> Result<Self> {
        Self::with_base_uri(source, options, None)
    }

    pub(super) fn with_base_uri(
        source: OwnedNavigator,
        options: StylesheetOptions,
        base_uri: Option<&str>,
    ) -> Result<Self> {
        let doc = StylesheetDocument::with_base_uri(Arc::clone(&source), &options, base_uri)
            .map_err(|error| match base_uri {
                Some(location) => error.at(location.into()),
                None => error,
            })?;
        let mut compiler = Self {
            doc,
            source,
            options,
            frames: Vec::new(),
            pending: None,
            loads: 0,
            next_precedence: 1,
        };
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "StylesheetCompiler::with_base_uri constructs frames as a new empty Vec immediately before push_frame(0,true). push_frame has exactly one Err branch, frames.len()>64, impossible for that initial call. The remaining Vec allocation/push paths do not return Err; ordinary allocator failure is not converted into this Result. Therefore this constructor call always returns Ok and replacing error propagation with panic-on-Err preserves all reachable results and work.")]
        compiler.push_frame(0, true)?;
        Ok(compiler)
    }

    pub(super) fn location(&self) -> &str {
        &self
            .pending
            .as_ref()
            .expect("pending stylesheet module")
            .location
    }

    pub(super) fn answer(
        mut self,
        source: Option<OwnedNavigator>,
    ) -> Result<CompilationStep<Stylesheet, CompilationError>> {
        let pending = self.pending.take().expect("pending stylesheet module");
        let source = source.ok_or_else(|| CompilationError::Loading {
            location: Some(pending.location.clone()),
            error: Error::well_formedness(Position::START).with_context(format!(
                "xsl:import/include target could not be retrieved: {}",
                pending.location
            )),
        })?;
        let location = pending.location.clone();
        let module = self
            .doc
            .add_module(source, pending.location, &self.options, true)
            .map_err(|error| error.at(location.clone()))?;
        self.push_frame(module, pending.is_import)
            .map_err(|error| error.at(location))?;
        self.advance()
    }

    pub(super) fn advance(mut self) -> Result<CompilationStep<Stylesheet, CompilationError>> {
        while let Some(frame) = self.frames.last_mut() {
            let Some(child) = frame.children.next() else {
                let frame = self.frames.pop().expect("active stylesheet module");
                if frame.separate_precedence {
                    let precedence = self.next_precedence;
                    self.next_precedence =
                        precedence
                            .checked_add(1)
                            .ok_or(CompilationError::ResourceLimit {
                                resource: CompilationResource::ImportPrecedence,
                                limit: i32::MAX as usize,
                                location: None,
                            })?;
                    self.doc.finish_level(frame.body, precedence, frame.low);
                } else {
                    self.frames
                        .last_mut()
                        .expect("including stylesheet module")
                        .body
                        .extend(frame.body);
                }
                continue;
            };
            let child_ref = crate::dom::NodeRef::new(&self.doc, child);
            let is_xsl = child_ref.namespace_uri() == Some(XSL_NS);
            let is_import = is_xsl && child_ref.local_name() == Some("import");
            if !(is_import || is_xsl && child_ref.local_name() == Some("include")) {
                frame.seen_non_import = true;
                frame.body.push(child);
                continue;
            }
            let href = child_ref
                .stylesheet_attribute("href")
                .filter(|href| !href.trim_ascii().is_empty())
                .ok_or_else(|| {
                    CompilationError::stylesheet(
                        Error::well_formedness(Position::START)
                            .with_context("xsl:import/include requires a non-empty href"),
                    )
                    .at(child_ref.stylesheet_module_href().into())
                })?;
            if is_import && frame.seen_non_import {
                return Err(CompilationError::stylesheet(
                    Error::well_formedness(Position::START)
                        .with_context("xsl:import must precede all other top-level elements"),
                )
                .at(child_ref.stylesheet_module_href().into()));
            }
            frame.seen_non_import |= !is_import;
            let base_uri = node_base_uri(
                child_ref,
                Some(child_ref.stylesheet_module_href()).filter(|href| !href.is_empty()),
            );
            let location = resolve_href(base_uri.as_deref().unwrap_or_default(), href);
            crate::uri::check_request_location(&location, base_uri.as_deref()).map_err(
                |error| {
                    CompilationError::stylesheet(error)
                        .at(child_ref.stylesheet_module_href().into())
                },
            )?;
            if self.loads >= self.options.max_stylesheet_requests {
                return Err(CompilationError::ResourceLimit {
                    resource: CompilationResource::StylesheetRequests,
                    limit: self.options.max_stylesheet_requests,
                    location: Some(location),
                });
            }
            self.loads += 1;
            self.pending = Some(PendingModule {
                location,
                is_import,
            });
            return Ok(CompilationStep::Document(
                DocumentRequest::<_, _>::new(
                    self.location().into(),
                    Box::new(move |answer| match answer {
                        Ok(doc) => self.answer(doc),
                        Err(error) => Err(CompilationError::Loading {
                            location: Some(self.location().into()),
                            error,
                        }),
                    }),
                )
                .with_base_uri(base_uri),
            ));
        }
        charge_template_alternatives(&self.doc, self.options.max_stylesheet_tree_bytes)?;
        let location = self.doc.module_location("").unwrap_or_default().into();
        Stylesheet::from_document(self.doc, self.source)
            .map(CompilationStep::Complete)
            .map_err(|error| CompilationError::stylesheet(error).at(location))
    }

    fn push_frame(&mut self, module: usize, separate_precedence: bool) -> Result<()> {
        if self.frames.len() > 64 {
            return Err(CompilationError::ResourceLimit {
                resource: CompilationResource::ReferenceDepth,
                limit: 65,
                location: None,
            });
        }
        // Frames must own their cursors so later module loads can mutate the document.
        let children = Vec::from_iter(
            self.doc
                .node(self.doc.module_root(module))
                .expect("retained source position")
                .child_elements()
                .map(|element| element.as_node().handle()),
        );
        self.frames.push(Frame {
            children: children.into_iter(),
            seen_non_import: false,
            body: Vec::new(),
            low: self.next_precedence,
            separate_precedence,
        });
        Ok(())
    }
}

/// Charge every `xsl:template` match alternative, before deduplication, as one compiled template.
/// The charges share the tree-byte limit but not its running total, so tree accounting is unchanged.
fn charge_template_alternatives(doc: &StylesheetDocument, limit: usize) -> Result<()> {
    let mut charged = 0usize;
    for declaration in doc.declarations() {
        if declaration.namespace_uri() != Some(XSL_NS)
            || declaration.local_name() != Some("template")
        {
            continue;
        }
        let Some(pattern) = declaration.stylesheet_attribute("match") else {
            continue;
        };
        charged = count_pattern_alternatives(pattern)
            .checked_mul(size_of::<Template>())
            .and_then(|units| charged.checked_add(units))
            .filter(|&units| units <= limit)
            .ok_or_else(|| CompilationError::ResourceLimit {
                resource: CompilationResource::StylesheetTreeBytes,
                limit,
                location: Some(declaration.stylesheet_module_href().into())
                    .filter(|href: &String| !href.is_empty()),
            })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, clippy::panic, reason = "test assertions")]

    use super::{CompilationError, StylesheetCompiler, StylesheetOptions};
    use crate::dom::{Document, NodeRef};
    use alloc::format;
    use alloc::string::String;
    use alloc::sync::Arc;
    use core::fmt::Write as _;

    fn compiler(body: &str) -> StylesheetCompiler {
        compiler_at(body, None)
    }

    fn compiler_at(body: &str, base_uri: Option<&str>) -> StylesheetCompiler {
        let source = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            &format!(r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:e="urn:extension" version="1.0">{body}</xsl:stylesheet>"#),
        )).unwrap();
        StylesheetCompiler::with_base_uri(Arc::new(source), StylesheetOptions::new(), base_uri)
            .unwrap()
    }

    #[test]
    fn request_options_roundtrip_into_real_compiler_admission() {
        let original = StylesheetOptions::new().with_max_stylesheet_requests(2);
        let copied = StylesheetOptions::new()
            .with_max_stylesheet_requests(original.max_stylesheet_requests());
        let mut compiler = compiler("<xsl:include href='one'/><xsl:include href='two'/>");
        compiler.options = copied;
        let mut step = compiler.advance().unwrap();
        for expected in ["one", "two"] {
            let crate::CompilationStep::Document(request) = step else {
                panic!("both requests must survive the options roundtrip");
            };
            assert_eq!(request.location(), expected);
            let module = Document::parse(crate::stream::adapters::StringEventReader::from_str(
                "<xsl:stylesheet xmlns:xsl='http://www.w3.org/1999/XSL/Transform' version='1.0'/>",
            ))
            .unwrap();
            step = request.provide(module).unwrap();
        }
        assert!(matches!(step, crate::CompilationStep::Complete(_)));
    }

    #[test]
    fn dec10_default_compilation_rejects_the_257th_module_request() {
        let body = "<xsl:include href='part.xsl'/>".repeat(257);
        let mut step = compiler(&body).advance().unwrap();
        for index in 0..256 {
            let crate::CompilationStep::Document(request) = step else {
                panic!("request {index} must be admitted");
            };
            let module = Document::parse(crate::stream::adapters::StringEventReader::from_str(
                r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="1.0"/>"#,
            )).unwrap();
            if index < 255 {
                step = request.provide(module).unwrap();
            } else {
                let Err(CompilationError::ResourceLimit {
                    resource,
                    limit,
                    location,
                }) = request.provide(module)
                else {
                    panic!("request 257 must fail after exactly 256 successful answers");
                };
                assert_eq!(
                    resource,
                    crate::xslt::CompilationResource::StylesheetRequests
                );
                assert_eq!(limit, 256);
                assert_eq!(location.as_deref(), Some("part.xsl"));
                return;
            }
        }
        unreachable!("the last answer must reject the next request");
    }

    #[test]
    fn dec10_template_retention_errors_keep_nonempty_module_locations_and_skip_prior_declarations()
    {
        for location in [None, Some("https://example.test/limits.xsl")] {
            let source = Document::parse(crate::stream::adapters::StringEventReader::from_str(
                r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="1.0"><xsl:param name="p"/><xsl:template match="a|b"/></xsl:stylesheet>"#
            )).unwrap();
            let mut document = super::StylesheetDocument::with_base_uri(
                Arc::new(source),
                &StylesheetOptions::new(),
                location,
            )
            .unwrap();
            let declarations = document
                .root()
                .child_elements()
                .next()
                .unwrap()
                .as_node()
                .children()
                .map(NodeRef::handle)
                .collect();
            document.finish_level(declarations, 0, 0);
            let limit = 2 * size_of::<super::Template>() - 1;
            let Err(CompilationError::ResourceLimit {
                resource,
                limit: reported_limit,
                location: reported_location,
            }) = super::charge_template_alternatives(&document, limit)
            else {
                panic!("the later template must exceed the alternative-retention allowance");
            };
            assert_eq!(
                resource,
                crate::xslt::CompilationResource::StylesheetTreeBytes
            );
            assert_eq!(reported_limit, limit);
            assert_eq!(reported_location.as_deref(), location);
        }
    }

    #[test]
    fn processing_dec11_named_only_template_does_not_end_retention_charging() {
        let mut document =
            super::StylesheetDocument::parse(crate::stream::adapters::StringEventReader::from_str(
                r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="1.0"><xsl:template name="named"/><xsl:template match="a|b"/></xsl:stylesheet>"#,
            ))
            .unwrap();
        let declarations = document
            .root()
            .child_elements()
            .next()
            .unwrap()
            .as_node()
            .children()
            .map(NodeRef::handle)
            .collect();
        document.finish_level(declarations, 0, 0);
        let required = 2 * size_of::<super::Template>();
        super::charge_template_alternatives(&document, required).unwrap();
        assert!(matches!(
            super::charge_template_alternatives(&document, required - 1),
            Err(CompilationError::ResourceLimit {
                resource: crate::xslt::CompilationResource::StylesheetTreeBytes,
                ..
            })
        ));
    }

    #[test]
    fn interrupted_campaign_template_charges_ignore_foreign_names_and_non_template_matches() {
        let mut document =
            super::StylesheetDocument::parse(crate::stream::adapters::StringEventReader::from_str(
                r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
                xmlns:e="urn:e" version="2.0"><xsl:param name="p" match="a|b"/>
                <e:template match="a|b"/><xsl:template match="a|b"/></xsl:stylesheet>"#,
            ))
            .unwrap();
        let declarations = document
            .root()
            .child_elements()
            .next()
            .unwrap()
            .as_node()
            .children()
            .map(NodeRef::handle)
            .collect();
        document.finish_level(declarations, 0, 0);
        let required = 2 * size_of::<super::Template>();
        super::charge_template_alternatives(&document, required).unwrap();
        assert!(matches!(
            super::charge_template_alternatives(&document, required - 1),
            Err(CompilationError::ResourceLimit {
                resource: crate::xslt::CompilationResource::StylesheetTreeBytes,
                ..
            })
        ));
    }

    #[test]
    fn interrupted_campaign_default_compilation_admits_the_last_documented_module_request() {
        let mut body = String::new();
        for index in 0..256 {
            write!(&mut body, "<xsl:include href='part-{index}.xsl'/>").unwrap();
        }
        let mut step = compiler(&body).advance().unwrap();
        for _ in 0..256 {
            let crate::CompilationStep::Document(request) = step else {
                unreachable!("each distinct include must request its module");
            };
            let module = Document::parse(crate::stream::adapters::StringEventReader::from_str(
                r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="1.0"/>"#,
            ))
            .unwrap();
            step = request.provide(module).unwrap();
        }
        assert!(matches!(step, crate::CompilationStep::Complete(_)));
    }

    #[test]
    fn final_stylesheet_errors_retain_the_principal_module_location() {
        let location = "https://example.test/invalid-expression.xsl";
        let late = compiler_at(
            "<xsl:template match='/'><xsl:value-of select='('/></xsl:template>",
            Some(location),
        );
        let Err(CompilationError::Stylesheet {
            error,
            location: reported,
        }) = late.advance()
        else {
            panic!("invalid prepared XPath must return its principal-module diagnostic");
        };
        assert_eq!(reported.as_deref(), Some(location));
        assert_eq!(error.category(), crate::ErrorCategory::InvalidInput);
        assert!(error.context().is_some());
        assert!(matches!(
            compiler_at(
                "<xsl:template match='/'><xsl:value-of select='1'/></xsl:template>",
                Some(location)
            )
            .advance(),
            Ok(crate::CompilationStep::Complete(_))
        ));
    }

    #[test]
    fn import_precedence_reports_overflow_only_after_the_last_available_level() {
        let mut last = compiler("<xsl:template match='/'/>");
        last.next_precedence = i32::MAX - 1;
        assert!(matches!(
            last.advance().unwrap(),
            crate::CompilationStep::Complete(_)
        ));
        let mut overflowing = compiler("<xsl:template match='/'/>");
        overflowing.next_precedence = i32::MAX;
        let Err(CompilationError::ResourceLimit {
            resource,
            limit,
            location,
        }) = overflowing.advance()
        else {
            panic!("overflow must return the import precedence resource error");
        };
        assert_eq!(resource, crate::xslt::CompilationResource::ImportPrecedence);
        assert_eq!(limit, usize::try_from(i32::MAX).unwrap());
        assert_eq!(location, None);
    }

    #[test]
    fn includes_close_the_import_prefix_and_foreign_names_do_not_load() {
        let including = compiler("<xsl:include href='included.xsl'/><xsl:import href='late.xsl'/>");
        let crate::CompilationStep::Document(request) = including.advance().unwrap() else {
            panic!("include must request its module");
        };
        let source = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="1.0"/>"#,
        ))
        .unwrap();
        let Err(CompilationError::Stylesheet { error, .. }) = request.provide(source) else {
            panic!("an import after an include must be rejected");
        };
        assert_eq!(
            error.context(),
            Some("xsl:import must precede all other top-level elements")
        );
        for local in ["import", "include"] {
            let result = compiler(&format!(
                "<e:{local} href='never.xsl'/><xsl:template match='/'/>"
            ))
            .advance();
            assert!(
                matches!(result, Ok(crate::CompilationStep::Complete(_))),
                "{local}"
            );
        }
    }

    #[test]
    fn initial_stylesheet_errors_retain_the_configured_module_location() {
        let mut original = None;
        for base_uri in [None, Some("https://example.test/invalid.xsl")] {
            let result = StylesheetCompiler::with_base_uri(
                Arc::new(Document::new().unwrap()),
                StylesheetOptions::new(),
                base_uri,
            );
            let Err(CompilationError::Stylesheet { location, error }) = result else {
                panic!("an empty stylesheet must fail with its original stylesheet diagnostic")
            };
            assert_eq!(location.as_deref(), base_uri);
            if let Some(original) = &original {
                assert_eq!(&error, original);
            } else {
                original = Some(error);
            }
        }
    }
}

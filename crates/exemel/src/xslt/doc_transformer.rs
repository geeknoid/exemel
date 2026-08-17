//! Caller-driven stylesheet transformation from a borrowed document navigator.

use crate::dom::LegacyNavigator;
use alloc::borrow::Cow;
use alloc::boxed::Box;
use alloc::sync::Arc;
use bytesbuf::mem::Memory;
use core::cmp::Ordering;
use core::fmt;
use core::iter::FusedIterator;
use core::pin::Pin;
use core::task::{Context, Poll, Waker};

use crate::document_request::{DocumentAnswer, DocumentContinuation};
use crate::dom::{Document, Navigator, NodeHandle, NodeSource};
use crate::xslt::document_exchange::{DocumentExchange, SharedExchange, deliver_output};
use crate::xslt::transform::{ContentFrames, FrameProgress, Workspace};
use crate::xslt::vars::Vars;
use crate::xslt::{OutputFormat, Stylesheet, TransformationItem, TransformationOptions};
use crate::{
    Atom, Declaration, DocumentRequest, Error, ExpandedName, Interner, LockCell, NodeKind,
    Position, QName, Result,
};
use alloc::format;
use core::result;

type TransformationFuture<'a> = Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>>;

pub(in crate::xslt) struct NavigatorSource<'a, S: Navigator + ?Sized>(pub(in crate::xslt) &'a S);

impl<S: Navigator + ?Sized> crate::dom::NodeStorage for NavigatorSource<'_, S> {
    fn local_len(&self) -> usize {
        self.0.storage_len()
    }
    fn local_resolve(
        &self,
        handle: NodeHandle,
    ) -> result::Result<usize, crate::dom::NodeAccessError> {
        self.0.storage_resolve(handle)
    }
    fn local_handle(&self, position: usize) -> NodeHandle {
        self.0.storage_handle(position)
    }

    fn local_root(&self) -> usize {
        self.0.storage_root()
    }
    fn local_entity_origin(&self, node: usize) -> Option<&str> {
        self.0.storage_entity_origin(node)
    }
    fn local_base_uri(&self) -> Option<&str> {
        self.0.base_uri()
    }
    fn local_declaration(&self) -> Option<&Declaration> {
        self.0.declaration()
    }
    fn local_doctype_info(&self, c: usize) -> Option<(&str, Option<&str>, Option<&str>)> {
        self.0.storage_doctype_info(c)
    }
    fn local_is_unparsed_entity(&self, name: &str) -> bool {
        self.0.is_unparsed_entity(name)
    }
    fn local_unparsed_entity_uri(&self, name: &str) -> Option<&str> {
        self.0.unparsed_entity_uri(name)
    }
    fn local_for_each_unparsed_entity(&self, visit: &mut dyn FnMut(&str, &str)) {
        self.0.for_each_unparsed_entity(visit);
    }
    fn local_for_each_declared_id_attribute(&self, visit: &mut dyn FnMut(ExpandedName)) {
        self.0.raw_for_each_declared_id_attribute(visit);
    }
    fn local_for_each_scoped_id_attribute(&self, visit: &mut dyn FnMut(Atom, Atom)) {
        self.0.storage_for_each_scoped_id_attribute(visit);
    }
    fn local_kind(&self, c: usize) -> NodeKind {
        self.0.storage_kind(c)
    }
    fn local_parent(&self, c: usize) -> Option<usize> {
        self.0.storage_parent(c)
    }
    fn local_first_child(&self, c: usize) -> Option<usize> {
        self.0.storage_first_child(c)
    }
    fn local_next_sibling(&self, c: usize) -> Option<usize> {
        self.0.storage_next_sibling(c)
    }
    fn local_prev_sibling(&self, c: usize) -> Option<usize> {
        self.0.storage_prev_sibling(c)
    }
    fn local_first_attribute(&self, c: usize) -> Option<usize> {
        self.0.storage_first_attribute(c)
    }
    fn local_next_attribute(&self, c: usize) -> Option<usize> {
        self.0.storage_next_attribute(c)
    }
    fn local_first_namespace(&self, c: usize) -> Option<usize> {
        self.0.storage_first_namespace(c)
    }
    fn local_next_namespace(&self, c: usize) -> Option<usize> {
        self.0.storage_next_namespace(c)
    }
    fn local_namespace_axis_nodes(&self, c: usize) -> Option<crate::dom::SourceNodes<'_>> {
        self.0.storage_namespace_axis_nodes(c)
    }
    #[cfg(test)]
    fn local_same_node(&self, a: usize, b: usize) -> bool {
        self.0.storage_same_node(a, b)
    }
    fn local_document_order(&self, a: usize, b: usize) -> Ordering {
        self.0.storage_document_order(a, b)
    }
    fn local_expanded_name(&self, c: usize) -> Option<ExpandedName> {
        self.0.storage_expanded_name(c)
    }
    fn local_qname(&self, c: usize) -> Option<QName> {
        self.0.storage_qname(c)
    }
    fn local_string_value(&self, c: usize) -> Cow<'_, str> {
        self.0.storage_string_value(c)
    }
    fn local_interner(&self) -> &Interner {
        self.0.interner()
    }
    fn local_pi_target(&self, c: usize) -> Option<&str> {
        self.0.storage_pi_target(c)
    }
    fn local_namespace_node_name(&self, c: usize) -> Option<&str> {
        self.0.storage_namespace_node_name(c)
    }
    fn local_namespace_binding(&self, c: usize) -> Option<(Option<Atom>, Atom)> {
        self.0.storage_namespace_binding(c)
    }
    fn local_element_by_id(&self, id: &str) -> Option<usize> {
        self.0.storage_element_by_id(id)
    }
    fn local_element_by_id_in(&self, context: usize, id: &str) -> Option<usize> {
        self.0.storage_element_by_id_in(context, id)
    }
    fn local_has_element_name_index(&self) -> bool {
        self.0.has_element_name_index()
    }
    #[cfg(any(test, feature = "xpath"))]
    fn local_descendant_elements_named(
        &self,
        c: usize,
        name: Atom,
        include_self: bool,
    ) -> Option<crate::dom::SourceNodes<'_>> {
        self.0
            .storage_descendant_elements_named(c, name, include_self)
    }
    #[cfg(any(test, feature = "xpath"))]
    fn local_sort_document_order(&self, handles: &mut [NodeHandle]) -> bool {
        self.0.storage_sort_document_order(handles)
    }

    fn local_validate_handles(
        &self,
        handles: &[NodeHandle],
    ) -> result::Result<(), crate::dom::NodeAccessError> {
        self.0.storage_validate_handles(handles)
    }
}

/// The iterator of one transformation of a document by a [`Stylesheet`].
///
/// Create a transformer with [`Stylesheet::transform`] or [`Stylesheet::transform_with_options`].
/// Each call to [`next`](Iterator::next) runs templates until an output chunk, a message, or a
/// document request is ready. The transformer does not copy or change the source document. Other
/// documents and intermediate XSLT values need their own memory. The transformer does not collect
/// the complete result.
///
/// Output chunks own their memory, so you can keep them after the transformer is gone. A chunk
/// can contain several slices. If a write takes only part of a chunk, advance the chunk by the
/// number of bytes written. Messages are owned strings and are not part of the output. The
/// transformer does not keep them. A terminating message comes before its error. The items that
/// came before an error stay valid.
///
/// An [`OutputFormat`] in the options replaces the `xsl:output` method. Without either, the
/// engine writes HTML when the first element is `html` in any letter case without a namespace,
/// and only whitespace comes before it. Otherwise, it writes XML. The engine holds back leading whitespace, comments,
/// and processing instructions until it makes this choice.
///
/// # Document requests
///
/// Answer each document request before the next call to `next`. The transformer never loads a
/// document or does other I/O by itself. A request owns its pending answer, not the source
/// document, so you can hold it across an `.await`. The iterator is `Send`, and its requests are
/// `Send + Sync`.
///
/// These rules apply to errors and answers:
///
/// - If you drop a request, it stays unanswered, and the next call to `next` returns an error.
/// - An iterator gives an error once, and then only `None`.
/// - An answer to a request after the iterator fails or is dropped returns a cancellation error.
/// - [`DocumentRequest::fail`](crate::compile::DocumentRequest::fail) returns your error at once
///   and keeps it for the next call to `next`.
///
/// # Examples
///
/// ```
/// use exemel::dom::Document;
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::xslt::{Stylesheet, TransformationItem};
///
/// let stylesheet = Stylesheet::compile(Document::parse(StringEventReader::from_str(r#"
///     <xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
///       <xsl:output method="xml" omit-xml-declaration="yes"/>
///       <xsl:template match="/"><out><xsl:value-of select="document('lookup.xml')/label"/></out></xsl:template>
///     </xsl:stylesheet>"#))?)?
/// .into_result()?;
/// let doc = Document::parse(StringEventReader::from_str("<r/>"))?;
/// let memory = bytesbuf::mem::GlobalPool::new();
/// let mut output = Vec::new();
/// for item in stylesheet.transform(&doc, &memory) {
///     match item? {
///         TransformationItem::Message(_) => {}
///         TransformationItem::Document(request) => match request.location() {
///             "lookup.xml" => {
///                 let lookup = Document::parse(StringEventReader::from_str("<label>hello</label>"))?;
///                 request.provide(lookup)?;
///             }
///             _ => request.unavailable()?,
///         },
///         TransformationItem::Output(chunk) => output.extend(chunk.to_vec()),
///     }
/// }
/// assert_eq!(output, b"<out>hello</out>");
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// If you drop a request without an answer, the transformation stops with an error:
///
/// ```
/// use exemel::dom::Document;
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::xslt::{Stylesheet, TransformationItem};
///
/// let stylesheet = Stylesheet::compile(Document::parse(StringEventReader::from_str(r#"
///     <xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
///       <xsl:template match="/"><xsl:copy-of select="document('missing.xml')"/></xsl:template>
///     </xsl:stylesheet>"#))?)?
/// .into_result()?;
/// let doc = Document::parse(StringEventReader::from_str("<r/>"))?;
/// let memory = bytesbuf::mem::GlobalPool::new();
/// let mut transform = stylesheet.transform(&doc, &memory);
///
/// let request = loop {
///     if let TransformationItem::Document(request) = transform.next().ok_or("no request")?? {
///         break request;
///     }
/// };
/// drop(request);
/// assert!(transform.next().ok_or("no error")?.is_err());
/// assert!(transform.next().is_none());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[must_use = "exhaust the iterator to complete transformation and deliver all output"]
pub struct DocTransformer<'a, S: ?Sized = Document> {
    stylesheet: &'a Stylesheet,
    source: &'a S,
    options: Option<TransformationOptions<'a>>,
    output_format: Option<OutputFormat>,
    memory: Option<&'a (dyn Memory + Sync)>,
    future: Option<TransformationFuture<'a>>,
    documents: SharedExchange,
    started: bool,
    finished: bool,
    failed: bool,
}

impl<S: ?Sized> fmt::Debug for DocTransformer<'_, S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DocTransformer")
            .field("started", &self.started)
            .field("finished", &self.finished)
            .field("failed", &self.failed)
            .finish()
    }
}

impl<'a, S: Navigator + ?Sized> DocTransformer<'a, S> {
    /// Prepare a transformation with default options.
    pub(super) fn new(
        stylesheet: &'a Stylesheet,
        source: &'a S,
        memory: &'a (dyn Memory + Sync),
    ) -> Self {
        Self::with_memory(stylesheet, source, Some(memory))
    }

    fn with_memory(
        stylesheet: &'a Stylesheet,
        source: &'a S,
        memory: Option<&'a (dyn Memory + Sync)>,
    ) -> Self {
        Self {
            stylesheet,
            source,
            options: None,
            output_format: None,
            memory,
            future: None,
            documents: Arc::new(LockCell::new(DocumentExchange::default())),
            started: false,
            finished: false,
            failed: false,
        }
    }

    #[cfg(feature = "dsig-xslt")]
    pub(crate) fn for_signature(
        stylesheet: &'a Stylesheet,
        source: &'a S,
        options: &TransformationOptions<'a>,
    ) -> Self {
        // The private signature path collects into a Vec, also in alloc-only builds where
        // bytesbuf has no allocator-backed Memory provider. Public transforms always use Memory.
        let mut transformer = Self::with_memory(stylesheet, source, None);
        // #[gamma::skip(option.some_to_none, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
        transformer.options = Some(options.clone());
        transformer.output_format = options.output_format();
        transformer
    }

    /// Prepare a transformation with parameters, work limits, or an output format override.
    pub(super) fn with_options(
        stylesheet: &'a Stylesheet,
        source: &'a S,
        options: TransformationOptions<'a>,
        memory: &'a (dyn Memory + Sync),
    ) -> Self {
        Self::with_options_and_base_uri(stylesheet, source, options, None, memory)
    }

    fn with_options_and_base_uri(
        stylesheet: &'a Stylesheet,
        source: &'a S,
        options: TransformationOptions<'a>,
        base_uri: Option<&str>,
        memory: &'a (dyn Memory + Sync),
    ) -> Self {
        let mut transformer = Self::new(stylesheet, source, memory);
        transformer.output_format = options.output_format();
        transformer.options = Some(options);
        transformer.documents.borrow_mut().source_uri =
            base_uri.map(|base| crate::schema_loading::resolve_location(None, base));
        transformer
    }

    fn next_item(&mut self) -> Result<Option<TransformationItem>> {
        if let Some(location) = self.documents.borrow_mut().location.as_ref() {
            let error = Error::cancelled(Position::START).with_context(format!(
                "XSLT secondary document request unanswered or abandoned: {location}"
            ));
            return Err(error);
        }
        // #[gamma::skip(cond.always_true, tag = "outofmem", reason = "Reinitializing on every poll prevents the transformation future from progressing.")]
        if !self.started {
            // #[gamma::skip(stmt.delete_assign, literal.bool_flip, tag = "outofmem", reason = "The transformation must be initialized only once across polls.")]
            self.started = true;
            let options = self.options.take().unwrap_or_default();
            self.future = Some(stream_transform(
                self.stylesheet,
                self.source,
                options,
                self.output_format,
                Arc::clone(&self.documents),
                self.memory,
            ));
        }
        let progress = self
            .future
            .as_mut()
            .expect("next() stops calling next_item once finish or failure drops the future")
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()));
        let output = {
            let mut exchange = self.documents.borrow_mut();
            exchange.output.take()
        };
        if let Some(output) = output {
            return Ok(Some(output));
        }
        match progress {
            Poll::Ready(Ok(())) => {
                self.finished = true;
                self.future = None;
                Ok(None)
            }
            Poll::Ready(Err(error)) => Err(error),
            Poll::Pending => {
                let location = self.documents.borrow_mut().location.clone().expect(
                    "private XSLT transform future must publish output or a document request before suspending",
                );
                let documents = Arc::clone(&self.documents);
                let base_uri = self.documents.borrow_mut().base_uri.clone();
                Ok(Some(TransformationItem::Document(
                    DocumentRequest::<_, _, DocumentContinuation<'static, (), Error>>::new(
                        location,
                        Box::new(move |answer: DocumentAnswer| {
                            let mut documents = documents.borrow_mut();
                            if documents.cancelled {
                                return Err(Error::cancelled(Position::START).with_context(
                                    format!(
                                        "XSLT secondary document request cancelled: {}",
                                        documents.location.as_deref().unwrap_or_default()
                                    ),
                                ));
                            }
                            documents.location = None;
                            match answer {
                                Ok(doc) => {
                                    documents.answer = Some(Ok(doc));
                                    Ok(())
                                }
                                Err(error) => {
                                    documents.answer = Some(Err(error.clone()));
                                    Err(error)
                                }
                            }
                        }),
                    )
                    .with_base_uri(base_uri),
                )))
            }
        }
    }
}

impl<S: Navigator + ?Sized> Iterator for DocTransformer<'_, S> {
    type Item = Result<TransformationItem>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.finished || self.failed {
            return None;
        }
        match self.next_item() {
            Ok(item) => item.map(Ok),
            Err(error) => {
                self.failed = true;
                self.future = None;
                self.documents.borrow_mut().cancelled = true;
                Some(Err(error))
            }
        }
    }
}

impl<S: Navigator + ?Sized> FusedIterator for DocTransformer<'_, S> {}

impl<S: ?Sized> Drop for DocTransformer<'_, S> {
    fn drop(&mut self) {
        self.documents.borrow_mut().cancelled = true;
    }
}

fn stream_transform<'a, S: Navigator + ?Sized + 'a>(
    stylesheet: &'a Stylesheet,
    source: &'a S,
    options: TransformationOptions<'a>,
    output_format: Option<OutputFormat>,
    documents: SharedExchange,
    memory: Option<&'a (dyn Memory + Sync)>,
) -> TransformationFuture<'a> {
    Box::pin(async move {
        let (workspace, roots) = stylesheet.prepare_navigator_workspace(source, &options)?;
        let mut tx = stylesheet
            .prepare_transform(
                Workspace::Borrowed(Box::new(workspace)),
                &options,
                roots,
                Arc::clone(&documents),
            )
            .await?;
        if let Some(memory) = memory {
            tx.out
                .enable_chunked_output(output_format.map(Into::into), memory);
        } else {
            tx.out
                .enable_streaming_with_method(output_format.map(Into::into));
        }
        let mut frames = ContentFrames::new(Vars::new());
        let root = tx.workspace.root_handle();
        frames.apply_one(&mut tx, root, None, None, None)?;
        loop {
            if tx.out.stream_drain_due()
                && let Some(chunk) = tx.out.take_stream_view()?
            {
                #[cfg(test)]
                documents
                    .borrow_mut()
                    .record_buffered_bytes(tx.out.buffered_len());
                deliver_output(&documents, TransformationItem::Output(chunk)).await;
                #[cfg(test)]
                {
                    let error = documents.borrow_mut().deferred_key_error.take();
                    if let Some(error) = error {
                        *tx.key_error.borrow_mut() = Some(error);
                    }
                }
            } else if
            // #[gamma::skip(cond.always_false, tag = "timeout", reason = "A completed frame stack must terminate the execution loop.")]
            matches!(frames.step(&mut tx).await?, FrameProgress::Complete) {
                // #[gamma::skip(loop.break_to_continue, loop.delete_break, tag = "timeout", reason = "A completed frame stack must terminate the execution loop.")]
                break;
            }
        }
        if let Some(error) = tx.key_error.borrow_mut().take() {
            return Err(error);
        }
        tx.out.close_stream()?;
        while let Some(chunk) = tx.out.take_stream_view()? {
            deliver_output(&documents, TransformationItem::Output(chunk)).await;
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, clippy::panic, reason = "test code")]

    use super::*;
    use crate::stream::adapters::StringEventReader;
    use crate::writer::output_chunk::DEFAULT_OUTPUT_CHUNK_SIZE;
    use crate::xslt::test_support::collected::CollectTransform as _;
    use alloc::format;
    use alloc::string::ToString;
    use alloc::vec;
    use alloc::vec::Vec;
    use core::future;
    use std::sync::OnceLock;

    const OUTPUT_CHUNK: usize = DEFAULT_OUTPUT_CHUNK_SIZE.get();

    #[cfg(feature = "std")]
    #[test]
    fn interrupted_campaign_borrowed_driver_returns_workspace_identity_errors() {
        let sheet = crate::xslt::test_support::compile(
            "<xsl:stylesheet xmlns:xsl='http://www.w3.org/1999/XSL/Transform' version='1.0'><xsl:template match='/'/></xsl:stylesheet>",
        ).unwrap();
        let source = Document::new().unwrap();
        let mut driver = DocTransformer::with_memory(&sheet, &source, None);
        crate::dom::DocTag::with_identity_exhausted(|| {
            assert_eq!(
                driver.next().unwrap().unwrap_err().category(),
                crate::ErrorCategory::ResourceLimit
            );
        });
        assert!(driver.next().is_none());
    }

    #[test]
    fn interrupted_campaign_allocator_free_driver_honors_the_output_method_override() {
        let sheet = crate::xslt::test_support::compile(
            "<xsl:stylesheet xmlns:xsl='http://www.w3.org/1999/XSL/Transform' version='1.0'><xsl:output method='xml'/><xsl:template match='/'><out>value</out></xsl:template></xsl:stylesheet>",
        ).unwrap();
        let source = Document::new().unwrap();
        let mut driver = DocTransformer::with_memory(&sheet, &source, None);
        driver.options =
            Some(TransformationOptions::default().with_output_format(OutputFormat::Text));
        driver.output_format = Some(OutputFormat::Text);
        let mut output = Vec::new();
        for item in driver {
            let TransformationItem::Output(mut chunk) = item.unwrap() else {
                panic!("unexpected transform request");
            };
            chunk.consume_all_slices(|bytes| output.extend_from_slice(bytes));
        }
        assert_eq!(output, b"value");
    }

    #[test]
    fn interrupted_campaign_borrowed_name_indexes_keep_the_subtree_root_and_include_self() {
        let source =
            Document::parse(StringEventReader::from_str("<r><a><a/></a><a/></r>")).unwrap();
        let nav = NavigatorSource(&source);
        let root = source
            .cursor_first_child(source.root_handle().as_node())
            .unwrap();
        let outer = source.cursor_first_child(root).unwrap();
        let inner = source.cursor_first_child(outer).unwrap();
        let name = source.expanded_name(outer).unwrap().local;
        assert_eq!(
            nav.storage_descendant_elements_named(nav.storage_resolve(outer).unwrap(), name, true)
                .map(Iterator::collect::<Vec<_>>),
            Some(vec![
                nav.storage_resolve(outer).unwrap(),
                nav.storage_resolve(inner).unwrap(),
            ])
        );
    }

    #[test]
    fn interrupted_campaign_driver_completion_releases_the_future_and_updates_diagnostics() {
        let sheet = crate::xslt::test_support::compile(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:template match="/"><out/></xsl:template></xsl:stylesheet>"#,
        )
        .unwrap();
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let mut driver = sheet.transform(&source, memory());
        assert_eq!(
            format!("{driver:?}"),
            "DocTransformer { started: false, finished: false, failed: false }"
        );
        for item in driver.by_ref() {
            item.unwrap();
        }
        assert!(driver.future.is_none());
        assert_eq!(
            format!("{driver:?}"),
            "DocTransformer { started: true, finished: true, failed: false }"
        );
    }

    #[test]
    fn interrupted_campaign_borrowed_drivers_resolve_node_set_uris_against_the_source_base() {
        let sheet = crate::xslt::test_support::compile(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:output method="text"/><xsl:template match="/"><xsl:value-of select="document(/r/@href)"/></xsl:template></xsl:stylesheet>"#,
        )
        .unwrap();
        let source = Document::parse(StringEventReader::from_str("<r href='child.xml'/>")).unwrap();
        let mut driver = DocTransformer::with_options_and_base_uri(
            &sheet,
            &source,
            TransformationOptions::new(),
            Some("https://example.test/a/source.xml"),
            memory(),
        );
        let Some(Ok(TransformationItem::Document(request))) = driver.next() else {
            unreachable!("the first operation must request the secondary document");
        };
        assert_eq!(request.location(), "https://example.test/a/child.xml");
    }

    #[test]
    fn streaming_collector_rejects_real_document_requests_and_retains_prior_messages() {
        let sheet = crate::xslt::test_support::compile(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
          <xsl:output method="text"/>
          <xsl:template match="/">
            <xsl:message>before loading</xsl:message>
            <xsl:value-of select="document('other.xml')"/>
          </xsl:template>
        </xsl:stylesheet>"#,
        )
        .unwrap();
        let source = Document::parse(StringEventReader::from_str("<doc/>")).unwrap();
        let mut driver = sheet.transform(&source, memory());
        let mut collector =
            crate::xslt::transformation_collector::TransformationCollector::default();
        let failure = collector.extend(driver.by_ref()).unwrap_err();
        assert!(
            failure
                .to_string()
                .contains("streaming XSLT does not support document()")
        );
        let error = driver.next().unwrap().unwrap_err();
        assert_eq!(error, failure);
        assert!(driver.next().is_none());
        let failure = collector.finish(Err(failure)).unwrap_err();
        assert_eq!(failure.error(), &error);
        assert_eq!(failure.messages(), ["before loading"]);
    }

    #[test]
    #[should_panic(
        expected = "private XSLT transform future must publish output or a document request"
    )]
    fn audit_general_driver_rejects_unpublished_suspension() {
        let sheet = crate::xslt::test_support::compile(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:template match="/"/></xsl:stylesheet>"#,
    ).unwrap();
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let memory = bytesbuf::mem::GlobalPool::new();
        let mut driver = sheet.transform(&source, &memory);
        driver.started = true;
        driver.future = Some(Box::pin(future::pending()));
        let _ = driver.next();
    }

    #[test]
    fn borrowed_navigator_source_preserves_document_metadata_and_node_axes() {
        let source = Document::parse(StringEventReader::from_str(
            r#"<?xml version="1.0"?><!DOCTYPE r [
            <!ATTLIST p:item id ID #IMPLIED>
            <!NOTATION image SYSTEM "urn:image">
            <!ENTITY logo SYSTEM "urn:logo" NDATA image>
        ]><r xmlns:p="urn:p"><p:item id="one">text</p:item><?target data?><p:item id="two"/></r>"#,
        ))
        .unwrap();
        let nav = NavigatorSource(&source);
        let root = nav.root_handle();
        let doctype = nav.cursor_first_child(root).unwrap();
        let element = nav.cursor_next_sibling(doctype).unwrap();
        let item = nav.cursor_first_child(element).unwrap();
        let attr = nav.cursor_first_attribute(item).unwrap();
        let text = nav.cursor_first_child(item).unwrap();
        let pi = nav.cursor_next_sibling(item).unwrap();
        let second = nav.cursor_next_sibling(pi).unwrap();

        assert_eq!(nav.declaration(), source.declaration());
        assert_eq!(nav.doctype_info(doctype), source.doctype_info(doctype));
        assert_eq!(
            nav.is_unparsed_entity("logo"),
            source.is_unparsed_entity("logo")
        );
        assert_eq!(nav.unparsed_entity_uri("logo"), Some("urn:logo"));
        let mut entities = Vec::new();
        nav.for_each_unparsed_entity(&mut |name, uri| entities.push((name.into(), uri.into())));
        assert_eq!(entities, [("logo".to_string(), "urn:logo".to_string())]);
        assert_eq!(nav.cursor_parent(item), Some(element));
        assert_eq!(nav.cursor_next_sibling(pi), Some(second));
        assert_eq!(nav.cursor_prev_sibling(pi), Some(item));
        assert_eq!(
            nav.cursor_first_child(second),
            source.cursor_first_child(second)
        );
        assert_eq!(
            nav.cursor_next_attribute(attr),
            source.cursor_next_attribute(attr)
        );
        assert_eq!(
            nav.cursor_first_namespace(element),
            source.cursor_first_namespace(element)
        );
        assert_eq!(
            nav.cursor_namespace_axis_nodes(element),
            source.cursor_namespace_axis_nodes(element)
        );
        assert!(nav.same_node(item, item));
        assert_eq!(nav.document_order(item, second), Ordering::Less);
        assert_eq!(nav.kind(text), NodeKind::Text);
        assert_eq!(nav.string_value(item), "text");
        assert_eq!(nav.expanded_name(item), source.expanded_name(item));
        assert_eq!(nav.qname(item), source.qname(item));
        assert_eq!(nav.pi_target(pi), Some("target"));
        assert_eq!(
            nav.interner()
                .resolve(nav.expanded_name(item).unwrap().local),
            "item"
        );
        assert_eq!(
            nav.cursor_element_by_id("one"),
            source.cursor_element_by_id("one")
        );
        assert_eq!(
            nav.cursor_element_by_id_in(item, "one"),
            source.cursor_element_by_id_in(item, "one")
        );
        assert_eq!(
            nav.has_element_name_index(),
            source.has_element_name_index()
        );
        let name = source.expanded_name(item).unwrap().local;
        assert_eq!(
            nav.storage_descendant_elements_named(
                nav.storage_resolve(element).unwrap(),
                name,
                false
            )
            .map(Iterator::collect::<Vec<_>>),
            source
                .storage_descendant_elements_named(
                    source.storage_resolve(element).unwrap(),
                    name,
                    false
                )
                .map(Iterator::collect::<Vec<_>>)
        );
        let original = [second, item, attr, text, item, element];
        let mut expected = original;
        let accepted = source.storage_sort_document_order(&mut expected);
        let mut actual = original;
        assert_eq!(nav.storage_sort_document_order(&mut actual), accepted);
        assert_eq!(actual, expected);
        if accepted {
            assert_eq!(actual, [element, item, item, attr, text, second]);
        } else {
            assert_eq!(actual, original);
        }
    }

    #[test]
    fn borrowed_driver_requests_explicit_source_uri_but_preserves_empty_references() {
        let sheet = crate::xslt::test_support::compile(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
          <xsl:output method="text"/><xsl:template match="/">
            <xsl:value-of select="generate-id(document('', /)) = generate-id(/)"/><xsl:text>|</xsl:text>
            <xsl:value-of select="generate-id(document('https://example.test/source.xml')) = generate-id(/)"/>
            <xsl:text>|</xsl:text><xsl:value-of select="document('https://example.test/source.xml')/r/v"/>
          </xsl:template>
        </xsl:stylesheet>"#,
    )
    .unwrap();
        let source = Document::parse(StringEventReader::from_str("<r><v>value</v></r>")).unwrap();
        let options = TransformationOptions::new();
        for allow in [false, true] {
            let transformer = DocTransformer::with_options_and_base_uri(
                &sheet,
                &source,
                options.clone(),
                Some("https://example.test/source.xml"),
                memory(),
            );
            let mut output = Vec::new();
            let mut requests = 0;
            for item in transformer {
                match item.unwrap() {
                    TransformationItem::Output(mut chunk) => {
                        chunk.consume_all_slices(|slice| output.extend_from_slice(slice));
                    }
                    TransformationItem::Document(request) => {
                        requests += 1;
                        assert_eq!(request.location(), "https://example.test/source.xml");
                        if allow {
                            request
                                .provide(
                                    Document::parse(StringEventReader::from_str(
                                        "<r><v>caller</v></r>",
                                    ))
                                    .unwrap(),
                                )
                                .unwrap();
                        } else {
                            request.unavailable().unwrap();
                        }
                    }
                    TransformationItem::Message(message) => panic!("unexpected message: {message}"),
                }
            }
            assert_eq!(requests, 1);
            let expected: &[u8] = if allow {
                b"true|false|caller"
            } else {
                b"true|false|"
            };
            assert_eq!(output, expected);
        }
        assert_eq!(
            source.document_element().unwrap().as_node().string_value(),
            "value"
        );
    }

    #[test]
    fn borrowed_driver_releases_multi_megabyte_external_output_during_advance() {
        let secondary = format!("<r>{}</r>", "<n/>".repeat(2400));
        let resolver = |uri: &str| (uri == "other.xml").then(|| secondary.clone());
        let payload = "éx".repeat(400);
        let sheet = crate::xslt::test_support::compile(format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
                 <xsl:output method="xml" omit-xml-declaration="yes"/>
                 <xsl:template match="/"><out><xsl:for-each select="document('other.xml')/r/n"><xsl:text>{payload}</xsl:text></xsl:for-each></out></xsl:template>
               </xsl:stylesheet>"#
        ))
        .unwrap();
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let options = TransformationOptions::new().without_work_limit();
        let expected = sheet
            .collect_transform_with_documents(
                &Document::parse(StringEventReader::from_str("<r/>")).unwrap(),
                &options,
                &resolver,
            )
            .unwrap();
        let mut driver = sheet.transform_with_options(&source, options, memory());
        let mut output = Vec::new();
        let mut max_retained = 0;
        let mut yielded_before_complete = false;
        loop {
            match driver.next().transpose().unwrap() {
                Some(TransformationItem::Message(_)) => {}
                Some(TransformationItem::Output(mut chunk)) => {
                    assert!(!chunk.is_empty());
                    assert!(chunk.len() <= OUTPUT_CHUNK);
                    chunk.consume_all_slices(|slice| output.extend_from_slice(slice));
                }
                None => break,
                Some(TransformationItem::Document(request)) => {
                    match resolver(request.location()) {
                        Some(xml) => request
                            .provide(Document::parse(StringEventReader::from_str(&xml)).unwrap())
                            .unwrap(),
                        None => request.unavailable().unwrap(),
                    }
                    continue;
                }
            }
            max_retained = max_retained.max(driver.documents.borrow_mut().buffered_bytes);
            if !driver.finished {
                yielded_before_complete = true;
            }
        }
        assert!(yielded_before_complete);
        assert!(output.len() > 2_000_000);
        assert!(
            max_retained < OUTPUT_CHUNK,
            "retained {max_retained} result bytes"
        );
        assert_eq!(output, expected.output.as_bytes());
    }

    #[test]
    fn single_large_xpath_string_drains_before_completion() {
        let sheet = crate::xslt::test_support::compile(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
             <xsl:output method="xml" omit-xml-declaration="yes"/>
             <xsl:template match="/"><xsl:value-of select="/r"/></xsl:template>
           </xsl:stylesheet>"#,
        )
        .unwrap();
        let source = Document::parse(StringEventReader::from_str(
            &(format!("<r>{}</r>", "x".repeat(2_100_000))),
        ))
        .unwrap();
        let options = TransformationOptions::new().without_work_limit();
        let mut driver = sheet.transform_with_options(&source, options, memory());
        let mut output = Vec::new();
        let mut peak = 0;
        while let Some(TransformationItem::Output(mut chunk)) = driver.next().transpose().unwrap() {
            assert!(chunk.len() <= OUTPUT_CHUNK);
            chunk.consume_all_slices(|slice| output.extend_from_slice(slice));
            peak = peak.max(driver.documents.borrow_mut().buffered_bytes);
        }
        assert_eq!(output, "x".repeat(2_100_000).as_bytes());
        assert!(peak < OUTPUT_CHUNK, "retained {peak} serialized bytes");
    }

    #[test]
    fn large_stylesheet_text_drains_before_completion() {
        let sheet = crate::xslt::test_support::compile(format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
             <xsl:output method="xml" omit-xml-declaration="yes"/>
             <xsl:template match="/"><out>{}</out></xsl:template>
           </xsl:stylesheet>"#,
            "x".repeat(2_100_000)
        ))
        .unwrap();
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let options = TransformationOptions::new().without_work_limit();
        let expected = sheet
            .collect_transform_with_options(
                &Document::parse(StringEventReader::from_str("<r/>")).unwrap(),
                &options,
            )
            .unwrap();
        let mut driver = sheet.transform_with_options(&source, options, memory());
        let mut output = Vec::new();
        let mut peak = 0;
        while let Some(TransformationItem::Output(mut chunk)) = driver.next().transpose().unwrap() {
            assert!(chunk.len() <= OUTPUT_CHUNK);
            chunk.consume_all_slices(|slice| output.extend_from_slice(slice));
            peak = peak.max(driver.documents.borrow_mut().buffered_bytes);
        }
        assert!(output.len() > 2_000_000);
        assert!(peak < OUTPUT_CHUNK, "retained {peak} serialized bytes");
        assert_eq!(output, expected.output.as_bytes());
    }

    #[test]
    fn large_escaped_and_raw_values_preserve_serialization_and_backpressure() {
        let input = format!("{}é]]>é<&\r{}", "x".repeat(509), "é<&\r".repeat(250_000));
        let xml = format!(
            "<r><big>{}</big></r>",
            input
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
        );
        for output in [
            r#"<xsl:output method="xml" omit-xml-declaration="yes"/>"#,
            r#"<xsl:output method="xml" omit-xml-declaration="yes" cdata-section-elements="out"/>"#,
            r#"<xsl:output method="text"/>"#,
        ] {
            let sheet = crate::xslt::test_support::compile(format!(
                r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
                 {output}<xsl:template match="/"><out><xsl:value-of select="/r/big"/>
                 <xsl:text disable-output-escaping="yes">&lt;raw&gt;</xsl:text>
                 <xsl:copy-of select="/r/big/text()"/></out></xsl:template>
               </xsl:stylesheet>"#
            ))
            .unwrap();
            let options = TransformationOptions::new().without_work_limit();
            let expected = sheet
                .collect_transform_with_options(
                    &Document::parse(StringEventReader::from_str(&xml)).unwrap(),
                    &options,
                )
                .unwrap();
            let source = Document::parse(StringEventReader::from_str(&xml)).unwrap();
            let mut driver = sheet.transform_with_options(&source, options, memory());
            let mut actual = Vec::new();
            let mut peak = 0;
            while let Some(TransformationItem::Output(mut chunk)) =
                driver.next().transpose().unwrap()
            {
                assert!(chunk.len() <= OUTPUT_CHUNK);
                while !chunk.is_empty() {
                    let part = chunk.first_slice();
                    let count = part.len().min(3);
                    actual.extend_from_slice(&part[..count]);
                    chunk.advance(count);
                }
                peak = peak.max(driver.documents.borrow_mut().buffered_bytes);
            }
            assert!(actual.len() > 2_000_000);
            assert!(
                peak < OUTPUT_CHUNK,
                "{output}: retained {peak} result bytes"
            );
            assert_eq!(actual, expected.output.as_bytes(), "{output}");
        }
    }

    #[test]
    fn large_comment_and_pi_serialize_with_bounded_backlog() {
        let value = "é--?>&<".repeat(240_000);
        let xml = format!(
            "<r>{}</r>",
            value
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
        );
        let sheet = crate::xslt::test_support::compile(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
             <xsl:output method="xml" omit-xml-declaration="yes"/>
             <xsl:template match="/"><out>
               <xsl:comment><xsl:value-of select="/r"/></xsl:comment>
               <xsl:processing-instruction name="target"><xsl:value-of select="/r"/></xsl:processing-instruction>
             </out></xsl:template>
           </xsl:stylesheet>"#,
    )
    .unwrap();
        let options = TransformationOptions::new().without_work_limit();
        let expected = sheet
            .collect_transform_with_options(
                &Document::parse(StringEventReader::from_str(&xml)).unwrap(),
                &options,
            )
            .unwrap();
        let source = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        let mut driver = sheet.transform_with_options(&source, options, memory());
        let mut actual = Vec::new();
        let mut peak = 0;
        while let Some(TransformationItem::Output(mut chunk)) = driver.next().transpose().unwrap() {
            assert!(chunk.len() <= OUTPUT_CHUNK);
            chunk.consume_all_slices(|slice| actual.extend_from_slice(slice));
            peak = peak.max(driver.documents.borrow_mut().buffered_bytes);
        }
        assert!(actual.len() > 4_000_000);
        assert!(peak < OUTPUT_CHUNK, "retained {peak} serialized bytes");
        assert_eq!(actual, expected.output.as_bytes());
    }

    #[test]
    fn atomic_text_work_limit_rejects_before_serializing_value() {
        let sheet = crate::xslt::test_support::compile(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
             <xsl:output method="text"/>
             <xsl:template match="/"><xsl:value-of select="/r"/></xsl:template>
           </xsl:stylesheet>"#,
        )
        .unwrap();
        let source = Document::parse(StringEventReader::from_str(
            &(format!("<r>{}</r>", "x".repeat(100_000))),
        ))
        .unwrap();
        let meter = |units| {
            if units > 100_000 {
                Err(Error::depth_limit_exceeded(Position::START).with_context("text budget"))
            } else {
                Ok(())
            }
        };
        let options = TransformationOptions::new().with_work_meter(&meter);
        let mut driver = sheet.transform_with_options(&source, options, memory());
        assert!(
            driver
                .next()
                .transpose()
                .unwrap_err()
                .to_string()
                .contains("text budget")
        );
        assert!(driver.documents.borrow_mut().output.is_none());
        assert_eq!(driver.next(), None);
    }

    #[test]
    fn explicit_xml_streams_whitespace_only_result() {
        let sheet = crate::xslt::test_support::compile(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
             <xsl:template match="/"><xsl:value-of select="/r"/></xsl:template>
           </xsl:stylesheet>"#,
        )
        .unwrap();
        let source = Document::parse(StringEventReader::from_str(
            &(format!("<r>{}</r>", " ".repeat(2_100_000))),
        ))
        .unwrap();
        let options = TransformationOptions::new().without_work_limit();
        let mut driver = sheet.transform_with_options(
            &source,
            options.clone().with_output_format(OutputFormat::Xml),
            memory(),
        );
        let Some(TransformationItem::Output(chunk)) = driver.next().transpose().unwrap() else {
            panic!("missing whitespace output");
        };
        let mut output = chunk.to_vec();
        assert!(driver.documents.borrow_mut().buffered_bytes < OUTPUT_CHUNK);
        while let Some(TransformationItem::Output(mut chunk)) = driver.next().transpose().unwrap() {
            assert!(chunk.len() <= OUTPUT_CHUNK);
            chunk.consume_all_slices(|slice| output.extend_from_slice(slice));
            assert!(driver.documents.borrow_mut().buffered_bytes < OUTPUT_CHUNK);
        }
        let expected = sheet
            .collect_transform_with_options(
                &Document::parse(StringEventReader::from_str(
                    &(format!("<r>{}</r>", " ".repeat(2_100_000))),
                ))
                .unwrap(),
                &options,
            )
            .unwrap();
        assert_eq!(output, expected.output.as_bytes());
    }

    #[test]
    fn deferred_key_error_is_reported_after_streaming_header() {
        let sheet = crate::xslt::test_support::compile(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
             <xsl:output method="xml"/>
             <xsl:template match="/"><xsl:value-of select="/r"/></xsl:template>
           </xsl:stylesheet>"#,
        )
        .unwrap();
        let source = Document::parse(StringEventReader::from_str(
            &(format!("<r>{}</r>", "x".repeat(100_000))),
        ))
        .unwrap();
        let mut driver = sheet.transform(&source, memory());
        assert!(matches!(
            driver.next().transpose().unwrap(),
            Some(TransformationItem::Output(_))
        ));
        driver.documents.borrow_mut().deferred_key_error =
            Some(Error::well_formedness(Position::START).with_context("deferred key failure"));
        let error = loop {
            match driver.next().transpose() {
                Ok(Some(TransformationItem::Output(_) | TransformationItem::Message(_))) => {}
                Err(error) => break error,
                Ok(None) => panic!("deferred key error was lost"),
                Ok(Some(TransformationItem::Document(request))) => {
                    panic!("unexpected document request: {}", request.location())
                }
            }
        };
        assert!(error.to_string().contains("deferred key failure"));
    }

    #[test]
    fn explicit_html_streams_whitespace_before_html_root() {
        let sheet = crate::xslt::test_support::compile(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
             <xsl:template match="/"><xsl:value-of select="/r"/><html><body>ok</body></html></xsl:template>
           </xsl:stylesheet>"#,
    )
    .unwrap();
        let xml = format!("<r>{}</r>", " \n".repeat(1_050_000));
        let options = TransformationOptions::new().without_work_limit();
        let expected = sheet
            .collect_transform_with_options(
                &Document::parse(StringEventReader::from_str(&xml)).unwrap(),
                &options,
            )
            .unwrap();
        let source = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        let mut driver = sheet.transform_with_options(
            &source,
            options.clone().with_output_format(OutputFormat::Html),
            memory(),
        );
        let mut actual = Vec::new();
        while let Some(TransformationItem::Output(mut chunk)) = driver.next().transpose().unwrap() {
            assert!(chunk.len() <= OUTPUT_CHUNK);
            chunk.consume_all_slices(|slice| actual.extend_from_slice(slice));
            assert!(driver.documents.borrow_mut().buffered_bytes < OUTPUT_CHUNK);
        }
        assert!(!expected.output.starts_with("<?xml"));
        assert_eq!(actual, expected.output.as_bytes());
    }

    #[test]
    fn carriage_return_serialization_depends_on_output_method() {
        for method in ["xml", "html", "text"] {
            let sheet = crate::xslt::test_support::compile(format!(
                r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
                 <xsl:output method="{method}" omit-xml-declaration="yes"/>
                 <xsl:template match="/"><xsl:text>&#13;</xsl:text><html>ok</html></xsl:template>
               </xsl:stylesheet>"#
            ))
            .unwrap();
            let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
            let expected = sheet
                .collect_transform(&Document::parse(StringEventReader::from_str("<r/>")).unwrap())
                .unwrap()
                .output;
            let mut driver = sheet.transform(&source, memory());
            let mut actual = Vec::new();
            while let Some(TransformationItem::Output(mut chunk)) =
                driver.next().transpose().unwrap()
            {
                chunk.consume_all_slices(|slice| actual.extend_from_slice(slice));
            }
            assert_eq!(actual, expected.as_bytes());
            match method {
                "xml" => assert!(actual.starts_with(b"&#13;<html>")),
                "html" | "text" => assert!(actual.starts_with(b"\r")),
                _ => unreachable!(),
            }
        }
    }

    #[test]
    fn unspecified_method_defers_output_until_selection_succeeds() {
        let sheet = crate::xslt::test_support::compile(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
             <xsl:template match="/"><xsl:value-of select="/r"/><xsl:message terminate="yes">stop before selection</xsl:message></xsl:template>
           </xsl:stylesheet>"#,
    )
    .unwrap();
        let source = Document::parse(StringEventReader::from_str(
            &(format!("<r>{}</r>", " ".repeat(2_100_000))),
        ))
        .unwrap();
        let options = TransformationOptions::new().without_work_limit();
        let mut driver = sheet.transform_with_options(&source, options, memory());
        assert_eq!(
            driver.next().unwrap().unwrap(),
            TransformationItem::Message("stop before selection".into())
        );
        assert!(
            driver
                .next()
                .transpose()
                .unwrap_err()
                .to_string()
                .contains("stop before selection")
        );
        assert!(driver.documents.borrow_mut().output.is_none());
        assert!(driver.future.is_none());
        assert_eq!(driver.next(), None);
    }

    #[test]
    #[cfg(feature = "dsig-xslt")]
    fn dec10_signature_driver_honors_the_requested_serialization_method() {
        let sheet = crate::xslt::test_support::compile(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:output method="xml" omit-xml-declaration="yes"/><xsl:template match="/"><out>ok</out></xsl:template></xsl:stylesheet>"#,
        ).unwrap();
        let source = Document::new().unwrap();
        let options = TransformationOptions::new().with_output_format(OutputFormat::Text);
        let mut output = Vec::new();
        for item in super::DocTransformer::for_signature(&sheet, &source, &options) {
            match item.unwrap() {
                TransformationItem::Output(mut chunk) => {
                    chunk.consume_all_slices(|bytes| output.extend_from_slice(bytes));
                }
                _ => panic!("a closed local transform must only produce output"),
            }
        }
        assert_eq!(output, b"ok");
    }

    #[test]
    fn format_is_selected_at_construction_without_starting_execution() {
        let sheet = crate::xslt::test_support::compile(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
             <xsl:output method="xml"/>
             <xsl:template match="/"><out>ok</out></xsl:template>
           </xsl:stylesheet>"#,
        )
        .unwrap();
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let meter = |_units| -> Result<()> { panic!("constructing a transform ran work") };
        let options = TransformationOptions::new().with_work_meter(&meter);
        for format in [OutputFormat::Xml, OutputFormat::Html, OutputFormat::Text] {
            let driver = sheet.transform_with_options(
                &source,
                options.clone().with_output_format(format),
                memory(),
            );
            assert_eq!(driver.output_format, Some(format));
            assert!(!driver.started);
            assert!(driver.future.is_none());
            assert!(driver.documents.borrow_mut().output.is_none());
        }
        let driver = sheet.transform_with_options(&source, options, memory());
        assert_eq!(driver.output_format, None);
        assert!(!driver.started);
        assert_eq!(sheet.transform(&source, memory()).output_format, None);
    }

    #[test]
    fn prefixed_declared_method_uses_compiled_effective_method() {
        let sheet = crate::xslt::test_support::compile(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
             xmlns:p="urn:other">
             <xsl:output method="p:other"/>
             <xsl:template match="/"><xsl:text>ok</xsl:text></xsl:template>
           </xsl:stylesheet>"#,
        )
        .unwrap();
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let mut selected = sheet.transform(&source, memory());
        let mut bytes = Vec::new();
        while let Some(TransformationItem::Output(mut chunk)) = selected.next().transpose().unwrap()
        {
            chunk.consume_all_slices(|slice| bytes.extend_from_slice(slice));
        }
        assert_eq!(
            bytes,
            sheet
                .collect_transform(&Document::parse(StringEventReader::from_str("<r/>")).unwrap())
                .unwrap()
                .output
                .as_bytes()
        );
    }

    #[cfg(feature = "dsig-xslt")]
    #[test]
    fn for_signature_retains_transformation_options() {
        let sheet = crate::xslt::test_support::compile(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
              <xsl:param name="p" select="'default'"/>
              <xsl:output method="text"/>
              <xsl:template match="/"><xsl:value-of select="$p"/></xsl:template>
            </xsl:stylesheet>"#,
        )
        .unwrap();
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let options = TransformationOptions::new().with_param("p", "sig-param");
        let mut bytes = Vec::new();
        for item in DocTransformer::for_signature(&sheet, &source, &options) {
            let TransformationItem::Output(mut chunk) = item.unwrap() else {
                panic!("unexpected non-output item");
            };
            chunk.consume_all_slices(|slice| bytes.extend_from_slice(slice));
        }
        assert_eq!(bytes, b"sig-param");
    }

    fn memory() -> &'static bytesbuf::mem::GlobalPool {
        static MEMORY: OnceLock<bytesbuf::mem::GlobalPool> = OnceLock::new();
        MEMORY.get_or_init(bytesbuf::mem::GlobalPool::new)
    }
}

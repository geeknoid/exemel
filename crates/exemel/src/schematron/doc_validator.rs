//! Caller-driven validation of a borrowed XML document.

use crate::U64Cell;
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use core::fmt;
use core::future::poll_fn;
use core::iter::FusedIterator;
use core::pin::Pin;
use core::task::{Context, Poll, Waker};

use super::include::{SharedNavigator, document_size};
use super::validate::{ValidationFailure, ValidationResult, ValidationSource};
use super::validation_messages::MessageOutput;
use super::{Schematron, ValidationMessage, ValidationOptions};
use crate::document_request::DocumentAnswer;
use crate::dom::Navigator;
use crate::{DocumentRequest, Error, LockCell, Position, Result};

/// One item from a [`DocValidator`]: a finding, or a request for an auxiliary document.
///
/// An auxiliary document is extra XML that a rule reads, through `document()` or the
/// `documents` attribute of a pattern. Answer each request before you call `next` again.
///
/// # Examples
///
/// ```
/// use exemel::dom::ReadOnlyDocument;
/// use exemel::schematron::{Schematron, ValidationItem};
/// use exemel::stream::adapters::StringEventReader;
///
/// let schema = Schematron::compile(ReadOnlyDocument::parse(StringEventReader::from_str(
///     r#"<schema><pattern><rule context="order">
///          <let name="sku" value="@sku"/>
///          <assert test="document('prices.xml')/prices/price[@sku = $sku]">Unknown sku.</assert>
///        </rule></pattern></schema>"#,
/// ))?)?
/// .into_result()?;
/// let order = ReadOnlyDocument::parse(StringEventReader::from_str("<order sku='B2'/>"))?;
///
/// let mut texts = Vec::new();
/// for item in schema.validate(&order) {
///     match item? {
///         ValidationItem::Message(message) => texts.push(message.text().to_owned()),
///         ValidationItem::Document(request) => {
///             assert_eq!(request.location(), "prices.xml");
///             let prices = "<prices><price sku='A1'/></prices>";
///             request.provide(ReadOnlyDocument::parse(StringEventReader::from_str(prices))?)?;
///         }
///     }
/// }
/// assert_eq!(texts, ["Unknown sku."]);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub enum ValidationItem {
    /// A finding. It is final only after the validator returns `None`.
    Message(ValidationMessage),
    /// A request for an auxiliary document. Answer it before you call `next` again.
    Document(DocumentRequest<'static, (), Error>),
}

#[derive(Default)]
struct Exchange {
    cancelled: bool,
    location: Option<String>,
    base_uri: Option<String>,
    answer: Option<Result<SharedNavigator>>,
}

pub(super) struct Documents {
    exchange: Arc<LockCell<Exchange>>,
    loaded: BTreeMap<String, SharedNavigator>,
    options: ValidationOptions,
    bytes: usize,
    budget: crate::xpath::MaterializationBudget,
}

impl Documents {
    pub(super) async fn resolve(
        &mut self,
        uri: &str,
        base_uri: Option<&str>,
    ) -> ValidationResult<ValidationSource> {
        crate::uri::check_request_location(uri, base_uri)?;
        let normalized = crate::uri::normalize_location(uri);
        if let Some(document) = self.loaded.get(normalized.as_ref()) {
            return Ok(ValidationSource::Navigator {
                document: Arc::clone(document),
                base_uri: Some(normalized.into_owned()),
            });
        }
        let key = normalized.into_owned();
        if self.loaded.len() >= self.options.resources {
            return Err(Error::resource_limit(Position::START)
                .with_context(format!(
                    "Schematron auxiliary-document count limit exceeded at {key:?}"
                ))
                .into());
        }
        self.budget.charge(
            uri.len()
                .max(key.len())
                .saturating_mul(4)
                .saturating_add(base_uri.map_or(0, str::len)),
        )?;
        {
            let mut exchange = self.exchange.borrow_mut();
            exchange.location = Some(key.clone());
            exchange.base_uri = base_uri.map(ToString::to_string);
        };
        let document = poll_fn(|_| {
            self.exchange
                .borrow_mut()
                .answer
                .take()
                .map_or(Poll::Pending, Poll::Ready)
        })
        .await?;
        let remaining = self.options.resource_bytes.saturating_sub(self.bytes);
        let Some(size) = document_size(document.as_ref(), remaining).map_err(|error| {
            if error.category() == crate::ErrorCategory::ResourceLimit {
                return ValidationFailure::Error(error);
            }
            ValidationFailure::from(format!(
                "cannot serialize Schematron auxiliary document {key:?}: {error}"
            ))
        })?
        else {
            return Err(Error::resource_limit(Position::START)
                .with_context(format!(
                    "Schematron auxiliary-document byte limit exceeded at {key:?}"
                ))
                .into());
        };
        self.bytes += size;
        self.loaded.insert(key.clone(), Arc::clone(&document));
        Ok(ValidationSource::Navigator {
            document,
            base_uri: Some(key),
        })
    }
}

/// An iterator that validates a borrowed document and yields findings and document requests.
///
/// [`Schematron::validate`] and [`Schematron::validate_with_options`] create this iterator.
/// Each call to `next` evaluates rules until a finding or a document request is ready. The
/// validator borrows the instance and does not copy it. It owns the auxiliary documents that
/// you provide. It does not load any resource itself.
///
/// The validator holds the findings of the instance in memory to sort them in document order
/// across patterns. Findings of auxiliary documents follow in pattern order and location order.
/// Inside each document, they are in document order.
///
/// A request does not borrow the iterator, so you can hold it across an `.await`. Answer the
/// request before you call `next` again. If you drop a request or call `next` without an
/// answer, the validation ends with an error. An answer after a cancellation or a failure
/// returns an error. The `fail` answer returns your error at once and keeps it for the next
/// call to `next`.
///
/// The iterator yields each error once and then yields only `None`. Validation is complete
/// only when the iterator returns `None` without an error. Until then, the findings are
/// provisional. If you drop the validator early, it cancels the validation.
///
/// # Examples
///
/// ```
/// use exemel::dom::ReadOnlyDocument;
/// use exemel::schematron::{Schematron, ValidationItem};
/// use exemel::stream::adapters::StringEventReader;
///
/// let schema = Schematron::compile(ReadOnlyDocument::parse(StringEventReader::from_str(
///     r#"<schema><pattern><rule context="book">
///          <report test="@price > 100">An expensive book.</report>
///        </rule></pattern></schema>"#,
/// ))?)?
/// .into_result()?;
/// let shelf = ReadOnlyDocument::parse(StringEventReader::from_str(
///     "<shelf><book price='120'/><book price='20'/><book price='300'/></shelf>",
/// ))?;
///
/// let mut locations = Vec::new();
/// for item in schema.validate(&shelf) {
///     match item? {
///         ValidationItem::Message(message) => locations.push(message.location().to_owned()),
///         ValidationItem::Document(request) => request.unavailable()?,
///     }
/// }
/// assert_eq!(locations.len(), 2);
/// assert!(locations[1].ends_with("[3]"));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[must_use = "exhaust the iterator to complete validation"]
pub struct DocValidator<'a> {
    future: Option<Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>>>,
    exchange: Arc<LockCell<Exchange>>,
    output: MessageOutput,
}

impl fmt::Debug for DocValidator<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DocValidator")
            .field("finished", &self.future.is_none())
            .finish_non_exhaustive()
    }
}

impl<'a> DocValidator<'a> {
    pub(super) fn new(
        schema: &'a Schematron,
        main: &'a dyn Navigator,
        options: ValidationOptions,
    ) -> Self {
        Self::with_budget(
            schema,
            main,
            options,
            crate::xpath::MaterializationBudget::default(),
        )
    }

    fn with_budget(
        schema: &'a Schematron,
        main: &'a dyn Navigator,
        options: ValidationOptions,
        budget: crate::xpath::MaterializationBudget,
    ) -> Self {
        let budget = budget.with_operation_work_budget(
            Arc::new(U64Cell::new(options.work)),
            "Schematron validation work limit exceeded",
        );
        let exchange = Arc::new(LockCell::new(Exchange::default()));
        let mut documents = Documents {
            exchange: Arc::clone(&exchange),
            loaded: BTreeMap::new(),
            options: options.clone(),
            bytes: 0,
            budget: budget.clone(),
        };
        let output = MessageOutput::default();
        let sink = output.clone();
        let future = Box::pin(async move {
            schema
                .validate_navigator_result(main, &options.phase, &mut documents, &sink, &budget)
                .await
                .map_err(ValidationFailure::into_error)
        });
        Self {
            future: Some(future),
            exchange,
            output,
        }
    }

    fn advance(&mut self) -> Result<Option<ValidationItem>> {
        if self.exchange.borrow_mut().location.is_some() {
            return Err(Error::well_formedness(Position::START)
                .with_context("Schematron document request was not answered"));
        }
        let future = self
            .future
            .as_mut()
            .expect("next stops before advancing a finished validation");
        match future
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
        {
            Poll::Ready(result) => {
                result?;
                self.future = None;
                // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "Ready success means all consuming DocumentRequests were answered; future is now None and no continuation can inspect cancelled.")]
                self.exchange.borrow_mut().cancelled =
                // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "Ready success consumes every outstanding request and removes the future, leaving no continuation that can observe this completion-only flag.")]
                true;
                Ok(None)
            }
            Poll::Pending => {
                if let Some(message) = self.output.take() {
                    return Ok(Some(ValidationItem::Message(message)));
                }
                let (location, base_uri) = {
                    let exchange = self.exchange.borrow_mut();
                    (
                        exchange
                            .location
                            .clone()
                            .expect("Schematron suspended without a finding or document request"),
                        exchange.base_uri.clone(),
                    )
                };
                let exchange = Arc::clone(&self.exchange);
                let requested = location.clone();
                let continuation: Box<
                    dyn FnOnce(DocumentAnswer) -> Result<()> + Send + Sync + 'static,
                > = Box::new(move |answer: DocumentAnswer| {
                    let mut exchange = exchange.borrow_mut();
                    if exchange.cancelled {
                        return Err(Error::well_formedness(Position::START)
                            .with_context("Schematron document request cancelled"));
                    }
                    exchange.location = None;
                    // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "exchange.base_uri is only read when exchange.location is Some, and Documents::resolve unconditionally overwrites exchange.base_uri before setting exchange.location = Some(_).")]
                    exchange.base_uri = None;
                    let answer = answer.and_then(|document| {
                        document.ok_or_else(|| {
                            Error::well_formedness(Position::START).with_context(format!(
                                "cannot resolve auxiliary document '{requested}'"
                            ))
                        })
                    });
                    let result = answer.as_ref().map(|_| ()).map_err(Clone::clone);
                    exchange.answer = Some(answer);
                    result
                });
                let request = DocumentRequest::new(location, continuation).with_base_uri(base_uri);
                Ok(Some(ValidationItem::Document(request)))
            }
        }
    }
}

impl Iterator for DocValidator<'_> {
    type Item = Result<ValidationItem>;

    fn next(&mut self) -> Option<Self::Item> {
        self.future.as_ref()?;
        match self.advance() {
            Ok(item) => item.map(Ok),
            Err(error) => {
                self.future = None;
                self.exchange.borrow_mut().cancelled = true;
                Some(Err(error))
            }
        }
    }
}

impl FusedIterator for DocValidator<'_> {}

impl Drop for DocValidator<'_> {
    fn drop(&mut self) {
        self.exchange.borrow_mut().cancelled = true;
    }
}

#[cfg(test)]
mod tests {
    use super::{DocValidator, Exchange, MessageOutput};
    use crate::LockCell;
    use crate::stream::adapters::StringEventReader;
    use alloc::collections::BTreeMap;
    use alloc::format;
    use alloc::{boxed::Box, string::ToString, sync::Arc};
    use core::future;
    use core::mem;
    use core::pin::pin;
    use core::task;

    #[test]
    fn auxiliary_workspace_append_returns_each_materialization_failure_without_unwinding() {
        let schema = crate::schematron::test_compile::compile_schema("<schema><pattern documents=\"'aux'\"><rule context='aux'><report test='true()'>external</report></rule></pattern></schema>", |_| None).expect("schema");
        let document = crate::dom::ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str("<main/>"),
        )
        .expect("instance");
        let mut completed = false;
        for allowance in 0..4096 {
            let mut validator = DocValidator::with_budget(
                &schema,
                &document,
                super::ValidationOptions::default(),
                crate::xpath::MaterializationBudget::new(allowance),
            );
            let mut failed = false;
            let mut findings = 0;
            while let Some(item) = validator.next() {
                match item {
                    Ok(crate::schematron::ValidationItem::Document(request)) => {
                        assert_eq!(request.location(), "aux");
                        request
                            .provide(
                                crate::dom::ReadOnlyDocument::parse(
                                    crate::stream::adapters::StringEventReader::from_str(
                                        "<aux a='v'/>",
                                    ),
                                )
                                .expect("auxiliary"),
                            )
                            .expect("answer");
                    }
                    Ok(crate::schematron::ValidationItem::Message(message)) => {
                        assert_eq!(message.text(), "external");
                        findings += 1;
                    }
                    Err(error) => {
                        assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
                        failed = true;
                        assert!(validator.next().is_none());
                        break;
                    }
                }
            }
            if !failed {
                assert_eq!(findings, 1);
                completed = true;
                break;
            }
        }
        assert!(completed, "bounded auxiliary validation must complete");
    }

    #[cfg(feature = "std")]
    #[test]
    fn shared_rule_context_admission_failure_is_returned_without_unwinding() {
        let source = format!(
            "<schema>{}</schema>",
            "<pattern><rule context='n'/></pattern>".repeat(16)
        );
        let schema =
            crate::schematron::test_compile::compile_schema(source, |_| None).expect("schema");
        let document = crate::dom::ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str("<r><n/></r>"),
        )
        .expect("instance");
        let mut validator = DocValidator::with_budget(
            &schema,
            &document,
            super::ValidationOptions::default(),
            crate::xpath::MaterializationBudget::new(0),
        );
        assert_eq!(
            validator
                .next()
                .expect("admission result")
                .expect_err("shared-context allocation is unfunded")
                .category(),
            crate::ErrorCategory::ResourceLimit
        );
        assert!(validator.next().is_none());
    }

    #[test]
    #[expect(
        clippy::panic,
        reason = "unexpected document requests fail this phase-selection regression"
    )]
    fn default_phase_selection_loads_only_the_selected_phases_document_references() {
        let document = crate::dom::ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str("<r/>"),
        )
        .expect("instance");
        for phase in ["xyzzy", ""] {
            let source = format!(
                "<schema><phase id='{phase}'><let name='inactive' value=\"document('unexpected.xml')\"/></phase></schema>"
            );
            let schema = crate::schematron::test_compile::compile_schema(source, |_| None)
                .expect("inactive phase schema");
            assert!(schema.validate(&document).next().is_none());
        }
        let schema = crate::schematron::test_compile::compile_schema("<schema defaultPhase='chosen'><phase id='chosen'><let name='loaded' value=\"document('chosen.xml')\"/></phase></schema>", |_| None).expect("default phase schema");
        let mut validator = schema.validate(&document);
        match validator
            .next()
            .expect("active phase requests its document")
            .expect("request")
        {
            crate::schematron::ValidationItem::Document(request) => {
                assert_eq!(request.location(), "chosen.xml");
                request
                    .provide(
                        crate::dom::ReadOnlyDocument::parse(
                            crate::stream::adapters::StringEventReader::from_str("<aux/>"),
                        )
                        .expect("auxiliary"),
                    )
                    .expect("answer");
            }
            crate::schematron::ValidationItem::Message(_) => {
                panic!("a document must be requested first")
            }
        }
        assert!(validator.next().is_none());
    }

    #[test]
    #[expect(
        clippy::panic,
        reason = "unexpected continuation states fail this protocol test"
    )]
    fn auxiliary_document_requests_charge_exactly_four_copies_of_the_uri_before_suspending() {
        let uri = "https://example.test/auxiliary.xml";
        let required = uri.len() * 4;
        let document: super::SharedNavigator = Arc::new(
            crate::dom::ReadOnlyDocument::parse(
                crate::stream::adapters::StringEventReader::from_str("<aux/>"),
            )
            .expect("auxiliary document"),
        );
        for allowance in [required - 1, required, required + 1] {
            let exchange = Arc::new(LockCell::new(Exchange::default()));
            let mut documents = super::Documents {
                exchange: Arc::clone(&exchange),
                loaded: BTreeMap::new(),
                options: super::ValidationOptions::default(),
                bytes: 0,
                budget: crate::xpath::MaterializationBudget::new(allowance),
            };
            let mut future = pin!(documents.resolve(uri, None));
            let mut context = task::Context::from_waker(task::Waker::noop());
            match future.as_mut().poll(&mut context) {
                task::Poll::Ready(Err(error)) => {
                    assert!(allowance < required);
                    assert_eq!(
                        error.into_error().category(),
                        crate::ErrorCategory::ResourceLimit
                    );
                    assert!(exchange.borrow_mut().location.is_none());
                }
                task::Poll::Pending => {
                    assert!(allowance >= required);
                    assert_eq!(exchange.borrow_mut().location.as_deref(), Some(uri));
                    exchange.borrow_mut().answer = Some(Ok(Arc::clone(&document)));
                    assert!(matches!(
                        future.as_mut().poll(&mut context),
                        task::Poll::Ready(Ok(_))
                    ));
                }
                task::Poll::Ready(Ok(_)) => panic!("a new document must be requested first"),
            }
        }
    }

    #[test]
    fn cached_auxiliary_documents_preserve_normalized_base_uri_and_charge_longer_raw_uri() {
        let raw_uri = "https://example.test/nested/../auxiliary.xml";
        let normalized = crate::uri::normalize_location(raw_uri).into_owned();
        assert!(raw_uri.len() > normalized.len());
        let document: super::SharedNavigator = Arc::new(
            crate::dom::ReadOnlyDocument::parse(
                crate::stream::adapters::StringEventReader::from_str("<aux/>"),
            )
            .expect("auxiliary document"),
        );

        let too_small = raw_uri.len() * 4 - 1;
        let exchange = Arc::new(LockCell::new(Exchange::default()));
        let mut documents = super::Documents {
            exchange: Arc::clone(&exchange),
            loaded: BTreeMap::new(),
            options: super::ValidationOptions::default(),
            bytes: 0,
            budget: crate::xpath::MaterializationBudget::new(too_small),
        };
        let mut context = task::Context::from_waker(task::Waker::noop());
        let err = {
            let mut future = pin!(documents.resolve(raw_uri, None));
            match future.as_mut().poll(&mut context) {
                task::Poll::Ready(Err(error)) => Some(error),
                _ => None,
            }
        }
        .expect("raw_uri * 4 - 1 must fail with ResourceLimit");
        assert_eq!(
            err.into_error().category(),
            crate::ErrorCategory::ResourceLimit
        );

        documents.budget = crate::xpath::MaterializationBudget::new(raw_uri.len() * 4);
        let (first_poll, second_poll) = {
            let mut future = pin!(documents.resolve(raw_uri, None));
            let first = future.as_mut().poll(&mut context).is_pending();
            exchange.borrow_mut().answer = Some(Ok(Arc::clone(&document)));
            let second = matches!(future.as_mut().poll(&mut context), task::Poll::Ready(Ok(_)));
            (first, second)
        };
        assert!(first_poll);
        assert!(second_poll);

        let source = {
            let mut cached = pin!(documents.resolve(raw_uri, None));
            match cached.as_mut().poll(&mut context) {
                task::Poll::Ready(result) => Some(result),
                task::Poll::Pending => None,
            }
            .expect("cached auxiliary document resolves immediately")
            .expect("cached auxiliary document succeeds")
        };
        assert!(matches!(
            source,
            super::ValidationSource::Navigator { base_uri: Some(uri), .. } if uri == normalized
        ));
    }

    #[test]
    #[should_panic(expected = "Schematron suspended without a finding or document request")]
    fn unpublished_suspension_is_a_driver_bug() {
        let mut driver = DocValidator {
            future: Some(Box::pin(future::pending())),
            exchange: Arc::new(LockCell::new(Exchange::default())),
            output: MessageOutput::default(),
        };
        assert!(format!("{driver:?}").contains("DocValidator {"));
        let _ = driver.next();
    }

    #[test]
    fn aggregate_diagnostics_exhaust_before_any_buffered_finding_is_yielded() {
        let source = format!(
            "<schema><diagnostics><diagnostic id='d'>{}</diagnostic></diagnostics><pattern><rule context='item'><assert test='false()' diagnostics='{}'>failure</assert></rule></pattern></schema>",
            "x".repeat(100),
            "d ".repeat(20),
        );
        let schema = crate::schematron::test_compile::compile_schema(source, |_| None)
            .expect("valid fixture");
        let doc = crate::dom::ReadOnlyDocument::parse(StringEventReader::from_str("<item/>"))
            .expect("valid XML");
        let mut driver = DocValidator::with_budget(
            &schema,
            &doc,
            super::ValidationOptions::default(),
            crate::xpath::MaterializationBudget::new(4096),
        );
        driver
            .next()
            .expect("terminal result")
            .expect_err("diagnostic budget exhausted");
        assert!(driver.next().is_none());
        assert!(driver.next().is_none());
    }

    #[test]
    fn document_uri_node_values_charge_the_operation_materialization_budget() {
        let schema = crate::schematron::test_compile::compile_schema(
            "<schema><pattern documents='/doc/@href'><rule context='aux'><assert test='true()'>x</assert></rule></pattern></schema>",
            |_| None,
        )
        .expect("valid fixture");
        for (href, within_budget) in [("aux.xml".to_string(), true), ("x".repeat(4000), false)] {
            let doc = crate::dom::ReadOnlyDocument::parse(StringEventReader::from_str(&format!(
                "<doc href='{href}'/>"
            )))
            .expect("valid XML");
            let mut driver = DocValidator::with_budget(
                &schema,
                &doc,
                super::ValidationOptions::default(),
                crate::xpath::MaterializationBudget::new(1000),
            );
            let item = driver.next().expect("first item");
            if within_budget {
                let location = match item {
                    Ok(crate::schematron::ValidationItem::Document(request)) => {
                        Some(request.location().to_string())
                    }
                    _ => None,
                };
                assert_eq!(location.as_deref(), Some("aux.xml"));
            } else {
                let error = item.expect_err("the href exceeds the budget");
                assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
                assert!(driver.next().is_none());
            }
        }
    }

    #[test]
    #[expect(
        clippy::panic,
        reason = "unexpected validation items fail this protocol test"
    )]
    fn loaded_document_metadata_has_exact_admission_and_returns_budget_errors() {
        let schema = crate::schematron::test_compile::compile_schema(
            "<schema><pattern><rule context='item'><assert test=\"document('a')\">missing</assert></rule></pattern></schema>", |_| None,
        ).expect("valid schema");
        let document = crate::dom::ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str("<item/>"),
        )
        .expect("valid primary document");
        let probe_budget = crate::xpath::MaterializationBudget::new(10_000);
        let mut probe = DocValidator::with_budget(
            &schema,
            &document,
            super::ValidationOptions::default(),
            probe_budget.clone(),
        );
        let first = probe
            .next()
            .expect("document request")
            .expect("request succeeds");
        assert!(
            matches!(first, crate::schematron::ValidationItem::Document(ref request) if request.location() == "a")
        );
        let startup = 10_000 - probe_budget.remaining();
        drop(first);
        drop(probe);
        let allowance = mem::size_of::<crate::dom::NodeHandle>() + 31;
        let budget = crate::xpath::MaterializationBudget::new(startup + allowance);
        let mut validation = DocValidator::with_budget(
            &schema,
            &document,
            super::ValidationOptions::default(),
            budget.clone(),
        );
        let crate::schematron::ValidationItem::Document(request) = validation
            .next()
            .expect("document request")
            .expect("request succeeds")
        else {
            panic!("document must be requested first")
        };
        request
            .provide(
                crate::dom::ReadOnlyDocument::parse(
                    crate::stream::adapters::StringEventReader::from_str("<root/>"),
                )
                .expect("auxiliary"),
            )
            .expect("answer");
        let error = validation
            .next()
            .expect("error")
            .expect_err("slot exceeds budget");
        assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
        assert_eq!(budget.remaining(), allowance);
        assert!(validation.next().is_none());
        drop(validation);
        let budget = crate::xpath::MaterializationBudget::new(
            startup + mem::size_of::<crate::dom::NodeHandle>() + 32,
        );
        let mut validation = DocValidator::with_budget(
            &schema,
            &document,
            super::ValidationOptions::default(),
            budget.clone(),
        );
        let request = match validation
            .next()
            .expect("document request")
            .expect("request succeeds")
        {
            crate::schematron::ValidationItem::Document(request) => request,
            crate::schematron::ValidationItem::Message(_) => {
                panic!("document must be requested first")
            }
        };
        request
            .provide(
                crate::dom::ReadOnlyDocument::parse(
                    crate::stream::adapters::StringEventReader::from_str("<root/>"),
                )
                .expect("valid auxiliary document"),
            )
            .expect("auxiliary document supplied");
        assert_eq!(
            validation
                .next()
                .expect("budget error")
                .expect_err("metadata exhausts the admission budget")
                .category(),
            crate::ErrorCategory::ResourceLimit
        );
        assert_eq!(budget.remaining(), 0);
        assert!(validation.next().is_none());
    }

    #[test]
    fn bindings_share_the_operation_materialization_budget() {
        let source = "<schema><let name='a' value=\"'abcdefghijklmnop'\"/><let name='b' value='concat($a,$a)'/><let name='c' value='concat($b,$b)'/><pattern><rule context='item'><assert test='$c'>value</assert></rule></pattern></schema>";
        let schema = crate::schematron::test_compile::compile_schema(source, |_| None)
            .expect("valid fixture");
        let doc = crate::dom::ReadOnlyDocument::parse(StringEventReader::from_str("<item/>"))
            .expect("valid XML");
        let mut driver = DocValidator::with_budget(
            &schema,
            &doc,
            super::ValidationOptions::default(),
            crate::xpath::MaterializationBudget::new(80),
        );
        let error = driver
            .next()
            .expect("terminal result")
            .expect_err("binding budget exhausted");
        assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
        assert!(driver.next().is_none());
    }

    #[test]
    fn materialization_budget_survives_findings_and_document_requests() {
        let text = "x".repeat(1000);
        let source = format!(
            "<schema><pattern><rule context='item'><assert test='false()'>{text}</assert></rule></pattern><pattern documents=\"'aux'\"><rule context='item'><assert test='false()'>{text}</assert></rule></pattern></schema>"
        );
        let schema = crate::schematron::test_compile::compile_schema(source, |_| None)
            .expect("valid fixture");
        let doc = crate::dom::ReadOnlyDocument::parse(StringEventReader::from_str("<item/>"))
            .expect("valid XML");
        let mut driver = DocValidator::with_budget(
            &schema,
            &doc,
            super::ValidationOptions::default(),
            crate::xpath::MaterializationBudget::new(4096),
        );
        assert!(matches!(
            driver.next(),
            Some(Ok(super::ValidationItem::Message(_)))
        ));
        let request = match driver.next() {
            Some(Ok(super::ValidationItem::Document(request))) => Some(request),
            _ => None,
        }
        .expect("expected auxiliary document request");
        request
            .provide(
                crate::dom::ReadOnlyDocument::parse(StringEventReader::from_str("<item/>"))
                    .expect("valid auxiliary XML"),
            )
            .expect("answer accepted");
        let error = driver
            .next()
            .expect("terminal result")
            .expect_err("budget survives suspension");
        assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
        assert!(driver.next().is_none());
    }

    #[test]
    fn every_materialization_boundary_preserves_findings_or_returns_a_terminal_error() {
        use crate::schematron::ValidationItem;
        use alloc::vec::Vec;

        let doc = crate::dom::ReadOnlyDocument::parse(StringEventReader::from_str(
            "<r><item id='one'/><item id='two'/></r>",
        ))
        .expect("valid XML");
        for fragment in ["", "<let name='fragment'><copy>value</copy></let>"] {
            let source = format!(
                r#"<schema>
                  {fragment}
                  <diagnostics><diagnostic id="d">detail <name/></diagnostic></diagnostics>
                  <properties><property id="p">property <value-of select="@id"/></property></properties>
                  <pattern><let name="scope" value="'scope'"/>
                    <rule context="item"><report test="true()" diagnostics="d" properties="p"><value-of select="$scope"/> <name/>:<value-of select="@id"/></report></rule>
                  </pattern>
                </schema>"#
            );
            let schema = crate::schematron::test_compile::compile_schema(source, |_| None)
                .expect("valid fixture");
            let mut completed = false;
            for limit in 0..=16_384 {
                let mut driver = DocValidator::with_budget(
                    &schema,
                    &doc,
                    super::ValidationOptions::default(),
                    crate::xpath::MaterializationBudget::new(limit),
                );
                let mut findings = Vec::new();
                let mut failed = false;
                while let Some(item) = driver.next() {
                    match item {
                        Ok(ValidationItem::Message(message)) => {
                            assert_eq!(message.diagnostics()[0].text(), "detail item");
                            findings.push((
                                message.text().to_string(),
                                message.properties()[0].text().to_string(),
                            ));
                        }
                        Ok(ValidationItem::Document(request)) => {
                            unreachable!("schema has no external document: {request:?}");
                        }
                        Err(error) => {
                            assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
                            assert!(
                                error.to_string().contains("materialization budget"),
                                "allowance {limit}: {error}"
                            );
                            failed = true;
                            assert!(driver.next().is_none());
                            break;
                        }
                    }
                }
                if !failed {
                    assert_eq!(
                        findings,
                        [
                            ("scope item:one".into(), "property one".into()),
                            ("scope item:two".into(), "property two".into()),
                        ],
                        "allowance {limit}"
                    );
                    completed = true;
                    break;
                }
            }
            assert!(completed, "small schema must fit its allowance");
        }
    }
}

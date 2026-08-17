use crate::DocumentRequest;
use alloc::boxed::Box;
use alloc::string::String;

/// One step of a compilation: a request for another document, or the compiled value.
///
/// The `xsd`, `schematron`, and `xslt` compilers return this type for regular and streaming
/// compilation. `T` is the owned compiled type. `E` is the compile error type of the module.
///
/// Answer each [`Self::Document`] request to get the next step. If you drop a request, the
/// compilation stops. A failure returns `E`, not another step. If the source must not refer
/// to other documents, call the `into_result` method of the module instead of a `match`.
/// The [module documentation](crate::compile) shows a full request loop.
///
/// # Examples
///
/// The first step of a schema with an `<include>` is a request:
///
/// ```
/// # #[cfg(feature = "schematron")]
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use exemel::compile::CompilationStep;
/// use exemel::dom::ReadOnlyDocument;
/// use exemel::schematron::Schematron;
/// use exemel::stream::adapters::StringEventReader;
///
/// let source = ReadOnlyDocument::parse(StringEventReader::from_str(
///     r#"<schema><include href="common.sch"/></schema>"#,
/// ))?;
/// match Schematron::compile(source)? {
///     CompilationStep::Document(request) => assert_eq!(request.location(), "common.sch"),
///     CompilationStep::Complete(_) => return Err("the include needs an answer".into()),
/// }
/// # Ok(())
/// # }
/// # #[cfg(not(feature = "schematron"))]
/// # fn main() {}
/// ```
///
/// A standalone schema completes at once, so `into_result` returns the compiled value:
///
/// ```
/// # #[cfg(feature = "schematron")]
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use exemel::dom::ReadOnlyDocument;
/// use exemel::schematron::Schematron;
/// use exemel::stream::adapters::StringEventReader;
///
/// let source = ReadOnlyDocument::parse(StringEventReader::from_str(
///     r#"<schema><pattern><rule context="item"><assert test="@id">No id.</assert></rule></pattern></schema>"#,
/// ))?;
/// let schema = Schematron::compile(source)?.into_result()?;
/// let item = ReadOnlyDocument::parse(StringEventReader::from_str("<item id='1'/>"))?;
/// assert_eq!(schema.validate(&item).count(), 0);
/// # Ok(())
/// # }
/// # #[cfg(not(feature = "schematron"))]
/// # fn main() {}
/// ```
#[derive(Debug)]
#[must_use = "answer the document request or use the completed compilation"]
pub enum CompilationStep<T, E> {
    /// A request for a document that the source refers to. Answer it to get the next step.
    Document(DocumentRequest<'static, Self, E>),
    /// The compiled value. The compilation is finished.
    Complete(T),
}

impl<T: 'static, E: 'static> CompilationStep<T, E> {
    pub(crate) fn try_map<U: 'static>(
        self,
        complete: impl FnOnce(T) -> Result<U, E> + Send + Sync + 'static,
    ) -> Result<CompilationStep<U, E>, E> {
        match self {
            Self::Complete(value) => Ok(CompilationStep::Complete(complete(value)?)),
            Self::Document(request) => {
                let base_uri = request.base_uri().map(String::from);
                Ok(CompilationStep::Document(
                    DocumentRequest::<_, _>::new(
                        request.location().into(),
                        Box::new(move |answer| request.answer(answer)?.try_map(complete)),
                    )
                    .with_base_uri(base_uri),
                ))
            }
        }
    }
}

#[cfg(all(test, feature = "std"))]
mod tests {
    #![expect(clippy::unwrap_used, clippy::panic, reason = "test assertions")]

    use alloc::boxed::Box;
    use alloc::string::ToString;
    use alloc::sync::Arc;
    use core::sync::atomic::{AtomicUsize, Ordering};

    use super::CompilationStep;
    #[cfg(not(feature = "readonly-dom"))]
    use crate::dom::Document;
    #[cfg(feature = "readonly-dom")]
    use crate::dom::ReadOnlyDocument as Document;
    use crate::stream::adapters::StringEventReader;
    use crate::{DocumentRequest, Error, Position};
    use alloc::format;

    fn requests(left: usize) -> CompilationStep<usize, Error> {
        if left == 0 {
            return CompilationStep::Complete(7);
        }
        CompilationStep::Document(DocumentRequest::new(
            format!("{left}.xml"),
            Box::new(move |answer| {
                answer?;
                Ok(requests(left - 1))
            }),
        ))
    }

    #[test]
    fn mapping_runs_once_after_multiple_document_answers() {
        let calls = Arc::new(AtomicUsize::new(0));
        let observed = Arc::clone(&calls);
        let step = requests(2)
            .try_map(move |value| {
                observed.fetch_add(1, Ordering::Relaxed);
                Ok(value.to_string())
            })
            .unwrap();
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        let CompilationStep::Document(first) = step else {
            panic!("expected first request");
        };
        assert_eq!(first.location(), "2.xml");
        let CompilationStep::Document(second) = first
            .provide(Document::parse(StringEventReader::from_str("<r/>")).unwrap())
            .unwrap()
        else {
            panic!("expected second request");
        };
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        assert_eq!(second.location(), "1.xml");
        let CompilationStep::Complete(value) = second.unavailable().unwrap() else {
            panic!("expected mapped completion");
        };
        assert_eq!(value, "7");
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn mapping_preserves_errors_and_releases_abandoned_state() {
        let retained = Arc::new(());
        let captured = Arc::clone(&retained);
        let step = requests(2)
            .try_map(move |value| {
                drop(captured);
                Ok(value)
            })
            .unwrap();
        assert_eq!(Arc::strong_count(&retained), 2);
        drop(step);
        assert_eq!(Arc::strong_count(&retained), 1);

        let error = Error::invalid_encoding(Position::new(17, 3, 5)).with_context("loader failure");
        let CompilationStep::Document(first) = requests(2).try_map(Ok).unwrap() else {
            panic!("expected request");
        };
        let CompilationStep::Document(second) = first.unavailable().unwrap() else {
            panic!("expected second request");
        };
        assert_eq!(second.fail(error.clone()).unwrap_err(), error);

        let expected = error.clone();
        let step: CompilationStep<(), Error> = requests(1).try_map(move |_| Err(error)).unwrap();
        let CompilationStep::Document(request) = step else {
            panic!("expected request");
        };
        assert_eq!(request.unavailable().unwrap_err(), expected);
    }
}

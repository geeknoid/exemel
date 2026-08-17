//! Compile-time checks that caller-driven sessions and their output iterators are `Send`.
//!
//! A task on a multi-threaded async runtime can hold these types across an `.await` only when
//! they are `Send`. Each test fails to compile if a type loses `Send`.

#[cfg(any(feature = "xsd", feature = "schematron", feature = "xslt"))]
use exemel::Error;
#[cfg(all(feature = "c14n", feature = "std"))]
use exemel::c14n::ByteCanonicalizer;
#[cfg(feature = "c14n")]
use exemel::c14n::CanonicalizationChunks;
#[cfg(feature = "c14n")]
use exemel::c14n::DocCanonicalizer;
#[cfg(feature = "c14n")]
use exemel::c14n::EventCanonicalizer;
#[cfg(any(feature = "xsd", feature = "schematron", feature = "xslt"))]
use exemel::compile::DocumentRequest;
#[cfg(feature = "readwrite-dom")]
use exemel::dom;
#[cfg(any(feature = "readwrite-dom", feature = "xslt"))]
use exemel::dom::Document;
#[cfg(all(feature = "readwrite-dom", feature = "xinclude"))]
use exemel::dom::IncludeRequest;
#[cfg(feature = "readwrite-dom")]
use exemel::dom::ParserItems;
#[cfg(all(feature = "readwrite-dom", feature = "xinclude"))]
use exemel::dom::XIncludeSession;
use exemel::stream;
use exemel::stream::EventWriter;
use exemel::stream::adapters::BytesWriter;
#[cfg(feature = "std")]
use exemel::stream::adapters::IoEventWriter;
#[cfg(feature = "xpath")]
use exemel::xpath::Context;
#[cfg(all(feature = "xsd", feature = "std"))]
use exemel::xsd::ByteValidator;
#[cfg(feature = "xsd")]
use exemel::xsd::EventValidator;

fn send<T: Send>() {}

#[cfg(any(
    feature = "xpath",
    feature = "xsd",
    feature = "schematron",
    feature = "xslt"
))]
fn send_sync<T: Send + Sync>() {}

#[test]
fn writers_are_send() {
    send::<EventWriter<'static>>();
    send::<stream::WriterChunks<'static, 'static>>();
    send::<BytesWriter<'static>>();
    #[cfg(feature = "std")]
    send::<IoEventWriter<'static, Vec<u8>>>();
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn dom_sessions_are_send() {
    send::<dom::WriterChunks<'static, Document>>();
    send::<ParserItems<'static, &'static [u8]>>();
    #[cfg(feature = "xinclude")]
    send::<XIncludeSession<'static>>();
    #[cfg(feature = "xinclude")]
    send::<IncludeRequest<'static>>();
}

#[cfg(any(feature = "xsd", feature = "schematron", feature = "xslt"))]
#[test]
fn document_requests_are_send_and_sync() {
    send_sync::<DocumentRequest<'static, (), Error>>();
}

#[cfg(feature = "xpath")]
#[test]
fn xpath_context_is_send_and_sync() {
    send_sync::<Context>();
}

#[cfg(feature = "c14n")]
#[test]
fn canonicalizers_are_send() {
    #[cfg(feature = "std")]
    send::<ByteCanonicalizer<'static>>();
    send::<EventCanonicalizer<'static>>();
    send::<CanonicalizationChunks<'static>>();
    send::<DocCanonicalizer<'static>>();
}

#[cfg(feature = "dsig")]
#[test]
fn signature_sessions_and_requests_are_send() {
    use exemel::dsig;
    #[cfg(feature = "std")]
    send::<dsig::ByteSigner<'static>>();
    #[cfg(feature = "std")]
    send::<dsig::ByteVerifier<'static>>();
    send::<dsig::EventSigner<'static>>();
    send::<dsig::EventVerifier<'static>>();
    send::<dsig::SignatureStep<'static, ()>>();
    send::<dsig::CryptoRequest<'static, ()>>();
    send::<dsig::DigestRequest<'static, ()>>();
    send::<dsig::DigestStartRequest<'static, ()>>();
    send::<dsig::DigestUpdateRequest<'static, ()>>();
    send::<dsig::DigestFinishRequest<'static, ()>>();
    send::<dsig::SignRequest<'static, ()>>();
    send::<dsig::VerifyRequest<'static, ()>>();
}

#[cfg(feature = "schematron")]
#[test]
fn schematron_sessions_are_send() {
    use exemel::schematron;
    #[cfg(feature = "std")]
    send::<schematron::ByteValidator<'static>>();
    send::<schematron::EventValidator<'static>>();
    send::<schematron::ValidationMessages<'static>>();
    send::<schematron::DocValidator<'static>>();
    send::<schematron::SvrlSerializer<'static>>();
    send::<schematron::SvrlChunks<'static>>();
}

#[cfg(feature = "xsd")]
#[test]
fn xsd_sessions_are_send() {
    #[cfg(feature = "std")]
    send::<ByteValidator<'static>>();
    send::<EventValidator<'static>>();
}

#[cfg(feature = "xslt")]
#[test]
fn transformation_sessions_are_send() {
    use exemel::xslt;
    #[cfg(feature = "std")]
    send::<xslt::ByteTransformer<'static>>();
    send::<xslt::EventTransformer<'static>>();
    send::<xslt::TransformationItems<'static>>();
    send::<xslt::DocTransformer<'static, Document>>();
}

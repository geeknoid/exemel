//! Type-layout measurements across feature configurations.

use exemel::Error;
use exemel::c14n::ByteCanonicalizer;
use exemel::c14n::CanonicalizationChunks;
use exemel::c14n::CanonicalizationEngine;
use exemel::c14n::EventCanonicalizer;
use exemel::dom::Document;
use exemel::dom::ReadOnlyDocument;
use exemel::model::XmlEvent;
use exemel::schematron;
use exemel::schematron::SchematronForStreaming;
use exemel::schematron::SvrlChunks;
use exemel::schematron::SvrlSerializer;
use exemel::schematron::ValidationMessages;
use exemel::stream::ReaderOptions;
use exemel::xpath::Value;
use exemel::xsd;
use exemel::xsd::AssessmentError;
use exemel::xsd::Schema;
use exemel::xsd::SchemaForStreaming;
use exemel::xslt::ByteTransformer;
use exemel::xslt::EventTransformer;
use exemel::xslt::Stylesheet;
use exemel::xslt::StylesheetForStreaming;
use exemel::xslt::TransformationItem;
use exemel::xslt::TransformationItems;

fn main() {
    println!(
        "XmlEvent={} Result<XmlEvent,Error>={} ReaderOptions={}",
        size_of::<XmlEvent<'static, 'static>>(),
        size_of::<Result<XmlEvent<'static, 'static>, Error>>(),
        size_of::<ReaderOptions>(),
    );
    #[cfg(feature = "readwrite-dom")]
    println!("Document={}", size_of::<Document>());
    #[cfg(feature = "readonly-dom")]
    println!("ReadOnlyDocument={}", size_of::<ReadOnlyDocument>());
    #[cfg(feature = "xpath")]
    println!("XPathValue={}", size_of::<Value>());
    #[cfg(feature = "xslt")]
    println!("Stylesheet={}", size_of::<Stylesheet>());
    #[cfg(feature = "xsd")]
    println!(
        "Schema={} AssessmentError={} SchemaForStreaming={} XsdEventValidator={}",
        size_of::<Schema>(),
        size_of::<AssessmentError>(),
        size_of::<SchemaForStreaming>(),
        size_of::<xsd::EventValidator<'static>>(),
    );
    #[cfg(feature = "c14n")]
    println!(
        "CanonicalizationEngine={} EventCanonicalizer={} CanonicalizationChunks={}",
        size_of::<CanonicalizationEngine>(),
        size_of::<EventCanonicalizer<'static>>(),
        size_of::<CanonicalizationChunks<'static>>(),
    );
    #[cfg(feature = "schematron")]
    println!(
        "SchematronForStreaming={} SchematronEventValidator={} ValidationMessages={} SvrlSerializer={} SvrlChunks={}",
        size_of::<SchematronForStreaming>(),
        size_of::<schematron::EventValidator<'static>>(),
        size_of::<ValidationMessages<'static>>(),
        size_of::<SvrlSerializer<'static>>(),
        size_of::<SvrlChunks<'static>>(),
    );
    #[cfg(feature = "xslt")]
    println!(
        "StylesheetForStreaming={} XsltEventTransformer={} TransformationItem={} TransformationItems={}",
        size_of::<StylesheetForStreaming>(),
        size_of::<EventTransformer<'static>>(),
        size_of::<TransformationItem>(),
        size_of::<TransformationItems<'static>>(),
    );
    #[cfg(all(feature = "std", feature = "c14n"))]
    println!(
        "ByteCanonicalizer={}",
        size_of::<ByteCanonicalizer<'static>>()
    );
    #[cfg(all(feature = "std", feature = "xsd"))]
    println!(
        "XsdByteValidator={}",
        size_of::<xsd::ByteValidator<'static>>()
    );
    #[cfg(all(feature = "std", feature = "schematron"))]
    println!(
        "SchematronByteValidator={}",
        size_of::<schematron::ByteValidator<'static>>()
    );
    #[cfg(all(feature = "std", feature = "xslt"))]
    println!(
        "XsltByteTransformer={}",
        size_of::<ByteTransformer<'static>>()
    );
}

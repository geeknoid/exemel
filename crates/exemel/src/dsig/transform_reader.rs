use crate::dom::Document;
use crate::model::{EventKind, XmlEvent, XmlName};
use crate::stream::adapters::{EventReader, StringEventReader};
use crate::stream::{DtdPolicy, ReaderOptions};
use crate::{Error, Position, Result};

use super::transform_budget::Meter;

struct TransformReader<'input, 'meter> {
    reader: StringEventReader<'input>,
    meter: &'meter Meter,
}

impl<'input> EventReader<'input> for TransformReader<'input, '_> {
    fn next_event(&mut self) -> Option<Result<XmlEvent<'_, 'input>>> {
        let meter = self.meter;
        self.reader.next_event().map(|event| {
            let event = event?;
            meter.charge(1)?;
            match event.kind() {
                EventKind::StartElement {
                    name,
                    attributes,
                    namespaces,
                    ..
                } => {
                    charge_name(name, meter)?;
                    for attribute in attributes {
                        meter.charge(1)?;
                        charge_name(attribute.name, meter)?;
                        meter.charge(attribute.value.len() as u64)?;
                    }
                    for binding in namespaces {
                        meter.charge(1)?;
                        meter.charge(binding.prefix.map_or(0, str::len) as u64)?;
                        meter.charge(binding.uri.len() as u64)?;
                    }
                }
                EventKind::EndElement { name } => charge_name(name, meter)?,
                EventKind::Text(text)
                | EventKind::CData(text)
                | EventKind::Comment(text)
                | EventKind::EntityReference(text) => meter.charge(text.len() as u64)?,
                EventKind::ProcessingInstruction { target, data } => {
                    meter.charge(target.len() as u64)?;
                    meter.charge(data.len() as u64)?;
                }
                EventKind::Doctype(_) => {
                    return Err(Error::unsupported_feature(Position::START)
                        .with_context("DTDs are prohibited in signature transform input"));
                }
                EventKind::StartDocument { .. } | EventKind::EndDocument => {}
            }
            Ok(event)
        })
    }
}

fn charge_name(name: XmlName<'_>, meter: &Meter) -> Result<()> {
    meter.charge(name.local.len() as u64)?;
    meter.charge(name.prefix.map_or(0, str::len) as u64)?;
    meter.charge(name.namespace.map_or(0, str::len) as u64)
}

pub(super) fn parse(input: &str, meter: &Meter) -> Result<Document> {
    let remaining = meter.remaining().map_or(
        // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "no Rust &str can reach usize::MAX - 1 bytes (bounded by isize::MAX), DTDs are prohibited, and ReaderOptions only checks len > limit")]
        usize::MAX,
        |left| {
            usize::try_from(left).unwrap_or(
                // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "no Rust &str can reach usize::MAX - 1 bytes (bounded by isize::MAX), DTDs are prohibited, and ReaderOptions only checks len > limit")]
                usize::MAX,
            )
        },
    );
    meter.charge(input.len() as u64)?;
    meter.charge(1)?;
    let options = ReaderOptions::hardened()
        .with_dtd(DtdPolicy::Prohibit)
        .with_max_document_size(remaining)
        .with_max_text_len(remaining);
    Document::parse(TransformReader {
        reader: StringEventReader::from_str_with_options(input, &options),
        meter,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsig::TransformBudget;

    #[test]
    fn transform_input_forbids_internal_and_external_dtds() {
        for xml in [
            "<!DOCTYPE r [<!ENTITY x 'expanded'>]><r>&x;</r>",
            "<!DOCTYPE r SYSTEM 'https://example.test/never'><r/>",
        ] {
            let error = parse(xml, &Meter::new(TransformBudget::unlimited()))
                .expect_err("transform input must reject DTDs");
            assert!(error.is_dtd_prohibited());
        }
    }

    #[test]
    fn input_bytes_and_dom_admission_share_the_remaining_allowance() {
        let xml = "<r><a/><b/></r>";
        let meter = Meter::new(TransformBudget::new(xml.len() as u64));
        assert!(
            parse(xml, &meter)
                .is_err_and(|error| error.category() == crate::ErrorCategory::ResourceLimit)
        );
        assert_eq!(meter.remaining(), Some(0));
        parse(xml, &Meter::new(TransformBudget::new(100)))
            .expect("input and materialization fit the shared allowance");
    }

    #[test]
    #[cfg(feature = "std")]
    fn document_admission_is_charged_before_allocating_the_document_identity() {
        let meter = Meter::new(TransformBudget::new(4));
        let error = crate::dom::DocTag::with_identity_budget(0, || parse("<r/>", &meter))
            .expect_err("admission must stop before requesting a document identity");
        assert_eq!(
            error.context(),
            Some("signature transform budget exhausted")
        );
    }

    #[test]
    fn transform_reader_rejects_doctype_events_directly() {
        let meter = Meter::new(TransformBudget::unlimited());
        let options = ReaderOptions::default().with_dtd(DtdPolicy::Parse);
        let mut reader = TransformReader {
            reader: StringEventReader::from_str_with_options("<!DOCTYPE r><r/>", &options),
            meter: &meter,
        };
        let mut saw_error = None;
        while let Some(item) = reader.next_event() {
            if let Err(error) = item {
                saw_error = Some(error);
                break;
            }
        }
        let error = saw_error.expect("TransformReader must reject Doctype events");
        assert_eq!(error.category(), crate::ErrorCategory::UnsupportedFeature);
        assert_eq!(
            error.context(),
            Some("DTDs are prohibited in signature transform input")
        );
    }

    #[test]
    fn transform_reader_charges_exact_event_components_and_propagates_pi_exhaustion() {
        // Exercises StartElement (local + attribute + default ns + prefixed ns),
        // Text, and ProcessingInstruction (target + data) in one pass.
        let xml = r#"<p:r xmlns="urn:def" xmlns:p="urn:p" k="val">txt<?pit pidata?></p:r>"#;
        let expected_charges: u64 =
            // StartDocument: 1
            1
            // StartElement: 1 + local("r") + prefix("p") + ns("urn:p")
            + 1 + 1 + 1 + 5
            // Attribute k="val": 1 + local("k") + prefix(0) + ns(0) + value("val")
            + 1 + 1 + 3
            // Default xmlns="urn:def": 1 + prefix(0) + uri("urn:def")
            + 1 + 7
            // Prefixed xmlns:p="urn:p": 1 + prefix("p") + uri("urn:p")
            + 1 + 1 + 5
            // Text "txt": 1 + 3
            + 1 + 3
            // PI <?pit pidata?>: 1 + target("pit") + data("pidata")
            + 1 + 3 + 6
            // EndElement </p:r>: 1 + local("r") + prefix("p") + ns("urn:p")
            + 1 + 1 + 1 + 5
            // EndDocument: 1
            + 1;

        let meter = Meter::new(TransformBudget::new(expected_charges));
        let options = ReaderOptions::hardened().with_dtd(DtdPolicy::Prohibit);
        let mut reader = TransformReader {
            reader: StringEventReader::from_str_with_options(xml, &options),
            meter: &meter,
        };
        while let Some(event) = reader.next_event() {
            event.expect("exact charge budget must admit all events");
        }
        assert_eq!(meter.remaining(), Some(0));

        // Exhaust exactly at PI target charge and PI data charge to verify `?` propagation.
        let pi_xml = "<r><?abcd efghij?></r>";
        // StartDocument(1) + StartElement <r>(2) + PI base(1) = 4; target("abcd") = 4 (cum 8); data("efghij") = 6.
        for budget in [4u64, 8u64] {
            let meter = Meter::new(TransformBudget::new(budget));
            let mut reader = TransformReader {
                reader: StringEventReader::from_str_with_options(pi_xml, &options),
                meter: &meter,
            };
            let mut saw_limit = false;
            while let Some(item) = reader.next_event() {
                if let Err(error) = item {
                    assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
                    saw_limit = true;
                    break;
                }
            }
            assert!(
                saw_limit,
                "budget {budget} must return ResourceLimit during PI charging"
            );
        }
    }
}

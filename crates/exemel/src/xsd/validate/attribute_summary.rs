use super::model::{ComplexType, SimpleRef};
use super::schema::reference_parts;
use crate::xsd::XSD_NS;
use alloc::vec::Vec;

/// Types with at least 8 attribute uses get a precomputed summary; smaller types check each
/// use directly. The cutoff only changes speed. The `xsd_attribute_width` benchmarks in
/// `benches/xsd/preparation.rs` measure widths on each side of it.
pub(super) const MIN_SUMMARIZED_ATTRIBUTES: usize = 8;

#[derive(Clone, Debug)]
pub(super) struct AttributeSummary {
    pub(super) absent: Vec<usize>,
    pub(super) inheritable: Vec<usize>,
    pub(super) may_carry_id: bool,
}

impl AttributeSummary {
    pub(super) fn new(ct: &ComplexType) -> Option<Self> {
        if ct.attributes.len() < MIN_SUMMARIZED_ATTRIBUTES {
            return None;
        }
        let mut absent = Vec::with_capacity(ct.attributes.len());
        let mut inheritable = Vec::with_capacity(ct.attributes.len());
        let mut may_carry_id = false;
        for (slot, decl) in ct.attributes.iter().enumerate() {
            if decl.required || decl.default.is_some() || decl.fixed.is_some() {
                absent.push(slot);
            }
            if decl.inheritable {
                inheritable.push(slot);
            }
            may_carry_id |= Self::simple_ref_may_be_id(&decl.simple);
        }
        absent.shrink_to_fit();
        inheritable.shrink_to_fit();
        Some(Self {
            absent,
            inheritable,
            may_carry_id,
        })
    }

    pub(super) fn simple_ref_may_be_id(simple: &SimpleRef) -> bool {
        match simple {
            SimpleRef::Inline(_) => true,
            SimpleRef::Named(name) => {
                let (namespace, local) = reference_parts(name);
                namespace != Some(XSD_NS) || local == "ID"
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "schema and document test fixtures")]

    use super::*;
    use crate::dom::ReadOnlyDocument as Document;
    use crate::stream::adapters::StringEventReader;
    use crate::xsd::Schema;
    use alloc::string::String;
    use core::fmt::Write as _;

    #[test]
    fn summary_keeps_only_absent_work_and_conservative_id_inheritance_flags() {
        let mut xsd = String::from(
            "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'><xs:complexType name='Record'>",
        );
        for index in 0..8 {
            let options = match index {
                1 => "use='required'",
                2 => "default='d'",
                3 => "fixed='f'",
                _ => "",
            };
            write!(
                xsd,
                "<xs:attribute name='a{index}' type='xs:string' {options}/>"
            )
            .unwrap();
        }
        xsd.push_str("</xs:complexType><xs:element name='r' type='Record'/></xs:schema>");
        let schema = Schema::compile(Document::parse(StringEventReader::from_str(&xsd)).unwrap())
            .unwrap()
            .into_result()
            .unwrap();
        let mut ct = schema
            .inner
            .complex_types
            .values()
            .next()
            .unwrap()
            .as_ref()
            .clone();
        ct.attributes[4].inheritable = true;
        ct.attributes[5].simple = SimpleRef::Named("xs:ID".into());
        let summary = AttributeSummary::new(&ct).unwrap();
        assert_eq!(summary.absent, [1, 2, 3]);
        assert_eq!(summary.inheritable, [4]);
        assert!(summary.may_carry_id);
        assert_eq!(summary.absent.capacity(), summary.absent.len());
        assert_eq!(summary.inheritable.capacity(), summary.inheritable.len());
        ct.attributes.pop();
        assert!(AttributeSummary::new(&ct).is_none());
    }

    #[test]
    fn sparse_wide_assessment_preserves_schema_order_before_undeclared_diagnostics() {
        let mut xsd = String::from(
            "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'><xs:complexType name='Record'>",
        );
        for index in 0..160 {
            let options = match index {
                0 => "default='d'",
                1 => "use='required'",
                _ => "",
            };
            let kind = if index == 159 { "int" } else { "string" };
            write!(
                xsd,
                "<xs:attribute name='a{index}' type='xs:{kind}' {options}/>"
            )
            .unwrap();
        }
        xsd.push_str("</xs:complexType><xs:element name='r' type='Record'/></xs:schema>");
        let schema = Schema::compile(Document::parse(StringEventReader::from_str(&xsd)).unwrap())
            .unwrap()
            .into_result()
            .unwrap();
        let source =
            Document::parse(StringEventReader::from_str("<r a159='BAD' unknown='u'/>")).unwrap();
        let report = schema.validate(&source).unwrap();
        assert_eq!(report.findings().len(), 3, "{:?}", report.findings());
        assert!(report.findings()[0].message().contains("a1"));
        assert!(report.findings()[1].message().contains("BAD"));
        assert!(report.findings()[2].message().contains("unknown"));
    }
}

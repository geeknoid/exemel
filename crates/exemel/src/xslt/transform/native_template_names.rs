use super::Workspace;
use crate::ExpandedName;
use crate::dom::NodeSource;
use crate::xslt::pattern_alt::PatternAlt;
use crate::xslt::stylesheet::Stylesheet;
use core::num::NonZeroUsize;

#[derive(Default)]
pub(in crate::xslt) struct NativeTemplateNames {
    identity: Option<NonZeroUsize>,
    interner_len: usize,
    names: [Option<ExpandedName>; 7],
}

impl NativeTemplateNames {
    pub(super) fn new(sheet: &Stylesheet, source: &Workspace<'_>) -> Self {
        let indices = &sheet.prepared.template_index.lazy_names;
        if indices.is_empty() || !source.has_native_names() || source.storage_len() < 64 {
            return Self::default();
        }
        let interner = source.interner();
        let mut result = Self {
            identity: interner.identity(),
            interner_len: interner.len(),
            names: [None; 7],
        };
        for &index in indices {
            if let [PatternAlt::ElementName { namespace, local }] =
                sheet.templates[index as usize].matcher.as_ref()
            {
                result.names[index as usize] = (|| {
                    Some(ExpandedName {
                        local: interner.get(local.as_ref())?,
                        namespace: match namespace.as_deref() {
                            Some(namespace) => Some(interner.get(namespace)?),
                            None => None,
                        },
                    })
                })();
            }
        }
        result
    }

    pub(super) fn resolve(&self, source: &Workspace<'_>, position: usize) -> Option<ExpandedName> {
        self.identity
            .filter(|&identity| Some(identity) == source.interner().identity())
            .and_then(|_| source.storage_expanded_name(position))
    }

    pub(super) fn matches(
        &self,
        index: usize,
        name: ExpandedName,
        source: &Workspace<'_>,
    ) -> Option<bool> {
        match self.names[index] {
            Some(expected) => Some(name == expected),
            // Appends preserve existing atoms, but can introduce an initially absent name.
            None if source.interner().len() == self.interner_len => Some(false),
            None => None,
        }
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test code")]
mod tests {
    use super::*;
    use crate::dom::Document;
    use crate::stream::adapters::StringEventReader;
    use crate::xslt::prepared_stylesheet::PreparedStylesheet;
    use crate::xslt::shared_template_index::SharedTemplateIndex;
    use crate::xslt::test_support::compile;
    use alloc::boxed::Box;
    use alloc::format;
    use alloc::sync::Arc;

    #[test]
    fn non_element_name_lazy_entry_is_skipped_without_panicking() {
        let mut sheet = compile(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
                 <xsl:template match="*"/>
                 <xsl:template match="item"/>
               </xsl:stylesheet>"#,
        )
        .unwrap();
        let wildcard = sheet
            .templates
            .iter()
            .position(|template| {
                !matches!(template.matcher.as_ref(), [PatternAlt::ElementName { .. }])
            })
            .unwrap();
        let item = sheet
            .templates
            .iter()
            .position(|template| {
                matches!(template.matcher.as_ref(), [PatternAlt::ElementName { .. }])
            })
            .unwrap();
        let mut template_index = SharedTemplateIndex::default();
        template_index.lazy_names = Box::from([
            u32::try_from(wildcard).unwrap(),
            u32::try_from(item).unwrap(),
        ]);
        sheet.prepared = Arc::new(PreparedStylesheet {
            template_index,
            ..PreparedStylesheet::default()
        });
        let xml = format!("<r>{}</r>", "<item/>".repeat(64));
        let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        let workspace = Workspace::Owned(doc);
        let names = NativeTemplateNames::new(&sheet, &workspace);
        let item_pos = workspace.storage_len() - 1;
        let item_name = names.resolve(&workspace, item_pos).unwrap();
        assert_eq!(names.matches(wildcard, item_name, &workspace), Some(false));
        assert_eq!(names.matches(item, item_name, &workspace), Some(true));
    }

    #[test]
    fn admission_guard_and_missing_namespace_atom_are_exact() {
        use crate::xslt::stylesheet_document::capacity_tests::ProbeNavigator;
        use crate::xslt::transform::CompositeNavigator;

        let empty_sheet = compile(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
                 <xsl:template match="*"/>
               </xsl:stylesheet>"#,
        )
        .unwrap();
        assert!(empty_sheet.prepared.template_index.lazy_names.is_empty());

        let lazy_sheet = compile(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:p="urn:absent">
                 <xsl:template match="p:item"/>
               </xsl:stylesheet>"#,
        )
        .unwrap();
        assert_eq!(lazy_sheet.prepared.template_index.lazy_names.len(), 1);

        // 61 <item/> + sentinel + doc + <r> = 64 storage slots; 60 <item/> = 63 storage slots.
        let doc63 = Document::parse(StringEventReader::from_str(&format!(
            "<r>{}</r>",
            "<item/>".repeat(60)
        )))
        .unwrap();
        let ws63 = Workspace::Owned(doc63);
        assert_eq!(ws63.storage_len(), 63);
        assert!(
            NativeTemplateNames::new(&lazy_sheet, &ws63)
                .identity
                .is_none()
        );

        let doc64 = Document::parse(StringEventReader::from_str(&format!(
            "<r>{}</r>",
            "<item/>".repeat(61)
        )))
        .unwrap();
        let ws64 = Workspace::Owned(doc64);
        assert_eq!(ws64.storage_len(), 64);

        // Empty lazy_names skips initialization even on a 64-slot native workspace.
        assert!(
            NativeTemplateNames::new(&empty_sheet, &ws64)
                .identity
                .is_none()
        );

        // Non-native workspace skips initialization even when storage_len >= 64 and lazy_names is non-empty.
        let probe = ProbeNavigator {
            document: Document::parse(StringEventReader::from_str(&format!(
                "<r>{}</r>",
                "<item/>".repeat(61)
            )))
            .unwrap(),
            storage_len: Some(64),
            element_first: false,
            stop_before_names: false,
        };
        let non_native =
            Workspace::Borrowed(Box::new(CompositeNavigator::new(&probe, false).unwrap()));
        assert!(
            NativeTemplateNames::new(&lazy_sheet, &non_native)
                .identity
                .is_none()
        );

        // At storage_len == 64 on a native workspace, initialization activates and missing
        // namespace URI ("urn:absent") resolves to None rather than panicking.
        let names = NativeTemplateNames::new(&lazy_sheet, &ws64);
        assert!(names.identity.is_some());
        let item_name = names.resolve(&ws64, ws64.storage_len() - 1).unwrap();
        assert_eq!(names.matches(0, item_name, &ws64), Some(false));
    }
}

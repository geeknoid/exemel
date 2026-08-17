use super::fragment_copy_plan::FragmentCopyPlan;
use crate::Result;
#[cfg(test)]
use crate::dom::Navigator;
use crate::dom::ReadOnlyDocument;
use crate::schematron::compilation_error::CompilationResult;
#[cfg(test)]
use crate::schematron::expansion_budget::ExpansionBudget;
use crate::schematron::include::{SchemaNode, SchemaSources};
use alloc::boxed::Box;
#[cfg(test)]
use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt;
use core::mem;
use core::panic::RefUnwindSafe;

/// A fragment retains its original navigators, including referenced content.
/// Only the validation workspace materializes its expanded contents.
pub(crate) struct FragmentDocument {
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "the fragment keeps its source navigators alive for the schema's lifetime"
        )
    )]
    source: Arc<SchemaSources>,
    content: SchemaNode,
    charges: Box<[usize]>,
    charge_error: Option<crate::Error>,
    copy_plan: FragmentCopyPlan,
}

impl FragmentDocument {
    #[cfg(test)]
    pub(crate) fn new(document: impl Navigator + Send + 'static) -> Self {
        let sources = Arc::new(
            SchemaSources::new(
                Arc::new(document),
                BTreeMap::new(),
                ExpansionBudget::default(),
                None,
            )
            .expect("bounded fragment fixture"),
        );
        let content = sources
            .document_element()
            .expect("fragment has a document element")
            .retain();
        Self::from_source(sources, content).expect("bounded fragment fixture")
    }

    pub(crate) fn from_source(
        source: Arc<SchemaSources>,
        content: SchemaNode,
    ) -> CompilationResult<Self> {
        let mut charges = Vec::new();
        let budget = source.expansion_budget();
        let charge_error = source.fragment_charges_plan(source.resolve(content), |bytes| {
            budget.charge(mem::size_of::<usize>())?;
            charges.push(bytes);
            Ok(())
        })?;
        let copy_plan = FragmentCopyPlan::new(&source, content)?;
        Ok(Self {
            source,
            content,
            charges: charges.into_boxed_slice(),
            charge_error,
            copy_plan,
        })
    }

    #[cfg(test)]
    pub(crate) fn materialize(&self) -> Result<ReadOnlyDocument> {
        self.materialize_with_budget(&crate::xpath::MaterializationBudget::default())
    }

    pub(crate) fn materialize_with_budget(
        &self,
        budget: &crate::xpath::MaterializationBudget,
    ) -> Result<ReadOnlyDocument> {
        self.charge(budget)?;
        self.copy_plan.materialize()
    }

    /// The direct source traversal that the prepared copy plan replaces.
    #[cfg(test)]
    fn traverse_with_budget(
        &self,
        budget: &crate::xpath::MaterializationBudget,
    ) -> Result<ReadOnlyDocument> {
        self.charge(budget)?;
        self.source
            .materialize_fragment(self.source.resolve(self.content))
    }

    fn charge(&self, budget: &crate::xpath::MaterializationBudget) -> Result<()> {
        for &bytes in &self.charges {
            budget.charge(bytes)?;
        }
        if let Some(error) = &self.charge_error {
            return Err(error.clone());
        }
        Ok(())
    }
}

impl fmt::Debug for FragmentDocument {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FragmentDocument")
            .field("content", &self.content)
            .finish_non_exhaustive()
    }
}

impl RefUnwindSafe for FragmentDocument {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::ReadOnlyDocument as Document;
    use crate::stream::adapters::StringEventReader;
    use crate::xpath::MaterializationBudget;
    use alloc::format;
    use alloc::string::ToString;
    use alloc::vec;

    #[test]
    fn fragments_preserve_default_namespaces_and_explicit_namespace_undeclarations() {
        let fragment = FragmentDocument::new(
            Document::parse(crate::stream::adapters::StringEventReader::from_str(
                "<f xmlns='urn:outer'><plain xmlns=''/><same/><p:child xmlns:p='urn:p'/></f>",
            ))
            .expect("fixture"),
        );
        for document in [
            fragment.materialize().expect("prepared copy"),
            fragment
                .traverse_with_budget(&MaterializationBudget::default())
                .expect("direct traversal"),
        ] {
            let children: Vec<_> = document
                .document_element()
                .expect("wrapper")
                .as_node()
                .child_elements()
                .map(|child| {
                    (
                        child.local_name().to_string(),
                        child.namespace_uri().map(ToString::to_string),
                    )
                })
                .collect();
            assert_eq!(
                children,
                [
                    ("plain".into(), None),
                    ("same".into(), Some("urn:outer".into())),
                    ("child".into(), Some("urn:p".into())),
                ]
            );
        }
    }

    #[test]
    fn deferred_fragment_charging_preserves_its_original_reference_error_order() {
        let fragment = FragmentDocument::new(
            Document::parse(crate::stream::adapters::StringEventReader::from_str(
                "<f><left><include href='left.xml'/></left><right><include href='right.xml'/></right></f>",
            ))
            .expect("fixture"),
        );
        let charge_error = fragment
            .charge(&MaterializationBudget::default())
            .expect_err("the reverse charge traversal reaches the right reference first")
            .to_string();
        let copy_error = fragment
            .copy_plan
            .materialize()
            .expect_err("the document-order copy reaches the left reference first")
            .to_string();
        assert_ne!(charge_error, copy_error);
        assert_eq!(
            fragment
                .materialize()
                .expect_err("deferred charge error")
                .to_string(),
            charge_error
        );
    }

    #[test]
    fn compact_fragments_preserve_inherited_namespaces_shadowing_and_ids() {
        let fragment = FragmentDocument::new(
            Document::parse(crate::stream::adapters::StringEventReader::from_str(
                r#"<f xmlns:p="urn:outer"><p:item xml:id="target" p:key="outer">
                    <p:child xmlns:p="urn:inner" p:key="inner"/>
                </p:item></f>"#,
            ))
            .expect("fixture"),
        );
        assert!(
            format!("{fragment:?}").contains("FragmentDocument { content: "),
            "{fragment:?}"
        );
        let prepared: Document = fragment.materialize().expect("prepared copy");
        let traversed = fragment
            .source
            .materialize_fragment(fragment.source.resolve(fragment.content))
            .expect("direct traversal");
        for document in [prepared, traversed] {
            let handle = document
                .element_by_id_handle("target")
                .expect("xml:id index");
            let item = document.resolve_element(handle).expect("indexed element");
            assert_eq!(item.namespace_uri(), Some("urn:outer"));
            assert_eq!(
                item.attribute_ns(Some("urn:outer"), "key").as_deref(),
                Some("outer")
            );
            let child = item
                .as_node()
                .child_elements()
                .next()
                .expect("nested element");
            assert_eq!(child.namespace_uri(), Some("urn:inner"));
            assert_eq!(
                child.attribute_ns(Some("urn:inner"), "key").as_deref(),
                Some("inner")
            );
        }
    }

    #[test]
    fn prepared_traversal_errors_remain_deferred_and_follow_budget_failures() {
        let fragment = FragmentDocument::new(
            Document::parse(StringEventReader::from_str(
                "<f><a/><include href='missing.xml'/></f>",
            ))
            .expect("fixture"),
        );
        let original = fragment
            .source
            .materialize_fragment(fragment.source.resolve(fragment.content))
            .expect_err("unresolved reference");
        let plan =
            FragmentCopyPlan::new(&fragment.source, fragment.content).expect("deferred plan");
        assert_eq!(
            plan.materialize()
                .expect_err("deferred copy error")
                .to_string(),
            original.to_string()
        );
        assert_eq!(
            fragment
                .materialize()
                .expect_err("deferred charge error")
                .to_string(),
            original.to_string()
        );
        assert!(
            fragment
                .materialize_with_budget(&MaterializationBudget::new(0))
                .expect_err("allowance is charged before the deferred error")
                .to_string()
                .contains("materialization budget exceeded")
        );
    }

    #[test]
    fn from_source_propagates_expansion_budget_errors_while_recording_charge_plan() {
        let document =
            Document::parse(StringEventReader::from_str("<f><a/></f>")).expect("fixture");
        let sources = Arc::new(
            SchemaSources::new(
                Arc::new(document),
                BTreeMap::new(),
                ExpansionBudget::default(),
                None,
            )
            .expect("sources build"),
        );
        // Drain expansion budget completely so recording the first charge entry fails on L62/L61.
        let budget = sources.expansion_budget();
        for bit in (0..usize::BITS).rev() {
            let _ = budget.charge(1_usize << bit);
        }
        let content = sources
            .document_element()
            .expect("fragment has root")
            .retain();
        let error = FragmentDocument::from_source(sources, content)
            .expect_err("recording the first charge entry must fail on exhausted expansion budget");
        assert!(matches!(
            error,
            crate::schematron::CompilationError::ResourceLimit {
                resource: crate::schematron::CompilationResource::ExpansionBytes,
                ..
            }
        ));
    }

    #[test]
    fn prepared_copy_matches_traversal_and_preserves_charge_boundaries() {
        let fragment = FragmentDocument::new(
            Document::parse(StringEventReader::from_str(
                r#"<f xmlns:p="urn:outer" xml:base="dir/"><!--omit--><?omit top?>
                <p:a xml:id="same" ref="document('aux.xml')">
                before<![CDATA[ middle ]]><b xmlns="urn:default" xmlns:p="urn:inner" p:x="v"/>
                <!--keep--><?keep data?>after</p:a><plain xmlns=""/>
                </f>"#,
            ))
            .expect("fixture"),
        );
        let expected = fragment
            .traverse_with_budget(&MaterializationBudget::default())
            .expect("source traversal")
            .to_xml_string()
            .expect("reference serialization");
        assert!(expected.contains("document('aux.xml')"));
        assert!(!expected.contains("omit"));
        assert!(expected.contains("<!--keep-->"));
        let mut limits = vec![0];
        let mut total = 0;
        for &charge in &fragment.charges {
            total += charge;
            limits.extend([total.saturating_sub(1), total, total + 1]);
        }
        for limit in limits {
            let prepared_budget = MaterializationBudget::new(limit);
            let reference_budget = MaterializationBudget::new(limit);
            let serialize = |result: crate::Result<Document>| {
                result
                    .and_then(|document| document.to_xml_string())
                    .map_err(|error| error.to_string())
            };
            let prepared = serialize(fragment.materialize_with_budget(&prepared_budget));
            let original = serialize(fragment.traverse_with_budget(&reference_budget));
            assert_eq!(prepared, original, "limit {limit}");
            if let Ok(actual) = prepared {
                assert_eq!(actual, expected);
            }
            for charge in [1, 8, 256] {
                assert_eq!(
                    prepared_budget
                        .charge(charge)
                        .map_err(|error| error.to_string()),
                    reference_budget
                        .charge(charge)
                        .map_err(|error| error.to_string()),
                    "remaining allowance at limit {limit}"
                );
            }
        }
    }

    #[test]
    fn repeated_fragment_materialization_shares_the_validation_allowance() {
        let fragment = FragmentDocument::new(
            Document::parse(StringEventReader::from_str("<f>t</f>")).expect("fixture"),
        );
        let budget = MaterializationBudget::new(1024);
        fragment
            .materialize_with_budget(&budget)
            .expect("first bounded copy");
        fragment
            .materialize_with_budget(&budget)
            .expect_err("second copy exceeds shared allowance");
        fragment
            .materialize_with_budget(&MaterializationBudget::new(1024))
            .expect("a new validation has an independent allowance");
    }
}

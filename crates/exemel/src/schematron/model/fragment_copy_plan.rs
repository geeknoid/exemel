use crate::dom::ReadOnlyDocument;
use crate::dom::ro_store::RoBuilder;
use crate::schematron::compilation_error::CompilationResult;
use crate::schematron::error::err;
use crate::schematron::include::{SchemaNode, SchemaSources};
use crate::sink::{Sink, SinkAttr, SinkNs};
use crate::{Declaration, Error, Result};
use alloc::boxed::Box;
use alloc::vec::Vec;

struct Name {
    prefix: Option<Box<str>>,
    local: Box<str>,
}

impl Name {
    fn new(prefix: Option<&str>, local: &str) -> Self {
        Self {
            prefix: prefix.map(Into::into),
            local: local.into(),
        }
    }
}

enum Instruction {
    Open {
        name: Name,
        attributes: Box<[(Name, Box<str>)]>,
        namespaces: Box<[Namespace]>,
    },
    Close(Name),
    Text(Box<str>),
    Comment(Box<str>),
    Pi(Box<str>, Box<str>),
}

type Namespace = (Option<Box<str>>, Box<str>);

#[derive(Default)]
pub(super) struct FragmentCopyPlan {
    instructions: Vec<Instruction>,
    error: Option<Error>,
}

impl FragmentCopyPlan {
    pub(super) fn new(source: &SchemaSources, content: SchemaNode) -> CompilationResult<Self> {
        let mut plan = Self::default();
        // Replay the valid prefix before returning a deferred traversal error; propagate
        // expansion budget failures immediately to abort compilation.
        plan.error = source.write_fragment_plan(source.resolve(content), &mut plan)?;
        // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="Only spare immutable copy-plan instruction capacity is released; replay uses the same instructions.")]
        plan.instructions.shrink_to_fit();
        Ok(plan)
    }

    pub(super) fn materialize(&self) -> Result<ReadOnlyDocument> {
        self.materialize_with_sink(RoBuilder::new_fragment()?)
    }

    fn materialize_with_sink(&self, mut sink: RoBuilder) -> Result<ReadOnlyDocument> {
        let mut attributes = Vec::new();
        let mut namespaces = Vec::new();
        for instruction in &self.instructions {
            match instruction {
                Instruction::Open {
                    name,
                    attributes: prepared_attributes,
                    namespaces: prepared_namespaces,
                } => {
                    attributes.clear();
                    attributes.extend(prepared_attributes.iter().map(|(name, value)| SinkAttr {
                        prefix: name.prefix.as_deref(),
                        local: &name.local,
                        value,
                    }));
                    namespaces.clear();
                    namespaces.extend(prepared_namespaces.iter().map(|(prefix, uri)| SinkNs {
                        prefix: prefix.as_deref(),
                        uri,
                    }));
                    sink.start_element(
                        name.prefix.as_deref(),
                        &name.local,
                        &attributes,
                        &namespaces,
                    )?;
                }
                Instruction::Close(name) => {
                    // #[gamma::skip(try.propagate_to_unwrap, tag="equivalent", reason="RoBuilder::end_element only pops its already-validated frame and returns Ok.")]
                    sink.end_element(name.prefix.as_deref(), &name.local)?;
                }
                Instruction::Text(text) => sink.text(text)?,
                Instruction::Comment(text) => sink.comment(text)?,
                Instruction::Pi(target, text) => sink.processing_instruction(target, text)?,
            }
        }
        if let Some(error) = &self.error {
            return Err(error.clone());
        }
        Ok(sink.finish())
    }
}

impl Sink for FragmentCopyPlan {
    type Error = Error;

    fn start_document(&mut self, _: Option<&Declaration>) -> Result<()> {
        Err(err("unexpected document in Schematron fragment copy plan"))
    }

    fn doctype(&mut self, _: &str, _: Option<&str>, _: Option<&str>) -> Result<()> {
        Err(err("unexpected doctype in Schematron fragment copy plan"))
    }

    fn start_element(
        &mut self,
        prefix: Option<&str>,
        local: &str,
        attributes: &[SinkAttr<'_>],
        namespaces: &[SinkNs<'_>],
    ) -> Result<()> {
        self.instructions.push(Instruction::Open {
            name: Name::new(prefix, local),
            attributes: attributes
                .iter()
                .map(|attribute| {
                    (
                        Name::new(attribute.prefix, attribute.local),
                        attribute.value.into(),
                    )
                })
                .collect(),
            namespaces: namespaces
                .iter()
                .map(|namespace| (namespace.prefix.map(Into::into), namespace.uri.into()))
                .collect(),
        });
        Ok(())
    }

    // #[gamma::skip(parameter.default_shadow, tag="equivalent", reason="The close instruction's prefix is passed only to RoBuilder::end_element, which ignores both closing-name arguments and pops the structural frame.")]
    fn end_element(&mut self, prefix: Option<&str>, local: &str) -> Result<()> {
        self.instructions
            .push(Instruction::Close(Name::new(prefix, local)));
        Ok(())
    }

    fn text(&mut self, text: &str) -> Result<()> {
        self.instructions.push(Instruction::Text(text.into()));
        Ok(())
    }

    fn cdata(&mut self, text: &str) -> Result<()> {
        self.text(text)
    }

    fn comment(&mut self, text: &str) -> Result<()> {
        self.instructions.push(Instruction::Comment(text.into()));
        Ok(())
    }

    fn processing_instruction(&mut self, target: &str, data: &str) -> Result<()> {
        self.instructions
            .push(Instruction::Pi(target.into(), data.into()));
        Ok(())
    }

    fn end_document(&mut self) -> Result<()> {
        Err(err(
            "unexpected document end in Schematron fragment copy plan",
        ))
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test assertions")]
mod tests {
    #[cfg(feature = "std")]
    #[test]
    fn fragment_materialization_returns_document_identity_exhaustion_without_unwinding() {
        let plan = super::FragmentCopyPlan::default();
        crate::dom::DocTag::with_identity_exhausted(|| {
            let error = plan
                .materialize()
                .expect_err("fragment identity exhaustion");
            assert_eq!(error.context(), Some("document identity capacity exceeded"));
        });
    }
    use super::{FragmentCopyPlan, Sink};

    #[test]
    fn fragment_replay_returns_each_real_node_budget_failure() {
        use crate::dom::ro_store::RoBuilder;
        for operation in ["open", "text", "comment", "pi"] {
            let mut plan = FragmentCopyPlan::default();
            plan.start_element(None, "fragment", &[], &[]).unwrap();
            match operation {
                "text" => plan.text("payload").unwrap(),
                "comment" => plan.comment("note").unwrap(),
                "pi" => plan.processing_instruction("work", "data").unwrap(),
                _ => {}
            }
            plan.end_element(None, "fragment").unwrap();
            let quota = if operation == "open" { 2 } else { 3 };
            let builder = RoBuilder::fragment_with_node_limit(quota).unwrap();
            assert!(
                plan.materialize_with_sink(builder)
                    .unwrap_err()
                    .is_capacity_exceeded(),
                "{operation}"
            );
            let builder = RoBuilder::fragment_with_node_limit(quota + 1).unwrap();
            assert!(plan.materialize_with_sink(builder).is_ok(), "{operation}");
        }
    }

    #[test]
    fn document_boundaries_are_rejected_without_discarding_fragment_content() {
        let mut plan = FragmentCopyPlan::default();
        for (error, expected) in [
            (
                plan.start_document(None).unwrap_err(),
                "unexpected document in Schematron fragment copy plan",
            ),
            (
                plan.doctype("r", None, None).unwrap_err(),
                "unexpected doctype in Schematron fragment copy plan",
            ),
            (
                plan.end_document().unwrap_err(),
                "unexpected document end in Schematron fragment copy plan",
            ),
        ] {
            assert_eq!(error.context(), Some(expected));
        }
        plan.start_element(None, "fragment", &[], &[]).unwrap();
        plan.cdata("<&").unwrap();
        plan.end_element(None, "fragment").unwrap();
        assert_eq!(
            plan.materialize().unwrap().to_xml_string().unwrap(),
            "<fragment>&lt;&amp;</fragment>"
        );
    }
}

#[cfg(feature = "xinclude")]
use alloc::string::String;
use alloc::vec::Vec;

use crate::Interner;
use crate::reader::PushReader;
use crate::stream::adapters::EventReader;

pub(super) enum IdDeclarations<'a> {
    Native(Vec<crate::reader::DeclaredIdAttribute>, &'a Interner),
    Borrowed(Vec<crate::model::DeclaredIdAttribute<'a>>),
}

pub(super) struct DtdMetadata<'a> {
    pub declared_ids: IdDeclarations<'a>,
    pub unparsed_entities: Vec<(&'a str, &'a str)>,
}

impl<'a> DtdMetadata<'a> {
    pub(super) fn from_parser(reader: &'a PushReader) -> Self {
        Self {
            declared_ids: IdDeclarations::Native(
                reader.declared_id_attributes().collect(),
                reader.interner(),
            ),
            unparsed_entities: reader
                .unparsed_entities()
                .iter()
                .map(|(name, system_id)| (name.as_ref(), system_id.as_ref()))
                .collect(),
        }
    }

    pub(super) fn from_reader<'input>(reader: &'a impl EventReader<'input>) -> Self {
        let mut unparsed_entities = Vec::new();
        reader.for_each_unparsed_entity(&mut |name, system_id| {
            unparsed_entities.push((name, system_id));
        });
        Self {
            declared_ids: IdDeclarations::Borrowed(reader.declared_id_attributes()),
            unparsed_entities,
        }
    }
}

#[cfg(feature = "xinclude")]
#[derive(Debug, Default)]
pub(super) struct OwnedDtdMetadata {
    declared_ids: Vec<(String, String)>,
    unparsed_entities: Vec<(String, String)>,
}

#[cfg(feature = "xinclude")]
impl OwnedDtdMetadata {
    pub(super) fn from_metadata(metadata: &DtdMetadata<'_>) -> Self {
        let declared_ids = match &metadata.declared_ids {
            IdDeclarations::Native(declarations, names) => declarations
                .iter()
                .map(|declaration| {
                    (
                        String::from(names.resolve(declaration.element_qname())),
                        String::from(names.resolve(declaration.attribute_qname())),
                    )
                })
                .collect(),
            IdDeclarations::Borrowed(declarations) => declarations
                .iter()
                .map(|declaration| {
                    (
                        String::from(declaration.element_qname()),
                        String::from(declaration.attribute_qname()),
                    )
                })
                .collect(),
        };
        Self {
            declared_ids,
            unparsed_entities: metadata
                .unparsed_entities
                .iter()
                .map(|(name, uri)| (String::from(*name), String::from(*uri)))
                .collect(),
        }
    }

    pub(super) fn borrowed(&self) -> DtdMetadata<'_> {
        DtdMetadata {
            declared_ids: IdDeclarations::Borrowed(
                self.declared_ids
                    .iter()
                    .map(|(element, attribute)| {
                        crate::model::DeclaredIdAttribute::new(element, attribute)
                    })
                    .collect(),
            ),
            unparsed_entities: self
                .unparsed_entities
                .iter()
                .map(|(name, uri)| (name.as_str(), uri.as_str()))
                .collect(),
        }
    }
}

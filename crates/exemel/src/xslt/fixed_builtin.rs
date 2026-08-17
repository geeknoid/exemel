#[derive(Clone, Copy)]
pub(super) enum FixedBuiltin {
    Current,
    Id,
    Key,
    FormatNumber,
    GenerateId,
    SystemProperty,
    UnparsedEntityUri,
    FunctionAvailable,
    ElementAvailable,
    Document,
    NodeSet,
}

impl FixedBuiltin {
    pub(super) fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "current" => Self::Current,
            "id" => Self::Id,
            "key" => Self::Key,
            "format-number" => Self::FormatNumber,
            "generate-id" => Self::GenerateId,
            "system-property" => Self::SystemProperty,
            "unparsed-entity-uri" => Self::UnparsedEntityUri,
            "function-available" => Self::FunctionAvailable,
            "element-available" => Self::ElementAvailable,
            "document" => Self::Document,
            "node-set" => Self::NodeSet,
            _ => return None,
        })
    }
}

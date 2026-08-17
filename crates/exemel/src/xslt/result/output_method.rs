//! XSLT output method.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum OutputMethod {
    #[default]
    Xml,
    Html,
    Text,
}

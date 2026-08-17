//! Borrowed event fixtures shared by serialization and append benchmarks.

use exemel::model::{XmlEvent, XmlName};

pub(crate) fn qualified<'a>(local: &'a str, namespace: &'a str, prefix: &'a str) -> XmlName<'a> {
    XmlName {
        local,
        namespace: Some(namespace),
        prefix: Some(prefix),
    }
}

pub(crate) fn reborrow<'a>(event: &'a XmlEvent<'_, '_>) -> XmlEvent<'a, 'a> {
    XmlEvent::new(event.kind()).with_origin(event.event_origin())
}

macro_rules! element {
    ($start:ident, $end:ident, $name:expr, $attributes:expr, $namespaces:expr $(,)?) => {
        let name = $name;
        let attributes: Vec<exemel::model::Attribute<'_>> = $attributes
            .iter()
            .map(|&(name, value)| exemel::model::Attribute { name, value })
            .collect();
        let namespaces: Vec<exemel::model::NamespaceBinding<'_>> = $namespaces
            .iter()
            .map(|&(prefix, uri)| exemel::model::NamespaceBinding { prefix, uri })
            .collect();
        let $start = exemel::model::XmlEvent::start_element(name)
            .with_attributes(&attributes)
            .unwrap()
            .with_namespaces(&namespaces)
            .unwrap();
        let $end = exemel::model::XmlEvent::end_element(name);
    };
}
pub(crate) use element;

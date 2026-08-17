//! Independent XML comparisons that retain names, values, text, comments, and instructions.

pub(crate) type ExpandedName = (Option<String>, String);
type Attribute = (ExpandedName, String);

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Content {
    Start(usize, ExpandedName, Vec<Attribute>),
    End(usize),
    Text(usize, String),
    Comment(usize, String),
    Instruction(usize, String, Option<String>),
}

pub(crate) fn expanded_name(namespace: Option<&str>, local: &str) -> ExpandedName {
    (
        namespace
            .filter(|namespace| !namespace.is_empty())
            .map(str::to_owned),
        local.to_owned(),
    )
}

pub(crate) fn infoset(xml: &str) -> Vec<Content> {
    let document = roxmltree::Document::parse(xml).expect("compared XML must be well formed");
    let mut output = Vec::new();
    for node in document.root().children() {
        collect(node, 0, &mut output);
    }
    output
}

fn collect(node: roxmltree::Node<'_, '_>, depth: usize, output: &mut Vec<Content>) {
    match node.node_type() {
        roxmltree::NodeType::Text => output.push(Content::Text(
            depth,
            node.text().expect("text node contents").to_owned(),
        )),
        roxmltree::NodeType::Comment => output.push(Content::Comment(
            depth,
            node.text().expect("comment contents").to_owned(),
        )),
        roxmltree::NodeType::PI => {
            let instruction = node.pi().expect("processing instruction contents");
            output.push(Content::Instruction(
                depth,
                instruction.target.to_owned(),
                instruction.value.map(str::to_owned),
            ));
        }
        roxmltree::NodeType::Element => {
            let tag = node.tag_name();
            let mut attributes: Vec<_> = node
                .attributes()
                .map(|attribute| {
                    (
                        expanded_name(attribute.namespace(), attribute.name()),
                        attribute.value().to_owned(),
                    )
                })
                .collect();
            attributes.sort();
            output.push(Content::Start(
                depth,
                expanded_name(tag.namespace(), tag.name()),
                attributes,
            ));
            for child in node.children() {
                collect(child, depth + 1, output);
            }
            output.push(Content::End(depth));
        }
        roxmltree::NodeType::Root => unreachable!("only document children are compared"),
    }
}

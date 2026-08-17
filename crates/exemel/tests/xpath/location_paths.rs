#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::assertions_on_result_states,
    clippy::expect_used,
    reason = "test code"
)]
//! Location paths: axes, node tests, name tests, unions, and document order.

use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};
use crate::support::{count, doc, elem, nodes, root, string};
use exemel::dom::ElementHandle;
use exemel::dom::NavigatorExt;
use exemel::dom::NodeHandle;
use exemel::xpath::{Context, Value, XPath};
use std::fmt::Write as _;

#[test]
fn absolute_paths_use_the_context_tree_in_a_multi_document_arena() {
    let mut d = doc("<primary><item>primary</item></primary>");
    let secondary = doc("<secondary><item>secondary</item></secondary>");
    let secondary_root = d.append_document(&secondary).unwrap().as_node();
    let context = NavigatorExt::node(&d, secondary_root).unwrap();
    assert_eq!(
        XPath::compile("string(/secondary/item)")
            .unwrap()
            .evaluate(context)
            .unwrap(),
        Value::Str("secondary".to_owned())
    );
    assert_eq!(
        XPath::compile("count(/secondary/item)")
            .unwrap()
            .evaluate(context)
            .unwrap(),
        Value::Num(1.0)
    );
    assert_eq!(
        XPath::compile("boolean(/secondary/item)")
            .unwrap()
            .evaluate(context)
            .unwrap(),
        Value::Bool(true)
    );
    let override_context = Context::new().with_context_root(d.root_handle().as_node());
    assert_eq!(
        XPath::compile("string(/primary/item)")
            .unwrap()
            .evaluate_with(context, &override_context)
            .unwrap(),
        Value::Str("primary".to_owned())
    );
}

#[test]
fn child_and_descendant_paths() {
    let d = doc("<r><a><b/><b/></a><c><b/></c></r>");
    assert_eq!(count(&d, "/r/a/b"), 2);
    assert_eq!(count(&d, "//b"), 3);
    assert_eq!(count(&d, "/r/*"), 2);
    assert_eq!(count(&d, "//*"), 6); // r,a,b,b,c,b
}

#[test]
fn overlapping_preceding_siblings_preserve_nodes_and_positions() {
    let xml = format!(
        "<r><g><item id='a'/><item id='b'/><!--c--><?pi x?>{}<item id='c'/></g>\
         <g><item id='d'/>{}</g></r>",
        "<tail/>".repeat(32),
        "<tail/>".repeat(8)
    );
    let d = doc(&xml);
    let ids = |expr| {
        XPath::compile(expr)
            .unwrap()
            .select_nodes(
                NavigatorExt::node(&d, d.root_handle().as_node()).expect("retained source node"),
            )
            .unwrap()
            .iter()
            .map(|&node| {
                d.resolve(node)
                    .unwrap()
                    .as_element()
                    .unwrap()
                    .attribute("id")
                    .as_deref()
                    .unwrap()
                    .to_owned()
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(ids("//tail/preceding-sibling::item"), ["a", "b", "d"]);
    assert_eq!(ids("//tail/preceding-sibling::item[1]"), ["b", "d"]);
    assert_eq!(
        ids("//tail/preceding-sibling::item/following-sibling::item[1]"),
        ["b", "c"]
    );
    assert_eq!(count(&d, "//tail/preceding-sibling::node()"), 43);
    assert_eq!(count(&d, "//item/@id/preceding-sibling::node()"), 0);
}

#[test]
fn attribute_steps_filter_and_select_values() {
    let d = doc(r#"<r><a x="1"/><a x="2"/><a/></r>"#);
    assert_eq!(count(&d, "/r/a[@x]"), 2);
    assert_eq!(count(&d, "/r/a[@x='2']"), 1);
    assert_eq!(string(&d, "/r/a[1]/@x"), "1");
}

#[test]
fn union_and_axes() {
    let d = doc("<r><a/><b/><c/></r>");
    assert_eq!(count(&d, "/r/a | /r/c"), 2);
    let root = d
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let b = d
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .nth(1)
        .unwrap();
    let xp = XPath::compile("preceding-sibling::*").unwrap();
    assert_eq!(
        xp.select_nodes(NavigatorExt::node(&d, b).expect("retained source node"))
            .unwrap()
            .len(),
        1
    ); // a
    let xp2 = XPath::compile("following-sibling::*").unwrap();
    assert_eq!(
        xp2.select_nodes(NavigatorExt::node(&d, b).expect("retained source node"))
            .unwrap()
            .len(),
        1
    ); // c
    let xp3 = XPath::compile("ancestor::r").unwrap();
    assert_eq!(
        xp3.select_nodes(NavigatorExt::node(&d, b).expect("retained source node"))
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn reordered_union_preserves_order_across_repeated_queries_and_mutations() {
    let mut d = doc("<r><item id='a'/><other id='b'/><item id='c'/></r>");
    let root = d
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let ids: Vec<_> = d
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .collect();
    let xp = XPath::compile("//item | //other").unwrap();

    d.edit(ids[0]).unwrap().insert_before(ids[2]).unwrap();
    for _ in 0..3 {
        assert_eq!(
            xp.select_nodes(
                NavigatorExt::node(&d, d.root_handle().as_node()).expect("retained source node")
            )
            .unwrap(),
            [ids[2], ids[0], ids[1]]
        );
    }
    d.edit(ids[1]).unwrap().insert_after(ids[2]).unwrap();
    assert_eq!(
        xp.select_nodes(
            NavigatorExt::node(&d, d.root_handle().as_node()).expect("retained source node")
        )
        .unwrap(),
        [ids[0], ids[1], ids[2]]
    );
    d.edit(ids[0])
        .unwrap()
        .into_element()
        .unwrap()
        .set_attribute("new", "value")
        .unwrap();
    assert_eq!(
        xp.select_nodes(
            NavigatorExt::node(&d, d.root_handle().as_node()).expect("retained source node")
        )
        .unwrap(),
        [ids[0], ids[1], ids[2]]
    );
}

#[test]
fn text_and_node_tests() {
    let d = doc("<r>x<a/>y<!--c--></r>");
    assert_eq!(count(&d, "/r/text()"), 2);
    assert_eq!(count(&d, "/r/comment()"), 1);
    assert_eq!(count(&d, "/r/node()"), 4); // text, a, text, comment
}

#[test]
fn results_in_document_order() {
    let d = doc("<r><a/><b/><c/></r>");
    let xp = XPath::compile("/r/c | /r/a | /r/b").unwrap();
    let nodes = xp
        .select_nodes(
            NavigatorExt::node(&d, d.root_handle().as_node()).expect("retained source node"),
        )
        .unwrap();
    let names: Vec<_> = nodes
        .iter()
        .map(|&n| d.local_name(n).unwrap().to_string())
        .collect();
    assert_eq!(names, ["a", "b", "c"]);
}

#[test]
fn single_context_forward_axis_stays_in_document_order() {
    // Exercises the sort-skip fast path (single context node, forward axis) and the
    // multi-context path (which must still sort). Names are unique so order is observable.
    let d = doc("<r><a><a1/><a2/></a><b><b1/><b2/></b></r>");
    // descendant axis from a single root: fast path (no sort).
    let names: Vec<_> = XPath::compile("//*")
        .unwrap()
        .select_nodes(
            NavigatorExt::node(&d, d.root_handle().as_node()).expect("retained source node"),
        )
        .unwrap()
        .iter()
        .map(|&n| d.local_name(n).unwrap().to_string())
        .collect();
    assert_eq!(names, ["r", "a", "a1", "a2", "b", "b1", "b2"]);
    // child axis over multiple contexts (the two grandparents): must still be ordered.
    let names: Vec<_> = XPath::compile("/r/*/*")
        .unwrap()
        .select_nodes(
            NavigatorExt::node(&d, d.root_handle().as_node()).expect("retained source node"),
        )
        .unwrap()
        .iter()
        .map(|&n| d.local_name(n).unwrap().to_string())
        .collect();
    assert_eq!(names, ["a1", "a2", "b1", "b2"]);
    // A prefixed/wildcard name test through the resolved matcher.
    assert_eq!(count(&d, "//a1"), 1);
    assert_eq!(count(&d, "descendant::*"), 7);
}

#[test]
fn name_index_descendant_variants() {
    // Mixed namespaces with the same local name, nested, plus descendant-or-self — all routed
    // through the element-name index fast path.
    let d = doc(r#"<r xmlns:a="urn:a"><a:x/><x/><g><a:x/><x/><x/></g></r>"#);
    // Unprefixed //x matches only the no-namespace x elements (one direct, two in g).
    assert_eq!(count(&d, "//x"), 3);
    // Prefixed matches only the namespaced ones.
    let nsq = Context::new().with_namespace("q", "urn:a");
    let ns_count = |e: &str| match XPath::compile(e)
        .unwrap()
        .evaluate_with(
            NavigatorExt::node(&d, d.root_handle().as_node()).expect("retained source node"),
            &nsq,
        )
        .unwrap()
    {
        Value::Nodes(v) => v.len(),
        _ => panic!("not a node-set"),
    };
    assert_eq!(ns_count("//q:x"), 2);
    // descendant from an inner context: only descendants of g.
    assert_eq!(count(&d, "/r/g/descendant::x"), 2);
    // descendant-or-self includes a matching self.
    assert_eq!(count(&d, "//g/descendant-or-self::g"), 1);
    // explicit descendant:: name test also uses the index.
    assert_eq!(count(&d, "descendant::x"), 3);
    // wildcard local falls back to a scan (index only keys concrete names).
    assert_eq!(count(&d, "//g/*"), 3);
}

#[test]
fn namespace_axis_name_test_and_naming() {
    let d = doc(r#"<r xmlns:p="urn:x"/>"#);
    assert_eq!(count(&d, "/r/namespace::p"), 1);
    assert_eq!(count(&d, "/r/namespace::q"), 0);
    // A prefixed name test never matches a namespace node.
    assert_eq!(count(&d, "/r/namespace::x:y"), 0);
    assert_eq!(string(&d, "name(/r/namespace::*)"), "p");
    assert_eq!(string(&d, "local-name(/r/namespace::*)"), "p");
}

#[test]
fn preceding_sibling_union_handles_disjoint_parents_and_attribute_contexts() {
    let mut xml = String::from("<root>");
    for _ in 0..32 {
        xml.push_str("<group><s/></group>");
    }
    xml.push_str("</root>");
    let disjoint = doc(&xml);
    assert_eq!(
        nodes(&disjoint, "//s/preceding-sibling::s"),
        [] as [NodeHandle; 0]
    );

    let mut xml = String::from("<root>");
    for index in 0..40 {
        if index == 30 {
            xml.push_str("<s id='picked'/>");
        } else {
            xml.push_str("<s/>");
        }
    }
    xml.push_str("</root>");
    let mixed = doc(&xml);
    assert_eq!(nodes(&mixed, "//s | //@id").len(), 41);
    assert_eq!(
        nodes(&mixed, "(//s | //@id)/preceding-sibling::s"),
        nodes(&mixed, "//s[position()!=last()]")
    );
    assert_eq!(
        nodes(&mixed, "//s/ancestor-or-self::node()/preceding-sibling::s"),
        nodes(&mixed, "//s[position()!=last()]")
    );
}

#[test]
fn preceding_sibling_union_skips_a_detached_context() {
    let mut d = doc("<r/>");
    let mut detached = d.create_element("d").unwrap();
    let first = detached.append_element("c1").unwrap().into_handle();
    detached.append_element("c2").unwrap();
    let detached = detached.into_handle();
    assert_eq!(
        XPath::compile("descendant-or-self::node()/preceding-sibling::node()")
            .unwrap()
            .select_nodes(NavigatorExt::node(&d, detached.as_node()).expect("retained source node"))
            .unwrap(),
        [first.as_node()]
    );
}

#[test]
fn namespace_axis_omits_an_undeclared_default_namespace() {
    let d = doc(r#"<r xmlns="urn:d" xmlns:p="urn:p"><e xmlns=""/></r>"#);
    assert_eq!(count(&d, "/*/namespace::*"), 3);
    assert_eq!(count(&d, "/*/*/namespace::*"), 2);
    assert_eq!(string(&d, "name(/*/*/namespace::*[. = 'urn:p'])"), "p");
}

#[test]
fn all_axes_node_tests_and_namespace_matching() {
    let d = doc(
        r#"<?top data?><r xmlns:p="urn:p" id="root"><p:a id="a1"><b id="b1">1</b><b id="b2">2</b></p:a><c id="c1"/><?pi data?><d id="d1"><e/></d><!--tail--></r>"#,
    );
    let ctx = Context::new().with_namespace("p", "urn:p");
    assert_eq!(nodes(&d, "/").len(), 1);
    assert!(
        XPath::compile("descendant::b")
            .unwrap()
            .evaluate_with(
                NavigatorExt::node(&d, elem(&d)).expect("retained source node"),
                &ctx
            )
            .unwrap()
            .to_boolean()
    );
    assert!(
        XPath::compile("self::r")
            .unwrap()
            .evaluate_with(
                NavigatorExt::node(&d, elem(&d)).expect("retained source node"),
                &ctx
            )
            .unwrap()
            .to_boolean()
    );
    assert!(
        XPath::compile("parent::node()")
            .unwrap()
            .evaluate(NavigatorExt::node(&d, elem(&d)).expect("retained source node"))
            .unwrap()
            .to_boolean()
    );
    assert!(
        XPath::compile("ancestor-or-self::node()")
            .unwrap()
            .evaluate(NavigatorExt::node(&d, elem(&d)).expect("retained source node"))
            .unwrap()
            .to_boolean()
    );
    assert!(
        XPath::compile("descendant-or-self::node()")
            .unwrap()
            .evaluate(NavigatorExt::node(&d, elem(&d)).expect("retained source node"))
            .unwrap()
            .to_boolean()
    );

    let b1 = XPath::compile("//b[@id='b1']")
        .unwrap()
        .select_nodes(NavigatorExt::node(&d, root(&d)).expect("retained source node"))
        .unwrap()
        .remove(0);
    let b2 = XPath::compile("//b[@id='b2']")
        .unwrap()
        .select_nodes(NavigatorExt::node(&d, root(&d)).expect("retained source node"))
        .unwrap()
        .remove(0);
    assert!(
        XPath::compile("ancestor::p:a")
            .unwrap()
            .evaluate_with(
                NavigatorExt::node(&d, b1).expect("retained source node"),
                &ctx
            )
            .unwrap()
            .to_boolean()
    );
    assert_eq!(
        XPath::compile("following-sibling::*")
            .unwrap()
            .select_nodes(NavigatorExt::node(&d, b1).expect("retained source node"))
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        XPath::compile("preceding-sibling::*")
            .unwrap()
            .select_nodes(NavigatorExt::node(&d, b2).expect("retained source node"))
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        XPath::compile("following::*")
            .unwrap()
            .select_nodes(NavigatorExt::node(&d, b1).expect("retained source node"))
            .unwrap()
            .len(),
        4
    );
    assert_eq!(
        XPath::compile("preceding::*")
            .unwrap()
            .select_nodes(NavigatorExt::node(&d, b2).expect("retained source node"))
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        XPath::compile("../b[2]")
            .unwrap()
            .select_nodes(NavigatorExt::node(&d, b1).expect("retained source node"))
            .unwrap()
            .len(),
        1
    );
    assert!(
        XPath::compile("./b[1]")
            .unwrap()
            .evaluate_with(
                NavigatorExt::node(&d, d.cursor_parent(b1).unwrap()).expect("retained source node"),
                &ctx
            )
            .unwrap()
            .to_boolean()
    );

    // One declared binding plus the implicit `xml` binding that XPath 1.0 5.4 puts in
    // scope on every element.
    assert_eq!(
        XPath::compile("namespace::*")
            .unwrap()
            .select_nodes(NavigatorExt::node(&d, elem(&d)).expect("retained source node"))
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        XPath::compile("namespace::xml")
            .unwrap()
            .select_nodes(NavigatorExt::node(&d, elem(&d)).expect("retained source node"))
            .unwrap()
            .len(),
        1
    );
    // The namespace axis includes bindings inherited from ancestors: p:a declares nothing
    // locally but inherits xmlns:p from <r>, and the implicit `xml` binding is always present.
    let pa = XPath::compile("//*[local-name()='a']")
        .unwrap()
        .select_nodes(NavigatorExt::node(&d, root(&d)).expect("retained source node"))
        .unwrap()
        .remove(0);
    assert_eq!(
        XPath::compile("namespace::*")
            .unwrap()
            .select_nodes(NavigatorExt::node(&d, pa).expect("retained source node"))
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        XPath::compile("namespace::p")
            .unwrap()
            .select_nodes(NavigatorExt::node(&d, pa).expect("retained source node"))
            .unwrap()
            .len(),
        1
    );
    assert!(
        XPath::compile("//p:*")
            .unwrap()
            .evaluate_with(
                NavigatorExt::node(&d, root(&d)).expect("retained source node"),
                &ctx
            )
            .unwrap()
            .to_boolean()
    );
    assert!(
        !XPath::compile("//z:a")
            .unwrap()
            .evaluate_with(
                NavigatorExt::node(&d, root(&d)).expect("retained source node"),
                &ctx
            )
            .unwrap()
            .to_boolean()
    );
    assert_eq!(
        XPath::compile("//processing-instruction()")
            .unwrap()
            .select_nodes(NavigatorExt::node(&d, root(&d)).expect("retained source node"))
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        XPath::compile("//processing-instruction('pi')")
            .unwrap()
            .select_nodes(NavigatorExt::node(&d, root(&d)).expect("retained source node"))
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        XPath::compile("//comment()")
            .unwrap()
            .select_nodes(NavigatorExt::node(&d, root(&d)).expect("retained source node"))
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn namespace_axis_on_non_element_is_empty() {
    let d = doc(r#"<r a="v"/>"#);
    let attr = XPath::compile("/r/@a")
        .unwrap()
        .select_nodes(NavigatorExt::node(&d, root(&d)).expect("retained source node"))
        .unwrap()[0];
    assert_eq!(
        XPath::compile("namespace::*")
            .unwrap()
            .select_nodes(NavigatorExt::node(&d, attr).expect("retained source node"))
            .unwrap(),
        [] as [NodeHandle; 0]
    );
}

#[test]
fn axes_predicates_and_overlapping_paths_preserve_xpath_order() {
    let mut xml = String::from("<r>");
    for i in 0..40 {
        write!(xml, "<g id='{i}'><n>{i}</n></g>").unwrap();
    }
    xml.push_str("</r>");
    let document = doc(&xml);

    assert_eq!(
        string(&document, "/r/g[3]/preceding-sibling::g[1]/@id"),
        "1"
    );
    assert_eq!(
        string(&document, "/r/g[3]/preceding-sibling::g[last()]/@id"),
        "0"
    );
    assert_eq!(
        string(&document, "/r/g[38]/following-sibling::g[1]/@id"),
        "38"
    );
    assert_eq!(string(&document, "/r/g[position() = last()]/@id"), "39");
    assert_eq!(
        XPath::compile("count(/r/g/ancestor::r/g)")
            .unwrap()
            .evaluate(
                NavigatorExt::node(&document, document.root_handle().as_node())
                    .expect("retained source node")
            )
            .unwrap(),
        Value::Num(40.0)
    );
    assert_eq!(
        XPath::compile("count(/r/g/ancestor-or-self::node()/child::g)")
            .unwrap()
            .evaluate(
                NavigatorExt::node(&document, document.root_handle().as_node())
                    .expect("retained source node")
            )
            .unwrap(),
        Value::Num(40.0)
    );
}

#[test]
fn wildcard_axis_and_descendant_paths_keep_their_boundaries() {
    let document = doc("<r><a><b/></a><a><c><b/></c></a></r>");

    assert_eq!(
        XPath::compile("count(/*)")
            .unwrap()
            .evaluate(
                NavigatorExt::node(&document, document.root_handle().as_node())
                    .expect("retained source node")
            )
            .unwrap(),
        Value::Num(1.0)
    );
    assert_eq!(
        XPath::compile("count(/r/*)")
            .unwrap()
            .evaluate(
                NavigatorExt::node(&document, document.root_handle().as_node())
                    .expect("retained source node")
            )
            .unwrap(),
        Value::Num(2.0)
    );
    assert_eq!(
        XPath::compile("count(/child::r/descendant::b)")
            .unwrap()
            .evaluate(
                NavigatorExt::node(&document, document.root_handle().as_node())
                    .expect("retained source node")
            )
            .unwrap(),
        Value::Num(2.0)
    );
    assert_eq!(
        XPath::compile("count(/r//b)")
            .unwrap()
            .evaluate(
                NavigatorExt::node(&document, document.root_handle().as_node())
                    .expect("retained source node")
            )
            .unwrap(),
        Value::Num(2.0)
    );
    assert!(XPath::compile("r/").is_err());
}

/// The rewritten axes must still agree with the specification's definition, including document
/// order and the exclusion of ancestors/descendants, attributes and namespace nodes.
#[test]
fn following_and_preceding_axes_keep_their_semantics() {
    let d = doc("<r><a><b/><c/></a><x attr='v'><y/></x><z/></r>");
    let names = |e: &str| {
        XPath::compile(e)
            .unwrap()
            .select_nodes(
                NavigatorExt::node(&d, d.root_handle().as_node()).expect("retained source node"),
            )
            .unwrap()
            .iter()
            .map(|&n| d.display_name(n).unwrap_or_default())
            .collect::<Vec<_>>()
    };

    // `select_nodes` returns node-sets in document order, so these pin membership, not the
    // reverse-axis ordering (which `preceding_is_a_reverse_axis` covers).
    assert_eq!(names("//b/following::*"), ["c", "x", "y", "z"]);
    assert_eq!(names("//y/preceding::*"), ["a", "b", "c"]);
    assert_eq!(names("//z/preceding::*"), ["a", "b", "c", "x", "y"]);
    assert_eq!(names("//r/following::*"), Vec::<String>::new());
    assert_eq!(names("//r/preceding::*"), Vec::<String>::new());
    // An attribute's `following` starts after its owner element's subtree.
    assert_eq!(names("//x/@attr/following::*"), ["y", "z"]);
    assert_eq!(names("//x/@attr/preceding::*"), ["a", "b", "c"]);
}

/// `preceding::` is a reverse axis, so `position() = 1` is the *nearest* preceding node.
#[test]
fn preceding_is_a_reverse_axis() {
    let d = doc("<r><a><b/><c/></a><x><y/></x><z/></r>");
    let name = |e: &str| {
        let n = XPath::compile(e)
            .unwrap()
            .select_nodes(
                NavigatorExt::node(&d, d.root_handle().as_node()).expect("retained source node"),
            )
            .unwrap();
        assert_eq!(n.len(), 1, "{e} selected {} nodes", n.len());
        d.display_name(n[0]).unwrap_or_default()
    };
    assert_eq!(name("//z/preceding::*[1]"), "y");
    assert_eq!(name("//z/preceding::*[2]"), "x");
    assert_eq!(name("//z/preceding::*[last()]"), "a");
    assert_eq!(name("//b/following::*[1]"), "c");
    assert_eq!(name("//b/following::*[last()]"), "z");
}

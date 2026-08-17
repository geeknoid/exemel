#![expect(clippy::unwrap_used, reason = "test code")]
//! Predicates: positional and boolean filters, `//` collapsing, and predicate short-circuits.

use crate::support::{count, doc, nodes, root, string};
use exemel::dom::NavigatorExt;
use exemel::xpath::{Context, Value, XPath};

#[test]
fn double_slash_predicates_keep_per_parent_and_document_order_semantics() {
    let d =
        doc("<r><i n='1'><i n='2'><x/></i><i n='3'/></i><s><i n='4'><x/></i><i n='5'/></s></r>");
    assert_eq!(count(&d, "//i[x][2]"), 0);
    assert_eq!(count(&d, "//i[x]"), 2);
    assert_eq!(count(&d, "//i[@n > 2]"), 3);
    assert_eq!(string(&d, "string((//i[@n > 1])[1]/@n)"), "2");
    assert_eq!(count(&d, "//i[1]"), 3);
    assert_eq!(count(&d, "//i[last()]"), 3);
    assert_eq!(count(&d, "//i[@n > 1][1]"), 2);
}

#[test]
fn position_and_last_select_by_index() {
    let d = doc("<r><a>1</a><a>2</a><a>3</a></r>");
    assert_eq!(string(&d, "/r/a[1]"), "1");
    assert_eq!(string(&d, "/r/a[2]"), "2");
    assert_eq!(string(&d, "/r/a[last()]"), "3");
    assert_eq!(count(&d, "/r/a[position() > 1]"), 2);
}

#[test]
fn double_slash_collapse_preserves_predicate_semantics() {
    // `//x` desugars to descendant-or-self::node()/child::x and may collapse to descendant::x,
    // but `//x[1]` must NOT: it is "the first x-child of each parent", not "the first x overall".
    let d = doc("<r><a><x/><x/></a><b><x/></b></r>");
    // //x = every x descendant.
    assert_eq!(count(&d, "//x"), 3);
    // //x[1] = first x-child of a (1) + first x-child of b (1) = 2 nodes.
    assert_eq!(count(&d, "//x[1]"), 2);
    // descendant::x[1] = the single first x in document order.
    assert_eq!(count(&d, "descendant::x[1]"), 1);
    // Chained: //a/x and //x/../x still resolve correctly.
    assert_eq!(count(&d, "//a/x"), 2);
    // Explicit descendant-or-self with a name test must be untouched by the collapse.
    assert_eq!(count(&d, "descendant-or-self::a/x"), 2);
}

#[test]
fn leading_positional_predicate_short_circuit() {
    let d = doc("<r>\
           <item>1</item><item>2</item><item>3</item><item>4</item><item>5</item>\
         </r>");
    // A forward-axis leading [k] must compose with later predicates and last().
    assert_eq!(string(&d, "/r/item[1]"), "1");
    assert_eq!(string(&d, "/r/item[3]"), "3");
    assert_eq!(string(&d, "/r/item[5]"), "5");
    assert_eq!(count(&d, "/r/item[6]"), 0);
    assert_eq!(string(&d, "/r/item[last()]"), "5");
    // A predicate after the positional one re-numbers over the 1-node result.
    assert_eq!(count(&d, "/r/item[2][1]"), 1);
    assert_eq!(count(&d, "/r/item[2][2]"), 0);
    // Reverse axis: [1] means nearest, which is NOT the first in document order.
    let d2 = doc("<r><a/><a/><b/></r>");
    assert_eq!(count(&d2, "/r/b/preceding-sibling::a[1]"), 1);
    // per-context first child across multiple parents.
    let d3 = doc("<r><g><x>a</x><x>b</x></g><g><x>c</x></g></r>");
    assert_eq!(count(&d3, "/r/g/x[1]"), 2);
    assert_eq!(string(&d3, "/r/g[1]/x[1]"), "a");
    // A huge positional index must not attempt a giant pre-allocation; it simply matches
    // nothing when there are fewer nodes.
    assert_eq!(count(&d, "/r/item[1000000000]"), 0);
}

#[test]
fn filtered_unions_sort_before_position_and_trailing_steps() {
    let document = doc("<r><a id='a'/><b id='b'/></r>");

    assert_eq!(string(&document, "(/r/b | /r/a)[1]/@id"), "a");
    assert_eq!(
        XPath::compile("count((/r/a | /r/a)[true()])")
            .unwrap()
            .evaluate(
                NavigatorExt::node(&document, document.root_handle().as_node())
                    .expect("retained source node")
            )
            .unwrap(),
        Value::Num(1.0)
    );
    assert_eq!(
        XPath::compile("count(/r/namespace::*)")
            .unwrap()
            .evaluate(
                NavigatorExt::node(&document, document.root_handle().as_node())
                    .expect("retained source node")
            )
            .unwrap(),
        Value::Num(1.0)
    );
    assert_eq!(
        XPath::compile("xsd:integer('12')")
            .unwrap()
            .evaluate(
                NavigatorExt::node(&document, document.root_handle().as_node())
                    .expect("retained source node")
            )
            .unwrap(),
        Value::Num(12.0)
    );
}

#[test]
fn optimizer_preserves_filtered_position_and_last_contexts() {
    let document = doc("<r><n/><n keep='yes'/><n keep='yes'/></r>");

    assert_eq!(
        XPath::compile("count(/r/n[@keep][position() = 1 or false()])")
            .unwrap()
            .evaluate(
                NavigatorExt::node(&document, document.root_handle().as_node())
                    .expect("retained source node")
            )
            .unwrap(),
        Value::Num(1.0)
    );
    assert_eq!(
        XPath::compile("count(/r/n[@keep][false() or position() = 1])")
            .unwrap()
            .evaluate(
                NavigatorExt::node(&document, document.root_handle().as_node())
                    .expect("retained source node")
            )
            .unwrap(),
        Value::Num(1.0)
    );
    assert_eq!(
        XPath::compile("count(/r/n[@keep][last() = 2])")
            .unwrap()
            .evaluate(
                NavigatorExt::node(&document, document.root_handle().as_node())
                    .expect("retained source node")
            )
            .unwrap(),
        Value::Num(2.0)
    );
}

#[test]
fn filters_on_a_variable_node_set_select_by_position_predicate_and_path() {
    let d = doc("<r><i/><i a='1'><x/></i><i a='2'><x/><x/></i></r>");
    let items = nodes(&d, "/r/i");
    let context = Context::new()
        .with_variable("v", Value::Nodes(items.clone()))
        .with_variable("empty", Value::Nodes(Vec::new()));
    let at = NavigatorExt::node(&d, root(&d)).expect("retained source node");
    let eval = |expr: &str| {
        XPath::compile(expr)
            .unwrap()
            .evaluate_with(at, &context)
            .unwrap()
    };
    assert_eq!(eval("$v[2]"), Value::Nodes(vec![items[1]]));
    assert_eq!(eval("$v[5]"), Value::Nodes(Vec::new()));
    assert_eq!(eval("$v[@a][2]"), Value::Nodes(vec![items[2]]));
    assert_eq!(eval("$v[2][@a = 2]"), Value::Nodes(Vec::new()));
    assert_eq!(eval("$v[3][@a = 2]"), Value::Nodes(vec![items[2]]));
    assert_eq!(eval("$v[last()]"), Value::Nodes(vec![items[2]]));
    assert_eq!(eval("$v[@a][last()]"), Value::Nodes(vec![items[2]]));
    assert_eq!(eval("$v[last() - 1]"), Value::Nodes(vec![items[1]]));
    assert_eq!(
        eval("$v[position() < last()]"),
        Value::Nodes(items[..2].to_vec())
    );
    assert_eq!(eval("$v[position() > 1][1]"), Value::Nodes(vec![items[1]]));
    assert_eq!(eval("$v[x][last()]"), Value::Nodes(vec![items[2]]));
    assert_eq!(eval("$v[x][1]"), Value::Nodes(vec![items[1]]));
    assert_eq!(eval("$empty[last()]"), Value::Nodes(Vec::new()));
    assert_eq!(eval("count($v/x)"), Value::Num(3.0));
    assert_eq!(eval("count($v[2]/x)"), Value::Num(1.0));
    assert_eq!(eval("count($v)"), Value::Num(3.0));
}

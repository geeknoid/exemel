#![expect(clippy::unwrap_used, reason = "test code")]
//! Canonical serialization of whole documents: end tags, attribute order, escaping, comments,
//! processing instructions, and the newlines around document-level markup.

use crate::c14n_collected::CollectCanonicalization as _;
use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};
use crate::support::c14n;
use exemel::c14n::CanonicalizationEngine;
use exemel::c14n::CanonicalizationMode;
use exemel::dom::Document;
use exemel::dom::ElementHandle;
use exemel::dom::NavigatorExt;
use exemel::model::NodeKind;
use exemel::stream::adapters::StringEventReader;

#[test]
fn empty_elements_get_explicit_end_tags() {
    assert_eq!(c14n("<a/>"), "<a></a>");
    assert_eq!(c14n("<a><b/></a>"), "<a><b></b></a>");
}

#[test]
fn attributes_are_sorted() {
    assert_eq!(
        c14n(r#"<a c="3" b="2" a="1"/>"#),
        r#"<a a="1" b="2" c="3"></a>"#
    );
}

/// The canonical attribute order is (namespace-URI, local-name), and un-namespaced attributes sort
/// before every namespaced one (C14N 1.0 §2.2). With every attribute un-namespaced, as above, that
/// key is indistinguishable from local-name alone — so the property the test above is named for is
/// actually pinned here, by attributes whose namespace-URI order is the reverse of their
/// local-name order.
///
/// This matters more than an ordinary ordering test: canonical output is byte-exact and feeds
/// signature generation and verification, so a comparator swapped to (local-name, namespace-URI)
/// silently invalidates every signature the library produces.
#[test]
fn namespaced_attributes_sort_by_namespace_uri_before_local_name() {
    // `p:aaa` wins on local name; `q:zzz` wins on namespace URI. The two candidate comparators
    // therefore disagree, and only the specified one puts `q:zzz` first.
    let out = c14n(
        r#"<e xmlns:p="http://z.example/" xmlns:q="http://a.example/" p:aaa="1" q:zzz="2" b="0"/>"#,
    );
    assert_eq!(
        out,
        concat!(
            r#"<e xmlns:p="http://z.example/" xmlns:q="http://a.example/""#,
            r#" b="0" q:zzz="2" p:aaa="1"></e>"#
        )
    );
}

#[test]
fn text_is_escaped() {
    assert_eq!(
        c14n("<a>1 &lt; 2 &amp; 3 &gt; 0</a>"),
        "<a>1 &lt; 2 &amp; 3 &gt; 0</a>"
    );
}

#[test]
fn carriage_return_and_special_chars_are_escaped_in_text() {
    // Character references (unlike literal CR) survive line-ending normalization,
    // so the canonicalizer must emit &#xD; for a CR in text.
    let out = c14n("<a>x&#13;y &amp; &lt; &gt; z</a>");
    assert!(out.contains("&#xD;"), "out: {out}");
    assert!(out.contains("&amp;"));
    assert!(out.contains("&lt;"));
    assert!(out.contains("&gt;"));
}

#[test]
fn cdata_sections_are_replaced_by_their_character_content() {
    // Canonical XML has no CDATA sections: a CDATA section is replaced by its character content,
    // which is then escaped like any other text. So the two spellings of the same content have to
    // canonicalize identically -- that equivalence is the whole point, since a signature over one
    // must verify over the other.
    assert_eq!(c14n("<a><![CDATA[x < y]]></a>"), "<a>x &lt; y</a>");
    assert_eq!(c14n("<a>p<![CDATA[<&>]]>q</a>"), "<a>p&lt;&amp;&gt;q</a>");
    assert_eq!(c14n("<a><![CDATA[x < y]]></a>"), c14n("<a>x &lt; y</a>"));
    // An empty CDATA section contributes no characters at all, rather than an empty text node.
    assert_eq!(c14n("<a><![CDATA[]]></a>"), "<a></a>");
    // Line-ending normalization applies inside a CDATA section too: it happens during parsing,
    // before canonicalization ever sees the content.
    assert_eq!(c14n("<a><![CDATA[p\r\nq]]></a>"), "<a>p\nq</a>");
}

#[test]
fn source_line_endings_are_normalized_before_canonicalization() {
    // XML line-ending normalization (§2.11) turns CRLF and a lone CR into LF while parsing, so a
    // document authored on Windows canonicalizes byte-identically to the same document authored on
    // Unix. Getting this wrong changes every downstream digest silently rather than visibly.
    assert_eq!(c14n("<a>p\r\nq</a>"), "<a>p\nq</a>");
    assert_eq!(c14n("<a>p\rq</a>"), "<a>p\nq</a>");
    assert_eq!(c14n("<r>\r\n<a/>\r\n</r>"), "<r>\n<a></a>\n</r>");
    assert_eq!(c14n("<a>p\r\nq</a>"), c14n("<a>p\nq</a>"));

    // In an attribute value the normalized line ending is then turned into a space by
    // attribute-value normalization (§3.3.3), so it never reaches the canonical form as a newline.
    assert_eq!(c14n("<a x=\"p\r\nq\"/>"), "<a x=\"p q\"></a>");

    // A *character reference* is exempt from both: `&#13;` is not a literal CR in the source, so
    // it survives parsing and is escaped rather than normalized. This is the contrast that makes
    // the normalization above observable -- without it, a lost CR would be indistinguishable from
    // a correctly normalized one.
    assert_eq!(c14n("<a>p&#13;q</a>"), "<a>p&#xD;q</a>");
    assert_ne!(c14n("<a>p&#13;q</a>"), c14n("<a>p\rq</a>"));
}

#[test]
fn attribute_values_escaped_canonically() {
    // Tab/newline become character references; quotes escaped.
    let doc = Document::parse(StringEventReader::from_str("<a x=\"a&#9;b\"/>")).unwrap();
    let s = CanonicalizationEngine::builder()
        .build()
        .collect_document(&doc);
    assert_eq!(s, "<a x=\"a&#x9;b\"></a>");
}

#[test]
fn special_chars_are_escaped_in_attributes() {
    // Character references for tab/newline/CR in attributes are preserved and must
    // be canonically escaped, along with &, <, and ".
    let out = c14n(r#"<a v="&amp;&lt;&quot;&#9;&#10;&#13;"/>"#);
    assert!(out.contains("&amp;"));
    assert!(out.contains("&lt;"));
    assert!(out.contains("&quot;"));
    assert!(out.contains("&#x9;"));
    assert!(out.contains("&#xA;"));
    assert!(out.contains("&#xD;"));
}

#[test]
fn attribute_escape_fallback_preserves_gt_after_a_prior_escape() {
    // `>` is found by the fast attribute scanner but has no C14N replacement. The fallback must
    // copy it, including when an earlier quote has already advanced the scan cursor.
    assert_eq!(
        c14n(r#"<a q="&quot;one&gt;two"/>"#),
        r#"<a q="&quot;one>two"></a>"#
    );
}

#[test]
fn comments_excluded_by_default_included_on_request() {
    let doc = Document::parse(StringEventReader::from_str("<a><!--c--></a>")).unwrap();
    assert_eq!(
        CanonicalizationEngine::builder()
            .build()
            .collect_document(&doc),
        "<a></a>"
    );
    assert_eq!(
        CanonicalizationEngine::builder()
            .comments(true)
            .build()
            .collect_document(&doc),
        "<a><!--c--></a>"
    );

    let spaced = Document::parse(StringEventReader::from_str("<r><!-- c --></r>")).unwrap();
    let out = CanonicalizationEngine::builder()
        .comments(true)
        .build()
        .collect_document(&spaced);
    assert!(out.contains("<!-- c -->"));
}

#[test]
fn document_level_comments_respect_with_comments() {
    let doc =
        Document::parse(StringEventReader::from_str("<!--before--><a/><!--after-->")).unwrap();
    assert_eq!(
        CanonicalizationEngine::builder()
            .build()
            .collect_document(&doc),
        "<a></a>"
    );
    assert_eq!(
        CanonicalizationEngine::builder()
            .comments(true)
            .build()
            .collect_document(&doc),
        "<!--before-->\n<a></a>\n<!--after-->"
    );
}

#[test]
fn declaration_is_dropped() {
    assert_eq!(c14n(r#"<?xml version="1.0"?><a/>"#), "<a></a>");
}

#[test]
fn processing_instructions_are_serialized() {
    // PI with data and PI without data
    let out = c14n(r"<r><?target some data?><?bare?></r>");
    assert!(out.contains("<?target some data?>"));
    assert!(out.contains("<?bare?>"));
}

#[test]
fn doctype_node_is_skipped() {
    // A DOCTYPE declaration produces a DocumentType node that the canonicalizer ignores.
    let doc = Document::parse(StringEventReader::from_str("<!DOCTYPE r><r>x</r>")).unwrap();
    let out = CanonicalizationEngine::builder()
        .build()
        .collect_document(&doc);
    assert_eq!(out, "<r>x</r>");
}

#[test]
fn top_level_pi_and_comment_get_surrounding_newlines() {
    let doc = Document::parse(StringEventReader::from_str("<?before?><r/><?after?>")).unwrap();
    let out = CanonicalizationEngine::builder()
        .build()
        .collect_document(&doc);
    assert!(out.contains("<?before?>\n"), "out: {out:?}");
    assert!(out.contains("\n<?after?>"), "out: {out:?}");
}

#[test]
fn subtree_root_child_pi_and_comment_get_canonical_newlines() {
    let doc = Document::parse(StringEventReader::from_str("<?before?><r/><!--after-->")).unwrap();
    let nodes: Vec<_> = doc.cursor_children(doc.root_handle().as_node()).collect();
    let before = nodes[0];
    let after = nodes[2];

    assert_eq!(
        CanonicalizationEngine::builder()
            .build()
            .collect_subtree(NavigatorExt::node(&doc, before).expect("retained source node")),
        "<?before?>\n"
    );
    assert_eq!(
        CanonicalizationEngine::builder()
            .comments(true)
            .build()
            .collect_subtree(NavigatorExt::node(&doc, after).expect("retained source node")),
        "\n<!--after-->"
    );
    assert_eq!(
        CanonicalizationEngine::builder()
            .build()
            .collect_subtree(NavigatorExt::node(&doc, after).expect("retained source node")),
        ""
    );
}

#[test]
fn nested_comment_subtree_has_no_surrounding_newlines() {
    // A comment nested inside an element (not a child of the document root) must be serialized
    // by `write_node` as a bare `<!--c-->`, NOT via the root-child-markup path that adds newlines.
    let doc = Document::parse(StringEventReader::from_str("<r><!--c--></r>")).unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let comment = doc
        .cursor_children(root)
        .find(|&c| doc.kind(c) == NodeKind::Comment)
        .unwrap();
    let out = CanonicalizationEngine::builder()
        .comments(true)
        .build()
        .collect_subtree(NavigatorExt::node(&doc, comment).expect("retained source node"));
    assert_eq!(out, "<!--c-->");
}

#[test]
fn xml11_mode_matches_inclusive_shape() {
    let doc = Document::parse(StringEventReader::from_str(r#"<r a="1" b="2"/>"#)).unwrap();
    let out = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::InclusiveXml11)
        .build()
        .collect_document(&doc);
    assert_eq!(out, r#"<r a="1" b="2"></r>"#);
    // sanity: DocumentType nodes remain excluded
    assert!(
        doc.cursor_children(doc.root_handle().as_node())
            .all(|c| doc.kind(c) != NodeKind::DocumentType)
    );
}

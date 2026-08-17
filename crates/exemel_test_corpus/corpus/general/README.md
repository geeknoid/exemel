# Sample XML documents

These documents have different shapes, so they exercise different code paths in Exemel. They were
written for this project and have no third-party license.

| File | Shape |
|---|---|
| `config.xml` | A small configuration file |
| `svg.xml` | Vector graphics with many namespaces |
| `atom.xml` | A syndication feed, with namespaces and entities |
| `soap.xml` | A SOAP envelope with an RPC payload |
| `mixed.xml` | Mixed content with much text, CDATA sections, comments, and a processing instruction |
| `geo-track.xml` | Wide geo-track data with many attributes |
| `nested.xml` | A narrow tree with deep nesting |

The test `corpus_round_trips_and_stores_agree` in `crates/exemel/tests/dom/differential_stores.rs`
reads them through `exemel_test_corpus::general_documents()`. For each document, it makes sure
that:

- A serialize, parse, and serialize sequence gives the same text twice.
- The mutable DOM and the read-only store give the same nodes, node kinds, and string values.
- The streaming reader and the DOM count the same number of elements.

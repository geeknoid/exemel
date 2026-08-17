// Prefix resolution against nesting depth. Every element and attribute here is prefixed, and the
// binding is declared once at the root, so each name has to be resolved by walking out through
// every enclosing scope. Depth is the parameter because that walk is per name and the other
// benchmarks are all shallow: `serialize_attribute_heavy` declares its prefixes at the root and
// uses them one level in, so it never scans more than two scopes.
consuming_benchmark!(
    SERIALIZE_DEEP_PREFIXED,
    register_case_serialize_deep_prefixed,
    WRITER_GROUP,
    "serialize_deep_prefixed",
    [d16(16), d32(32), d64(64),],
    fn serialize_deep_prefixed(depth: usize) -> usize {
        let memory = GlobalPool::new();
        let mut w = writer(None, &memory);
        element!(
            root,
            root_end,
            qualified("root", "urn:p", "p"),
            &[],
            &[(Some("p"), "urn:p")],
        );
        element!(
            level,
            level_end,
            qualified("level", "urn:p", "p"),
            &[(qualified("id", "urn:p", "p"), "v")],
            &[],
        );
        w.push(&root).unwrap();
        for _ in 0..depth {
            w.push(&level).unwrap();
        }
        for _ in 0..depth {
            w.push(&level_end).unwrap();
        }
        w.push(&root_end).unwrap();
        {
            w.finish().unwrap();
            w.into_inner().unwrap()
        }
        .len()
    }
);

// Prefix resolution against the *binding stack*, which is the thing `serialize_deep_prefixed`
// above does not stress: it declares one prefix at the root, so the stack is one entry deep no
// matter how deep the document is, and every reverse scan finds its answer immediately.
//
// This is the adversarial worst case for the reverse scan in `prefix_in_scope`: `width` prefixes
// are declared together on the root, so they are all open at once, and then every child uses the
// prefix declared *first*, which a reverse scan reaches only after walking the entire stack. The
// `namespaces` benchmark corpus, the namespace-heaviest shape published, keeps four bindings open
// at a time, which `w4` matches. `w2` and `w3` sit either side of `LINEAR_SCAN_LIMIT` in
// `binding_stack.rs`, past which lookups switch from the scan to an index.
consuming_benchmark!(
    SERIALIZE_DEEP_BINDING_STACK,
    register_case_serialize_deep_binding_stack,
    WRITER_GROUP,
    "serialize_deep_binding_stack",
    [w2(2), w3(3), w4(4), w16(16), w17(17), w32(32), w64(64), w128(128), w512(512),],
    fn serialize_deep_binding_stack(width: usize) -> usize {
        let prefixes: Vec<String> = (0..width).map(|i| format!("p{i}")).collect();
        let uris: Vec<String> = (0..width).map(|i| format!("urn:p{i}")).collect();
        let ns: Vec<_> = (0..width)
            .map(|i| (Some(prefixes[i].as_str()), uris[i].as_str()))
            .collect();

        let memory = GlobalPool::new();
        let mut w = writer(None, &memory);
        element!(root, root_end, XmlName::new("root"), &[], &ns);
        element!(
            item,
            item_end,
            qualified("item", &uris[0], &prefixes[0]),
            &[(qualified("id", &uris[0], &prefixes[0]), "v")],
            &[],
        );
        w.push(&root).unwrap();
        // `p0` is the deepest binding in the stack, so each lookup scans all `width` of them.
        for _ in 0..200 {
            w.push(&item).unwrap();
            w.push(&item_end).unwrap();
        }
        w.push(&root_end).unwrap();
        {
            w.finish().unwrap();
            w.into_inner().unwrap()
        }
        .len()
    }
);

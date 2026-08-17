#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "source policy tests"
)]

use std::fs;
use std::path::{Path, PathBuf};
use syn::File;
use syn::ImplItemFn;
use syn::ItemFn;
use syn::ItemImpl;
use syn::ItemMod;
use syn::ItemStatic;
use syn::punctuated::Punctuated;
use syn::visit::{self, Visit};
use syn::{Attribute, Expr, ExprCall, Meta, Token};

fn requires_test(meta: &Meta) -> bool {
    match meta {
        Meta::Path(path) => path.is_ident("test"),
        Meta::List(list) if list.path.is_ident("all") || list.path.is_ident("any") => {
            let children = list
                .parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)
                .expect("valid cfg predicates");
            if list.path.is_ident("all") {
                children.iter().any(requires_test)
            } else {
                !children.is_empty() && children.iter().all(requires_test)
            }
        }
        _ => false,
    }
}

fn test_only(attributes: &[Attribute]) -> bool {
    attributes.iter().any(|attribute| {
        attribute.path().is_ident("test")
            || (attribute.path().is_ident("cfg")
                && attribute
                    .parse_args::<Meta>()
                    .is_ok_and(|meta| requires_test(&meta)))
    })
}

#[derive(Default)]
struct EnvironmentReads(Vec<String>);

impl<'ast> Visit<'ast> for EnvironmentReads {
    fn visit_file(&mut self, i: &'ast File) {
        if !test_only(&i.attrs) {
            visit::visit_file(self, i);
        }
    }

    fn visit_item_mod(&mut self, i: &'ast ItemMod) {
        if !test_only(&i.attrs) {
            visit::visit_item_mod(self, i);
        }
    }

    fn visit_item_fn(&mut self, i: &'ast ItemFn) {
        if !test_only(&i.attrs) {
            visit::visit_item_fn(self, i);
        }
    }

    fn visit_item_impl(&mut self, i: &'ast ItemImpl) {
        if !test_only(&i.attrs) {
            visit::visit_item_impl(self, i);
        }
    }

    fn visit_impl_item_fn(&mut self, i: &'ast ImplItemFn) {
        if !test_only(&i.attrs) {
            visit::visit_impl_item_fn(self, i);
        }
    }

    fn visit_item_static(&mut self, i: &'ast ItemStatic) {
        if !test_only(&i.attrs) {
            visit::visit_item_static(self, i);
        }
    }

    fn visit_expr_call(&mut self, i: &'ast ExprCall) {
        if let Expr::Path(path) = i.func.as_ref() {
            let mut segments = path.path.segments.iter().rev();
            if let (Some(method), Some(module)) = (segments.next(), segments.next())
                && module.ident == "env"
                && matches!(
                    method.ident.to_string().as_str(),
                    "var" | "var_os" | "vars" | "vars_os"
                )
            {
                self.0.push(
                    path.path
                        .segments
                        .iter()
                        .map(|segment| segment.ident.to_string())
                        .collect::<Vec<_>>()
                        .join("::"),
                );
            }
        }
        visit::visit_expr_call(self, i);
    }
}

fn reads(source: &str) -> Vec<String> {
    let file = syn::parse_file(source).expect("valid Rust source");
    let mut visitor = EnvironmentReads::default();
    visitor.visit_file(&file);
    visitor.0
}

fn source_files(directory: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in fs::read_dir(directory).expect("read source directory") {
        let entry = entry.expect("read source entry");
        let kind = entry.file_type().expect("read source entry type");
        if kind.is_dir() {
            files.extend(source_files(&entry.path()));
        } else if kind.is_file() && entry.path().extension().is_some_and(|ext| ext == "rs") {
            files.push(entry.path());
        }
    }
    files
}

#[test]
fn runtime_environment_guard_only_excludes_guaranteed_test_code() {
    for (source, expected) in [
        ("fn f() { std::env::var(\"FLAG\"); }", 1),
        (
            "#[cfg(test)] mod tests { fn f() { std::env::var(\"FLAG\"); } }",
            0,
        ),
        (
            "#[cfg(all(test, feature=\"std\"))] fn f() { env::var_os(\"FLAG\"); }",
            0,
        ),
        (
            "#[cfg(any(test, feature=\"internal-bench\"))] fn f() { env::var_os(\"FLAG\"); }",
            1,
        ),
        (
            "impl Driver { #[cfg(test)] fn f() { env::var(\"FLAG\"); } }",
            0,
        ),
        (
            "fn f() { let text = \"std::env::var(FLAG)\"; let _ = option_env!(\"FLAG\"); }",
            0,
        ),
    ] {
        assert_eq!(reads(source).len(), expected, "{source}");
    }
}

#[test]
fn production_library_code_does_not_read_runtime_environment() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut offenders = Vec::new();
    for path in source_files(&root) {
        for read in reads(&fs::read_to_string(&path).expect("read Rust source")) {
            offenders.push(format!(
                "{}: {read}",
                path.strip_prefix(&root).unwrap().display()
            ));
        }
    }
    assert!(
        offenders.is_empty(),
        "runtime environment reads outside tests: {offenders:#?}"
    );
}

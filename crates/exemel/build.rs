//! Select hash tables only where ahash seeds them from OS entropy.
//!
//! ahash 0.8 reads OS entropy through getrandom, which supports only the targets below. Elsewhere
//! ahash would use fixed seeds, so a document supplier could predict keys and build collisions.
//! `Cargo.toml` therefore declares ahash only for these targets, and the crate keeps the ordered
//! `BTreeMap` fallback that `no_std` builds use on every other target.

#[cfg(not(test))]
use std::env;

/// Keep in step with the target table that declares ahash in `Cargo.toml`.
const SEEDED_OPERATING_SYSTEMS: &[&str] = &[
    "linux",
    "android",
    "windows",
    "macos",
    "ios",
    "freebsd",
    "openbsd",
    "dragonfly",
    "solaris",
    "illumos",
    "fuchsia",
    "redox",
    "haiku",
    "vxworks",
    "emscripten",
];

/// ahash also accepts getrandom 0.3, which supports WASI previews 1 and 2 only.
const SEEDED_WASI_ENVIRONMENTS: &[&str] = &["p1", "p2"];

fn seeded_target(os: &str, target_env: &str) -> bool {
    if os == "wasi" {
        SEEDED_WASI_ENVIRONMENTS.contains(&target_env)
    } else {
        SEEDED_OPERATING_SYSTEMS.contains(&os)
    }
}

#[cfg(not(test))]
fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rustc-check-cfg=cfg(exemel_seeded_hash)");
    let os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if env::var_os("CARGO_FEATURE_STD").is_some() && seeded_target(&os, &target_env) {
        println!("cargo::rustc-cfg=exemel_seeded_hash");
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::panic,
        reason = "invalid target table syntax fails the parity test"
    )]

    use super::{SEEDED_OPERATING_SYSTEMS, SEEDED_WASI_ENVIRONMENTS, seeded_target};
    use syn::parse::Parser as _;
    use syn::punctuated::Punctuated;
    use syn::{Expr, Lit, Meta, Token};

    fn children(list: &syn::MetaList) -> Punctuated<Meta, Token![,]> {
        Punctuated::<Meta, Token![,]>::parse_terminated
            .parse2(list.tokens.clone())
            .expect("target cfg arguments")
    }

    fn matches_target(meta: &Meta, os: &str, environment: &str) -> bool {
        match meta {
            Meta::List(list) if list.path.is_ident("any") => children(list)
                .iter()
                .any(|child| matches_target(child, os, environment)),
            Meta::List(list) if list.path.is_ident("all") => children(list)
                .iter()
                .all(|child| matches_target(child, os, environment)),
            Meta::NameValue(value) => {
                let Expr::Lit(expression) = &value.value else {
                    panic!("target predicate must have a literal value")
                };
                let Lit::Str(value_string) = &expression.lit else {
                    panic!("target predicate must have a string value")
                };
                let expected = if value.path.is_ident("target_os") {
                    os
                } else {
                    assert!(
                        value.path.is_ident("target_env"),
                        "unexpected target predicate"
                    );
                    environment
                };
                value_string.value() == expected
            }
            _ => panic!("unexpected target predicate"),
        }
    }

    #[test]
    fn manifest_and_build_script_agree_on_entropy_supported_targets() {
        let manifest = include_str!("Cargo.toml");
        let header = manifest
            .lines()
            .find_map(|line| {
                line.strip_prefix("[target.'cfg(")
                    .and_then(|line| line.strip_suffix(")'.dependencies]"))
            })
            .expect("ahash target dependency table");
        let cfg: Meta = syn::parse_str(header).expect("Cargo target cfg");
        let mut candidates: Vec<_> = header
            .split('"')
            .enumerate()
            .filter_map(|(index, text)| (index % 2 == 1).then_some(text))
            .chain(SEEDED_OPERATING_SYSTEMS.iter().copied())
            .chain(SEEDED_WASI_ENVIRONMENTS.iter().copied())
            .chain(["", "unknown", "none", "p3"])
            .collect();
        candidates.sort_unstable();
        candidates.dedup();
        for &os in &candidates {
            for &environment in &candidates {
                assert_eq!(
                    seeded_target(os, environment),
                    matches_target(&cfg, os, environment),
                    "target_os={os:?}, target_env={environment:?}"
                );
            }
        }
    }
}

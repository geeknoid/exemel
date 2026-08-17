# exemel_derive_impl

`exemel_derive_impl` holds the internal code generation for the [`exemel_derive`](https://crates.io/crates/exemel_derive) procedural macros.

Do not depend on this crate directly.
Enable the `derive` feature of [`exemel`](https://crates.io/crates/exemel) instead, and import the derives and traits from `exemel::serialization`.

`exemel_derive_impl` exists as a separate library crate so its macro expansion logic can be tested as ordinary Rust code.
Its public items are an internal implementation detail of `exemel_derive` and carry no stability guarantees across versions.

`exemel_derive_impl` requires Rust 1.95 and uses the MIT license.

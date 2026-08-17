#[cfg_attr(
    not(feature = "internal-bench"),
    expect(
        unreachable_pub,
        reason = "private benchmark fixtures are shared with unit tests"
    )
)]
pub(crate) mod corpus;
#[cfg(feature = "internal-bench")]
pub(crate) mod push;
#[cfg(feature = "internal-bench")]
pub(crate) mod raw;

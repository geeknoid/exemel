//! XSLT type `Call`.
#![cfg(test)]

use alloc::boxed::Box;
use alloc::vec::Vec;
use compact_str::CompactString;

#[derive(Debug)]
pub(super) struct Call {
    pub(super) name: CompactString,
    pub(super) args: Vec<Box<str>>,
    pub(super) suffix: Box<str>,
}

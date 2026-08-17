//! Benchmark workloads over the private prevalidated serializer.

use alloc::string::ToString;
use alloc::vec::Vec;

use super::super::{PrevalidatedPushWriter, WriterOptions};
use crate::Result;
use crate::sink::{Sink, SinkAttr, SinkNs};

/// Serialize repeated prevalidated element names.
///
/// # Errors
/// Returns serialization errors.
pub fn elements(prefix: Option<&str>, local: &str, count: usize) -> Result<usize> {
    let mut writer = PrevalidatedPushWriter::with_options_and_capacity(
        &WriterOptions::default().with_write_declaration(false),
        32 * 1024,
    );
    writer.start_element(None, "root", &[], &[])?;
    for _ in 0..count {
        writer.start_element(prefix, local, &[], &[])?;
        writer.end_element(prefix, local)?;
    }
    writer.end_element(None, "root")?;
    writer.end_document()?;
    Ok(writer.into_pending().len())
}

/// Serialize prevalidated children using a root namespace binding.
///
/// # Errors
/// Returns serialization errors.
pub fn namespaced_elements(
    prefix: &str,
    namespaces: &[(Option<&str>, &str)],
    count: usize,
) -> Result<Vec<u8>> {
    let mut writer = PrevalidatedPushWriter::with_options_and_capacity(
        &WriterOptions::default().with_write_declaration(false),
        0,
    );
    let namespaces: Vec<_> = namespaces
        .iter()
        .map(|&(prefix, uri)| SinkNs { prefix, uri })
        .collect();
    writer.start_element(None, "root", &[], &namespaces)?;
    let prefix = Some(prefix);
    for index in 0..count {
        let value = index.to_string();
        let attributes = [SinkAttr {
            prefix,
            local: "id",
            value: &value,
        }];
        writer.start_element(prefix, "item", &attributes, &[])?;
        writer.end_element(prefix, "item")?;
    }
    writer.end_element(None, "root")?;
    Ok(writer.into_pending())
}

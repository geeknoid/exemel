#![expect(clippy::unwrap_used, clippy::panic, reason = "test drivers")]

pub(crate) use crate::xslt_collected::memory;
use bytesbuf::BytesView;
use exemel::stream::adapters::EventReader;
use exemel::xslt::{
    ByteTransformer, EventTransformer, StylesheetForStreaming, TransformationItem,
    TransformationItems,
};
use std::io::{self, Read, Write};

pub(crate) const SHEET: &str = r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="1.0">
<xsl:output method="xml" omit-xml-declaration="yes"/>
<xsl:template match="/"><results><xsl:apply-templates select="items/item"/></results></xsl:template>
<xsl:template match="item"><entry fixed="yes"><id><xsl:value-of select="@id"/></id><label><xsl:value-of select="name"/></label></entry></xsl:template>
</xsl:stylesheet>"#;

pub(crate) fn output_view(item: TransformationItem) -> BytesView {
    match item {
        TransformationItem::Output(bytes) => bytes,
        TransformationItem::Message(message) => panic!("unexpected message: {message}"),
        TransformationItem::Document(_) => panic!("streaming yielded a document request"),
    }
}

pub(crate) fn drain_input(
    operation: TransformationItems<'_>,
    mut output: impl FnMut(BytesView),
) -> exemel::Result<()> {
    for view in operation {
        let view = output_view(view?);
        assert_ne!(view.len(), 0);
        output(view);
    }
    Ok(())
}

pub(crate) fn push_bytes(
    driver: &mut ByteTransformer<'_>,
    input: &[u8],
    output: &mut Vec<BytesView>,
) -> exemel::Result<()> {
    drain_input(driver.push(input)?, |view| output.push(view))
}

pub(crate) fn finish_bytes(
    driver: ByteTransformer<'_>,
    output: &mut Vec<BytesView>,
) -> exemel::Result<()> {
    for view in driver.finish()? {
        output.push(output_view(view?));
    }
    Ok(())
}

pub(crate) fn collect_views(views: Vec<BytesView>) -> Vec<u8> {
    let mut output = Vec::new();
    for mut view in views {
        view.consume_all_slices(|slice| output.extend_from_slice(slice));
    }
    output
}

pub(crate) fn push_events_into<'input>(
    transform: &mut EventTransformer<'_>,
    reader: &mut (impl EventReader<'input> + ?Sized),
    output: &mut Vec<BytesView>,
) -> exemel::Result<()> {
    while let Some(event) = reader.next_event() {
        let event = event?;
        drain_input(transform.push(&event)?, |view| {
            output.push(view);
        })?;
    }
    Ok(())
}

pub(crate) fn write_with_backpressure(
    writer: &mut BackpressureWriter,
    mut output: bytesbuf::BytesView,
) {
    while !output.is_empty() {
        match writer.write(output.first_slice()) {
            Ok(n) => {
                assert!(n > 0);
                output.advance(n);
            }
            Err(e) => assert_eq!(e.kind(), io::ErrorKind::WouldBlock),
        }
    }
}

pub(crate) fn drive_in_chunks<'a>(
    plan: &StylesheetForStreaming,
    chunks: impl IntoIterator<Item = &'a [u8]>,
) -> Vec<u8> {
    let mut driver = plan.transform_bytes(memory()).unwrap();
    let mut writer = BackpressureWriter {
        bytes: Vec::new(),
        blocked: false,
    };
    for input in chunks {
        drain_input(driver.push(input).unwrap(), |output| {
            write_with_backpressure(&mut writer, output);
        })
        .unwrap();
    }
    for output in driver.finish().unwrap() {
        write_with_backpressure(&mut writer, output_view(output.unwrap()));
    }
    writer.bytes
}

pub(crate) struct BackpressureWriter {
    pub(crate) bytes: Vec<u8>,
    pub(crate) blocked: bool,
}

impl Write for BackpressureWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.blocked {
            self.blocked = false;
            return Err(io::ErrorKind::WouldBlock.into());
        }
        self.blocked = true;
        let len = buf.len().min(3);
        self.bytes.extend_from_slice(&buf[..len]);
        Ok(len)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(crate) struct Records {
    pub(crate) remaining: usize,
    pub(crate) offset: usize,
}

impl Read for Records {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let prefix = b"<items>";
        let row = b"<item id=\"42\"><name>Ada</name></item>";
        let suffix = b"</items>";
        let total = prefix.len() + self.remaining * row.len() + suffix.len();
        if self.offset == total {
            return Ok(0);
        }
        let mut copied = 0;
        while copied < buf.len() && self.offset < total {
            let part: &[u8] = if self.offset < prefix.len() {
                prefix
            } else if self.offset < total - suffix.len() {
                row
            } else {
                suffix
            };
            let position = if self.offset < prefix.len() {
                self.offset
            } else if self.offset < total - suffix.len() {
                (self.offset - prefix.len()) % row.len()
            } else {
                self.offset - (total - suffix.len())
            };
            let n = (buf.len() - copied).min(part.len() - position);
            buf[copied..copied + n].copy_from_slice(&part[position..position + n]);
            copied += n;
            self.offset += n;
        }
        Ok(copied)
    }
}

#[derive(Default)]
pub(crate) struct CountWrite(pub(crate) usize);
impl Write for CountWrite {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0 += buf.len();
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

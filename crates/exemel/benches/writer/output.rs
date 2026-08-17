consuming_benchmark!(
    COLLECT_BYTES,
    register_case_collect_bytes,
    WRITER_GROUP,
    "collect_bytes",
    [document(document_events()),],
    fn collect_bytes(events: Vec<XmlEvent<'static, 'static>>) -> usize {
        let memory = GlobalPool::new();
        let mut writer = BytesWriter::new(&memory);
        writer.push_many(&events).unwrap();
        writer.finish_bytes().unwrap().len()
    }
);

consuming_benchmark!(
    COLLECT_STRING,
    register_case_collect_string,
    WRITER_GROUP,
    "collect_string",
    [document(document_events()),],
    fn collect_string(events: Vec<XmlEvent<'static, 'static>>) -> usize {
        let memory = GlobalPool::new();
        let mut writer = BytesWriter::new(&memory);
        writer.push_many(&events).unwrap();
        writer.finish_string().unwrap().len()
    }
);

consuming_benchmark!(
    WRITE_IO,
    register_case_write_io,
    WRITER_GROUP,
    "write_io",
    [document(document_events()),],
    fn write_io(events: Vec<XmlEvent<'static, 'static>>) -> usize {
        let memory = GlobalPool::new();
        let mut writer = IoEventWriter::new(Vec::new(), &memory);
        writer.push_many(&events).unwrap();
        {
            writer.finish().unwrap();
            writer.into_inner().unwrap()
        }
        .len()
    }
);

fn writer(indent: Option<String>, memory: &GlobalPool) -> IoEventWriter<'_, Vec<u8>> {
    IoEventWriter::with_options(
        Vec::new(),
        WriterOptions::default()
            .with_fragments(true)
            .with_indent(indent)
            .with_write_declaration(false),
        memory,
    )
}

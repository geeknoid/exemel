const RECORDS_GROUP: &str = "serialization/prepared/records";

macro_rules! record_benchmarks {
    ($model:ty, $borrowed:ty, $setup:ident, $root:literal,
     $to_string:ident, $register_string:ident, $string_fn:ident, $string_name:literal,
     $to_bytes:ident, $register_bytes:ident, $bytes_fn:ident, $bytes_name:literal,
     $to_writer:ident, $register_writer:ident, $writer_fn:ident, $writer_name:literal,
     $from_string:ident, $register_from_string:ident, $from_string_fn:ident, $from_string_name:literal,
     $from_bytes:ident, $register_from_bytes:ident, $from_bytes_fn:ident, $from_bytes_name:literal,
     $from_borrowed:ident, $register_borrowed:ident, $borrowed_fn:ident, $borrowed_name:literal) => {
        prepared_benchmark!(
            $to_string, $register_string, RECORDS_GROUP, $string_name,
            [records500($setup())],
            fn $string_fn(value: &$model) -> usize {
                black_box(value.to_xml_string(XmlName::new($root)).unwrap()).len()
            }
        );
        prepared_benchmark!(
            $to_bytes, $register_bytes, RECORDS_GROUP, $bytes_name,
            [records500($setup())],
            fn $bytes_fn(value: &$model) -> usize {
                black_box(value.to_bytes(XmlName::new($root)).unwrap()).len()
            }
        );
        prepared_benchmark!(
            $to_writer, $register_writer, RECORDS_GROUP, $writer_name,
            [records500($setup())],
            fn $writer_fn(value: &$model) -> usize {
                let mut output = Vec::new();
                value.to_writer_with_options(
                    XmlName::new($root), &mut output, &serialization::WriteOptions::default(),
                ).unwrap();
                black_box(output).len()
            }
        );
        prepared_benchmark!(
            $from_string, $register_from_string, RECORDS_GROUP, $from_string_name,
            [records500($setup().to_xml_string(XmlName::new($root)).unwrap())],
            fn $from_string_fn(xml: &String) {
                black_box(<$model>::from_xml_str(xml).unwrap());
            }
        );
        prepared_benchmark!(
            $from_bytes, $register_from_bytes, RECORDS_GROUP, $from_bytes_name,
            [records500($setup().to_bytes(XmlName::new($root)).unwrap())],
            fn $from_bytes_fn(xml: &Vec<u8>) {
                black_box(<$model>::from_bytes(xml).unwrap());
            }
        );
        prepared_benchmark!(
            $from_borrowed, $register_borrowed, RECORDS_GROUP, $borrowed_name,
            [records500($setup().to_xml_string(XmlName::new($root)).unwrap())],
            fn $borrowed_fn(xml: &String) {
                black_box(<$borrowed>::from_xml_str_borrowed(xml).unwrap());
            }
        );
    };
}

record_benchmarks!(
    Contacts, BorrowedContacts<'_>, contacts500, "contacts",
    CONTACTS_TO_STRING, register_contacts_to_string, contacts_to_string, "contacts_to_string",
    CONTACTS_TO_BYTES, register_contacts_to_bytes, contacts_to_bytes, "contacts_to_bytes",
    CONTACTS_TO_WRITER, register_contacts_to_writer, contacts_to_writer, "contacts_to_writer",
    CONTACTS_FROM_STRING, register_contacts_from_string, contacts_from_string, "contacts_from_string",
    CONTACTS_FROM_BYTES, register_contacts_from_bytes, contacts_from_bytes, "contacts_from_bytes",
    CONTACTS_FROM_BORROWED, register_contacts_from_borrowed, contacts_from_borrowed, "contacts_from_borrowed"
);

record_benchmarks!(
    TenFieldRecords, BorrowedTenFieldRecords<'_>, ten_field_records500, "records",
    TEN_FIELDS_TO_STRING, register_ten_fields_to_string, ten_fields_to_string, "ten_fields_to_string",
    TEN_FIELDS_TO_BYTES, register_ten_fields_to_bytes, ten_fields_to_bytes, "ten_fields_to_bytes",
    TEN_FIELDS_TO_WRITER, register_ten_fields_to_writer, ten_fields_to_writer, "ten_fields_to_writer",
    TEN_FIELDS_FROM_STRING, register_ten_fields_from_string, ten_fields_from_string, "ten_fields_from_string",
    TEN_FIELDS_FROM_BYTES, register_ten_fields_from_bytes, ten_fields_from_bytes, "ten_fields_from_bytes",
    TEN_FIELDS_FROM_BORROWED, register_ten_fields_from_borrowed, ten_fields_from_borrowed, "ten_fields_from_borrowed"
);

prepared_benchmark!(
    SNAPSHOT_REFCELL, register_snapshot_refcell, RECORDS_GROUP, "snapshot_refcell",
    [events100(snapshot_refcell(100)), events1000(snapshot_refcell(1_000)), events5000(snapshot_refcell(5_000))],
    fn snapshot_refcell_events(value: &Snapshot<RefCell<BufferedElement>>) -> usize {
        consume_snapshot(value)
    }
);

prepared_benchmark!(
    SNAPSHOT_MUTEX, register_snapshot_mutex, RECORDS_GROUP, "snapshot_mutex",
    [events100(snapshot_mutex(100)), events1000(snapshot_mutex(1_000)), events5000(snapshot_mutex(5_000))],
    fn snapshot_mutex_events(value: &Snapshot<Mutex<BufferedElement>>) -> usize {
        consume_snapshot(value)
    }
);

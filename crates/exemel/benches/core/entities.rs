consuming_benchmark!(
    DECODE_ENTITIES,
    register_case_decode_entities,
    CORE_GROUP,
    "decode_entities",
    [entities(entity_name_corpus()),],
    fn decode_entities(names: Vec<&'static str>) -> usize {
        black_box(&names)
            .iter()
            .filter_map(decode_predefined_entity)
            .count()
    }
);

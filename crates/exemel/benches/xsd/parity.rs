prepared_benchmark!(
    VALIDATION_PARITY_DOM,
    register_validation_parity_dom,
    XSD_GROUP,
    "validation_parity_dom",
    gungraun_config = benchmarks::heap_config(),
    [
        records3000(xsd_parity_inputs::XsdParityInputs::new("records", 3000)),
        decimal3000(xsd_parity_inputs::XsdParityInputs::new("decimal", 3000)),
        identity1000(xsd_parity_inputs::XsdParityInputs::new("identity", 1000)),
        assertions3000_dom_only(xsd_parity_inputs::XsdParityInputs::new("assertions", 3000)),
        alternatives1000_dom_only(xsd_parity_inputs::XsdParityInputs::new(
            "alternatives",
            1000
        )),
    ],
    fn validation_parity_dom(input: &xsd_parity_inputs::XsdParityInputs) -> bool {
        black_box(input).dom()
    }
);

prepared_benchmark!(
    VALIDATION_PARITY_STR,
    register_validation_parity_str,
    XSD_GROUP,
    "validation_parity_str",
    gungraun_config = benchmarks::heap_config(),
    [
        records3000(xsd_parity_inputs::XsdParityInputs::new("records", 3000)),
        decimal3000(xsd_parity_inputs::XsdParityInputs::new("decimal", 3000)),
        identity1000(xsd_parity_inputs::XsdParityInputs::new("identity", 1000)),
    ],
    fn validation_parity_str(input: &xsd_parity_inputs::XsdParityInputs) -> bool {
        black_box(input).native_str()
    }
);

prepared_benchmark!(
    VALIDATION_PARITY_EVENTS,
    register_validation_parity_events,
    XSD_GROUP,
    "validation_parity_events",
    gungraun_config = benchmarks::heap_config(),
    [
        records3000(xsd_parity_inputs::XsdParityInputs::new("records", 3000)),
        decimal3000(xsd_parity_inputs::XsdParityInputs::new("decimal", 3000)),
        identity1000(xsd_parity_inputs::XsdParityInputs::new("identity", 1000)),
    ],
    fn validation_parity_events(input: &xsd_parity_inputs::XsdParityInputs) -> bool {
        black_box(input).events()
    }
);

prepared_benchmark!(
    VALIDATION_PARITY_BYTES,
    register_validation_parity_bytes,
    XSD_GROUP,
    "validation_parity_bytes",
    gungraun_config = benchmarks::heap_config(),
    [
        records3000(xsd_parity_inputs::XsdParityInputs::new("records", 3000)),
        decimal3000(xsd_parity_inputs::XsdParityInputs::new("decimal", 3000)),
        identity1000(xsd_parity_inputs::XsdParityInputs::new("identity", 1000)),
    ],
    fn validation_parity_bytes(input: &xsd_parity_inputs::XsdParityInputs) -> bool {
        black_box(input).bytes()
    }
);

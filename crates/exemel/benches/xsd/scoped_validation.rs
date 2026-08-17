const SCOPED_VALIDATION_GROUP: &str = "xsd_scopes";

prepared_benchmark!(
    VALIDATE_REPEATED_SCOPES,
    register_case_validate_repeated_scopes,
    SCOPED_VALIDATION_GROUP,
    "prepared",
    [
        keyref_1000(validation_scope_inputs::ValidationScopeInputs::new(
            1000, "keyref"
        )),
        keyref_10000(validation_scope_inputs::ValidationScopeInputs::new(
            10000, "keyref"
        )),
        keyref_100000(validation_scope_inputs::ValidationScopeInputs::new(
            100_000, "keyref"
        )),
        union_1000(validation_scope_inputs::ValidationScopeInputs::new(
            1000, "union"
        )),
        union_10000(validation_scope_inputs::ValidationScopeInputs::new(
            10000, "union"
        )),
        union_100000(validation_scope_inputs::ValidationScopeInputs::new(
            100_000, "union"
        )),
        idrefs_1000(validation_scope_inputs::ValidationScopeInputs::new(
            1000, "idrefs"
        )),
        idrefs_10000(validation_scope_inputs::ValidationScopeInputs::new(
            10000, "idrefs"
        )),
        idrefs_100000(validation_scope_inputs::ValidationScopeInputs::new(
            100_000, "idrefs"
        )),
        xsi_1000(validation_scope_inputs::ValidationScopeInputs::new(
            1000, "xsi"
        )),
        xsi_10000(validation_scope_inputs::ValidationScopeInputs::new(
            10000, "xsi"
        )),
        xsi_100000(validation_scope_inputs::ValidationScopeInputs::new(
            100_000, "xsi"
        )),
    ],
    fn validate_repeated_scopes(input: &validation_scope_inputs::ValidationScopeInputs) -> bool {
        assert!(input.records() > 0);
        let report = input.run();
        validation_scope_inputs::ValidationScopeInputs::verify(&report);
        report.is_valid()
    }
);

prepared_benchmark!(
    VALIDATE_REPEATED_PSVI,
    register_case_validate_repeated_psvi,
    SCOPED_VALIDATION_GROUP,
    "psvi",
    [
        records_1000(validation_scope_inputs::ValidationScopeInputs::new(
            1000, "psvi"
        )),
        records_10000(validation_scope_inputs::ValidationScopeInputs::new(
            10000, "psvi"
        )),
        records_100000(validation_scope_inputs::ValidationScopeInputs::new(
            100_000, "psvi"
        )),
    ],
    fn validate_repeated_psvi(input: &validation_scope_inputs::ValidationScopeInputs) -> bool {
        let report = input.psvi();
        assert!(report.is_valid());
        report.value().is_some()
    }
);

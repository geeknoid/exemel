const PLAN_LOOKUP_GROUP: &str = "xsd_plan_lookup";

prepared_benchmark!(
    VALIDATE_PLAN_LOOKUP,
    register_case_validate_plan_lookup,
    PLAN_LOOKUP_GROUP,
    "prepared",
    [
        small_empty(plan_lookup_inputs::PlanLookupInputs::new(
            1,
            "attributes-empty"
        )),
        large_empty(plan_lookup_inputs::PlanLookupInputs::new(
            1000,
            "attributes-empty"
        )),
        small_attributes(plan_lookup_inputs::PlanLookupInputs::new(
            1,
            "attributes-hit"
        )),
        large_attributes(plan_lookup_inputs::PlanLookupInputs::new(
            1000,
            "attributes-hit"
        )),
        small_enumerations(plan_lookup_inputs::PlanLookupInputs::new(1, "enum")),
        large_enumerations(plan_lookup_inputs::PlanLookupInputs::new(1000, "enum")),
        small_all(plan_lookup_inputs::PlanLookupInputs::new(1, "all")),
        large_all(plan_lookup_inputs::PlanLookupInputs::new(1000, "all")),
    ],
    fn validate_plan_lookup(input: &plan_lookup_inputs::PlanLookupInputs) -> bool {
        let report = input.run();
        plan_lookup_inputs::PlanLookupInputs::verify(&report);
        report.is_valid()
    }
);

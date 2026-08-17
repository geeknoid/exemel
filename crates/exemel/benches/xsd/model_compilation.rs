const MODEL_COMPILATION_GROUP: &str = "xsd_model_compilation";

fn model_compile_documents(kind: &str, size: usize) -> model_compile_inputs::Documents {
    let fixture = model_compile_inputs::ModelCompileInputs::new(kind, size);
    let schema = model_compile_inputs::compile_documents(fixture.documents());
    fixture.verify(&schema);
    fixture.documents()
}

consuming_benchmark!(
    COMPILE_MODEL_STORAGE,
    register_case_compile_model_storage,
    MODEL_COMPILATION_GROUP,
    "compile",
    [
        chain2(model_compile_documents("chain", 2)),
        chain8(model_compile_documents("chain", 8)),
        chain32(model_compile_documents("chain", 32)),
        simple1(model_compile_documents("named-simple", 1)),
        simple1000(model_compile_documents("named-simple", 1000)),
        complex1(model_compile_documents("named-complex", 1)),
        complex1000(model_compile_documents("named-complex", 1000)),
        untyped1(model_compile_documents("untyped", 1)),
        untyped1000(model_compile_documents("untyped", 1000)),
        imports1024(model_compile_documents("imports", 16)),
    ],
    fn compile_model_storage(input: model_compile_inputs::Documents) -> Schema {
        model_compile_inputs::compile_documents(input)
    }
);

use exemel::bench_core;
use exemel::compile::CompilationStep;
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xsd::Schema;
use std::collections::BTreeMap;
use std::fmt::Write as _;

pub(crate) type Documents = (Document, BTreeMap<String, Document>);

pub(crate) struct ModelCompileInputs {
    main: Document,
    modules: BTreeMap<String, Document>,
    valid: Document,
    invalid: Document,
    minimum_simple: usize,
    minimum_complex: usize,
}

fn document(source: &str) -> Document {
    Document::parse(StringEventReader::from_str(source)).unwrap()
}

impl ModelCompileInputs {
    #[expect(
        clippy::too_many_lines,
        reason = "schema compilation fixtures share setup and finalization"
    )]
    pub(crate) fn new(kind: &str, size: usize) -> Self {
        let mut source = String::from("<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'");
        let mut modules = BTreeMap::new();
        let mut valid = String::new();
        let (minimum_simple, minimum_complex) = if kind == "imports" {
            let namespaces: Vec<_> = (0..size)
                .map(|index| format!("urn:exemel:xsd:model:namespace-0123456789-import-{index:02}"))
                .collect();
            for (index, namespace) in namespaces.iter().enumerate() {
                assert!((40..=70).contains(&namespace.len()));
                write!(source, " xmlns:p{index}='{namespace}'").unwrap();
            }
            source.push('>');
            for (index, namespace) in namespaces.iter().enumerate() {
                write!(
                    source,
                    "<xs:import namespace='{namespace}' schemaLocation='module{index}.xsd'/>"
                )
                .unwrap();
                let mut module = format!(
                    "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema' xmlns:t='{namespace}' targetNamespace='{namespace}'>"
                );
                for component in 0..32 {
                    write!(module, "<xs:simpleType name='S{component}'><xs:restriction base='xs:string'><xs:pattern value='v[0-9]+_[0-7]'/>").unwrap();
                    for value in 0..8 {
                        write!(module, "<xs:enumeration value='v{index}_{value}'/>").unwrap();
                    }
                    write!(
                        module,
                        "</xs:restriction></xs:simpleType><xs:complexType name='C{component}'>"
                    )
                    .unwrap();
                    for attribute in 0..16 {
                        write!(
                            module,
                            "<xs:attribute name='a{attribute}' type='t:S{component}'/>"
                        )
                        .unwrap();
                    }
                    module.push_str("</xs:complexType>");
                }
                module.push_str("</xs:schema>");
                modules.insert(format!("module{index}.xsd"), document(&module));
            }
            source.push_str("<xs:element name='r'><xs:complexType><xs:sequence>");
            valid.push_str("<r>");
            for index in 0..size {
                write!(source, "<xs:element name='e{index}' type='p{index}:C0'/>").unwrap();
                write!(valid, "<e{index} a0='v{index}_0'/>").unwrap();
            }
            source.push_str("</xs:sequence></xs:complexType></xs:element></xs:schema>");
            valid.push_str("</r>");
            (size * 32, size * 32 + 1)
        } else if kind == "chain" {
            source.push('>');
            for depth in 0..size {
                let base = if depth == 0 {
                    "xs:string".to_string()
                } else {
                    format!("T{}", depth - 1)
                };
                write!(source, "<xs:simpleType name='T{depth}'><xs:restriction base='{base}'><xs:pattern value='v[0-7]'/>").unwrap();
                for value in 0..8 {
                    write!(source, "<xs:enumeration value='v{value}'/>").unwrap();
                }
                source.push_str("</xs:restriction></xs:simpleType>");
            }
            write!(
                source,
                "<xs:element name='r' type='T{}'/></xs:schema>",
                size - 1
            )
            .unwrap();
            valid.push_str("<r>v0</r>");
            (size, 0)
        } else {
            assert!(matches!(kind, "named-simple" | "named-complex" | "untyped"));
            source.push('>');
            let mut children = String::new();
            valid.push_str("<r>");
            for index in 0..size {
                if kind == "named-simple" {
                    write!(source, "<xs:simpleType name='T{index}'><xs:restriction base='xs:string'><xs:minLength value='1'/><xs:pattern value='[a-z0-9]+'/>").unwrap();
                    for value in 0..8 {
                        write!(
                            source,
                            "<xs:enumeration value='{}{value}'/>",
                            "v".repeat(128)
                        )
                        .unwrap();
                    }
                    source.push_str("</xs:restriction></xs:simpleType>");
                    write!(valid, "<e{index}>{}0</e{index}>", "v".repeat(128)).unwrap();
                } else {
                    write!(source, "<xs:complexType name='T{index}'><xs:sequence><xs:element name='value' type='xs:int'/></xs:sequence>").unwrap();
                    for attribute in 0..16 {
                        let typed = if kind == "untyped" {
                            ""
                        } else {
                            " type='xs:string'"
                        };
                        write!(source, "<xs:attribute name='a{attribute}'{typed}/>").unwrap();
                    }
                    source.push_str("</xs:complexType>");
                    write!(valid, "<e{index}><value>1</value></e{index}>").unwrap();
                }
                write!(children, "<xs:element name='e{index}' type='T{index}'/>").unwrap();
            }
            write!(source, "<xs:element name='r'><xs:complexType><xs:sequence>{children}</xs:sequence></xs:complexType></xs:element></xs:schema>").unwrap();
            valid.push_str("</r>");
            if kind == "named-simple" {
                (size, 1)
            } else {
                (1, size + 1)
            }
        };
        let invalid = match kind {
            "imports" => valid.replacen("a0='v0_0'", "a0='missing'", 1),
            "chain" => "<r>missing</r>".to_string(),
            "named-simple" => valid.replacen(&format!("{}0", "v".repeat(128)), "missing", 1),
            _ => valid.replacen("<value>1</value>", "<value>bad</value>", 1),
        };
        Self {
            main: document(&source),
            modules,
            valid: document(&valid),
            invalid: document(&invalid),
            minimum_simple,
            minimum_complex,
        }
    }

    pub(crate) fn documents(&self) -> Documents {
        (
            self.main.clone_deep().unwrap(),
            self.modules
                .iter()
                .map(|(name, source)| (name.clone(), source.clone_deep().unwrap()))
                .collect(),
        )
    }

    pub(crate) fn verify(&self, schema: &Schema) -> [usize; 7] {
        assert!(schema.validate(&self.valid).unwrap().is_valid());
        assert!(!schema.validate(&self.invalid).unwrap().is_valid());
        let stats = bench_core::xsd_model_vector_slack(schema);
        assert!(stats[5] >= self.minimum_complex);
        assert!(stats[6] >= self.minimum_simple);
        stats
    }
}

pub(crate) fn compile_documents((main, mut modules): Documents) -> Schema {
    let mut step = Schema::compile(main).unwrap();
    loop {
        step = match step {
            CompilationStep::Complete(schema) => {
                assert!(modules.is_empty());
                return schema;
            }
            CompilationStep::Document(request) => {
                let source = modules
                    .remove(request.location())
                    .expect("known schema module");
                request.provide(source).unwrap()
            }
        };
    }
}

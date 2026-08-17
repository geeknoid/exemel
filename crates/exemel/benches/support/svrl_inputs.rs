use bytesbuf::mem::GlobalPool;
use exemel::schematron::{SvrlSerializer, ValidationMessage};

#[path = "svrl_fixture.rs"]
mod fixture;

pub(crate) struct SvrlInputs {
    messages: Vec<ValidationMessage>,
    expected: Vec<u8>,
    memory: GlobalPool,
    findings: usize,
}

impl SvrlInputs {
    pub(crate) fn new(findings: usize) -> Self {
        let fragments = [
            fixture::rendered_fragment("first"),
            fixture::rendered_fragment("second"),
        ];
        let mut expected = String::from(fixture::HEADER);
        for index in 0..findings {
            expected.push_str(&fragments[index % 2]);
        }
        expected.push_str(fixture::FOOTER);
        let input = Self {
            messages: fixture::finding_fixture(),
            expected: expected.into_bytes(),
            memory: GlobalPool::new(),
            findings,
        };
        input.verify(&input.run());
        input
    }

    pub(crate) fn run(&self) -> Vec<u8> {
        let mut serializer = SvrlSerializer::new(&self.memory);
        let mut output = Vec::new();
        for index in 0..self.findings {
            for chunk in serializer.push(&self.messages[index % 2]).unwrap() {
                let mut chunk = chunk.unwrap();
                chunk.consume_all_slices(|bytes| output.extend_from_slice(bytes));
            }
        }
        for chunk in serializer.finish().unwrap() {
            let mut chunk = chunk.unwrap();
            chunk.consume_all_slices(|bytes| output.extend_from_slice(bytes));
        }
        output
    }

    pub(crate) fn verify(&self, output: &[u8]) {
        assert_eq!(output, self.expected);
    }
}

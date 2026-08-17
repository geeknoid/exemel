use exemel::bench_reader::Corpus;
use exemel::serialization::FromXmlEvents;
use std::fmt::Write as _;

trait Fixture: FromXmlEvents {
    fn values(self) -> [u32; 64];
}

macro_rules! mapped {
    ($attributes:ident, $elements:ident; $(($field:ident, $index:literal, $alias:literal)),+ $(,)?) => {
        #[derive(FromXmlEvents)]
        #[xml(deny_unknown)]
        struct $attributes {
            $(#[xml(attribute, namespace = "urn:fields", alias = $alias)] $field: u32,)+
        }
        #[derive(FromXmlEvents)]
        #[xml(deny_unknown)]
        struct $elements {
            $(#[xml(alias = $alias)] $field: u32,)+
        }
        impl Fixture for $attributes {
            fn values(self) -> [u32; 64] {
                let mut values = [0; 64];
                $(values[$index] = self.$field;)+
                values
            }
        }
        impl Fixture for $elements {
            fn values(self) -> [u32; 64] {
                let mut values = [0; 64];
                $(values[$index] = self.$field;)+
                values
            }
        }
    };
}

mapped!(Attributes8, Elements8;
    (f0,0,"legacy-f0"),(f1,1,"legacy-f1"),(f2,2,"legacy-f2"),(f3,3,"legacy-f3"),
    (f4,4,"legacy-f4"),(f5,5,"legacy-f5"),(f6,6,"legacy-f6"),(f7,7,"legacy-f7"));
mapped!(Attributes32, Elements32;
    (f0,0,"legacy-f0"),(f1,1,"legacy-f1"),(f2,2,"legacy-f2"),(f3,3,"legacy-f3"),
    (f4,4,"legacy-f4"),(f5,5,"legacy-f5"),(f6,6,"legacy-f6"),(f7,7,"legacy-f7"),
    (f8,8,"legacy-f8"),(f9,9,"legacy-f9"),(f10,10,"legacy-f10"),(f11,11,"legacy-f11"),
    (f12,12,"legacy-f12"),(f13,13,"legacy-f13"),(f14,14,"legacy-f14"),(f15,15,"legacy-f15"),
    (f16,16,"legacy-f16"),(f17,17,"legacy-f17"),(f18,18,"legacy-f18"),(f19,19,"legacy-f19"),
    (f20,20,"legacy-f20"),(f21,21,"legacy-f21"),(f22,22,"legacy-f22"),(f23,23,"legacy-f23"),
    (f24,24,"legacy-f24"),(f25,25,"legacy-f25"),(f26,26,"legacy-f26"),(f27,27,"legacy-f27"),
    (f28,28,"legacy-f28"),(f29,29,"legacy-f29"),(f30,30,"legacy-f30"),(f31,31,"legacy-f31"));
mapped!(Attributes64, Elements64;
    (f0,0,"legacy-f0"),(f1,1,"legacy-f1"),(f2,2,"legacy-f2"),(f3,3,"legacy-f3"),
    (f4,4,"legacy-f4"),(f5,5,"legacy-f5"),(f6,6,"legacy-f6"),(f7,7,"legacy-f7"),
    (f8,8,"legacy-f8"),(f9,9,"legacy-f9"),(f10,10,"legacy-f10"),(f11,11,"legacy-f11"),
    (f12,12,"legacy-f12"),(f13,13,"legacy-f13"),(f14,14,"legacy-f14"),(f15,15,"legacy-f15"),
    (f16,16,"legacy-f16"),(f17,17,"legacy-f17"),(f18,18,"legacy-f18"),(f19,19,"legacy-f19"),
    (f20,20,"legacy-f20"),(f21,21,"legacy-f21"),(f22,22,"legacy-f22"),(f23,23,"legacy-f23"),
    (f24,24,"legacy-f24"),(f25,25,"legacy-f25"),(f26,26,"legacy-f26"),(f27,27,"legacy-f27"),
    (f28,28,"legacy-f28"),(f29,29,"legacy-f29"),(f30,30,"legacy-f30"),(f31,31,"legacy-f31"),
    (f32,32,"legacy-f32"),(f33,33,"legacy-f33"),(f34,34,"legacy-f34"),(f35,35,"legacy-f35"),
    (f36,36,"legacy-f36"),(f37,37,"legacy-f37"),(f38,38,"legacy-f38"),(f39,39,"legacy-f39"),
    (f40,40,"legacy-f40"),(f41,41,"legacy-f41"),(f42,42,"legacy-f42"),(f43,43,"legacy-f43"),
    (f44,44,"legacy-f44"),(f45,45,"legacy-f45"),(f46,46,"legacy-f46"),(f47,47,"legacy-f47"),
    (f48,48,"legacy-f48"),(f49,49,"legacy-f49"),(f50,50,"legacy-f50"),(f51,51,"legacy-f51"),
    (f52,52,"legacy-f52"),(f53,53,"legacy-f53"),(f54,54,"legacy-f54"),(f55,55,"legacy-f55"),
    (f56,56,"legacy-f56"),(f57,57,"legacy-f57"),(f58,58,"legacy-f58"),(f59,59,"legacy-f59"),
    (f60,60,"legacy-f60"),(f61,61,"legacy-f61"),(f62,62,"legacy-f62"),(f63,63,"legacy-f63"));

macro_rules! groups {
    ($(($group:ident, $field:ident, $index:literal, $alias:literal)),+ $(,)?) => {
        $(#[derive(FromXmlEvents)]
        struct $group {
            #[xml(attribute, namespace = "urn:fields", alias = $alias)]
            $field: u32,
        })+
    };
}
groups!(
    (G0, f0, 0, "legacy-f0"),
    (G1, f1, 1, "legacy-f1"),
    (G2, f2, 2, "legacy-f2"),
    (G3, f3, 3, "legacy-f3"),
    (G4, f4, 4, "legacy-f4"),
    (G5, f5, 5, "legacy-f5"),
    (G6, f6, 6, "legacy-f6"),
    (G7, f7, 7, "legacy-f7"),
    (G8, f8, 8, "legacy-f8"),
    (G9, f9, 9, "legacy-f9"),
    (G10, f10, 10, "legacy-f10"),
    (G11, f11, 11, "legacy-f11"),
    (G12, f12, 12, "legacy-f12"),
    (G13, f13, 13, "legacy-f13"),
    (G14, f14, 14, "legacy-f14"),
    (G15, f15, 15, "legacy-f15"),
    (G16, f16, 16, "legacy-f16"),
    (G17, f17, 17, "legacy-f17"),
    (G18, f18, 18, "legacy-f18"),
    (G19, f19, 19, "legacy-f19"),
    (G20, f20, 20, "legacy-f20"),
    (G21, f21, 21, "legacy-f21"),
    (G22, f22, 22, "legacy-f22"),
    (G23, f23, 23, "legacy-f23"),
    (G24, f24, 24, "legacy-f24"),
    (G25, f25, 25, "legacy-f25"),
    (G26, f26, 26, "legacy-f26"),
    (G27, f27, 27, "legacy-f27"),
    (G28, f28, 28, "legacy-f28"),
    (G29, f29, 29, "legacy-f29"),
    (G30, f30, 30, "legacy-f30"),
    (G31, f31, 31, "legacy-f31")
);

macro_rules! flat {
    ($name:ident; $(($group:ident, $field:ident, $index:literal)),+ $(,)?) => {
        #[derive(FromXmlEvents)]
        #[xml(deny_unknown)]
        struct $name {
            $(#[xml(flatten)] $field: $group,)+
        }
        impl Fixture for $name {
            fn values(self) -> [u32; 64] {
                let mut values = [0; 64];
                $(values[$index] = self.$field.$field;)+
                values
            }
        }
    };
}
flat!(Flat1; (G0,f0,0));
flat!(Flat8; (G0,f0,0),(G1,f1,1),(G2,f2,2),(G3,f3,3),(G4,f4,4),(G5,f5,5),(G6,f6,6),(G7,f7,7));
flat!(Flat32;
    (G0,f0,0),(G1,f1,1),(G2,f2,2),(G3,f3,3),(G4,f4,4),(G5,f5,5),(G6,f6,6),(G7,f7,7),
    (G8,f8,8),(G9,f9,9),(G10,f10,10),(G11,f11,11),(G12,f12,12),(G13,f13,13),(G14,f14,14),(G15,f15,15),
    (G16,f16,16),(G17,f17,17),(G18,f18,18),(G19,f19,19),(G20,f20,20),(G21,f21,21),(G22,f22,22),(G23,f23,23),
    (G24,f24,24),(G25,f25,25),(G26,f26,26),(G27,f27,27),(G28,f28,28),(G29,f29,29),(G30,f30,30),(G31,f31,31));

pub(crate) struct DispatchInputs {
    events: Corpus<'static>,
    xml: String,
    kind: String,
    width: usize,
    records: usize,
    parse: bool,
}

impl DispatchInputs {
    pub(crate) fn new(records: usize, detail: &str) -> Self {
        let parts: Vec<_> = detail.split('-').collect();
        let split = parts[0]
            .find(|character: char| character.is_ascii_digit())
            .unwrap();
        let (kind, width) = parts[0].split_at(split);
        let width: usize = width.parse().unwrap();
        assert!(matches!(kind, "attributes" | "elements" | "flat"));
        let aliases = parts.contains(&"alias");
        let mut xml = String::from("<r xmlns:p='urn:fields'");
        if kind != "elements" {
            for index in (0..width).rev() {
                write!(
                    xml,
                    " p:{}f{index}='{}'",
                    if aliases { "legacy-" } else { "" },
                    index + 1
                )
                .unwrap();
            }
        }
        xml.push('>');
        if kind == "elements" {
            for index in 0..width {
                let name = format!("{}f{index}", if aliases { "legacy-" } else { "" });
                write!(xml, "<{name}>{}</{name}>", index + 1).unwrap();
            }
        }
        xml.push_str("</r>");
        let events = Corpus::parse_owned(&xml).unwrap();
        Self {
            events,
            xml,
            kind: kind.into(),
            width,
            records,
            parse: parts.contains(&"parse"),
        }
    }

    fn decode<T: Fixture>(&self) -> Vec<[u32; 64]> {
        let mut values = Vec::with_capacity(self.records);
        for _ in 0..self.records {
            let value = if self.parse {
                T::from_xml_str(&self.xml).unwrap()
            } else {
                let mut decoder = T::decoder();
                for event in self.events.iter() {
                    decoder.push(&event).unwrap();
                }
                decoder.finish().unwrap()
            };
            values.push(value.values());
        }
        values
    }

    pub(crate) fn run(&self) -> Vec<[u32; 64]> {
        match (self.kind.as_str(), self.width) {
            ("attributes", 8) => self.decode::<Attributes8>(),
            ("attributes", 32) => self.decode::<Attributes32>(),
            ("attributes", 64) => self.decode::<Attributes64>(),
            ("elements", 8) => self.decode::<Elements8>(),
            ("elements", 32) => self.decode::<Elements32>(),
            ("elements", 64) => self.decode::<Elements64>(),
            ("flat", 1) => self.decode::<Flat1>(),
            ("flat", 8) => self.decode::<Flat8>(),
            ("flat", 32) => self.decode::<Flat32>(),
            _ => panic!("unsupported dispatch fixture"),
        }
    }

    pub(crate) fn verify(&self, actual: &[[u32; 64]]) {
        assert_eq!(actual.len(), self.records);
        let mut expected = [0; 64];
        for (index, value) in expected[..self.width].iter_mut().enumerate() {
            *value = u32::try_from(index + 1).unwrap();
        }
        assert!(actual.iter().all(|value| value == &expected));
    }
}

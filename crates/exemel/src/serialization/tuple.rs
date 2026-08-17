#[cfg(feature = "readwrite-dom")]
use alloc::string::String;

#[cfg(feature = "dom")]
use super::Error;
use super::{Context, ElementState, EventSource, FromXmlEvents, ToXmlEvents, ordered};
use crate::{Interner, XmlEvent, XmlName};

macro_rules! nested {
    () => { () };
    ($head:ident $(, $tail:ident)*) => { ($head, nested!($($tail),*)) };
}

macro_rules! states {
    () => { ordered::empty_state() };
    ($head:ident:$index:tt $(, $tail:ident:$rest:tt)*) => {
        ordered::cons_state::<$head, _>($index, states!($($tail:$rest),*))
    };
}

macro_rules! sources {
    ($value:ident;) => { ordered::empty_source() };
    ($value:ident; $head:ident:$index:tt $(, $tail:ident:$rest:tt)*) => {
        ordered::cons_source(&$value.$index, $index, sources!($value; $($tail:$rest),*))
    };
}

macro_rules! tuple {
    ($length:expr; $($ty:ident:$index:tt),+) => {
        impl<$($ty: FromXmlEvents),+> FromXmlEvents for ($($ty,)+) {
            fn element_state() -> impl ElementState<Self> {
                let mut state = ordered::state($length, states!($($ty:$index),+));
                move |event: &XmlEvent<'_>, names: &Interner, context: &mut Context| {
                    #[expect(non_snake_case, reason = "tuple type and binding pairs")]
                    state.push(event, names, context).map(|value| value.map(|nested!($($ty),+)| ($($ty,)+)))
                }
            }
        }
        impl<$($ty: ToXmlEvents),+> ToXmlEvents for ($($ty,)+) {
            fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
                ordered::source(name, sources!(self; $($ty:$index),+))
            }
        }
        #[cfg(feature = "dom")]
        impl<$($ty: super::FromXmlElement),+> super::FromXmlElement for ($($ty,)+) {
            fn from_xml_element_with_context<S: crate::dom::Navigator + ?Sized>(
                elem: crate::dom::ElementRef<'_, S>,
                context: &mut Context,
            ) -> Result<Self, Error> {
                ordered::dom::read(elem, $length, context, |elem, context| {
                    let mut children = elem.as_node().children().filter_map(crate::dom::NodeRef::as_element);
                    Ok(($(
                        {
                        ordered::check_item($index, context)?;
                        $ty::from_xml_element_with_context(
                            children.next().ok_or_else(|| ordered::length_error($index))?, context,
                        ).map_err(|error| error.at_index($index))?
                        },
                    )+))
                })
            }
        }
        #[cfg(feature = "readwrite-dom")]
        impl<$($ty: super::ToXmlElement),+> super::ToXmlElement for ($($ty,)+) {
            fn append_xml_element_with_context<'a>(
                &self,
                parent: &'a mut crate::dom::NodeMut<'_>,
                name: XmlName<'_>,
                context: &mut Context,
            ) -> Result<crate::dom::ElementMut<'a>, Error> {
                ordered::dom::append(parent, name, context, |elem, context| {
                    $(
                        ordered::check_item($index, context)?;
                        self.$index.append_xml_element_with_context(&mut elem.as_node_mut(), ordered::ITEM, context)
                            .map_err(|error| error.at_index($index))?;
                    )+
                    Ok(())
                })
            }
            fn write_xml_element_with_context(
                &self, name: XmlName<'_>, out: &mut String, context: &mut Context,
            ) -> Result<(), Error> {
                ordered::dom::write(name, out, context, |out, context| {
                    $(
                        ordered::check_item($index, context)?;
                        self.$index.write_xml_element_with_context(ordered::ITEM, out, context)
                            .map_err(|error| error.at_index($index))?;
                    )+
                    Ok(())
                })
            }
        }
    };
}

tuple!(1; A:0);
tuple!(2; A:0, B:1);
tuple!(3; A:0, B:1, C:2);
tuple!(4; A:0, B:1, C:2, D:3);
tuple!(5; A:0, B:1, C:2, D:3, E:4);
tuple!(6; A:0, B:1, C:2, D:3, E:4, F:5);
tuple!(7; A:0, B:1, C:2, D:3, E:4, F:5, G:6);
tuple!(8; A:0, B:1, C:2, D:3, E:4, F:5, G:6, H:7);
tuple!(9; A:0, B:1, C:2, D:3, E:4, F:5, G:6, H:7, I:8);
tuple!(10; A:0, B:1, C:2, D:3, E:4, F:5, G:6, H:7, I:8, J:9);
tuple!(11; A:0, B:1, C:2, D:3, E:4, F:5, G:6, H:7, I:8, J:9, K:10);
tuple!(12; A:0, B:1, C:2, D:3, E:4, F:5, G:6, H:7, I:8, J:9, K:10, L:11);
tuple!(13; A:0, B:1, C:2, D:3, E:4, F:5, G:6, H:7, I:8, J:9, K:10, L:11, M:12);
tuple!(14; A:0, B:1, C:2, D:3, E:4, F:5, G:6, H:7, I:8, J:9, K:10, L:11, M:12, N:13);
tuple!(15; A:0, B:1, C:2, D:3, E:4, F:5, G:6, H:7, I:8, J:9, K:10, L:11, M:12, N:13, O:14);
tuple!(16; A:0, B:1, C:2, D:3, E:4, F:5, G:6, H:7, I:8, J:9, K:10, L:11, M:12, N:13, O:14, P:15);
use super::element_state::NativeState as _;

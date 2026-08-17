macro_rules! wrapper_conversions {
    ($name:ident<$inner:ident>, $field:tt) => {
        impl<$inner> From<$inner> for $name<$inner> {
            fn from(value: $inner) -> Self {
                Self::new(value)
            }
        }
        impl<$inner> AsRef<$inner> for $name<$inner> {
            fn as_ref(&self) -> &$inner {
                &self.$field
            }
        }
        impl<$inner> AsMut<$inner> for $name<$inner> {
            fn as_mut(&mut self) -> &mut $inner {
                &mut self.$field
            }
        }
    };
    ($name:ident, $inner:ty) => {
        impl From<$inner> for $name {
            fn from(value: $inner) -> Self {
                Self(value)
            }
        }
        impl AsRef<$inner> for $name {
            fn as_ref(&self) -> &$inner {
                &self.0
            }
        }
        impl AsMut<$inner> for $name {
            fn as_mut(&mut self) -> &mut $inner {
                &mut self.0
            }
        }
    };
}

macro_rules! wrapper_collection {
    ([$($generic:tt)*] $wrapper:ty, $inner:ty, $field:tt) => {
        impl<$($generic)*> $wrapper {
            /// Iterates over the stored entries.
            pub fn iter<'a>(&'a self) -> <&'a $inner as IntoIterator>::IntoIter
            where
                &'a $inner: IntoIterator,
            {
                (&self.$field).into_iter()
            }

            /// Iterates over entries that the underlying collection permits changing.
            pub fn iter_mut<'a>(&'a mut self) -> <&'a mut $inner as IntoIterator>::IntoIter
            where
                &'a mut $inner: IntoIterator,
            {
                (&mut self.$field).into_iter()
            }
        }
        impl<$($generic)*> IntoIterator for $wrapper
        where
            $inner: IntoIterator,
        {
            type Item = <$inner as IntoIterator>::Item;
            type IntoIter = <$inner as IntoIterator>::IntoIter;
            fn into_iter(self) -> Self::IntoIter {
                self.$field.into_iter()
            }
        }
        impl<'a, $($generic)*> IntoIterator for &'a $wrapper
        where
            &'a $inner: IntoIterator,
        {
            type Item = <&'a $inner as IntoIterator>::Item;
            type IntoIter = <&'a $inner as IntoIterator>::IntoIter;
            fn into_iter(self) -> Self::IntoIter {
                (&self.$field).into_iter()
            }
        }
        impl<'a, $($generic)*> IntoIterator for &'a mut $wrapper
        where
            &'a mut $inner: IntoIterator,
        {
            type Item = <&'a mut $inner as IntoIterator>::Item;
            type IntoIter = <&'a mut $inner as IntoIterator>::IntoIter;
            fn into_iter(self) -> Self::IntoIter {
                (&mut self.$field).into_iter()
            }
        }
        impl<$($generic)* Item> FromIterator<Item> for $wrapper
        where
            $inner: FromIterator<Item>,
        {
            fn from_iter<I: IntoIterator<Item = Item>>(iter: I) -> Self {
                Self::from(iter.into_iter().collect::<$inner>())
            }
        }
        impl<$($generic)* Item> Extend<Item> for $wrapper
        where
            $inner: Extend<Item>,
        {
            fn extend<I: IntoIterator<Item = Item>>(&mut self, iter: I) {
                self.$field.extend(iter);
            }
        }
    };
}

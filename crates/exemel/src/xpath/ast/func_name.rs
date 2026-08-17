//! The name of a called function.

use crate::xpath::ast::CoreFn;
use crate::xpath::translation_table::TranslationTable;
use alloc::string::String;
use alloc::sync::Arc;
use compact_str::CompactString;
use core::fmt;
use core::ops::Deref;

/// The name of a called function, with built-in functions resolved when the expression is compiled.
#[derive(Clone)]
pub(crate) enum FuncName {
    /// A built-in function.
    Core(CoreFn),
    /// `translate` with a bounded literal mapping, shared when binding the expression.
    PreparedTranslate(Arc<TranslationTable>),
    /// A constructor, date-time component, or host function name.
    Other(CompactString),
}

impl FuncName {
    /// The built-in function this name refers to, if any.
    pub(crate) const fn core(&self) -> Option<CoreFn> {
        match self {
            Self::Core(function) => Some(*function),
            Self::PreparedTranslate(_) => Some(CoreFn::Translate),
            Self::Other(_) => None,
        }
    }
}

impl Deref for FuncName {
    type Target = str;

    fn deref(&self) -> &str {
        match self {
            Self::Core(function) => function.name(),
            Self::PreparedTranslate(_) => CoreFn::Translate.name(),
            Self::Other(name) => name,
        }
    }
}

impl From<&str> for FuncName {
    fn from(name: &str) -> Self {
        CoreFn::from_name(name).map_or_else(|| Self::Other(name.into()), Self::Core)
    }
}

impl From<String> for FuncName {
    fn from(name: String) -> Self {
        CoreFn::from_name(&name).map_or_else(|| Self::Other(name.into()), Self::Core)
    }
}

impl From<CompactString> for FuncName {
    fn from(name: CompactString) -> Self {
        CoreFn::from_name(&name).map_or(Self::Other(name), Self::Core)
    }
}

impl PartialEq for FuncName {
    fn eq(&self, other: &Self) -> bool {
        **self == **other
    }
}

impl fmt::Debug for FuncName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&**self, f)
    }
}

impl fmt::Display for FuncName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self)
    }
}

#[cfg(test)]
mod tests {
    use super::FuncName;
    use crate::xpath::ast::CoreFn;
    use alloc::format;
    use alloc::string::String;
    use compact_str::CompactString;

    #[test]
    fn conversions_resolve_built_in_functions() {
        assert_eq!(FuncName::from("count").core(), Some(CoreFn::Count));
        assert_eq!(
            FuncName::from(String::from("last")).core(),
            Some(CoreFn::Last)
        );
        assert_eq!(
            FuncName::from(CompactString::from("not")).core(),
            Some(CoreFn::Not)
        );
        assert_eq!(FuncName::from("xs:int").core(), None);
        assert_eq!(FuncName::from(String::from("f")).core(), None);
        assert_eq!(FuncName::from(CompactString::from("g")).core(), None);
    }

    #[test]
    fn names_compare_format_and_deref_as_text() {
        let core = FuncName::from("count");
        let other = FuncName::from("my:f");
        assert_eq!(&*core, "count");
        assert_eq!(&*other, "my:f");
        assert_eq!(core, FuncName::from(String::from("count")));
        assert_ne!(core, other);
        assert_eq!(format!("{core}|{other}"), "count|my:f");
        assert_eq!(format!("{core:?}|{other:?}"), r#""count"|"my:f""#);
        assert_eq!(size_of::<FuncName>(), size_of::<CompactString>());
    }
}

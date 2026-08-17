//! The compiled schema model used by the validator.

mod attribute_decl;
mod complex_type;
mod element_decl;
mod enumeration_value;
mod identity_constraint;
mod particle;
mod reference_id;
mod simple_type;
mod type_ref;
mod wildcard;

pub(crate) use attribute_decl::AttributeDecl;
pub(crate) use complex_type::{ComplexType, Derivation, DerivationMethod, DerivationSet};
pub(super) use complex_type::{OpenContent, OpenContentMode};
pub(crate) use element_decl::ElementDecl;
pub(super) use element_decl::TypeAlternative;
pub(super) use enumeration_value::EnumerationValue;
pub(crate) use identity_constraint::{ConstraintKind, IdentityConstraint};
pub(crate) use particle::{Compositor, Content, Group, MaxOccurs, Particle, Term};
pub(super) use reference_id::ReferenceId;
pub(super) use simple_type::{Assertion, ExplicitTimezone, IdKind};
pub(crate) use simple_type::{Facets, SimpleRef, SimpleType, SimpleVariety, WhiteSpace};
pub(crate) use type_ref::{TypeDef, TypeRef};
pub(super) use wildcard::NotQName;
pub(crate) use wildcard::{ProcessContents, Wildcard, WildcardNs};

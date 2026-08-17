//! Field slot null, duplicate, and default handling.
#![expect(clippy::unwrap_used, reason = "contract assertions")]

use exemel::serialization::Error;
use exemel::serialization::FieldSlot;
use exemel::serialization::VariantSlot;

#[test]
fn detects_null_duplicates_and_defaults_only_missing_values() {
    let mut slot = FieldSlot::new("optional");
    assert!(!slot.is_present());
    slot.insert(None::<u32>).unwrap();
    assert!(slot.is_present());
    assert!(slot.insert(Some(3)).is_err());
    assert_eq!(slot.finish_or_else(|| Some(9)), None);
    let slot = FieldSlot::<u32>::new("required");
    assert!(
        matches!(slot.finish().unwrap_err().cause(), Error::MissingField(name) if name == "required")
    );
    let mut slot = VariantSlot::default();
    assert!(!slot.is_present());
    slot.insert("Ready", 1u32).unwrap();
    assert!(slot.is_present());
    assert!(slot.insert("Other", 2).is_err());
    assert_eq!(slot.finish().unwrap(), 1);
    VariantSlot::<u32>::new().finish().unwrap_err();
}

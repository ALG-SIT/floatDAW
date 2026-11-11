//! Registry-derived core instrument metadata.

use float_core::{builtin_effect_parameters, is_builtin_instrument};

#[test]
fn registered_physical_instruments_use_their_canonical_metadata() {
    for registration in float_dsp::physical::REGISTRY {
        assert!(is_builtin_instrument(registration.id));
        assert_eq!(
            builtin_effect_parameters(registration.id),
            Some(registration.parameters)
        );
    }
    assert!(!is_builtin_instrument("float.physical.unknown"));
    assert!(builtin_effect_parameters("float.physical.unknown").is_none());
}

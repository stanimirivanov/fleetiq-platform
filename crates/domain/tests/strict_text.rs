//! Public validation contracts for domain text values.

#![cfg(test)]

use fleetiq_domain::{
    AssetError, AssetId, AssetName, DefinitionName, DefinitionNameError, DeviceEndpointName,
    DeviceEndpointNameError, ExternalIdentitySubject, IdentifierError,
};

#[test]
fn identifier_constructor_enforces_128_unicode_scalars() {
    let accepted = "e\u{301}".repeat(64);
    assert_eq!(
        AssetId::new(accepted.clone()).unwrap().into_inner(),
        accepted
    );
    for actual in [129, 165] {
        assert_eq!(
            AssetId::new("é".repeat(actual)),
            Err(IdentifierError::TooLong {
                maximum: 128,
                actual,
            })
        );
    }
}

#[test]
fn borrowed_identifier_parser_enforces_128_unicode_scalars() {
    let accepted = "界".repeat(128);
    assert_eq!(accepted.parse::<AssetId>().unwrap().as_str(), accepted);
    for actual in [129, 165] {
        assert_eq!(
            "界".repeat(actual).parse::<AssetId>(),
            Err(IdentifierError::TooLong {
                maximum: 128,
                actual,
            })
        );
    }
}

#[test]
fn asset_name_enforces_200_unicode_scalars() {
    let accepted = "é".repeat(200);
    assert_eq!(
        AssetName::new(accepted.clone()).unwrap().into_inner(),
        accepted
    );
    for actual in [201, 269] {
        assert_eq!(
            AssetName::new("é".repeat(actual)),
            Err(AssetError::NameTooLong {
                maximum: 200,
                actual,
            })
        );
    }
}

#[test]
fn endpoint_name_enforces_200_unicode_scalars() {
    let accepted = "界".repeat(200);
    assert_eq!(
        DeviceEndpointName::new(accepted.clone())
            .unwrap()
            .into_inner(),
        accepted
    );
    for actual in [201, 269] {
        assert_eq!(
            DeviceEndpointName::new("界".repeat(actual)),
            Err(DeviceEndpointNameError::TooLong {
                maximum: 200,
                actual,
            })
        );
    }
}

#[test]
fn definition_name_enforces_200_unicode_scalars() {
    let accepted = "e\u{301}".repeat(100);
    assert_eq!(
        DefinitionName::new(accepted.clone()).unwrap().into_inner(),
        accepted
    );
    for actual in [201, 269] {
        assert_eq!(
            DefinitionName::new("é".repeat(actual)),
            Err(DefinitionNameError::TooLong {
                maximum: 200,
                actual,
            })
        );
    }
}

#[test]
fn whitespace_only_text_is_empty_even_with_controls_and_excess_length() {
    let input = "\t\u{2003}".repeat(101);

    assert_eq!(AssetId::new(input.as_str()), Err(IdentifierError::Empty));
    assert_eq!(input.parse::<AssetId>(), Err(IdentifierError::Empty));
    assert_eq!(AssetName::new(input.as_str()), Err(AssetError::EmptyName));
    assert_eq!(
        DeviceEndpointName::new(input.as_str()),
        Err(DeviceEndpointNameError::Empty)
    );
    assert_eq!(
        DefinitionName::new(input.as_str()),
        Err(DefinitionNameError::Empty)
    );
}

#[test]
fn surrounding_whitespace_takes_precedence_over_controls_and_excess_length() {
    let input = format!("\u{2003}{}\0X", "é".repeat(201));

    assert_eq!(
        AssetId::new(input.as_str()),
        Err(IdentifierError::SurroundingWhitespace)
    );
    assert_eq!(
        input.parse::<AssetId>(),
        Err(IdentifierError::SurroundingWhitespace)
    );
    assert_eq!(
        AssetName::new(input.as_str()),
        Err(AssetError::NameHasSurroundingWhitespace)
    );
    assert_eq!(
        DeviceEndpointName::new(input.as_str()),
        Err(DeviceEndpointNameError::SurroundingWhitespace)
    );
    assert_eq!(
        DefinitionName::new(input.as_str()),
        Err(DefinitionNameError::SurroundingWhitespace)
    );
}

#[test]
fn control_characters_take_precedence_over_excess_length() {
    let input = format!("{}\0X", "é".repeat(201));

    assert_eq!(
        AssetId::new(input.as_str()),
        Err(IdentifierError::ControlCharacter)
    );
    assert_eq!(
        input.parse::<AssetId>(),
        Err(IdentifierError::ControlCharacter)
    );
    assert_eq!(
        AssetName::new(input.as_str()),
        Err(AssetError::NameContainsControlCharacter)
    );
    assert_eq!(
        DeviceEndpointName::new(input.as_str()),
        Err(DeviceEndpointNameError::ControlCharacter)
    );
    assert_eq!(
        DefinitionName::new(input.as_str()),
        Err(DefinitionNameError::ControlCharacter)
    );
}

#[test]
fn opaque_subject_preserves_surrounding_whitespace() {
    let input = "\u{2003}Subject/Ä ";
    let subject = ExternalIdentitySubject::new(input).unwrap();

    assert_eq!(subject.as_str(), input);
}

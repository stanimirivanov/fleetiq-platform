use super::*;
use crate::{AssetTypeId, DefinitionVersion};

fn asset() -> Asset {
    Asset::new(
        TenantId::new("tenant-a").expect("valid tenant ID"),
        AssetId::new("asset-1").expect("valid asset ID"),
        AssetTypeRef::new(
            AssetTypeId::new("industrial.machine").expect("valid asset type ID"),
            DefinitionVersion::new(1).expect("valid definition version"),
        ),
        AssetName::new("Primary machine").expect("valid asset name"),
    )
}

fn external_identifier(kind: &str, value: &str) -> ExternalIdentifier {
    ExternalIdentifier::new(
        ExternalIdentifierKind::new(kind).expect("valid identifier kind"),
        None,
        ExternalIdentifierValue::new(value).expect("valid identifier value"),
    )
}

#[test]
fn creates_an_industry_neutral_asset() {
    let asset = asset();

    assert_eq!(asset.tenant_id().as_str(), "tenant-a");
    assert_eq!(asset.id().as_str(), "asset-1");
    assert_eq!(asset.asset_type().id().as_str(), "industrial.machine");
    assert_eq!(asset.asset_type().version().get(), 1);
    assert_eq!(asset.name().as_str(), "Primary machine");
    assert_eq!(asset.external_identifiers().len(), 0);
}

#[test]
fn renames_an_asset_with_an_already_validated_name() {
    let mut asset = asset();

    asset.rename(AssetName::new("Backup machine").expect("valid asset name"));

    assert_eq!(asset.name().as_str(), "Backup machine");
}

#[test]
fn rejects_invalid_names_without_normalizing_them() {
    assert_eq!(AssetName::new(""), Err(AssetError::EmptyName));
    assert_eq!(
        AssetName::new(" Machine"),
        Err(AssetError::NameHasSurroundingWhitespace)
    );
    assert_eq!(
        AssetName::new("Machine\nA"),
        Err(AssetError::NameContainsControlCharacter)
    );
}

#[test]
fn name_limit_counts_unicode_scalar_values() {
    assert!(AssetName::new("é".repeat(MAX_ASSET_NAME_LENGTH)).is_ok());
    assert_eq!(
        AssetName::new("é".repeat(MAX_ASSET_NAME_LENGTH + 1)),
        Err(AssetError::NameTooLong {
            maximum: MAX_ASSET_NAME_LENGTH,
            actual: MAX_ASSET_NAME_LENGTH + 1,
        })
    );
}

#[test]
fn adds_typed_external_identifiers() {
    let mut asset = asset();
    let identifier = ExternalIdentifier::new(
        ExternalIdentifierKind::new("manufacturer.serial-number").expect("valid identifier kind"),
        Some(
            ExternalIdentifierAuthority::new("manufacturer-a").expect("valid identifier authority"),
        ),
        ExternalIdentifierValue::new("SN-100").expect("valid identifier value"),
    );

    asset
        .add_external_identifier(identifier)
        .expect("identifier should be unique on the asset");

    let stored = &asset.external_identifiers()[0];
    assert_eq!(stored.kind().as_str(), "manufacturer.serial-number");
    assert_eq!(
        stored.authority().map(AsRef::as_ref),
        Some("manufacturer-a")
    );
    assert_eq!(stored.value().as_str(), "SN-100");
}

#[test]
fn rejects_an_exact_duplicate_external_identifier() {
    let mut asset = asset();
    let identifier = external_identifier("telecom.imei", "350000000000001");

    asset
        .add_external_identifier(identifier.clone())
        .expect("first identifier should be accepted");

    assert_eq!(
        asset.add_external_identifier(identifier),
        Err(AssetError::DuplicateExternalIdentifier)
    );
}

#[test]
fn allows_equal_values_from_different_identifier_schemes() {
    let mut asset = asset();

    asset
        .add_external_identifier(external_identifier("operator.number", "100"))
        .expect("operator number should be accepted");
    asset
        .add_external_identifier(external_identifier("manufacturer.serial-number", "100"))
        .expect("manufacturer serial should be a distinct identifier");

    assert_eq!(asset.external_identifiers().len(), 2);
}

#[test]
fn empty_and_singleton_assets_differ_in_both_directions() {
    let empty = asset();
    let mut singleton = asset();
    singleton
        .add_external_identifier(external_identifier("serial", "100"))
        .unwrap();

    assert_ne!(empty, singleton);
    assert_ne!(singleton, empty);
}

#[test]
fn asset_equality_uses_the_set_of_complete_external_identifiers() {
    let first = external_identifier("operator.number", "100");
    let second = external_identifier("manufacturer.serial-number", "100");
    let mut forward = asset();
    let mut reverse = asset();
    let mut different = asset();
    for identifier in [first.clone(), second.clone()] {
        forward.add_external_identifier(identifier).unwrap();
    }
    for identifier in [second.clone(), first.clone()] {
        reverse.add_external_identifier(identifier).unwrap();
    }
    different.add_external_identifier(first.clone()).unwrap();
    different
        .add_external_identifier(ExternalIdentifier::new(
            second.kind().clone(),
            Some(ExternalIdentifierAuthority::new("manufacturer-a").unwrap()),
            second.value().clone(),
        ))
        .unwrap();

    assert_eq!(forward, reverse);
    assert_ne!(forward, different);
    assert_eq!(
        forward.external_identifiers(),
        &[first.clone(), second.clone()]
    );
    assert_eq!(reverse.external_identifiers(), &[second, first]);
}

#[test]
fn bulk_asset_identifiers_keep_order_and_reject_only_exact_duplicates() {
    let unqualified = external_identifier("serial", "SN-100");
    let qualified = ExternalIdentifier::new(
        unqualified.kind().clone(),
        Some(ExternalIdentifierAuthority::new("manufacturer-a").unwrap()),
        unqualified.value().clone(),
    );
    let other_value = external_identifier("serial", "SN-200");
    let other_kind = external_identifier("inventory", "SN-100");
    let identifiers = vec![other_value, qualified, unqualified.clone(), other_kind];
    let empty = asset();
    let build = |identifiers| {
        Asset::with_external_identifiers(
            empty.tenant_id().clone(),
            empty.id().clone(),
            empty.asset_type().clone(),
            empty.name().clone(),
            identifiers,
        )
    };

    assert_eq!(
        build(identifiers.clone()).unwrap().external_identifiers(),
        identifiers
    );
    let mut with_duplicate = identifiers;
    with_duplicate.push(unqualified);
    assert_eq!(
        build(with_duplicate),
        Err(AssetError::DuplicateExternalIdentifier)
    );
}

//! Collection laws at the public domain boundary. Raw declarations supply both
//! the uniqueness keys and the expected read order, independently of domain Eq.
#![cfg(test)]

mod property_support;

use fleetiq_domain::{
    Asset, AssetError, AssetId, AssetName, AssetTypeDefinition, AssetTypeDefinitionError,
    AssetTypeId, AssetTypeRef, CommunicationDevice, CommunicationDeviceError, DefinitionName,
    DefinitionVersion, DeviceEndpoint, DeviceEndpointId, DeviceEndpointKindId, DeviceEndpointName,
    ExternalIdentifier, ExternalIdentifierAuthority, ExternalIdentifierKind,
    ExternalIdentifierValue, PropertyDefinitionId, PropertyDefinitionRef, TenantId,
};
use hegel::{TestCase, generators as gs};
use property_support::settings;
use std::{collections::BTreeSet, fmt::Debug};

// A rejected declaration never enters the model. Check the entire public state
// at step zero and after *each* attempt, even if a later append could hide damage.
fn check_collection_contract<
    Row: Copy + Debug,
    Key: Eq,
    Aggregate: Debug + Eq,
    Error: Debug + Eq,
>(
    rows: &[Row],
    key: impl Fn(Row) -> Key,
    duplicate: Error,
    bulk: Result<Aggregate, Error>,
    mut incremental: Aggregate,
    add: impl Fn(&mut Aggregate, Row) -> Result<(), Error>,
    observe: impl Fn(&Aggregate, &[Row]),
) -> Aggregate {
    let mut accepted = Vec::new();
    observe(&incremental, &accepted);
    for &row in rows {
        let result = add(&mut incremental, row);
        if accepted.iter().any(|&prior| key(prior) == key(row)) {
            assert_eq!(
                result.as_ref(),
                Err(&duplicate),
                "adding {row:?} to {accepted:?}"
            );
        } else {
            assert_eq!(result, Ok(()), "adding {row:?} to {accepted:?}");
            accepted.push(row);
        }
        observe(&incremental, &accepted);
    }
    if accepted.len() == rows.len() {
        let built = bulk.expect("distinct keys");
        observe(&built, rows);
        assert_eq!(built, incremental);
    } else {
        assert_eq!(bulk, Err(duplicate), "bulk input {rows:?}");
    }
    incremental
}

fn length(tc: &TestCase, minimum: usize) -> usize {
    let n = tc.draw(gs::integers::<usize>().min_value(minimum).max_value(6));
    tc.event(format!("distinct count = {n}"));
    n
}

fn permute<T: Copy + Eq + Send + Sync + Debug>(tc: &TestCase, rows: &[T]) -> Vec<T> {
    let mut other = tc.draw(gs::permutations(rows));
    if other == rows && rows.len() > 1 {
        other.rotate_left(1);
    }
    tc.event(format!("order changed = {}", other != rows));
    other
}

// Repeat an earlier key at a chosen position. Interior repeats leave a fresh
// suffix, so a failed append cannot silently block subsequent additions.
fn repeat<T: Copy>(tc: &TestCase, rows: &mut Vec<T>, change: impl FnOnce(T) -> T) {
    let at = tc.draw(gs::integers::<usize>().min_value(1).max_value(rows.len()));
    let source = tc.draw(gs::integers::<usize>().max_value(at - 1));
    tc.event(format!("duplicate at end = {}", at == rows.len()));
    tc.event(format!("adjacent repeat = {}", source + 1 == at));
    rows.insert(at, change(rows[source]));
}

fn tenant() -> TenantId {
    TenantId::new("tenant-b").unwrap()
}
fn asset_id() -> AssetId {
    AssetId::new("machine-7").unwrap()
}
fn type_ref() -> AssetTypeRef {
    AssetTypeRef::new(
        AssetTypeId::new("machine").unwrap(),
        DefinitionVersion::new(3).unwrap(),
    )
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct Identifier {
    kind: &'static str,
    authority: Option<&'static str>,
    value: &'static str,
}

impl Identifier {
    fn typed(self) -> ExternalIdentifier {
        ExternalIdentifier::new(
            ExternalIdentifierKind::new(self.kind).unwrap(),
            self.authority
                .map(|s| ExternalIdentifierAuthority::new(s).unwrap()),
            ExternalIdentifierValue::new(self.value).unwrap(),
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Scope {
    tenant: &'static str,
    id: &'static str,
    type_id: &'static str,
    version: u32,
    name: &'static str,
}

const PRESS: Scope = Scope {
    tenant: "tenant-b",
    id: "machine-7",
    type_id: "machine",
    version: 3,
    name: "Press",
};

fn check_asset(scope: Scope, rows: &[Identifier]) -> Asset {
    let tenant = || TenantId::new(scope.tenant).unwrap();
    let asset_id = || AssetId::new(scope.id).unwrap();
    let type_ref = || {
        AssetTypeRef::new(
            AssetTypeId::new(scope.type_id).unwrap(),
            DefinitionVersion::new(scope.version).unwrap(),
        )
    };
    let name = || AssetName::new(scope.name).unwrap();
    check_collection_contract(
        rows,
        |row| row,
        AssetError::DuplicateExternalIdentifier,
        Asset::with_external_identifiers(
            tenant(),
            asset_id(),
            type_ref(),
            name(),
            rows.iter().copied().map(Identifier::typed).collect(),
        ),
        Asset::new(tenant(), asset_id(), type_ref(), name()),
        |a, row| a.add_external_identifier(row.typed()),
        |a, expected| {
            assert_eq!(a.tenant_id().as_str(), scope.tenant);
            assert_eq!(a.id().as_str(), scope.id);
            assert_eq!(a.asset_type().id().as_str(), scope.type_id);
            assert_eq!(a.asset_type().version().get(), scope.version);
            assert_eq!(a.name().as_str(), scope.name);
            assert_eq!(a.external_identifiers().len(), expected.len());
            for (id, row) in a.external_identifiers().iter().zip(expected) {
                assert_eq!(id.kind().as_str(), row.kind);
                assert_eq!(id.authority().map(AsRef::as_ref), row.authority);
                assert_eq!(id.value().as_str(), row.value);
            }
        },
    )
}

// Equality uses raw sets. The builder checks declaration order separately,
// before any comparisons, so canonicalizing the stored order cannot pass.
struct CheckedAsset {
    scope: Scope,
    identifiers: BTreeSet<Identifier>,
    asset: Asset,
}

impl CheckedAsset {
    fn new(scope: Scope, rows: &[Identifier]) -> Self {
        let identifiers: BTreeSet<_> = rows.iter().copied().collect();
        assert_eq!(identifiers.len(), rows.len());
        Self {
            scope,
            identifiers,
            asset: check_asset(scope, rows),
        }
    }

    fn assert_equivalent(&self, other: &Self) {
        assert_eq!(self.scope, other.scope);
        assert_eq!(self.identifiers, other.identifiers);
        assert_eq!(self.asset, other.asset);
        assert_eq!(other.asset, self.asset);
    }

    fn assert_different(&self, other: &Self) {
        assert!(self.scope != other.scope || self.identifiers != other.identifiers);
        assert_ne!(self.asset, other.asset);
        assert_ne!(other.asset, self.asset);
    }
}

#[derive(Clone, Copy, Debug)]
enum Component {
    Kind,
    Authority,
    Value,
}

fn component(tc: &TestCase) -> Component {
    tc.draw(gs::sampled_from(vec![
        Component::Kind,
        Component::Authority,
        Component::Value,
    ]))
}

fn identifiers(tc: &TestCase, minimum: usize) -> Vec<Identifier> {
    let n = length(tc, minimum);
    let kind = tc.draw(gs::sampled_from(vec!["serial", "operator"]));
    let authority = tc.draw(gs::sampled_from(vec![None, Some("A"), Some("B")]));
    let values = tc.draw(gs::permutations(vec![
        "100", "200", "300", "400", "500", "600",
    ]));
    let mut rows: Vec<_> = values
        .into_iter()
        .take(n)
        .map(|value| Identifier {
            kind,
            authority,
            value,
        })
        .collect();
    if n < 2 {
        return rows;
    }
    let variant = component(tc);
    tc.event(format!("second differs by {variant:?}"));
    match variant {
        Component::Kind => {
            rows[1] = Identifier {
                kind: "inventory",
                ..rows[0]
            };
        }
        Component::Authority => {
            let other = match authority {
                Some(_) if tc.draw(gs::booleans()) => None,
                Some("A") => Some("B"),
                _ => Some("A"),
            };
            tc.event(format!(
                "two named authorities = {}",
                authority.is_some() && other.is_some()
            ));
            rows[1] = Identifier {
                authority: other,
                ..rows[0]
            };
        }
        Component::Value => {}
    }
    rows
}

/// Draw 0–6 distinct triples and compare three declarations with the same
/// raw scope and triple set. Both builders must expose each order verbatim.
/// Checking every pair in both directions catches asymmetric, positional or
/// non-transitive equality. For example, [A,B,C] equals [B,C,A] and [C,A,B],
/// which must also equal each other, even if A and B differ only by authority.
#[hegel::test(settings())]
fn asset_equality_ignores_identifier_order_but_reads_preserve_it(tc: TestCase) {
    let rows = identifiers(&tc, 0);
    let second = permute(&tc, &rows);
    let mut third = rows.clone();
    if rows.len() >= 3 {
        third.rotate_left(1);
        if third == second {
            third.rotate_left(1);
        }
    }
    tc.event(format!("three distinct orders = {}", rows.len() >= 3));
    let a = CheckedAsset::new(PRESS, &rows);
    let b = CheckedAsset::new(PRESS, &second);
    let c = CheckedAsset::new(PRESS, &third);
    a.assert_equivalent(&b);
    b.assert_equivalent(&c);
    a.assert_equivalent(&c);
}

/// Shuffle 1–6 distinct triples and retain a shorter prefix, possibly empty.
/// Both builders must expose the retained order. With scope fixed, different
/// raw sets require inequality both ways. A one-way membership check without
/// the count guard would accept [serial/A/100, serial/B/100] == [serial/B/100].
#[hegel::test(settings())]
fn removing_any_identifiers_changes_the_asset(tc: TestCase) {
    let rows = identifiers(&tc, 1);
    // Allow the identity permutation so either member of a pair can survive.
    let mut subset = tc.draw(gs::permutations(&rows));
    let kept = tc.draw(gs::integers::<usize>().max_value(rows.len() - 1));
    tc.event(format!("retained count = {kept}"));
    subset.truncate(kept);
    CheckedAsset::new(PRESS, &rows).assert_different(&CheckedAsset::new(PRESS, &subset));
}

#[derive(Clone, Copy, Debug)]
enum ScopeField {
    Tenant,
    AssetId,
    AssetTypeId,
    Version,
    Name,
}

/// Keep the same set of 0–6 raw triples and vary just one raw scope field
/// (tenant, asset ID, asset type ID, version or name).
/// Changing only version 3 to 4, for instance, must break equality both ways
/// even for the same type ID. Comparing identical and shuffled declarations
/// catches omitted fields on either equality path. Both builders must return
/// the changed scope and each supplied order.
#[hegel::test(settings())]
fn changing_one_scope_field_changes_the_asset(tc: TestCase) {
    let rows = identifiers(&tc, 0);
    let field = tc.draw(gs::sampled_from(vec![
        ScopeField::Tenant,
        ScopeField::AssetId,
        ScopeField::AssetTypeId,
        ScopeField::Version,
        ScopeField::Name,
    ]));
    tc.event(format!("changed scope = {field:?}"));
    let mut changed = PRESS;
    match field {
        ScopeField::Tenant => changed.tenant = "tenant-a",
        ScopeField::AssetId => changed.id = "machine-8",
        ScopeField::AssetTypeId => changed.type_id = "pump",
        ScopeField::Version => changed.version = 4,
        ScopeField::Name => changed.name = "Lathe",
    }
    let original = CheckedAsset::new(PRESS, &rows);
    original.assert_different(&CheckedAsset::new(changed, &rows));
    original.assert_different(&CheckedAsset::new(changed, &permute(&tc, &rows)));
}

/// Replace one field of a generated tuple with a fresh value. Both builders
/// must expose the replacement and equality must notice it. Comparing only the
/// kind and value would miss serial/A/100 becoming serial/C/100.
#[hegel::test(settings())]
fn changing_one_identifier_component_changes_the_asset(tc: TestCase) {
    let mut rows = identifiers(&tc, 1);
    let original = CheckedAsset::new(PRESS, &rows);
    let at = tc.draw(gs::integers::<usize>().max_value(rows.len() - 1));
    let component = component(&tc);
    tc.event(format!("changed {component:?}"));
    match component {
        Component::Kind => rows[at].kind = "replacement",
        Component::Authority => rows[at].authority = Some("C"),
        Component::Value => rows[at].value = "700",
    }
    original.assert_different(&CheckedAsset::new(PRESS, &rows));
    original.assert_different(&CheckedAsset::new(PRESS, &permute(&tc, &rows)));
}

/// Insert an exact repeat in a shuffled list. Bulk and incremental calls must
/// return `DuplicateExternalIdentifier`. A rejected add must leave all fields in
/// place, catching removal or reordering. For [B,A,B,C] reads progress from
/// [B,A] through [B,A] to [B,A,C], where letters denote complete tuples.
#[hegel::test(settings())]
fn duplicate_identifier_is_rejected_without_changing_the_asset(tc: TestCase) {
    let mut rows = permute(&tc, &identifiers(&tc, 1));
    repeat(&tc, &mut rows, |row| row);
    check_asset(PRESS, &rows);
}

fn ids(tc: &TestCase, minimum: usize) -> Vec<&'static str> {
    let n = length(tc, minimum);
    let mut ids = tc.draw(gs::permutations(vec!["z", "a", "m", "b", "y", "c"]));
    ids.truncate(n);
    ids
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Endpoint {
    id: &'static str,
    kind: &'static str,
    name: &'static str,
}

impl Endpoint {
    fn typed(self) -> DeviceEndpoint {
        DeviceEndpoint::new(
            DeviceEndpointId::new(self.id).unwrap(),
            DeviceEndpointKindId::new(self.kind).unwrap(),
            DeviceEndpointName::new(self.name).unwrap(),
        )
    }
}

fn endpoints(tc: &TestCase, minimum: usize) -> Vec<Endpoint> {
    ids(tc, minimum)
        .into_iter()
        .map(|id| Endpoint {
            id,
            kind: tc.draw(gs::sampled_from(vec!["can", "serial"])),
            name: tc.draw(gs::sampled_from(vec!["Primary", "Backup"])),
        })
        .collect()
}

fn check_device(rows: &[Endpoint]) -> CommunicationDevice {
    check_collection_contract(
        rows,
        |row| row.id,
        CommunicationDeviceError::DuplicateEndpoint,
        CommunicationDevice::with_endpoints(
            tenant(),
            asset_id(),
            rows.iter().copied().map(Endpoint::typed).collect(),
        ),
        CommunicationDevice::new(tenant(), asset_id()),
        |d, row| d.add_endpoint(row.typed()),
        |d, expected| {
            assert_eq!(d.tenant_id().as_str(), "tenant-b");
            assert_eq!(d.asset_id().as_str(), "machine-7");
            assert_eq!(d.endpoints().len(), expected.len());
            for (endpoint, row) in d.endpoints().iter().zip(expected) {
                assert_eq!(endpoint.id().as_str(), row.id);
                assert_eq!(endpoint.kind().as_str(), row.kind);
                assert_eq!(endpoint.name().as_str(), row.name);
            }
        },
    )
}

/// Draw 0–6 unique IDs with independent kinds and names. Both builders must
/// expose every field in declaration order. This catches sorting and conflating
/// equal attributes. For example, z and a can both be can/Primary, and [z,a]
/// describes a different device declaration from [a,z].
#[hegel::test(settings())]
fn device_preserves_endpoint_order_and_fields(tc: TestCase) {
    let rows = endpoints(&tc, 0);
    let other = permute(&tc, &rows);
    assert_eq!(check_device(&rows) == check_device(&other), rows == other);
}

/// Repeat an endpoint ID with unchanged or altered attributes. Both APIs must
/// report `DuplicateEndpoint`. Comparing entire endpoints or overwriting the old
/// one would let a second z/usb/Other displace z/can/Primary. The original
/// must remain readable even as later distinct endpoints are appended.
#[hegel::test(settings())]
fn duplicate_endpoint_id_is_rejected_without_changing_the_device(tc: TestCase) {
    let mut rows = endpoints(&tc, 1);
    repeat(&tc, &mut rows, |mut row| {
        let kind = tc.draw(gs::booleans());
        let name = tc.draw(gs::booleans());
        tc.event(format!("changed kind = {kind}, changed name = {name}"));
        if kind {
            row.kind = "usb";
        }
        if name {
            row.name = "Other";
        }
        row
    });
    check_device(&rows);
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Property {
    id: &'static str,
    version: u32,
}

impl Property {
    fn typed(self) -> PropertyDefinitionRef {
        PropertyDefinitionRef::new(
            PropertyDefinitionId::new(self.id).unwrap(),
            DefinitionVersion::new(self.version).unwrap(),
        )
    }
}

fn properties(tc: &TestCase, minimum: usize) -> Vec<Property> {
    ids(tc, minimum)
        .into_iter()
        .map(|id| Property {
            id,
            version: tc.draw(gs::integers::<u32>().min_value(1).max_value(8)),
        })
        .collect()
}

fn check_asset_type(rows: &[Property]) -> AssetTypeDefinition {
    let name = || DefinitionName::new("Machine").unwrap();
    check_collection_contract(
        rows,
        |row| row.id,
        AssetTypeDefinitionError::DuplicateProperty,
        AssetTypeDefinition::with_supported_properties(
            type_ref(),
            name(),
            rows.iter().copied().map(Property::typed).collect(),
        ),
        AssetTypeDefinition::new(type_ref(), name()),
        |d, row| d.add_property(row.typed()),
        |d, expected| {
            assert_eq!(d.reference().id().as_str(), "machine");
            assert_eq!(d.reference().version().get(), 3);
            assert_eq!(d.name().as_str(), "Machine");
            assert_eq!(d.supported_properties().len(), expected.len());
            for (property, row) in d.supported_properties().iter().zip(expected) {
                assert_eq!(property.id().as_str(), row.id);
                assert_eq!(property.version().get(), row.version);
                assert!(d.supports_property(property.id()));
            }
            assert!(!d.supports_property(&PropertyDefinitionId::new("absent").unwrap()));
        },
    )
}

/// Pair 0–6 unique property IDs with versions 1–8 and permute the references.
/// Both APIs must report membership and return the exact ordered pins. Sorting
/// or copying the first version would corrupt [z@2,a@1], which must still
/// expose a@1 in second place even when the asset type itself is version 3.
#[hegel::test(settings())]
fn asset_type_preserves_property_order_and_exact_versions(tc: TestCase) {
    let rows = properties(&tc, 0);
    let other = permute(&tc, &rows);
    assert_eq!(
        check_asset_type(&rows) == check_asset_type(&other),
        rows == other
    );
}

/// Repeat a property ID with either the same version or a new one. Both APIs
/// must report `DuplicateProperty`. Keying by version too or silently upgrading
/// a pin would break [z@2,z@10,a@1]. The rejected z@10 must leave z@2 in place
/// before and after the successful addition of a@1.
#[hegel::test(settings())]
fn duplicate_property_id_is_rejected_without_changing_the_asset_type(tc: TestCase) {
    let mut rows = properties(&tc, 1);
    repeat(&tc, &mut rows, |mut row| {
        let different = tc.draw(gs::booleans());
        tc.event(format!("different version = {different}"));
        if different {
            row.version += 8;
        }
        row
    });
    check_asset_type(&rows);
}

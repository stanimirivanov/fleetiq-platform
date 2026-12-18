//! Collection laws at the public domain boundary. Raw declarations supply both
//! the uniqueness keys and the expected read order, independently of domain Eq.
#![cfg(test)]

use fleetiq_domain::{
    Asset, AssetError, AssetId, AssetName, AssetTypeDefinition, AssetTypeDefinitionError,
    AssetTypeId, AssetTypeRef, CommunicationDevice, CommunicationDeviceError, DefinitionName,
    DefinitionVersion, DeviceEndpoint, DeviceEndpointId, DeviceEndpointKindId, DeviceEndpointName,
    ExternalIdentifier, ExternalIdentifierAuthority, ExternalIdentifierKind,
    ExternalIdentifierValue, PropertyDefinitionId, PropertyDefinitionRef, TenantId,
};
use hegel::{Backend, NondeterminismStrictness, Phase, Settings, TestCase, generators as gs};
use std::fmt::Debug;

fn settings() -> Settings {
    Settings::new()
        .test_cases(128)
        .seed(Some(652))
        .backend(Backend::Default)
        .database(None)
        .phases([Phase::Generate, Phase::Target, Phase::Shrink])
        .nondeterminism_strictness(NondeterminismStrictness::Error)
        .print_blob(true)
}

// A rejected declaration never enters the model. Check the entire public state
// at step zero and after *each* attempt, even if a later append could hide damage.
fn check<Row: Copy + Debug, Key: Eq, Aggregate: Debug + Eq, Error: Debug + Eq>(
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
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

fn asset(rows: &[Identifier]) -> Asset {
    let name = || AssetName::new("Press").unwrap();
    check(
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
            assert_eq!(a.tenant_id().as_str(), "tenant-b");
            assert_eq!(a.id().as_str(), "machine-7");
            assert_eq!(a.asset_type().id().as_str(), "machine");
            assert_eq!(a.asset_type().version().get(), 3);
            assert_eq!(a.name().as_str(), "Press");
            assert_eq!(a.external_identifiers().len(), expected.len());
            for (id, row) in a.external_identifiers().iter().zip(expected) {
                assert_eq!(id.kind().as_str(), row.kind);
                assert_eq!(id.authority().map(AsRef::as_ref), row.authority);
                assert_eq!(id.value().as_str(), row.value);
            }
        },
    )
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

/// Draw 0–6 unique triples and permute them. Both builders must return each
/// sequence verbatim, but both assets must compare equal. This catches sorting,
/// positional equality and partial keys. For example, serial/A/100 and
/// serial/B/100 coexist and reversing them changes only the read order.
#[hegel::test(settings())]
fn asset_equality_ignores_identifier_order_but_reads_preserve_it(tc: TestCase) {
    let rows = identifiers(&tc, 0);
    assert_eq!(asset(&rows), asset(&permute(&tc, &rows)));
}

/// Replace one field of a generated tuple with a fresh value. Both builders
/// must expose the replacement and equality must notice it. Comparing only the
/// kind and value would miss serial/A/100 becoming serial/C/100.
#[hegel::test(settings())]
fn changing_one_identifier_component_changes_the_asset(tc: TestCase) {
    let mut rows = identifiers(&tc, 1);
    let original = asset(&rows);
    let at = tc.draw(gs::integers::<usize>().max_value(rows.len() - 1));
    let component = component(&tc);
    tc.event(format!("changed {component:?}"));
    match component {
        Component::Kind => rows[at].kind = "replacement",
        Component::Authority => rows[at].authority = Some("C"),
        Component::Value => rows[at].value = "700",
    }
    let changed = asset(&rows);
    assert_ne!(original, changed);
    assert_ne!(original, asset(&permute(&tc, &rows)));
}

/// Insert an exact repeat in a shuffled list. Bulk and incremental calls must
/// return `DuplicateExternalIdentifier`. A rejected add must leave all fields in
/// place, catching removal or reordering. For [B,A,B,C] reads progress from
/// [B,A] through [B,A] to [B,A,C], where letters denote complete tuples.
#[hegel::test(settings())]
fn duplicate_identifier_is_rejected_without_changing_the_asset(tc: TestCase) {
    let mut rows = permute(&tc, &identifiers(&tc, 1));
    repeat(&tc, &mut rows, |row| row);
    asset(&rows);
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

fn device(rows: &[Endpoint]) -> CommunicationDevice {
    check(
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
    assert_eq!(device(&rows) == device(&other), rows == other);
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
    device(&rows);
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

fn definition(rows: &[Property]) -> AssetTypeDefinition {
    let name = || DefinitionName::new("Machine").unwrap();
    check(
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
    assert_eq!(definition(&rows) == definition(&other), rows == other);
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
    definition(&rows);
}

//! Namespace and cursor scope are application invariants for non-HTTP callers too.
use std::future::{Future, ready};

use fleetiq_domain::{DefinitionName, DefinitionVersion, TenantId};
use fleetiq_metadata::{
    DefinitionCatalogueError, DefinitionCataloguePage, DefinitionCatalogueQuery,
    DefinitionCatalogueRepository, DefinitionCatalogueService, DefinitionIdentity, DefinitionKind,
    DefinitionPosition, DefinitionSummary, InvalidMetadataPage, LookaheadRow, LookaheadRows,
};

use super::authorization;

fn position(kind: DefinitionKind, id: &str) -> DefinitionPosition {
    DefinitionPosition::new(
        DefinitionIdentity::new(kind, id.into()).unwrap(),
        DefinitionVersion::new(1).unwrap(),
    )
}
#[test]
fn catalogue_rejects_cross_namespace_and_cross_identity_cursors() {
    let kind = DefinitionKind::Property;
    let identity = DefinitionIdentity::new(kind, "temperature".into()).unwrap();
    for (filter, cursor) in [
        (
            None,
            Some(position(DefinitionKind::AssetType, "temperature")),
        ),
        (
            Some(DefinitionIdentity::new(DefinitionKind::AssetType, "temperature".into()).unwrap()),
            None,
        ),
        (Some(identity.clone()), Some(position(kind, "other"))),
    ] {
        assert!(DefinitionCatalogueQuery::new(kind, 50, filter, cursor).is_err());
    }
    for limit in [0, 101, 255] {
        assert!(DefinitionCatalogueQuery::new(kind, limit, None, None).is_err());
    }
    for limit in [1, 100] {
        assert!(
            DefinitionCatalogueQuery::new(
                kind,
                limit,
                Some(identity.clone()),
                Some(position(kind, "temperature"))
            )
            .is_ok()
        );
    }
}

struct FixedCatalogue(LookaheadRows<DefinitionSummary, DefinitionPosition>);

impl DefinitionCatalogueRepository for FixedCatalogue {
    type Error = std::convert::Infallible;

    fn list_entries<'a>(
        &'a self,
        _: &'a TenantId,
        _: &'a DefinitionCatalogueQuery,
    ) -> impl Future<
        Output = Result<LookaheadRows<DefinitionSummary, DefinitionPosition>, Self::Error>,
    > + Send
    + 'a {
        ready(Ok(self.0.clone()))
    }
}

#[tokio::test]
async fn catalogue_rejects_adapter_rows_from_another_namespace() {
    let entry = DefinitionSummary::new(
        position(DefinitionKind::Property, "temperature"),
        DefinitionName::new("Temperature").unwrap(),
    );
    let rows = LookaheadRows::in_byte_order(vec![entry]);
    let query = DefinitionCatalogueQuery::new(DefinitionKind::AssetType, 1, None, None).unwrap();

    let result = read_lookahead(rows, &query).await;
    assert!(matches!(
        result,
        Err(DefinitionCatalogueError::InvalidPage(
            InvalidMetadataPage::OutsideDefinitionScope
        ))
    ));
}

#[tokio::test]
async fn scoped_catalogue_derives_its_cursor_in_numeric_version_order() {
    let first = property("temperature", 9);
    let second = property("temperature", 10);
    let sentinel = property("temperature", 12);
    let after = property("temperature", 2);
    let kind = DefinitionKind::Property;
    let identity = Some(after.position().identity().clone());
    let query =
        DefinitionCatalogueQuery::new(kind, 2, identity.clone(), Some(after.position().clone()))
            .unwrap();
    let page = read_definitions(
        vec![first.clone(), second.clone(), sentinel.clone()],
        &query,
    )
    .await
    .unwrap();

    assert_eq!(page.entries(), &[first, second]);
    assert_eq!(page.next().map(|cursor| cursor.version().get()), Some(10));

    let next = DefinitionCatalogueQuery::new(kind, 2, identity, page.next().cloned()).unwrap();
    let last = read_definitions(vec![sentinel.clone()], &next)
        .await
        .unwrap();
    assert_eq!(last.entries(), &[sentinel]);
    assert!(last.next().is_none());
}

#[tokio::test]
async fn scoped_catalogue_rejects_invalid_lookahead_and_cursor_keys() {
    let cursor = property("temperature", 9).position().clone();
    let query = DefinitionCatalogueQuery::new(
        DefinitionKind::Property,
        1,
        Some(cursor.identity().clone()),
        Some(cursor),
    )
    .unwrap();
    let first = property("temperature", 10);
    let exact = read_definitions(vec![first.clone()], &query).await.unwrap();
    assert_eq!(exact.entries(), std::slice::from_ref(&first));
    assert!(exact.next().is_none());

    for (entries, expected) in [
        (
            vec![first.clone(), property("temperature-sensor", 10)],
            InvalidMetadataPage::OutsideDefinitionScope,
        ),
        (
            vec![first.clone(), property("temperature", 9)],
            InvalidMetadataPage::NonAdvancingKey,
        ),
        (
            vec![property("temperature", 8)],
            InvalidMetadataPage::NonAdvancingKey,
        ),
        (
            vec![property("temperature", 9)],
            InvalidMetadataPage::NonAdvancingKey,
        ),
    ] {
        assert!(matches!(
            read_definitions(entries, &query).await,
            Err(DefinitionCatalogueError::InvalidPage(error)) if error == expected
        ));
    }

    let empty = read_definitions(Vec::new(), &query).await.unwrap();
    assert_eq!(empty.entries(), []);
    assert!(empty.next().is_none());
}

#[tokio::test]
async fn catalogue_rejects_descending_versions_despite_storage_order_witness() {
    let newer = property("temperature", 9);
    let older = property("temperature", 8);
    let predecessor = newer.position().clone();
    let other = property("flow", 1);
    let other_position = other.position().clone();
    let kind = DefinitionKind::Property;
    for (after, rows) in [
        (
            Some(predecessor.clone()),
            vec![LookaheadRow::new(
                older.clone(),
                Some(predecessor.clone()),
                true,
            )],
        ),
        (
            None,
            vec![
                LookaheadRow::new(newer, None, true),
                LookaheadRow::new(older.clone(), Some(predecessor.clone()), true),
            ],
        ),
        (
            Some(predecessor.clone()),
            vec![
                LookaheadRow::new(other, Some(predecessor), true),
                LookaheadRow::new(older, Some(other_position), true),
            ],
        ),
    ] {
        let query = DefinitionCatalogueQuery::new(kind, 1, None, after).unwrap();
        assert!(matches!(
            read_lookahead(LookaheadRows::in_storage_order(rows), &query).await,
            Err(DefinitionCatalogueError::InvalidPage(
                InvalidMetadataPage::NonAdvancingKey
            ))
        ));
    }
}

fn property(id: &str, version: u32) -> DefinitionSummary {
    DefinitionSummary::new(
        DefinitionPosition::new(
            DefinitionIdentity::new(DefinitionKind::Property, id.into()).unwrap(),
            DefinitionVersion::new(version).unwrap(),
        ),
        DefinitionName::new("Temperature").unwrap(),
    )
}

async fn read_definitions(
    entries: Vec<DefinitionSummary>,
    query: &DefinitionCatalogueQuery,
) -> Result<DefinitionCataloguePage, DefinitionCatalogueError<std::convert::Infallible>> {
    read_lookahead(LookaheadRows::in_byte_order(entries), query).await
}

async fn read_lookahead(
    rows: LookaheadRows<DefinitionSummary, DefinitionPosition>,
    query: &DefinitionCatalogueQuery,
) -> Result<DefinitionCataloguePage, DefinitionCatalogueError<std::convert::Infallible>> {
    DefinitionCatalogueService::new(FixedCatalogue(rows))
        .list_page(authorization("tenant-a").await, query)
        .await
}

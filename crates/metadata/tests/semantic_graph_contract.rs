//! Semantic graph snapshot contract checks through the public exploration service.
#![cfg(test)]

#[path = "semantic_graph_contract/support.rs"]
mod support;

use fleetiq_domain::TenantId;
use fleetiq_metadata::{GraphBudget, GraphExplorationError, GraphTruncation};
use std::{error::Error, io};
use support::{ReadStage, Rows, asset, binding, explore, relationship, tenant_asset};

#[tokio::test]
async fn rejects_final_asset_batches_that_do_not_match_the_requested_ids_in_order() {
    for (scenario, final_assets) in [
        ("out of order", vec![asset("b"), asset("a")]),
        ("missing", vec![asset("a")]),
        ("extra", vec![asset("a"), asset("b"), asset("c")]),
        ("duplicate", vec![asset("a"), asset("a")]),
        ("wrong ID", vec![asset("a"), asset("c")]),
        (
            "foreign tenant",
            vec![
                asset("a"),
                tenant_asset(TenantId::new("tenant-b").unwrap(), "b"),
            ],
        ),
    ] {
        let result = explore(
            [
                Rows::Assets(vec![asset("a")]),
                Rows::Relationships(101, vec![relationship("ab", "a", "b")]),
                Rows::Bindings(101, vec![]),
                Rows::Relationships(100, vec![]),
                Rows::Bindings(101, vec![]),
                Rows::Assets(final_assets),
            ],
            GraphBudget::default(),
        )
        .await;
        assert!(
            matches!(result, Err(GraphExplorationError::InvalidSnapshot)),
            "{scenario}: {result:?}"
        );
    }
}

#[tokio::test]
async fn rejects_non_increasing_relationship_ids_including_the_look_ahead() {
    for (scenario, first_id, last_id) in [("out of order", "z", "a"), ("duplicate", "same", "same")]
    {
        let result = explore(
            [
                Rows::Assets(vec![asset("a")]),
                Rows::Relationships(
                    2,
                    vec![
                        relationship(first_id, "a", "a"),
                        relationship(last_id, "a", "b"),
                    ],
                ),
                Rows::Bindings(2, vec![]),
                Rows::Assets(vec![asset("a")]),
            ],
            GraphBudget::new(0, 2, 1, 1).unwrap(),
        )
        .await;
        assert!(
            matches!(result, Err(GraphExplorationError::InvalidSnapshot)),
            "{scenario}: {result:?}"
        );
    }
}

#[tokio::test]
async fn rejects_an_already_included_relationship_id_at_zero_remaining_budget() {
    let result = explore(
        [
            Rows::Assets(vec![asset("a")]),
            Rows::Relationships(2, vec![relationship("ab", "a", "b")]),
            Rows::Bindings(2, vec![]),
            Rows::Relationships(1, vec![relationship("ab", "a", "b")]),
            Rows::Bindings(2, vec![]),
            Rows::Assets(vec![asset("a"), asset("b")]),
        ],
        GraphBudget::new(1, 2, 1, 1).unwrap(),
    )
    .await;
    assert!(matches!(
        result,
        Err(GraphExplorationError::InvalidSnapshot)
    ));
}

#[tokio::test]
async fn rejects_non_increasing_binding_ids_including_the_look_ahead() {
    for (scenario, first_id, last_id) in [("out of order", "z", "a"), ("duplicate", "same", "same")]
    {
        let result = explore(
            [
                Rows::Assets(vec![asset("a")]),
                Rows::Relationships(2, vec![]),
                Rows::Bindings(2, vec![binding(first_id, "a"), binding(last_id, "b")]),
                Rows::Assets(vec![asset("a")]),
            ],
            GraphBudget::new(0, 2, 1, 1).unwrap(),
        )
        .await;
        assert!(
            matches!(result, Err(GraphExplorationError::InvalidSnapshot)),
            "{scenario}: {result:?}"
        );
    }
}

#[tokio::test]
async fn rejects_an_already_included_binding_id_at_zero_remaining_budget() {
    let result = explore(
        [
            Rows::Assets(vec![asset("a")]),
            Rows::Relationships(2, vec![]),
            Rows::Bindings(2, vec![binding("ab", "b")]),
            Rows::Relationships(2, vec![]),
            Rows::Bindings(1, vec![binding("ab", "b")]),
            Rows::Assets(vec![asset("a"), asset("b")]),
        ],
        GraphBudget::new(1, 2, 1, 1).unwrap(),
    )
    .await;
    assert!(matches!(
        result,
        Err(GraphExplorationError::InvalidSnapshot)
    ));
}

#[tokio::test]
async fn missing_root_returns_absence_before_adjacency_reads() {
    let graph = explore([Rows::Assets(vec![])], GraphBudget::default())
        .await
        .unwrap();
    assert!(graph.is_none());
}

#[tokio::test]
async fn storage_failures_at_each_stage_preserve_the_source_and_safe_message() {
    let root = || Rows::Assets(vec![asset("a")]);
    let relationships = || Rows::Relationships(101, vec![]);
    let bindings = || Rows::Bindings(101, vec![]);
    for (stage, mut reads) in [
        (ReadStage::Open, vec![]),
        (ReadStage::Root, vec![]),
        (ReadStage::Relationships, vec![root()]),
        (ReadStage::Bindings, vec![root(), relationships()]),
        (
            ReadStage::FinalAssets,
            vec![root(), relationships(), bindings()],
        ),
    ] {
        reads.push(Rows::Failure(stage));
        let error = explore(reads, GraphBudget::default()).await.unwrap_err();
        assert!(matches!(error, GraphExplorationError::Repository(_)));
        assert_eq!(error.to_string(), "semantic graph exploration failed");
        let source = error.source().unwrap().downcast_ref::<io::Error>().unwrap();
        let cause = source.get_ref().unwrap().downcast_ref::<ReadStage>();
        assert_eq!(cause, Some(&stage));
    }
}

#[tokio::test]
async fn byte_ordered_prefixes_preserve_relationship_first_selection_and_truncation() {
    let graph = explore(
        [
            Rows::Assets(vec![asset("a")]),
            Rows::Relationships(
                2,
                vec![relationship("R", "a", "B"), relationship("é", "a", "a")],
            ),
            Rows::Bindings(2, vec![binding("S", "é"), binding("é", "a")]),
            Rows::Relationships(1, vec![]),
            Rows::Bindings(2, vec![]),
            Rows::Assets(vec![asset("B"), asset("a")]),
        ],
        GraphBudget::new(1, 2, 1, 1).unwrap(),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(
        graph
            .assets()
            .iter()
            .map(|asset| asset.id().as_str())
            .eq(["B", "a"])
    );
    assert!(
        graph
            .relationships()
            .iter()
            .map(|link| link.id().as_str())
            .eq(["R"])
    );
    assert_eq!(graph.bindings(), []);
    assert_eq!(
        graph.truncation(),
        [
            GraphTruncation::Assets,
            GraphTruncation::Relationships,
            GraphTruncation::Bindings
        ]
    );
}

//! Deterministic breadth-first inclusion policy, independent of storage.
use super::{GraphBudget, GraphTruncation, SemanticGraph, SemanticGraphQuery};
use crate::AssetCatalogueEntry;
use fleetiq_domain::{
    AssetId, AssetRelationship, AssetRelationshipId, SignalBinding, SignalBindingId,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    mem,
    num::TryFromIntError,
};

pub(super) struct Traversal {
    budget: GraphBudget,
    assets: BTreeSet<AssetId>,
    relationships: BTreeMap<AssetRelationshipId, AssetRelationship>,
    bindings: BTreeMap<SignalBindingId, SignalBinding>,
    truncation: BTreeSet<GraphTruncation>,
}
impl Traversal {
    pub(super) fn new(root: AssetId, budget: GraphBudget) -> Self {
        Self {
            budget,
            assets: BTreeSet::from([root]),
            relationships: BTreeMap::new(),
            bindings: BTreeMap::new(),
            truncation: BTreeSet::new(),
        }
    }
    pub(super) fn relationship_request(
        &self,
    ) -> Result<(Vec<AssetRelationshipId>, u16), TryFromIntError> {
        prefix_request(&self.relationships, self.budget.relationships())
    }

    pub(super) fn binding_request(&self) -> Result<(Vec<SignalBindingId>, u16), TryFromIntError> {
        prefix_request(&self.bindings, self.budget.bindings())
    }

    pub(super) fn take_asset_ids(&mut self) -> Vec<AssetId> {
        mem::take(&mut self.assets).into_iter().collect()
    }

    pub(super) fn finish(
        self,
        query: SemanticGraphQuery,
        assets: Vec<AssetCatalogueEntry>,
    ) -> SemanticGraph {
        SemanticGraph {
            query,
            assets,
            relationships: self.relationships.into_values().collect(),
            bindings: self.bindings.into_values().collect(),
            truncation: self.truncation.into_iter().collect(),
        }
    }

    pub(super) fn add_relationships(
        &mut self,
        mut rows: Vec<AssetRelationship>,
        depth: u8,
        next: &mut BTreeSet<AssetId>,
    ) {
        let remaining = remaining_links(self.budget.relationships(), self.relationships.len());
        if rows.len() > remaining {
            self.truncation.insert(GraphTruncation::Relationships);
            rows.truncate(remaining);
        }
        for row in rows {
            if self.admit(row.source_asset_id(), row.target_asset_id(), depth, next) {
                self.relationships.insert(row.id().clone(), row);
            }
        }
    }
    pub(super) fn add_bindings(
        &mut self,
        mut rows: Vec<SignalBinding>,
        depth: u8,
        next: &mut BTreeSet<AssetId>,
    ) {
        let remaining = remaining_links(self.budget.bindings(), self.bindings.len());
        if rows.len() > remaining {
            self.truncation.insert(GraphTruncation::Bindings);
            rows.truncate(remaining);
        }
        for row in rows {
            if self.admit(
                row.source().device_asset_id(),
                row.target().asset_id(),
                depth,
                next,
            ) {
                self.bindings.insert(row.id().clone(), row);
            }
        }
    }
    fn admit(
        &mut self,
        source: &AssetId,
        target: &AssetId,
        depth: u8,
        next: &mut BTreeSet<AssetId>,
    ) -> bool {
        let missing: BTreeSet<_> = [source, target]
            .into_iter()
            .filter(|id| !self.assets.contains(*id))
            .cloned()
            .collect();
        if missing.is_empty() {
            return true;
        }
        let depth_cut = depth == self.budget.depth();
        let asset_cut = self.assets.len() + missing.len() > usize::from(self.budget.assets());
        if depth_cut {
            self.truncation.insert(GraphTruncation::Depth);
        }
        if asset_cut {
            self.truncation.insert(GraphTruncation::Assets);
        }
        if depth_cut || asset_cut {
            return false;
        }
        next.extend(missing.iter().cloned());
        self.assets.extend(missing);
        true
    }
}

fn prefix_request<Id: Clone, Edge>(
    included: &BTreeMap<Id, Edge>,
    maximum: u16,
) -> Result<(Vec<Id>, u16), TryFromIntError> {
    let limit = u16::try_from(remaining_links(maximum, included.len()) + 1)?;
    Ok((included.keys().cloned().collect(), limit))
}

fn remaining_links(maximum: u16, included: usize) -> usize {
    usize::from(maximum).saturating_sub(included)
}

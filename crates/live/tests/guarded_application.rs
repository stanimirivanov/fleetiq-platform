//! Public continuity guarantees for a live projection consumer.

use std::convert::Infallible;

use fleetiq_live::{
    ProjectionDelta, ProjectionRevision, ProjectionSnapshot, RevisionCursor, RevisionCursorError,
};

#[test]
fn a_matching_coalesced_delta_applies_its_changes_and_records_its_result() {
    let snapshot = ProjectionSnapshot::new(revision(4), vec!["asset-a"]);
    let mut cursor = RevisionCursor::from_snapshot(&snapshot);
    let mut projection = snapshot.into_items();
    let delta = ProjectionDelta::new(revision(4), revision(7), vec!["asset-b", "asset-c"])
        .expect("a delta may combine multiple revisions");

    cursor
        .try_apply_delta(&delta, |changes| {
            projection.extend_from_slice(changes);
            Ok::<(), Infallible>(())
        })
        .expect("the coalesced delta starts at the snapshot revision");

    assert_eq!(projection, ["asset-a", "asset-b", "asset-c"]);
    assert_eq!(cursor.current(), revision(7));
}

#[test]
fn a_gap_leaves_the_cursor_and_projection_untouched() {
    let mut cursor = RevisionCursor::new(revision(4));
    let mut projection = vec!["asset-a"];
    let delta = ProjectionDelta::new(revision(5), revision(6), vec!["asset-b"])
        .expect("a delta may advance from revision 5 to revision 6");

    let result = cursor.try_apply_delta(&delta, |changes| {
        projection.extend_from_slice(changes);
        Ok::<(), Infallible>(())
    });

    assert_eq!(
        result,
        Err(RevisionCursorError::RevisionMismatch {
            current: revision(4),
            delta_base: revision(5),
        })
    );
    assert_eq!(cursor.current(), revision(4));
    assert_eq!(projection, ["asset-a"]);
}

#[test]
fn a_duplicate_leaves_the_applied_cursor_and_projection_untouched() {
    let mut cursor = RevisionCursor::new(revision(4));
    let mut projection = vec!["asset-a"];
    let delta = ProjectionDelta::new(revision(4), revision(5), vec!["asset-b"])
        .expect("a delta may advance from revision 4 to revision 5");
    let mut apply_changes = |changes: &[&'static str]| {
        projection.extend_from_slice(changes);
        Ok::<(), Infallible>(())
    };

    cursor
        .try_apply_delta(&delta, &mut apply_changes)
        .expect("first delivery matches the current revision");
    let duplicate = cursor.try_apply_delta(&delta, apply_changes);

    assert_eq!(
        duplicate,
        Err(RevisionCursorError::RevisionMismatch {
            current: revision(5),
            delta_base: revision(4),
        })
    );
    assert_eq!(cursor.current(), revision(5));
    assert_eq!(projection, ["asset-a", "asset-b"]);
}

#[test]
fn a_failed_application_preserves_the_revision_for_retry() {
    #[derive(Debug, PartialEq)]
    struct ProjectionUnavailable;

    let mut cursor = RevisionCursor::new(revision(4));
    let mut projection = vec!["asset-a"];
    let delta = ProjectionDelta::new(revision(4), revision(5), vec!["asset-b"])
        .expect("a delta may advance from revision 4 to revision 5");

    let failure = cursor.try_apply_delta(&delta, |_| Err(ProjectionUnavailable));

    assert_eq!(
        failure,
        Err(RevisionCursorError::ApplicationFailed(
            ProjectionUnavailable
        ))
    );
    assert_eq!(cursor.current(), revision(4));
    assert_eq!(projection, ["asset-a"]);

    cursor
        .try_apply_delta(&delta, |changes| {
            projection.extend_from_slice(changes);
            Ok::<(), ProjectionUnavailable>(())
        })
        .expect("retry starts at the original revision");

    assert_eq!(cursor.current(), revision(5));
    assert_eq!(projection, ["asset-a", "asset-b"]);
}

const fn revision(value: u64) -> ProjectionRevision {
    ProjectionRevision::new(value)
}

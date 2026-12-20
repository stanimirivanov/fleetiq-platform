#!/usr/bin/env bash
# Keep the missed-run signal independent of Cargo, PostgreSQL and the runner.
set -eu
today=$(date -u +%F)
endpoint="repos/stanimirivanov/fleetiq-platform/actions/workflows/nightly-models.yml/runs?event=schedule&branch=main&created=$today"
if ! rows=$(timeout 60 gh api "$endpoint" --jq '.workflow_runs[] | [.event, .head_branch, .created_at, .conclusion] | @tsv' 2>/dev/null); then
    echo "Cannot verify scheduled models for $today UTC. Owner @stanimirivanov" >&2
    exit 1
fi
while IFS=$'\t' read -r event branch created conclusion; do
    if [[ $event == schedule && $branch == main && $created == "${today}T"* && $conclusion == success ]]; then
        echo "Verified scheduled models for $today UTC"
        exit 0
    fi
done <<< "$rows"
echo "Missing successful scheduled models for $today UTC. Owner @stanimirivanov" >&2
exit 1

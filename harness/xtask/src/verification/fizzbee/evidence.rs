//! `FizzBee` v0.5.4 graph.proto stores JSON strings as repeated Nodes field 1.
use serde_json::Value;
use std::{fs, path::Path};

use super::{super::regular_file, Error};
use Error::InvalidEvidence;

#[derive(Clone, Copy)]
pub(super) struct CheckerResult<'a> {
    pub(super) code: Option<i32>,
    pub(super) stdout: &'a str,
    pub(super) stderr: &'a str,
}

pub(super) fn verify(
    result: CheckerResult<'_>,
    states: &Path,
    expected: &[&str],
) -> Result<(), Error> {
    check_completion(result)?;
    if !states
        .symlink_metadata()
        .is_ok_and(|metadata| metadata.is_dir())
    {
        return Err(InvalidEvidence(
            "Missing or invalid checker states directory.".into(),
        ));
    }
    let ast: Value =
        super::json::decode(&read(states, "spec_ast.json")?).map_err(|source| Error::Json {
            kind: "AST",
            source,
        })?;
    check_fields(
        &ast,
        "AST",
        &[
            "sourceInfo",
            "invariants",
            "actions",
            "stmts",
            "roles",
            "frontMatter",
        ],
    )?;
    let invariants = ast
        .get("invariants")
        .and_then(Value::as_array)
        .ok_or_else(|| InvalidEvidence("Invalid checker invariants.".into()))?;
    let mut witnesses = declarations(invariants, expected)?;
    let mut shards = Vec::new();
    for entry in
        fs::read_dir(states).map_err(|e| Error::io("Cannot enumerate checker states", e))?
    {
        let name = entry
            .map_err(|e| Error::io("Cannot enumerate checker states", e))?
            .file_name();
        let name = name.to_string_lossy();
        if name.starts_with("nodes_") {
            shards.push(name.into_owned());
        }
    }
    shards.sort();
    let mut count = 0;
    let mut yields = 0;
    for (index, name) in shards.iter().enumerate() {
        if *name != format!("nodes_{index:06}_of_{:06}.pb", shards.len() - 1) {
            return Err(InvalidEvidence(format!(
                "Unexpected or incomplete checker node shard: {name}."
            )));
        }
        let bytes = read(states, name)?;
        if bytes.is_empty() {
            return Err(InvalidEvidence("Empty checker node shard.".into()));
        }
        let mut rest = bytes.as_slice();
        while !rest.is_empty() {
            let node = record(&mut rest)?;
            if observe(&node, invariants.len(), &mut witnesses)? {
                yields += 1_usize;
            }
            count += 1_usize;
        }
    }
    let missing: Vec<_> = witnesses
        .iter()
        .filter(|w| !w.seen)
        .map(|w| w.name)
        .collect();
    if !missing.is_empty() {
        return Err(InvalidEvidence(format!(
            "Missing reachability evidence for: {}.",
            missing.join(", ")
        )));
    }
    // A cut at a record boundary can preserve every witness but lose part of the graph.
    let summary = format!("Valid Nodes: {count} Unique states: {yields}");
    if !result
        .stdout
        .lines()
        .filter(|line| line.starts_with("Valid Nodes"))
        .eq([summary.as_str()])
    {
        return Err(InvalidEvidence(format!(
            "Incomplete checker node evidence. Expected one summary: {summary}."
        )));
    }
    Ok(())
}

fn check_completion(result: CheckerResult<'_>) -> Result<(), Error> {
    let CheckerResult {
        code,
        stdout,
        stderr,
    } = result;
    let success = stdout
        .lines()
        .any(|line| line == "PASSED: Model checker completed successfully");
    let failures = stdout
        .lines()
        .chain(stderr.lines())
        .map(str::trim_start)
        .filter(|line| {
            line.starts_with("FAILED:")
                || line.starts_with("DEADLOCK")
                || line
                    .strip_prefix("Invariant ")
                    .and_then(|rest| rest.split_once(':'))
                    .is_some_and(|(index, _)| {
                        !index.is_empty() && index.bytes().all(|b| b.is_ascii_digit())
                    })
        })
        .collect::<Vec<_>>();
    if code != Some(0) || !success || !failures.is_empty() {
        let detail = if failures.is_empty() {
            "missing exhaustive checker success".into()
        } else {
            failures.join(", ")
        };
        return Err(Error::Checker { code, detail });
    }
    Ok(())
}

fn check_fields(value: &Value, kind: &str, allowed: &[&str]) -> Result<(), Error> {
    let fields = value
        .as_object()
        .ok_or_else(|| InvalidEvidence(format!("Invalid checker {kind}.")))?;
    if let Some(key) = fields.keys().find(|key| !allowed.contains(&key.as_str())) {
        return Err(InvalidEvidence(format!(
            "Unexpected field {key} in checker {kind}."
        )));
    }
    Ok(())
}

fn read(states: &Path, name: &str) -> Result<Vec<u8>, Error> {
    fs::read(regular_file(states, name).map_err(Error::Operational)?)
        .map_err(|e| Error::io(format!("Cannot read {name}"), e))
}

struct Witness<'a> {
    name: &'a str,
    column: usize,
    seen: bool,
}

fn declarations<'a>(invariants: &[Value], expected: &[&'a str]) -> Result<Vec<Witness<'a>>, Error> {
    let mut names = std::collections::BTreeSet::new();
    let mut declared = std::collections::BTreeMap::new();
    for (index, invariant) in invariants.iter().enumerate() {
        check_fields(
            invariant,
            "invariant",
            &[
                "sourceInfo",
                "name",
                "temporalOperators",
                "block",
                "pyCode",
                "params",
            ],
        )?;
        let name = invariant
            .get("name")
            .and_then(Value::as_str)
            .filter(|n| !n.is_empty())
            .ok_or_else(|| InvalidEvidence("Invalid invariant name.".into()))?;
        if !names.insert(name) {
            return Err(InvalidEvidence(format!(
                "Duplicate witness declaration {name}."
            )));
        }
        let operators = invariant
            .get("temporalOperators")
            .and_then(Value::as_array)
            .ok_or_else(|| InvalidEvidence("Invalid temporal operators.".into()))?;
        match operators.as_slice() {
            [op] if op == "always" || op == "transition" => continue,
            [op] if op == "exists" => (),
            _ => {
                return Err(InvalidEvidence(format!(
                    "Invalid temporal operators for {name}."
                )));
            }
        }
        declared.insert(name, index);
    }
    let missing: Vec<_> = expected
        .iter()
        .copied()
        .filter(|name| !declared.contains_key(name))
        .collect();
    if !missing.is_empty() {
        return Err(InvalidEvidence(format!(
            "Missing witness declaration: {}.",
            missing.join(", ")
        )));
    }
    let unexpected: Vec<_> = declared
        .keys()
        .copied()
        .filter(|name| !expected.contains(name))
        .collect();
    if !unexpected.is_empty() {
        return Err(InvalidEvidence(format!(
            "Unexpected witness declaration: {}.",
            unexpected.join(", ")
        )));
    }
    Ok(expected
        .iter()
        .filter_map(|name| {
            declared.get(name).map(|&column| Witness {
                name,
                column,
                seen: false,
            })
        })
        .collect())
}

fn record(bytes: &mut &[u8]) -> Result<Value, Error> {
    let Some((10, rest)) = bytes.split_first() else {
        return Err(InvalidEvidence(
            "Unexpected field in checker node evidence.".into(),
        ));
    };
    *bytes = rest;
    let mut length = 0_u32;
    for shift in (0..35).step_by(7) {
        let Some((&byte, rest)) = bytes.split_first() else {
            break;
        };
        *bytes = rest;
        if shift == 28 && byte > 15 {
            break;
        }
        length |= u32::from(byte & 127) << shift;
        if byte < 128 {
            if shift > 0 && byte == 0 {
                break;
            }
            let (json, rest) = bytes
                .split_at_checked(length as usize)
                .filter(|(json, _)| !json.is_empty())
                .ok_or_else(|| InvalidEvidence("Truncated checker node record.".into()))?;
            *bytes = rest;
            return super::json::decode(json).map_err(|source| Error::Json {
                kind: "node JSON",
                source,
            });
        }
    }
    Err(InvalidEvidence(
        "Invalid checker node record length.".into(),
    ))
}

fn observe(node: &Value, width: usize, witnesses: &mut [Witness<'_>]) -> Result<bool, Error> {
    let kind = node
        .get("name")
        .and_then(Value::as_str)
        .filter(|n| !n.is_empty())
        .ok_or_else(|| InvalidEvidence("Invalid checker node name.".into()))?;
    check_fields(
        node,
        "node JSON",
        &[
            "channel_messages",
            "channels",
            "current",
            "failedInvariants",
            "name",
            "returns",
            "roles",
            "state",
            "stats",
            "threads",
            "witness",
        ],
    )?;
    if node
        .get("failedInvariants")
        .is_some_and(|failures| !failures.is_null())
    {
        return Err(InvalidEvidence(
            "Checker node reports failed invariants.".into(),
        ));
    }
    let row = node
        .get("witness")
        .and_then(Value::as_array)
        .filter(|rows| rows.len() == 1)
        .and_then(|rows| rows.first())
        .and_then(Value::as_array)
        .filter(|row| row.len() == width && row.iter().all(Value::is_boolean))
        .ok_or_else(|| {
            InvalidEvidence("Invalid witness matrix in checker node evidence.".into())
        })?;
    if kind != "yield" {
        return Ok(false);
    }
    for witness in witnesses {
        witness.seen |= row.get(witness.column) == Some(&Value::Bool(true));
    }
    Ok(true)
}

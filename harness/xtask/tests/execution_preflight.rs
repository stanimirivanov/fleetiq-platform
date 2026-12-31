//! Exercise release compatibility through the operator commands.
#![cfg(test)]

use serde_json::{Value, json};
use sha2::{Digest, Sha256, Sha384};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};

const TOOL: &str = env!("CARGO_BIN_EXE_fleetiq-xtask");
const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");

fn digest(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    Sha256::digest(bytes)
        .iter()
        .fold(String::new(), |mut s, b| {
            write!(s, "{b:02x}").unwrap();
            s
        })
}

fn version(file: &Path) -> i64 {
    file.file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .split('_')
        .next()
        .unwrap()
        .parse()
        .unwrap()
}

fn migrations() -> Vec<PathBuf> {
    let mut files: Vec<_> = fs::read_dir(Path::new(ROOT).join("migrations"))
        .unwrap()
        .map(|x| x.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "sql"))
        .collect();
    files.sort_by_key(|p| version(p));
    files
}

fn schema(files: &[PathBuf]) -> String {
    let mut bytes = b"fleetiq-ledger-v1\0".to_vec();
    for file in files {
        let version = version(file);
        bytes.extend(version.to_be_bytes());
        bytes.extend(Sha384::digest(fs::read(file).unwrap()));
    }
    digest(&bytes)
}

#[test]
fn pins_exact_lock_and_complete_ordered_sqlx_history() {
    let output = Command::new(TOOL).arg("execution-pins").output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let lock = fs::read(Path::new(ROOT).join("Cargo.lock")).unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap(),
        json!({"lock":digest(&lock),"schema":schema(&migrations())})
    );
}

struct Run {
    dir: PathBuf,
    plan: Value,
}

impl Run {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "execution-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        let runtime = json!({
            "world":"record-v1",
            "image":digest(b"image"),
            "artifact":digest(b"component"),
            "policy":digest(b"policy"),
            "interpreter":digest(b"executor"),
            "reader":digest(b"reader"),
            "lock":digest(&fs::read(Path::new(ROOT).join("Cargo.lock")).unwrap()),
            "schema":schema(&migrations())
        });
        Self {
            dir,
            plan: json!({
                "contract": "execution-plan-v1",
                "inventory": digest(b"fenced snapshot"),
                "original": runtime,
                "candidate": runtime
            }),
        }
    }

    fn check(&self, proof: Option<&Value>) -> Output {
        let plan = serde_json::to_vec(&self.plan).unwrap();
        fs::write(self.dir.join("plan.json"), &plan).unwrap();
        let mut command = Command::new(TOOL);
        command
            .arg("execution-preflight")
            .arg(&self.dir)
            .arg(digest(&plan));
        if let Some(proof) = proof {
            let bytes = serde_json::to_vec(proof).unwrap();
            fs::write(self.dir.join("proof.json"), &bytes).unwrap();
            command.arg(digest(&bytes));
        }
        let output = command.output().unwrap();
        assert_eq!(fs::read(self.dir.join("plan.json")).unwrap(), plan);
        output
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.dir).unwrap();
    }
}

fn hold(output: &Output) {
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(output.stdout, b"");
}

#[test]
fn unchanged_reader_is_compatible_and_all_pins_are_mandatory() {
    let mut r = Run::new();
    let result = r.check(None);
    assert!(result.status.success(), "{result:?}");
    let fields = [
        "image",
        "artifact",
        "lock",
        "interpreter",
        "policy",
        "reader",
        "schema",
    ];
    let pins = fields
        .map(|key| r.plan["original"][key].as_str().unwrap())
        .join("");
    let expected = digest(format!("fleetiq-execution-v1\0record-v1\0{pins}").as_bytes());
    assert_eq!(
        result.stdout,
        format!("compatible original={expected} candidate={expected}\n").as_bytes()
    );
    for key in [
        "lock",
        "interpreter",
        "policy",
        "artifact",
        "reader",
        "image",
    ] {
        let saved = r.plan["original"][key].take();
        r.plan["original"][key] = json!(digest(b"other"));
        hold(&r.check(None));
        r.plan["original"][key] = saved;
    }
    for side in ["original", "candidate"] {
        let value = r.plan[side]
            .as_object_mut()
            .unwrap()
            .remove("reader")
            .unwrap();
        hold(&r.check(None));
        r.plan[side]["reader"] = value;
    }
    for key in ["lock", "schema"] {
        let mut run = Run::new();
        for side in ["original", "candidate"] {
            run.plan[side][key] = json!(digest(b"stale"));
        }
        hold(&run.check(None));
    }
}

impl Run {
    fn proof(&self, action: &str, remaining: u64) -> Value {
        json!({"contract":"execution-proof-v1","plan_sha256":digest(&serde_json::to_vec(&self.plan).unwrap()),
            "runtime":self.plan["original"],"action":action,"remaining":remaining})
    }
}

fn passes(output: &Output, action: &str) {
    assert!(output.status.success(), "{output:?}");
    assert!(output.stdout.starts_with(format!("{action} ").as_bytes()));
}

#[test]
fn changed_execution_needs_independent_proof_bound_to_this_inventory_and_image() {
    for key in [
        "lock",
        "interpreter",
        "reader",
        "policy",
        "artifact",
        "world",
    ] {
        let mut r = Run::new();
        r.plan["original"][key] = json!(digest(b"prior"));
        r.plan["original"]["image"] = json!(digest(b"old-image"));
        hold(&r.check(None));
        let retain = r.proof("retained", 4);
        passes(&r.check(Some(&retain)), "retain-original");
        passes(&r.check(Some(&r.proof("drained", 0))), "drained");
        hold(&r.check(Some(&r.proof("drained", 1))));
        let mut other = retain.clone();
        other["runtime"]["image"] = r.plan["candidate"]["image"].clone();
        hold(&r.check(Some(&other)));
        r.plan["inventory"] = json!(digest(b"later run"));
        hold(&r.check(Some(&retain)));
    }
}

#[test]
fn only_a_confirmed_drain_can_cross_an_additive_ledger_change() {
    let mut r = Run::new();
    let mut chain = migrations();
    chain.pop().unwrap();
    r.plan["original"]["schema"] = json!(schema(&chain));
    r.plan["original"]["image"] = json!(digest(b"old-image"));
    hold(&r.check(None));
    hold(&r.check(Some(&r.proof("retained", 3))));
    passes(&r.check(Some(&r.proof("drained", 0))), "drained");
    r.plan["original"]["schema"] = json!(digest(b"unrelated or newer ledger"));
    hold(&r.check(Some(&r.proof("drained", 0))));
}

#[test]
fn a_drain_cannot_excuse_conflicting_metadata_for_the_same_immutable_image() {
    let mut r = Run::new();
    r.plan["original"]["lock"] = json!(digest(b"old workspace lock"));
    hold(&r.check(Some(&r.proof("drained", 0))));
    hold(&r.check(Some(&r.proof("retained", 1))));
}

#[test]
fn release_pins_are_external_and_bad_documents_cannot_inject_diagnostics() {
    let mut r = Run::new();
    r.plan["original"]["image"] = json!(digest(b"old-image"));
    let proof = r.proof("retained", 1);
    passes(&r.check(Some(&proof)), "retain-original");
    let plan = digest(&serde_json::to_vec(&r.plan).unwrap());
    let pin = digest(&serde_json::to_vec(&proof).unwrap());
    let invoke = |p: &str, e: &str| {
        Command::new(TOOL)
            .arg("execution-preflight")
            .arg(&r.dir)
            .arg(p)
            .arg(e)
            .output()
            .unwrap()
    };
    hold(&invoke(&pin, &pin));
    hold(&invoke(&plan, &plan));
    let r = Run::new();
    let bytes = serde_json::to_vec(&r.plan).unwrap();
    let positional = json!([
        "execution-plan-v1",
        r.plan["inventory"],
        r.plan["original"],
        r.plan["candidate"]
    ]);
    let duplicate =
        String::from_utf8(bytes)
            .unwrap()
            .replacen('{', r#"{"contract":"private-marker","#, 1);
    for invalid in [
        duplicate.into_bytes(),
        serde_json::to_vec(&positional).unwrap(),
        vec![b' '; 8193],
    ] {
        fs::write(r.dir.join("plan.json"), &invalid).unwrap();
        let output = Command::new(TOOL)
            .arg("execution-preflight")
            .arg(&r.dir)
            .arg(digest(&invalid))
            .output()
            .unwrap();
        hold(&output);
        assert!(!String::from_utf8_lossy(&output.stderr).contains("private-marker"));
    }
}

#[cfg(unix)]
#[test]
fn symlinked_drain_evidence_is_rejected() {
    let mut r = Run::new();
    r.plan["original"]["image"] = json!(digest(b"prior"));
    let proof = r.proof("drained", 0);
    passes(&r.check(Some(&proof)), "drained");
    let path = r.dir.join("proof.json");
    fs::rename(&path, r.dir.join("other.json")).unwrap();
    std::os::unix::fs::symlink("other.json", &path).unwrap();
    hold(
        &Command::new(TOOL)
            .arg("execution-preflight")
            .arg(&r.dir)
            .arg(digest(&serde_json::to_vec(&r.plan).unwrap()))
            .arg(digest(&serde_json::to_vec(&proof).unwrap()))
            .output()
            .unwrap(),
    );
}

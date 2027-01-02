//! Exercise the offline `FleetIQ` TCP evidence command through its public interface.
#![cfg(test)]
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::{
    fs,
    io::Write as _,
    path::Path,
    process::{Command, Output, Stdio},
};

const PIN: &str = "6c9c125ca6007ed884ec5199f45df4dd5caac1a8cc7f6436fb72ae6c28efa722";
const EXAMPLE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../contracts/hardware/fleetiq-tcp/v1"
);
fn check(dir: &Path, plan: &str, review: Option<&str>, report: &[u8]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_fleetiq-xtask"))
        .arg("tcp-report")
        .arg(dir)
        .arg(plan)
        .args(review)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if let Err(e) = child.stdin.take().unwrap().write_all(report) {
        assert_eq!(e.kind(), std::io::ErrorKind::BrokenPipe);
    }
    child.wait_with_output().unwrap()
}

#[test]
fn accepts_the_published_synthetic_report() {
    let root = Path::new(EXAMPLE);
    let output = check(
        root,
        PIN,
        None,
        &fs::read(root.join("report.json")).unwrap(),
    );
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"synthetic passed\n");
}

struct Bundle {
    dir: PathBuf,
    plan: Value,
    report: Value,
}
fn hash(data: &[u8]) -> String {
    Sha256::digest(data).iter().fold(String::new(), |mut s, b| {
        use std::fmt::Write as _;
        write!(s, "{b:02x}").unwrap();
        s
    })
}
impl Bundle {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "tcp-evidence-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        let root = Path::new(EXAMPLE);
        let load =
            |name: &str| serde_json::from_slice(&fs::read(root.join(name)).unwrap()).unwrap();
        fs::copy(root.join("fixture.json"), dir.join("fixture.json")).unwrap();
        Self {
            dir,
            plan: load("plan.json"),
            report: load("report.json"),
        }
    }
    fn write(&self, name: &str, data: &[u8]) -> String {
        fs::write(self.dir.join(name), data).unwrap();
        hash(data)
    }
    fn freeze(&mut self) -> String {
        let pin = self.write("plan.json", &serde_json::to_vec(&self.plan).unwrap());
        self.report["plan_sha256"] = json!(pin);
        pin
    }
    fn live(&mut self, scope: &str, trust: &str) -> Value {
        self.plan["scope"] = json!(scope);
        self.report["scope"] = json!(scope);
        self.plan["target"]["trust"] = json!(trust);
        self.plan["source"] = json!({"original":{"custody":"private-01","authorization":"permit-01","operator":"capture-01"}});
        let pin = self.freeze();
        self.report["evidence_sha256"] =
            json!(self.write("original.bin", b"synthetic stand-in for private capture"));
        json!({"plan_sha256":pin,"report_sha256":hash(&serde_json::to_vec(&self.report).unwrap()),
            "custody":"private-01","authorization":"permit-01","reviewer":"review-02",
            "authorized_at":150,"retrieved_at":260,"expires_at":u64::MAX,"active":true})
    }
    fn run(&self, review: Option<&Value>) -> Output {
        let pin = review.map(|v| self.write("review.json", &serde_json::to_vec(v).unwrap()));
        check(
            &self.dir,
            self.report["plan_sha256"].as_str().unwrap(),
            pin.as_deref(),
            &serde_json::to_vec(&self.report).unwrap(),
        )
    }
}
impl Drop for Bundle {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.dir).unwrap();
    }
}
fn reject(output: &Output) {
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(output.stdout, b"");
    assert!(!String::from_utf8_lossy(&output.stderr).contains("private-marker"));
}

#[test]
fn rejects_an_untrusted_plan_wrong_manifest_missing_scope_and_synthetic_promotion() {
    let mut b = Bundle::new();
    b.freeze();
    assert!(b.run(None).status.success());
    reject(&check(
        &b.dir,
        &"0".repeat(64),
        None,
        &serde_json::to_vec(&b.report).unwrap(),
    ));
    b.plan["target"]["manifest_sha256"] = json!("0".repeat(64));
    b.freeze();
    reject(&b.run(None));
    let mut b = Bundle::new();
    b.freeze();
    b.report.as_object_mut().unwrap().remove("scope");
    reject(&b.run(None));
    b.report["scope"] = json!("authenticated-board");
    reject(&b.run(None));
    b.plan["scope"] = json!("authenticated-board");
    b.plan["target"]["trust"] = json!("device-mtls");
    b.freeze();
    reject(&b.run(None));
}

#[test]
fn live_scopes_require_the_exact_independent_review_and_original() {
    for (scope, trust) in [
        ("plaintext-board", "isolated-plaintext"),
        ("authenticated-board", "device-mtls"),
        ("installed", "device-mtls"),
        ("field", "device-mtls"),
    ] {
        let mut b = Bundle::new();
        let review = b.live(scope, trust);
        let output = b.run(Some(&review));
        assert!(output.status.success(), "{output:?}");
        assert_eq!(output.stdout, format!("{scope} passed\n").as_bytes());
        reject(&b.run(None));
        for (key, value) in [
            ("authorization", json!("different")),
            ("reviewer", json!("capture-01")),
            ("retrieved_at", json!(219)),
            ("expires_at", json!(270)),
            ("active", json!(false)),
            ("report_sha256", json!("0".repeat(64))),
        ] {
            let mut bad = review.clone();
            bad[key] = value;
            reject(&b.run(Some(&bad)));
        }
        b.write("original.bin", b"changed");
        reject(&b.run(Some(&review)));
        fs::remove_file(b.dir.join("original.bin")).unwrap();
        reject(&b.run(Some(&review)));
    }
}

impl Bundle {
    fn synthetic(&mut self) -> Output {
        let mut fixture = self.report.clone();
        let fields = fixture.as_object_mut().unwrap();
        for key in ["plan_sha256", "contract", "evidence_sha256", "result"] {
            fields.remove(key);
        }
        let pin = self.write("fixture.json", &serde_json::to_vec(&fixture).unwrap());
        self.report["evidence_sha256"] = json!(pin);
        self.plan["source"]["synthetic"]["fixture_sha256"] = json!(pin);
        self.freeze();
        self.run(None)
    }
}

#[test]
fn checks_pending_copies_and_never_promotes_a_failed_or_deferred_result() {
    let mut b = Bundle::new();
    b.report["cases"][0]["pending"] = json!([]);
    reject(&b.synthetic());
    b.report["cases"][0]["result"] = json!("failed");
    b.report["cleanup"] = json!("incomplete");
    b.report["result"] = json!("failed");
    assert_eq!(b.synthetic().stdout, b"synthetic failed\n");
    b.report["result"] = json!("incomplete");
    reject(&b.synthetic());
    for verdict in ["not-run", "incomplete"] {
        b.report["cases"][0]["result"] = json!(verdict);
        b.report["cases"][0]["observed"] = json!("unavailable");
        b.report["cleanup"] = json!(verdict);
        b.report["result"] = json!(verdict);
        assert!(b.synthetic().status.success());
    }
}

#[test]
fn even_repinned_documents_require_named_fields_known_cases_and_exact_coverage() {
    let mut b = Bundle::new();
    b.plan["cases"][0]["test"] = json!("R13");
    b.report["cases"][0]["test"] = json!("R13");
    reject(&b.synthetic());
    let mut b = Bundle::new();
    for doc in [&mut b.plan, &mut b.report] {
        let case = doc["cases"][0].clone();
        doc["cases"].as_array_mut().unwrap().push(case);
    }
    reject(&b.synthetic());
    b.report["cases"] = json!([]);
    reject(&b.synthetic());
    let mut b = Bundle::new();
    b.plan["target"]["private-marker"] = json!(true);
    reject(&b.synthetic());
    let mut b = Bundle::new();
    b.plan["source"] = json!({"synthetic":[b.report["evidence_sha256"]]});
    b.freeze();
    reject(&b.run(None));
    let bytes = fs::read(Path::new(EXAMPLE).join("report.json")).unwrap();
    let repeated =
        String::from_utf8(bytes)
            .unwrap()
            .replacen('{', r#"{"run":"private-marker","#, 1);
    reject(&check(Path::new(EXAMPLE), PIN, None, repeated.as_bytes()));
    reject(&check(Path::new(EXAMPLE), PIN, None, &vec![b' '; 32769]));
}

#[cfg(unix)]
#[test]
fn refuses_symlinks_instead_of_following_capture_paths() {
    let mut b = Bundle::new();
    b.freeze();
    let path = b.dir.join("fixture.json");
    fs::remove_file(&path).unwrap();
    std::os::unix::fs::symlink(Path::new(EXAMPLE).join("fixture.json"), path).unwrap();
    reject(&b.run(None));
}

#[test]
fn rejects_alternate_contract_encodings_and_wrong_scope_trust_pairs() {
    let mut b = Bundle::new();
    b.plan["contract"] = json!({"fleetiq-tcp-evidence-v1":null});
    reject(&b.synthetic());
    let mut b = Bundle::new();
    let review = b.live("field", "isolated-plaintext");
    reject(&b.run(Some(&review)));
    let mut b = Bundle::new();
    let review = b.live("installed", "device-mtls");
    b.report["finished_at"] = json!(251);
    reject(&b.run(Some(&review)));
    b.report["finished_at"] = json!(250);
    b.report["started_at"] = json!(199);
    let mut revised = review;
    revised["report_sha256"] = json!(hash(&serde_json::to_vec(&b.report).unwrap()));
    reject(&b.run(Some(&revised)));
}

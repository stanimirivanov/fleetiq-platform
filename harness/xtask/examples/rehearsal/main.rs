//! Offline experiment on the synthetic publication corpus only.
use serde_json::{Value as Json, json};
use sha2::{Digest, Sha256, Sha384};
use std::{fs, io};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

const REPO: &str = "stanimirivanov/fleetiq-platform";

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let recording: Json = serde_json::from_reader(io::stdin().lock())?;
    println!("{}", serde_json::to_string(&verify(&recording)?)?);
    Ok(())
}

fn nested<'a>(value: &'a Json, path: &str) -> &'a Json {
    value.pointer(path).unwrap_or(&Json::Null)
}

fn sha(value: &Json) -> Option<&str> {
    value.as_str().filter(|s| s.len() == 40 && hex(s))
}

fn hex(s: &str) -> bool {
    s.bytes()
        .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

fn passed(value: &Json) -> bool {
    value["status"] == "completed" && value["conclusion"] == "success"
}

fn eligible(r: &Json) -> Option<Json> {
    let req = &r["request"];
    let revision = sha(&req["revision"])?;
    if req["event"] != "workflow_dispatch"
        || req["repository"] != REPO
        || req["ref"] != "refs/heads/main"
        || req["workflowRevision"] != revision
        || nested(r, "/main")["sha"] != revision
        || nested(r, "/source")["revision"] != revision
    {
        return None;
    }
    for key in ["run", "attempt"] {
        let n = req[key].as_str()?;
        (!n.starts_with('0') && !n.is_empty() && n.bytes().all(|x| x.is_ascii_digit()))
            .then_some(())?;
    }
    for (field, actor) in [("actor", "actor"), ("rerun", "triggeringActor")] {
        let p = &r[field];
        (nested(p, "/user")["login"] == req[actor].as_str()?
            && (p["permission"] == "admin" || p["role_name"] == "maintain"))
            .then_some(())?;
    }
    let pr = r["pulls"].as_array()?.iter().find(|p| {
        p["merged_at"].is_string()
            && p["merge_commit_sha"] == revision
            && nested(p, "/base")["ref"] == "main"
            && nested(p, "/head/repo")["full_name"] == REPO
    })?;
    let head = sha(&nested(pr, "/head")["sha"])?;
    let run = nested(r, "/runs")["workflow_runs"]
        .as_array()?
        .iter()
        .filter(|v| v["head_sha"] == head && v["event"] == "pull_request")
        .max_by_key(|v| (v["id"].as_u64(), v["run_attempt"].as_u64()))?;
    let jobs = nested(r, "/page")["jobs"].as_array()?;
    let mut tests = jobs
        .iter()
        .filter(|j| j["name"] == "Rust application tests");
    let job = tests.next()?;
    let mut steps = job["steps"].as_array()?.iter().filter(|s| {
        s["name"] == "Check out source"
            || s["name"]
                .as_str()
                .is_some_and(|s| s.starts_with("FleetIQ PR "))
    });
    let step = steps.next()?;
    let title = if step["name"] == "Check out source" {
        &run["display_title"]
    } else {
        &step["name"]
    };
    let number = pr["number"].as_u64()?;
    let tested = sha(&nested(r, "/tested")["sha"])?;
    let tree = sha(&nested(r, "/main/commit/tree")["sha"])?;
    (run["path"] == ".github/workflows/ci.yml" && passed(run)
        && nested(r, "/page")["total_count"] == jobs.len()
        && tests.next().is_none() && steps.next().is_none()
        && job["run_id"] == run["id"] && job["run_attempt"] == run["run_attempt"]
        && passed(job) && passed(step) && tree == nested(r, "/tested/tree")["sha"]
        && title.as_str()? == format!("FleetIQ PR {number} from {head} to main at {tested}"))
        .then(||json!({"pull_request":number,"tested_head":head,"tested_revision":tested,"ci_run":run["id"]}))
}

fn encode(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut result = String::new();
    for byte in bytes {
        if write!(result, "{byte:02x}").is_err() {
            return String::new();
        }
    }
    result
}

fn digest(bytes: &[u8]) -> String {
    format!("sha256:{}", encode(&Sha256::digest(bytes)))
}

fn blob(desc: &Json) -> Option<Json> {
    let id = desc["digest"].as_str()?.strip_prefix("sha256:")?;
    (id.len() == 64 && hex(id)).then_some(())?;
    let path = format!("layout/blobs/sha256/{id}");
    let meta = fs::symlink_metadata(&path).ok()?;
    (meta.is_file() && meta.len() == desc["size"] && meta.len() <= 32 * 1024 * 1024)
        .then_some(())?;
    let bytes = fs::read(path).ok()?;
    (digest(&bytes) == desc["digest"]).then_some(())?;
    serde_json::from_slice(&bytes).ok()
}

fn artifact(index: &Json, q: &Json) -> Option<()> {
    let [root] = index["manifests"].as_array()?.as_slice() else {
        return None;
    };
    let inner = &blob(root)?;
    let descriptors = inner["manifests"].as_array()?;
    let image = descriptors.iter().find(|d| {
        nested(d, "/platform")["os"] == "linux" && nested(d, "/platform")["architecture"] == "amd64"
    })?;
    let att = descriptors.iter().find(|d| {
        nested(d, "/annotations")["vnd.docker.reference.type"] == "attestation-manifest"
    })?;
    let manifest = &blob(image)?;
    let config = &blob(&manifest["config"])?;
    let runtime = &config["config"];
    let revision = &nested(q, "/source")["revision"];
    let source = format!("https://github.com/{REPO}");
    (index["schemaVersion"] == 2
        && inner["schemaVersion"] == 2
        && descriptors.len() == 2
        && nested(att, "/annotations")["vnd.docker.reference.digest"] == image["digest"]
        && root["digest"] == nested(q, "/image")["digest"]
        && image["digest"] == nested(q, "/image")["manifest"]
        && nested(manifest, "/config")["digest"] == nested(q, "/image")["config"]
        && config["os"] == "linux"
        && config["architecture"] == "amd64"
        && runtime["User"] == "10001:10001"
        && runtime["Entrypoint"] == json!(["/usr/local/bin/fleetiq-server"])
        && runtime["Cmd"] == json!(["serve", "--check-schema"])
        && nested(runtime, "/Labels")["org.opencontainers.image.revision"] == *revision
        && nested(runtime, "/Labels")["org.opencontainers.image.source"] == source)
        .then_some(())?;
    let subject = image["digest"].as_str()?.strip_prefix("sha256:")?;
    let mut runtime_sbom = false;
    let mut builder = false;
    let mut provenance = false;
    for layer in blob(att)?.get("layers")?.as_array()? {
        let stmt = &blob(layer)?;
        stmt["subject"]
            .as_array()?
            .iter()
            .find(|s| nested(s, "/digest")["sha256"] == subject)?;
        let p = &stmt["predicate"];
        if stmt["predicateType"] == "https://slsa.dev/provenance/v1" {
            let vcs = &nested(p, "/runDetails/metadata/buildkit_metadata")["vcs"];
            provenance = layer["digest"] == nested(q, "/provenance")["digest"]
                && vcs["revision"] == *revision
                && vcs["source"] == format!("{source}.git");
        } else if stmt["predicateType"] == "https://spdx.dev/Document" {
            let packages = p["packages"].as_array()?;
            let has = |prefix| {
                packages
                    .iter()
                    .filter_map(|v| v["externalRefs"].as_array())
                    .flatten()
                    .any(|v| {
                        v["referenceLocator"]
                            .as_str()
                            .is_some_and(|s| s.starts_with(prefix))
                    })
            };
            runtime_sbom |= p["name"] == "sbom"
                && layer["digest"] == nested(q, "/sbom")["digest"]
                && has("pkg:deb/debian/");
            builder |= p["name"] == "sbom-builder" && has("pkg:cargo/");
        }
    }
    (runtime_sbom && builder && provenance).then_some(())
}

fn scan_ok(scan: &Json, scanner: &Json, config: &Json, now: i64) -> Option<()> {
    let db = &scanner["VulnerabilityDB"];
    let timestamp = |v: &Json| {
        OffsetDateTime::parse(v.as_str()?, &Rfc3339)
            .ok()
            .map(|t| t.unix_timestamp_nanos() / 1_000_000)
    };
    let results = scan["Results"].as_array()?;
    (scanner["Version"] == "0.76.0"
        && db["Version"] == 2
        && (0..=86_400_000).contains(&(i128::from(now) - timestamp(&db["UpdatedAt"])?))
        && timestamp(&db["NextUpdate"])? > i128::from(now)
        && scan["SchemaVersion"] == 2
        && nested(scan, "/Metadata")["ImageID"] == *config
        && nested(scan, "/Metadata/OS")["Family"] == "debian"
        && results.iter().any(|r| {
            r["Class"] == "os-pkgs" && r["Packages"].as_array().is_some_and(|p| !p.is_empty())
        })
        && results.iter().all(|r| {
            (r["Secrets"].is_null() || r["Secrets"] == json!([]))
                && (r["Vulnerabilities"].is_null()
                    || r["Vulnerabilities"].as_array().is_some_and(|vs| {
                        vs.iter()
                            .all(|v| !matches!(v["Severity"].as_str(), Some("HIGH" | "CRITICAL")))
                    }))
        }))
    .then_some(())
}

fn verify(r: &Json) -> io::Result<Option<Json>> {
    let Some(ci) = eligible(r) else {
        return Ok(None);
    };
    let read = |path| -> io::Result<Json> { Ok(serde_json::from_slice(&fs::read(path)?)?) };
    let q = &read("reports/qualification.json")?;
    let checks = json!([
        "runtime-config",
        "empty-schema-refused",
        "explicit-migration",
        "health-and-discovery",
        "read-only-nonroot",
        "graceful-stop",
        "inventory",
        "development-compose",
        "registry-roundtrip",
        "cleanup"
    ]);
    if q["format"] != "fleetiq-image-qualification.v1"
        || q["outcome"] != "passed"
        || q["platform"] != "linux/amd64"
        || q["checks"] != checks
        || nested(q, "/scan")["outcome"] != "passed"
        || q["source"] != r["source"]
        || nested(q, "/source")["dirty"] != false
        || nested(q, "/source")["repository"] != REPO
        || artifact(&read("layout/index.json")?, q).is_none()
    {
        return Ok(None);
    }
    for name in ["inventory", "scan", "sbom", "provenance"] {
        let file = if name == "inventory" {
            "migrations"
        } else {
            name
        };
        if digest(&fs::read(format!("reports/{file}.json"))?)
            != q.get(name)
                .and_then(|v| v.get("digest"))
                .and_then(Json::as_str)
                .unwrap_or_default()
        {
            return Ok(None);
        }
    }
    // This corpus has exactly one source migration.
    let checksum = encode(&Sha384::digest(fs::read(
        "migrations/0001_create_example.sql",
    )?));
    let inventory = &read("reports/migrations.json")?;
    let scan = read("reports/scan.json")?;
    let scanner = read("reports/scanner.json")?;
    if inventory["format"] != "fleetiq-migrations.v1"
        || inventory["checksum_algorithm"] != "sha384"
        || inventory["migrations"]
            != json!([{"version":"1","description":"create example","checksum":checksum}])
        || r["now"]
            .as_i64()
            .and_then(|now| scan_ok(&scan, &scanner, &nested(q, "/image")["config"], now))
            .is_none()
    {
        return Ok(None);
    }
    Ok(Some(
        json!({"ci":ci,"tree":nested(r, "/tested/tree")["sha"],"image":q["image"],"inventory":q["inventory"],
        "scan":q["scan"],"sbom":q["sbom"],"provenance":q["provenance"]}),
    ))
}

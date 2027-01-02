//! Offline execution compatibility for a frozen release inventory.
use super::{
    download::verify,
    hardware::{valid_digest, valid_id},
    hex, read_regular, regular_file,
};
use serde::Deserialize;
use sha2::{Digest, Sha256, Sha384};
use std::{fs::File, io::Read, path::Path};

struct Checkout {
    lock: String,
    schema: String,
    prefixes: Vec<String>,
}

impl Checkout {
    fn load(root: &Path) -> Result<Self, String> {
        let lock = hex(&Sha256::digest(read_regular(root, "Cargo.lock")?))?;
        let chain = crate::migrations::working_migrations(root).map_err(|e| e.to_string())?;
        if chain.is_empty() {
            return Err("empty schema inventory".into());
        }
        // Match SQLx version/checksum order. A prior image can only precede an additive suffix.
        let mut ledger = Sha256::new();
        ledger.update(b"fleetiq-ledger-v1\0");
        let mut prefixes = Vec::new();
        for (version, path) in chain {
            ledger.update(version.to_be_bytes());
            ledger.update(Sha384::digest(read_regular(root, &path)?));
            prefixes.push(hex(&ledger.clone().finalize())?);
        }
        Ok(Self {
            lock,
            schema: hex(&ledger.finalize())?,
            prefixes,
        })
    }
}

pub(crate) fn pins(root: &Path) -> Result<(), String> {
    let checkout = Checkout::load(root)?;
    println!(
        "{}",
        serde_json::json!({"lock":checkout.lock,"schema":checkout.schema})
    );
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    contract: String,
    inventory: String,
    original: Runtime,
    candidate: Runtime,
}

#[derive(Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Runtime {
    world: String,
    image: String,
    artifact: String,
    lock: String,
    interpreter: String,
    policy: String,
    reader: String,
    schema: String,
}

impl Runtime {
    fn fingerprint(&self) -> Result<String, String> {
        let mut hash = Sha256::new();
        hash.update(b"fleetiq-execution-v1\0");
        if !valid_id(&self.world) {
            return Err("invalid world".into());
        }
        hash.update(self.world.as_bytes());
        hash.update([0]);
        for pin in [
            &self.image,
            &self.artifact,
            &self.lock,
            &self.interpreter,
            &self.policy,
            &self.reader,
            &self.schema,
        ] {
            if !valid_digest(pin) {
                return Err("invalid execution pin".into());
            }
            hash.update(pin.as_bytes());
        }
        hex(&hash.finalize())
    }
}

fn document<T: serde::de::DeserializeOwned>(
    dir: &Path,
    name: &str,
    pin: &str,
) -> Result<T, String> {
    // Structs also deserialize from sequences. Release evidence requires named fields.
    fn named(value: &serde_json::Value) -> bool {
        match value {
            serde_json::Value::Object(o) => o.values().all(named),
            serde_json::Value::Array(_) => false,
            _ => true,
        }
    }
    let file = File::open(regular_file(dir, name)?).map_err(|_| format!("cannot open {name}"))?;
    let mut bytes = Vec::new();
    file.take(8193)
        .read_to_end(&mut bytes)
        .map_err(|_| format!("cannot read {name}"))?;
    if bytes.len() > 8192 || verify(&bytes, pin).is_err() {
        return Err(format!("oversized or unverified {name}"));
    }
    let invalid = || format!("invalid {name}");
    if !named(&serde_json::from_slice(&bytes).map_err(|_| invalid())?) {
        return Err(invalid());
    }
    serde_json::from_slice(&bytes).map_err(|_| invalid())
}

pub(crate) fn check(root: &Path, args: &crate::cli::ReportArgs) -> Result<(), String> {
    let dir = args.directory.components().collect::<std::path::PathBuf>();
    if !dir.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return Err("expected a real release directory".into());
    }
    let plan: Plan = document(&dir, "plan.json", &args.plan)?;
    let checkout = Checkout::load(root)?;
    if plan.contract != "execution-plan-v1"
        || !valid_digest(&plan.inventory)
        || plan.candidate.lock != checkout.lock
        || plan.candidate.schema != checkout.schema
    {
        return Err("unverified inventory, candidate lock or schema".into());
    }
    let candidate = plan.candidate.fingerprint()?;
    let original = plan.original.fingerprint()?;
    if !checkout.prefixes.contains(&plan.original.schema) {
        return Err("original ledger is not a verified prefix of the target ledger".into());
    }
    // A single platform image embeds one lock, interpreter and migration chain.
    if plan.original.image == plan.candidate.image
        && (plan.original.lock != plan.candidate.lock
            || plan.original.interpreter != plan.candidate.interpreter
            || plan.original.schema != plan.candidate.schema)
    {
        return Err("inconsistent immutable image metadata".into());
    }
    let outcome = match (plan.original == plan.candidate, args.pin.as_deref()) {
        (true, None) => "compatible",
        (true, Some(_)) => return Err("unexpected transition proof for matching pins".into()),
        (false, None) => {
            return Err("changed execution requires verified drain or retention evidence".into());
        }
        (false, Some(pin)) => {
            let proof: Proof = document(&dir, "proof.json", pin)?;
            proof.resolve(&args.plan, &plan)?
        }
    };
    println!("{outcome} original={original} candidate={candidate}");
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Proof {
    contract: String,
    plan_sha256: String,
    runtime: Runtime,
    action: String,
    remaining: u64,
}

impl Proof {
    fn resolve(&self, pin: &str, plan: &Plan) -> Result<&'static str, String> {
        if self.contract != "execution-proof-v1"
            || self.plan_sha256 != pin
            || self.runtime != plan.original
        {
            return Err("proof does not cover this plan and original runtime".into());
        }
        match (self.action.as_str(), self.remaining) {
            ("drained", 0) => Ok("drained"),
            ("retained", 1..) if self.runtime.schema == plan.candidate.schema => {
                Ok("retain-original")
            }
            _ => Err(
                "hold selection until drained or the original reader can use the target ledger"
                    .into(),
            ),
        }
    }
}

//! Enforce the owner-approved exception for generated canonical ABI glue only.
use std::{fs, path::Path, process::Command};
use syn::{
    Attribute, ItemMod,
    visit::{self, Visit},
};
const OWNER: &str = "examples/custom-protocol/src/component.rs";
const OWNERS: &[&str] = &[
    OWNER,
    "packages/teltonika/src/component.rs",
    "packages/mqtt-gateway/src/component.rs",
    "crates/canrover/src/component.rs",
    "packages/fleetiq-tcp/src/component.rs",
];
const RECORD_BINDINGS: &str = "packages/fleetiq-tcp/src/component/bindings.rs";
const GENERATED: &[&str] = &[
    "examples/custom-protocol/src/component/bindings.rs",
    "packages/teltonika/src/component/bindings.rs",
    "packages/mqtt-gateway/src/component/bindings.rs",
    "crates/canrover/src/component/bindings.rs",
    RECORD_BINDINGS,
];
const GENERATED_ALLOWANCE_REASON: &str = "Generated canonical ABI exports use unsafe, allocate buffers with capacity equal to length, and transfer ownership with mem::forget";
const GLUE: &str = r#"wit_bindgen::generate!({path:"../../crates/protocol-wasm/wit",world:"identity-protocol-package"});use super::Package;export!(Package);"#;
const RECORD_GLUE: &str = r#"wit_bindgen::generate!({path:"../../crates/protocol-wasm/wit/record",world:"record-v1"});use super::Package;export!(Package);"#;

fn matches_glue(path: &str, source: &str) -> bool {
    let expected = if path == RECORD_BINDINGS {
        RECORD_GLUE
    } else {
        GLUE
    };
    compact(source) == compact(expected)
}

fn compact(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

fn is_generated_allowance(attr: &Attribute) -> bool {
    attr.parse_args_with(|input: syn::parse::ParseStream<'_>| {
        let rust_lint: syn::Ident = input.parse()?;
        input.parse::<syn::Token![,]>()?;
        let capacity_tool: syn::Ident = input.parse()?;
        input.parse::<syn::Token![::]>()?;
        let capacity_lint: syn::Ident = input.parse()?;
        input.parse::<syn::Token![,]>()?;
        let ownership_tool: syn::Ident = input.parse()?;
        input.parse::<syn::Token![::]>()?;
        let ownership_lint: syn::Ident = input.parse()?;
        input.parse::<syn::Token![,]>()?;
        let reason: syn::Ident = input.parse()?;
        input.parse::<syn::Token![=]>()?;
        let value: syn::LitStr = input.parse()?;
        Ok(rust_lint == "unsafe_code"
            && capacity_tool == "clippy"
            && capacity_lint == "same_length_and_capacity"
            && ownership_tool == "clippy"
            && ownership_lint == "mem_forget"
            && reason == "reason"
            && value.value() == GENERATED_ALLOWANCE_REASON)
    })
    .unwrap_or(false)
}

struct Sensor<'a> {
    path: &'a str,
    allowed: bool,
    count: usize,
    module_depth: usize,
    violations: Vec<String>,
}
impl<'ast> Visit<'ast> for Sensor<'_> {
    fn visit_item_macro(&mut self, item: &'ast syn::ItemMacro) {
        if item.mac.path.is_ident("macro_rules")
            && item.mac.tokens.to_string().contains("unsafe_code")
        {
            self.violations.push(format!(
                "{}: macro definitions cannot introduce unsafe lint overrides",
                self.path
            ));
        }
        visit::visit_item_macro(self, item);
    }

    fn visit_item_mod(&mut self, item: &'ast ItemMod) {
        let previous = self.allowed;
        self.allowed = self.module_depth == 0
            && OWNERS.contains(&self.path)
            && item.ident == "bindings"
            && item.content.is_none()
            && matches!(item.vis, syn::Visibility::Inherited)
            && item.attrs.len() == 1;
        self.module_depth += 1;
        visit::visit_item_mod(self, item);
        self.module_depth -= 1;
        self.allowed = previous;
    }
    fn visit_attribute(&mut self, attr: &'ast Attribute) {
        if let syn::Meta::List(meta) = &attr.meta
            && (attr.path().is_ident("allow")
                || attr.path().is_ident("expect")
                || attr.path().is_ident("cfg_attr"))
            && meta.tokens.to_string().contains("unsafe_code")
        {
            if self.allowed && attr.path().is_ident("allow") && is_generated_allowance(attr) {
                self.count += 1;
            } else {
                self.violations.push(format!("{}: unsafe allowance outside approved generated ABI module; see docs/architecture/dependency-rules.md",self.path));
            }
        }
        visit::visit_attribute(self, attr);
    }
}
fn inspect(path: &str, source: &str) -> Result<usize, String> {
    let file = syn::parse_file(source)
        .map_err(|_| format!("{path}: cannot parse Rust for unsafe-boundary policy"))?;
    let mut sensor = Sensor {
        path,
        allowed: false,
        count: 0,
        module_depth: 0,
        violations: vec![],
    };
    sensor.visit_file(&file);
    if sensor.violations.is_empty() {
        Ok(sensor.count)
    } else {
        Err(sensor.violations.join("\n"))
    }
}
pub(super) fn check(root: &Path) -> Result<(), Vec<String>> {
    let output = Command::new("git")
        .current_dir(root)
        .args([
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
            "--",
            "*.rs",
        ])
        .output()
        .map_err(|_| vec!["unsafe-boundary Git inventory unavailable".into()])?;
    if !output.status.success() {
        return Err(vec!["unsafe-boundary Git inventory failed".into()]);
    }
    let paths = String::from_utf8(output.stdout)
        .map_err(|_| vec!["unsafe-boundary inventory must be UTF-8".into()])?;
    let manifest = fs::read_to_string(root.join("Cargo.toml"))
        .ok()
        .and_then(|s| s.parse::<toml::Table>().ok());
    if manifest
        .as_ref()
        .and_then(|t| t.get("workspace"))
        .and_then(|t| t.get("lints"))
        .and_then(|t| t.get("rust"))
        .and_then(|t| t.get("unsafe_code"))
        .and_then(toml::Value::as_str)
        != Some("deny")
    {
        return Err(vec![
            "workspace unsafe_code must remain deny; generated ABI allowance is scoped".into(),
        ]);
    }
    let mut count = 0;
    let mut violations = vec![];
    for path in paths.split('\0').filter(|p| !p.is_empty()) {
        let result = fs::read_to_string(root.join(path))
            .map_err(|_| format!("{path}: unsafe-boundary source unavailable"))
            .and_then(|s| inspect(path, &s));
        match result {
            Ok(n) => {
                count += n;
                if OWNERS.contains(&path) && n != 1 {
                    violations.push(format!(
                        "{path}: expected exactly one top-level generated ABI allowance"
                    ));
                }
            }
            Err(e) => violations.push(e),
        }
    }
    if count != OWNERS.len() {
        violations.push(format!(
            "expected exactly {} reviewed generated-ABI unsafe allowances",
            OWNERS.len()
        ));
    }
    for generated in GENERATED {
        if !fs::read_to_string(root.join(generated)).is_ok_and(|s| matches_glue(generated, &s)) {
            violations.push(format!(
                "{generated}: only the reviewed generator and export invocations are permitted"
            ));
        }
    }
    if violations.is_empty() {
        Ok(())
    } else {
        Err(violations)
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    const ALLOWANCE: &str = r#"#[allow(unsafe_code, clippy::same_length_and_capacity, clippy::mem_forget, reason = "Generated canonical ABI exports use unsafe, allocate buffers with capacity equal to length, and transfer ownership with mem::forget")] mod bindings;"#;

    fn assert_allowance_rejected(path: &str, source: &str) {
        let diagnostic = inspect(path, source).expect_err(source);
        assert!(
            diagnostic.starts_with(&format!(
                "{path}: unsafe allowance outside approved generated ABI module"
            )),
            "{source}: unexpected diagnostic: {diagnostic}"
        );
    }

    #[test]
    fn only_the_exact_out_of_line_generated_module_is_allowed() {
        assert_eq!(inspect(OWNER, ALLOWANCE).unwrap(), 1);
        for source in [
            "#![allow(unsafe_code)]",
            "#[allow(unsafe_code)] mod bindings;",
            "#[allow(unsafe_code, clippy::all)] mod bindings;",
            "#[allow(unsafe_code, clippy::same_length_and_capacity, unused)] mod bindings;",
            "#[allow(unsafe_code, clippy::same_length_and_capacity)] mod bindings;",
            r#"#[allow(unsafe_code, clippy::same_length_and_capacity, reason = "")] mod bindings;"#,
            "#[expect(unsafe_code)] fn f() {}",
            "#[cfg_attr(any(),allow(unsafe_code))] fn f() {}",
            "#[allow(unsafe_code)] mod other;",
            "#[allow(unsafe_code)] mod bindings { unsafe fn f() {} }",
        ] {
            assert_allowance_rejected(OWNER, source);
        }
        let missing = ALLOWANCE.replace("clippy::mem_forget, ", "");
        assert_allowance_rejected(OWNER, &missing);
        let extra = ALLOWANCE.replace("reason = ", "unused, reason = ");
        assert_allowance_rejected(OWNER, &extra);
        assert_allowance_rejected(
            "crates/domain/src/lib.rs",
            "#[allow(unsafe_code)] mod bindings;",
        );
        assert_eq!(
            inspect(
                OWNER,
                "macro_rules! bypass { () => { #[allow(unsafe_code)] fn f() {} } }"
            ),
            Err(format!(
                "{OWNER}: macro definitions cannot introduce unsafe lint overrides"
            ))
        );
        assert!(
            inspect(
                OWNER,
                "// #[allow(unsafe_code)]\nfn f() { let _ = \"unsafe_code\"; }"
            )
            .is_ok()
        );
    }

    #[test]
    fn generated_allowance_rejects_whitespace_changes_inside_reason() {
        let altered = ALLOWANCE.replace("capacity equal to length", "capacity  equal to length");
        assert_allowance_rejected(OWNER, &altered);
    }

    #[test]
    fn teltonika_allowance_is_exact_and_does_not_extend_to_sibling_modules() {
        assert_eq!(inspect(OWNERS[1], ALLOWANCE).unwrap(), 1);
        assert_allowance_rejected(OWNERS[1], &format!("mod nested {{ {ALLOWANCE} }}"));
        assert_allowance_rejected("packages/teltonika/src/decoder.rs", ALLOWANCE);
        let inline = ALLOWANCE.replace("mod bindings;", "mod bindings {}");
        assert_allowance_rejected(OWNERS[1], &inline);
        let sibling = ALLOWANCE.replace("mod bindings;", "mod sibling;");
        assert_allowance_rejected(OWNERS[1], &sibling);
        assert_allowance_rejected(
            OWNERS[1],
            "#[allow(unsafe_code, clippy::all)] mod bindings;",
        );
        assert_allowance_rejected(
            OWNERS[1],
            "#[allow(unsafe_code, clippy::same_length_and_capacity)] mod bindings { unsafe fn bypass() {} }",
        );
    }
    #[test]
    fn gateway_allowance_is_limited_to_the_generated_module() {
        let owner = "packages/mqtt-gateway/src/component.rs";
        assert_eq!(inspect(owner, ALLOWANCE).unwrap(), 1);
        assert_allowance_rejected("packages/mqtt-gateway/src/lib.rs", ALLOWANCE);
        assert_allowance_rejected(owner, &ALLOWANCE.replace("mod bindings;", "mod decoder;"));
        assert_allowance_rejected(owner, &format!("mod nested {{ {ALLOWANCE} }}"));
    }

    #[test]
    fn canrover_allowance_is_limited_to_the_generated_module() {
        let owner = "crates/canrover/src/component.rs";
        assert_eq!(inspect(owner, ALLOWANCE).unwrap(), 1);
        for module in ["lib", "host", "cbor", "boot"] {
            assert_allowance_rejected(&format!("crates/canrover/src/{module}.rs"), ALLOWANCE);
        }
        assert_allowance_rejected(owner, &ALLOWANCE.replace("mod bindings;", "mod boot;"));
        assert_allowance_rejected(owner, &format!("mod nested {{ {ALLOWANCE} }}"));
        assert_allowance_rejected(
            owner,
            &ALLOWANCE.replace("mod bindings;", "mod bindings {}"),
        );
    }

    #[test]
    fn record_world_is_restricted_to_its_generated_module() {
        assert_eq!(
            inspect("packages/fleetiq-tcp/src/component.rs", ALLOWANCE).unwrap(),
            1
        );
        assert_allowance_rejected("packages/fleetiq-tcp/src/lib.rs", ALLOWANCE);
        assert!(matches_glue(RECORD_BINDINGS, RECORD_GLUE));
        assert!(!matches_glue(RECORD_BINDINGS, GLUE));
        assert!(!matches_glue(GENERATED[0], RECORD_GLUE));
        assert!(!matches_glue(
            RECORD_BINDINGS,
            &format!("{RECORD_GLUE} fn extra() {{}}")
        ));
    }

    #[test]
    fn generated_boundary_rejects_handwritten_code() {
        assert_eq!(compact(GLUE), compact(&format!("  {GLUE}\n")));
        assert_ne!(
            compact(GLUE),
            compact(&format!("{GLUE} unsafe fn bypass() {{}}"))
        );
    }
}

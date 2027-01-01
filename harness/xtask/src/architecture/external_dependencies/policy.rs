use super::{DependencyClass, DependencyEdge};

/// Ownership is explicit even when a package has no external dependencies.
/// Keeping kinds separate prevents a test utility becoming a production adapter
/// through a manifest edit. Versions and features belong to dependency review.
#[derive(Clone, Copy)]
pub(super) struct ExternalPackagePolicy {
    pub(super) name: &'static str,
    pub(super) normal: &'static [&'static str],
    pub(super) development: &'static [&'static str],
    pub(super) build: &'static [&'static str],
}

impl ExternalPackagePolicy {
    pub(super) fn dependencies(&self) -> impl Iterator<Item = DependencyEdge> + '_ {
        [
            (DependencyClass::Normal, self.normal),
            (DependencyClass::Development, self.development),
            (DependencyClass::Build, self.build),
        ]
        .into_iter()
        .flat_map(move |(class, dependencies)| {
            dependencies
                .iter()
                .map(move |dependency| DependencyEdge::new(self.name, *dependency, class))
        })
    }
}

const NONE: &[&str] = &[];

// Domain bigdecimal supplies exact value arithmetic without database access.
// Inner application/policy Tokio approvals support async tests only; SQLx and
// Wasmtime stay with their adapters and concrete server composition. There are
// no production infrastructure approvals for domain, contract, or policy crates.
pub(super) const PACKAGE_POLICIES: &[ExternalPackagePolicy] = &[
    ExternalPackagePolicy {
        name: "fleetiq-postgres-test-support",
        normal: &["sqlx", "tokio"],
        development: NONE,
        build: NONE,
    },
    ExternalPackagePolicy {
        name: "fleetiq-test-support",
        normal: &["hegeltest"],
        development: &[],
        build: &[],
    },
    ExternalPackagePolicy {
        name: "fleetiq-archive",
        normal: &[
            "bytes",
            "parquet",
            "sha2",
            "object_store",
            "reqwest",
            "async-trait",
            "http-body-util",
            "url",
            "tokio",
        ],
        development: &["tokio"],
        build: NONE,
    },
    ExternalPackagePolicy {
        name: "fleetiq-teltonika",
        normal: &["wit-bindgen"],
        development: NONE,
        build: NONE,
    },
    ExternalPackagePolicy {
        name: "fleetiq-tcp",
        normal: &["wit-bindgen"],
        development: NONE,
        build: NONE,
    },
    ExternalPackagePolicy {
        name: "fleetiq-mqtt",
        normal: &["getrandom", "rumqttc-v5-next", "tokio"],
        development: &["flume", "hegeltest", "rcgen", "tokio", "tokio-rustls"],
        build: NONE,
    },
    ExternalPackagePolicy {
        name: "fleetiq-mqtt-gateway",
        normal: &["wit-bindgen"],
        development: NONE,
        build: NONE,
    },
    ExternalPackagePolicy {
        name: "fleetiq-canrover",
        normal: &["wit-bindgen", "sha2"],
        development: &["hegeltest"],
        build: NONE,
    },
    ExternalPackagePolicy {
        name: "fleetiq-custom-protocol-example",
        normal: &["wit-bindgen"],
        development: NONE,
        build: NONE,
    },
    ExternalPackagePolicy {
        name: "fleetiq-access",
        normal: NONE,
        development: &["tokio"],
        build: NONE,
    },
    ExternalPackagePolicy {
        name: "fleetiq-analytics",
        normal: &["bigdecimal"],
        development: &["hegeltest"],
        build: NONE,
    },
    ExternalPackagePolicy {
        name: "fleetiq-domain",
        normal: &["bigdecimal"],
        development: &["hegeltest"],
        build: NONE,
    },
    ExternalPackagePolicy {
        name: "fleetiq-history",
        normal: &["bigdecimal"],
        development: &["hegeltest", "tokio"],
        build: NONE,
    },
    ExternalPackagePolicy {
        name: "fleetiq-identity",
        normal: NONE,
        development: &["tokio"],
        build: NONE,
    },
    ExternalPackagePolicy {
        name: "fleetiq-ingestion",
        normal: &["sha2"],
        development: &["hegeltest", "tokio"],
        build: NONE,
    },
    ExternalPackagePolicy {
        name: "fleetiq-projection",
        normal: NONE,
        development: &["hegeltest"],
        build: NONE,
    },
    ExternalPackagePolicy {
        name: "fleetiq-live",
        normal: NONE,
        development: &["hegeltest"],
        build: NONE,
    },
    ExternalPackagePolicy {
        name: "fleetiq-metadata",
        normal: NONE,
        development: &["tokio"],
        build: NONE,
    },
    ExternalPackagePolicy {
        name: "fleetiq-postgres",
        normal: &["serde_json", "bigdecimal", "indoc", "sqlx"],
        development: &["tokio"],
        build: NONE,
    },
    ExternalPackagePolicy {
        name: "fleetiq-protocol-host",
        normal: NONE,
        development: &["hegeltest"],
        build: NONE,
    },
    ExternalPackagePolicy {
        name: "fleetiq-protocol-sdk",
        normal: &["serde", "sha2"],
        development: &["serde_json"],
        build: NONE,
    },
    ExternalPackagePolicy {
        name: "fleetiq-protocol-wasm",
        normal: &["rlimit", "serde_json", "sha2", "wasmtime"],
        development: &["wat", "wit-component", "wit-parser"],
        build: NONE,
    },
    ExternalPackagePolicy {
        name: "fleetiq-semantics",
        normal: NONE,
        development: &["tokio"],
        build: NONE,
    },
    ExternalPackagePolicy {
        name: "fleetiq-server",
        normal: &[
            "axum",
            "cookie",
            "futures-util",
            "getrandom",
            "openidconnect",
            "reqwest",
            "ring",
            "serde",
            "serde_json",
            "sha2",
            "sqlx",
            "subtle",
            "time",
            "tokio",
            "tokio-rustls",
            "url",
        ],
        development: &[
            "indoc",
            "jsonschema",
            "object_store",
            "rcgen",
            "tokio",
            "tower",
        ],
        build: NONE,
    },
    ExternalPackagePolicy {
        name: "fleetiq-telemetry",
        normal: NONE,
        development: &["bigdecimal", "hegeltest"],
        build: NONE,
    },
    ExternalPackagePolicy {
        name: "fleetiq-xtask",
        normal: &[
            "cargo_metadata",
            "indoc",
            "percent-encoding",
            "proc-macro2",
            "pulldown-cmark",
            "regex",
            "rustix",
            "serde",
            "serde_json",
            "sha2",
            "signal-hook",
            "syn",
            "time",
            "toml",
            "yaml-rust2",
        ],
        development: &["rumqttc-v5-next", "tokio"],
        build: NONE,
    },
];

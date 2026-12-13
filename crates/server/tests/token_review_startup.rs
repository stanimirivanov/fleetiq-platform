//! Exercise listener authentication through the production process environment.
use sqlx::{ConnectOptions, PgPool};
use std::{error::Error, time::Duration};
use tokio::{process::Command, time::timeout};

const TOKEN_REVIEW_CA_BUNDLE: &str = "FLEETIQ_KUBERNETES_TOKEN_REVIEW_CA_BUNDLE";
const TOKEN_REVIEW_SETTINGS: [(&str, &str); 6] = [
    (
        "FLEETIQ_KUBERNETES_TOKEN_REVIEW_API_ORIGIN",
        "https://reviewed-cluster.example",
    ),
    (TOKEN_REVIEW_CA_BUNDLE, "/unused/cluster-ca.pem"),
    (
        "FLEETIQ_KUBERNETES_TOKEN_REVIEW_REVIEWER_TOKEN_FILE",
        "/unused/reviewer",
    ),
    (
        "FLEETIQ_KUBERNETES_TOKEN_REVIEW_IDENTITY_AUTHORITY",
        "reviewed-cluster",
    ),
    (
        "FLEETIQ_KUBERNETES_TOKEN_REVIEW_SERVICE_ACCOUNT_UID",
        "2c919ee1-9e97-4f4a-a134-40f473340268",
    ),
    (
        "FLEETIQ_KUBERNETES_TOKEN_REVIEW_AUDIENCE",
        "fleetiq-fenced-observer",
    ),
];

const BEARER_SETTINGS: [(&str, &str); 3] = [
    (
        "FLEETIQ_HTTP_BEARER_TOKEN",
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    ),
    ("FLEETIQ_HTTP_IDENTITY_AUTHORITY", "workload"),
    ("FLEETIQ_HTTP_IDENTITY_SUBJECT", "observer"),
];
const BROWSER_SETTINGS: [(&str, &str); 5] = [
    ("FLEETIQ_BROWSER_ORIGIN", "https://fleet.example"),
    ("FLEETIQ_OIDC_ISSUER", "https://identity.example"),
    ("FLEETIQ_OIDC_CLIENT_ID", "fleet"),
    ("FLEETIQ_OIDC_CLIENT_SECRET", "synthetic-oidc-secret"),
    ("FLEETIQ_OIDC_IDENTITY_AUTHORITY", "operators"),
];
const BROWSER_CA_BUNDLE: &str = "FLEETIQ_OIDC_ADDITIONAL_CA_BUNDLE";
const AMBIGUOUS: &str = "protected HTTP authentication modes are mutually exclusive";

fn server_process(database_url: &str) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_fleetiq-server"));
    command
        .args(["serve", "--check-schema"])
        .env_clear()
        .env("DATABASE_URL", database_url)
        .env("FLEETIQ_BIND_ADDRESS", "127.0.0.1:0")
        .kill_on_drop(true);
    command
}

async fn startup_error(mut command: Command) -> Result<String, Box<dyn Error>> {
    let output = timeout(Duration::from_secs(10), command.output()).await??;
    assert_eq!(output.status.code(), Some(1));
    Ok(String::from_utf8(output.stderr)?.trim().to_owned())
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn complete_environment_selects_token_review_at_startup(
    pool: PgPool,
) -> Result<(), Box<dyn Error>> {
    let database_url = pool.connect_options().to_url_lossy();
    let mut command = server_process(database_url.as_str());
    command.envs(TOKEN_REVIEW_SETTINGS);
    // A directory is a valid absolute configuration value but cannot be a CA file.
    command.env(TOKEN_REVIEW_CA_BUNDLE, std::env::current_dir()?);
    assert_eq!(
        startup_error(command).await?,
        "Kubernetes TokenReview trust could not be initialized"
    );
    Ok(())
}

#[tokio::test]
async fn each_mode_requires_every_environment_setting() -> Result<(), Box<dyn Error>> {
    for (settings, expected) in [
        (
            BEARER_SETTINGS.as_slice(),
            "HTTP bearer token, identity authority, and subject must be configured together",
        ),
        (
            BROWSER_SETTINGS.as_slice(),
            "browser origin, OIDC issuer, client ID, client secret, and authority must be configured together",
        ),
        (
            TOKEN_REVIEW_SETTINGS.as_slice(),
            "Kubernetes TokenReview settings must be configured together",
        ),
    ] {
        for (name, _) in settings {
            let mut command = server_process("unused");
            command.envs(settings.iter().copied()).env_remove(name);
            assert_eq!(startup_error(command).await?, expected, "missing {name}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn complete_modes_are_pairwise_exclusive() -> Result<(), Box<dyn Error>> {
    for (first, second) in [
        (BEARER_SETTINGS.as_slice(), BROWSER_SETTINGS.as_slice()),
        (BEARER_SETTINGS.as_slice(), TOKEN_REVIEW_SETTINGS.as_slice()),
        (
            BROWSER_SETTINGS.as_slice(),
            TOKEN_REVIEW_SETTINGS.as_slice(),
        ),
    ] {
        let mut command = server_process("unused");
        command.envs(first.iter().copied().chain(second.iter().copied()));
        assert_eq!(startup_error(command).await?, AMBIGUOUS);
    }
    Ok(())
}

#[tokio::test]
async fn validation_order_is_preserved_when_multiple_settings_are_invalid()
-> Result<(), Box<dyn Error>> {
    let mut command = server_process("unused");
    command
        .envs(BEARER_SETTINGS)
        .envs(BROWSER_SETTINGS)
        .env("FLEETIQ_HTTP_BEARER_TOKEN", "invalid")
        .env("FLEETIQ_BROWSER_ORIGIN", "invalid");
    assert_eq!(
        startup_error(command).await?,
        "HTTP bearer token must be 64 hexadecimal characters"
    );

    let mut command = server_process("unused");
    command
        .envs(BEARER_SETTINGS)
        .envs(BROWSER_SETTINGS)
        .env("FLEETIQ_BROWSER_ORIGIN", "invalid");
    assert_eq!(
        startup_error(command).await?,
        "browser public origin must be an HTTPS origin"
    );

    let mut command = server_process("unused");
    command
        .envs(BEARER_SETTINGS)
        .envs(BROWSER_SETTINGS)
        .env(BROWSER_CA_BUNDLE, "");
    assert_eq!(startup_error(command).await?, AMBIGUOUS);

    let mut command = server_process("unused");
    command
        .envs(BROWSER_SETTINGS)
        .envs(TOKEN_REVIEW_SETTINGS)
        .env(BROWSER_CA_BUNDLE, "");
    assert_eq!(
        startup_error(command).await?,
        "OIDC additional CA bundle path is invalid"
    );

    let mut command = server_process("unused");
    command
        .envs(BEARER_SETTINGS)
        .envs(TOKEN_REVIEW_SETTINGS)
        .env(TOKEN_REVIEW_CA_BUNDLE, "relative");
    assert_eq!(startup_error(command).await?, AMBIGUOUS);

    let mut command = server_process("unused");
    command
        .envs(TOKEN_REVIEW_SETTINGS)
        .env(TOKEN_REVIEW_CA_BUNDLE, "relative");
    assert_eq!(
        startup_error(command).await?,
        "Kubernetes TokenReview configuration is invalid"
    );
    Ok(())
}

#[tokio::test]
async fn oidc_ca_bundle_requires_browser_mode() -> Result<(), Box<dyn Error>> {
    for settings in [
        [].as_slice(),
        BEARER_SETTINGS.as_slice(),
        TOKEN_REVIEW_SETTINGS.as_slice(),
    ] {
        let mut command = server_process("unused");
        command
            .envs(settings.iter().copied())
            .env(BROWSER_CA_BUNDLE, "/unused/provider-ca.pem");
        assert_eq!(
            startup_error(command).await?,
            "browser origin, OIDC issuer, client ID, client secret, and authority must be configured together"
        );
    }
    Ok(())
}

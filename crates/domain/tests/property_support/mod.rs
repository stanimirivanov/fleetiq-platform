use hegel::{Backend, NondeterminismStrictness, Phase, Settings};

pub(super) fn settings() -> Settings {
    let exploration = std::env::var_os("FLEETIQ_HEGEL_SEED");
    let (seed, cases) = match &exploration {
        None => (652, 128),
        Some(value) => {
            let raw = value.to_str().unwrap_or_default();
            let seed = raw.parse::<u32>().unwrap_or_default();
            assert!(
                seed > 0 && seed.to_string() == raw,
                "invalid exploration seed"
            );
            (u64::from(seed), 256)
        }
    };
    let settings = Settings::new()
        .test_cases(cases)
        .seed(Some(seed))
        .backend(Backend::Default)
        .database(None)
        .phases([Phase::Generate, Phase::Target, Phase::Shrink])
        .nondeterminism_strictness(NondeterminismStrictness::Error)
        .print_blob(true);
    if exploration.is_some() {
        // The pinned runner exposes resolved options through Debug, before generation.
        eprintln!("Hegel exploration {settings:?}");
    }
    settings
}

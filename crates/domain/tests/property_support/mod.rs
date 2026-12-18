use hegel::{Backend, NondeterminismStrictness, Phase, Settings};

pub(super) fn settings() -> Settings {
    Settings::new()
        .test_cases(128)
        .seed(Some(652))
        .backend(Backend::Default)
        .database(None)
        .phases([Phase::Generate, Phase::Target, Phase::Shrink])
        .nondeterminism_strictness(NondeterminismStrictness::Error)
        .print_blob(true)
}

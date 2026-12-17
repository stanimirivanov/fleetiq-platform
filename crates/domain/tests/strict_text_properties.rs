//! Generated checks of the public strict domain text contracts.

use fleetiq_domain::{
    AssetError, AssetId, AssetName, DefinitionName, DefinitionNameError, DeviceEndpointName,
    DeviceEndpointNameError, IdentifierError, TenantId,
};
use hegel::{
    Backend, NondeterminismStrictness, Phase, TestCase, generators as gs,
    generators::Generator as _, tuples,
};

// The tag is assigned when an input is constructed. Valid text carries its
// length by construction; the oracle never trims, scans, or counts the input.
#[derive(Clone, Copy, Debug)]
enum TextClass {
    Empty,
    SurroundingWhitespace,
    ControlCharacter,
    Plain(usize),
}

#[derive(Clone, Debug)]
struct Input {
    text: String,
    class: TextClass,
}

impl Input {
    fn new(text: impl Into<String>, class: TextClass) -> Self {
        Self {
            text: text.into(),
            class,
        }
    }
}

fn generated_inputs(
    (fragment, whitespace, control, extra_length): (Vec<char>, char, char, usize),
) -> Vec<Input> {
    use TextClass::{ControlCharacter, Empty, Plain, SurroundingWhitespace};

    // Every generated case tests both sides of both public scalar limits. The
    // fixed prefix guarantees combining, multibyte and supplementary scalars;
    // Hegel varies the remaining characters and an additional scalar count.
    let body = |scalars| {
        ['e', '\u{301}', '界', '💡']
            .into_iter()
            .chain(fragment.iter().copied())
            .cycle()
            .take(scalars)
            .collect::<String>()
    };
    let short = body(8);
    let long = body(201);
    let mut cases = vec![
        Input::new("", Empty),
        Input::new(whitespace.to_string(), Empty),
        Input::new(format!("\t{whitespace}").repeat(101), Empty),
        Input::new(format!("{whitespace}{short}"), SurroundingWhitespace),
        Input::new(format!("{short}{whitespace}"), SurroundingWhitespace),
        Input::new(
            format!("{whitespace}{long}{control}X"),
            SurroundingWhitespace,
        ),
        Input::new(
            format!("{long}{control}X{whitespace}"),
            SurroundingWhitespace,
        ),
        Input::new(format!("{short}{control}X"), ControlCharacter),
        Input::new(format!("{long}{control}X"), ControlCharacter),
        Input::new(format!("{short} {short}"), Plain(17)),
        Input::new(format!("{short}\u{2003}{short}"), Plain(17)),
    ];
    cases.extend(
        [1, 2, 127, 128, 129, 165, 199, 200, 201, 269, extra_length]
            .into_iter()
            .map(|scalars| Input::new(body(scalars), Plain(scalars))),
    );
    cases
}

// Exact inputs formerly repeated in individual identifier/name unit tests.
// This Hegel explicit case executes before the generated cases, independently
// of the seed, so consolidation cannot discard any original assertion.
fn original_examples() -> Vec<Input> {
    use TextClass::{ControlCharacter, Empty, Plain, SurroundingWhitespace};

    [
        ("asset:machine/primary", Plain(21)),
        ("", Empty),
        ("   ", Empty),
        (" asset-1", SurroundingWhitespace),
        ("asset-1 ", SurroundingWhitespace),
        ("asset\n1", ControlCharacter),
        (" Machine", SurroundingWhitespace),
        ("Machine\nA", ControlCharacter),
        ("Primary CAN interface", Plain(21)),
        (" Primary CAN interface", SurroundingWhitespace),
        ("CAN\ninterface", ControlCharacter),
        (" Temperature", SurroundingWhitespace),
        ("Temperature\nreading", ControlCharacter),
    ]
    .into_iter()
    .map(|(text, class)| Input::new(text, class))
    .collect()
}

// Assert each public text accessor on success and the complete typed error on
// rejection. Each constructor/FromStr call remains explicit at the test seam.
macro_rules! assert_preserved_text {
    ($result:expr, $expected:expr, $text:expr) => {{
        let actual = $result.map(|value| {
            assert_eq!(value.as_str(), $text);
            let borrowed: &str = value.as_ref();
            assert_eq!(borrowed, $text);
            assert_eq!(value.to_string(), $text);
            value.into_inner()
        });
        assert_eq!(actual, $expected, "input: {:?}", $text);
    }};
}

fn check_identifier(input: &Input) {
    use TextClass::{ControlCharacter, Empty, Plain, SurroundingWhitespace};

    let text = input.text.as_str();
    let expected = match input.class {
        Empty => Err(IdentifierError::Empty),
        SurroundingWhitespace => Err(IdentifierError::SurroundingWhitespace),
        ControlCharacter => Err(IdentifierError::ControlCharacter),
        Plain(actual) if actual > 128 => Err(IdentifierError::TooLong {
            maximum: 128,
            actual,
        }),
        Plain(_) => Ok(text.to_owned()),
    };
    assert_preserved_text!(AssetId::new(text), expected, text);
    assert_preserved_text!(text.parse::<AssetId>(), expected, text);
    assert_preserved_text!(TenantId::new(text), expected, text);
    assert_preserved_text!(text.parse::<TenantId>(), expected, text);
}

fn check_names(input: &Input) {
    use TextClass::{ControlCharacter, Empty, Plain, SurroundingWhitespace};

    let text = input.text.as_str();
    let expected = match input.class {
        Empty => Err(AssetError::EmptyName),
        SurroundingWhitespace => Err(AssetError::NameHasSurroundingWhitespace),
        ControlCharacter => Err(AssetError::NameContainsControlCharacter),
        Plain(actual) if actual > 200 => Err(AssetError::NameTooLong {
            maximum: 200,
            actual,
        }),
        Plain(_) => Ok(text.to_owned()),
    };
    assert_preserved_text!(AssetName::new(text), expected, text);

    let expected = match input.class {
        Empty => Err(DeviceEndpointNameError::Empty),
        SurroundingWhitespace => Err(DeviceEndpointNameError::SurroundingWhitespace),
        ControlCharacter => Err(DeviceEndpointNameError::ControlCharacter),
        Plain(actual) if actual > 200 => Err(DeviceEndpointNameError::TooLong {
            maximum: 200,
            actual,
        }),
        Plain(_) => Ok(text.to_owned()),
    };
    assert_preserved_text!(DeviceEndpointName::new(text), expected, text);

    let expected = match input.class {
        Empty => Err(DefinitionNameError::Empty),
        SurroundingWhitespace => Err(DefinitionNameError::SurroundingWhitespace),
        ControlCharacter => Err(DefinitionNameError::ControlCharacter),
        Plain(actual) if actual > 200 => Err(DefinitionNameError::TooLong {
            maximum: 200,
            actual,
        }),
        Plain(_) => Ok(text.to_owned()),
    };
    assert_preserved_text!(DefinitionName::new(text), expected, text);
}

#[hegel::test(
    test_cases = 64,
    seed = Some(652),
    backend = Backend::Default,
    database = None,
    phases = [Phase::Explicit, Phase::Generate, Phase::Target, Phase::Shrink],
    nondeterminism_strictness = NondeterminismStrictness::Error,
    print_blob = true,
)]
#[hegel::explicit_test_case(cases = original_examples())]
fn strict_domain_text_matches_its_class(tc: TestCase) {
    let cases = tc.draw(
        tuples!(
            gs::vecs(gs::sampled_from(vec!['x', 'é', 'λ', '界', '\u{301}', '💡']))
                .min_size(1)
                .max_size(8),
            gs::sampled_from(vec![' ', '\t', '\n', '\u{a0}', '\u{2003}', '\u{3000}']),
            gs::sampled_from(vec!['\0', '\n', '\t', '\u{7f}', '\u{85}', '\u{9f}']),
            gs::integers::<usize>().min_value(1).max_value(270),
        )
        .map(generated_inputs),
    );
    for input in cases {
        tc.event(match input.class {
            TextClass::Empty => "empty",
            TextClass::SurroundingWhitespace => "surrounding whitespace",
            TextClass::ControlCharacter => "control character",
            TextClass::Plain(1..=128) => "accepted by identifiers and names",
            TextClass::Plain(129..=200) => "accepted only by names",
            TextClass::Plain(_) => "over both limits",
        });
        check_identifier(&input);
        check_names(&input);
    }
}

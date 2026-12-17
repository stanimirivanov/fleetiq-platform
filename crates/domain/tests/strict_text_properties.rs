//! Public strict-text laws. The expected text always comes from the generator,
//! even when two public entry points share a validator.

use fleetiq_domain::{
    AssetError, AssetId, AssetName, DefinitionName, DefinitionNameError, DeviceEndpointName,
    DeviceEndpointNameError, IdentifierError, TenantId,
};
use hegel::{Backend, NondeterminismStrictness, Phase, Settings, TestCase, generators as gs};

fn settings() -> Settings {
    Settings::new()
        .test_cases(128)
        .seed(Some(652))
        .backend(Backend::Default)
        .database(None)
        .phases([Phase::Generate, Phase::Target, Phase::Shrink])
        .nondeterminism_strictness(NondeterminismStrictness::Error)
        .print_blob(true)
}

// Check every representation before consuming the value. Rejections compare
// the full typed error, including both scalar counts where applicable.
macro_rules! check_text {
    ($result:expr, $expected:expr, $text:expr) => {{
        let actual = $result.map(|value| {
            assert_eq!(value.as_str(), $text);
            let borrowed: &str = value.as_ref();
            assert_eq!(borrowed, $text);
            assert_eq!(value.to_string(), $text);
            assert_eq!(value.into_inner(), $text);
        });
        assert_eq!(&actual, $expected, "{} on {:?}", stringify!($result), $text);
    }};
}

fn identifiers(text: &str, expected: &Result<(), IdentifierError>) {
    check_text!(AssetId::new(text.to_owned()), expected, text);
    check_text!(text.parse::<AssetId>(), expected, text);
    check_text!(TenantId::new(text.to_owned()), expected, text);
    check_text!(text.parse::<TenantId>(), expected, text);
}

fn names(
    text: &str,
    asset: &Result<(), AssetError>,
    endpoint: &Result<(), DeviceEndpointNameError>,
    definition: &Result<(), DefinitionNameError>,
) {
    check_text!(AssetName::new(text.to_owned()), asset, text);
    check_text!(DeviceEndpointName::new(text.to_owned()), endpoint, text);
    check_text!(DefinitionName::new(text.to_owned()), definition, text);
}

fn preserved(text: &str) {
    identifiers(text, &Ok(()));
    names(text, &Ok(()), &Ok(()), &Ok(()));
    let asset = AssetId::new(text).and_then(|id| id.to_string().parse::<AssetId>());
    let tenant = TenantId::new(text).and_then(|id| id.to_string().parse::<TenantId>());
    check_text!(asset, &Ok(()), text);
    check_text!(tenant, &Ok(()), text);
}

fn fragment(tc: &TestCase) -> String {
    // Bias towards punctuation and decomposed accents while still exploring
    // Unicode outside a curated alphabet. Exclude controls and separators.
    if tc.draw(gs::booleans()) {
        tc.draw(gs::sampled_from(vec!["0", ":/", "e\u{301}", "💡"]))
            .to_owned()
    } else {
        tc.draw(
            gs::text()
                .exclude_categories(&["Cc", "Zs", "Zl", "Zp"])
                .min_size(1)
                .max_size(12),
        )
    }
}

/// Join two independently generated Unicode fragments with 0–8 ASCII spaces.
/// Every accessor and both display/parse round trips must preserve the input.
/// This exposes normalization even if both identifier APIs agree on it. For
/// example, parsing "0  0" must leave both spaces between the digits.
#[hegel::test(settings())]
fn valid_text_survives_construction_display_and_parsing(tc: TestCase) {
    let left = fragment(&tc);
    let right = fragment(&tc);
    let spaces = tc.draw(gs::integers::<usize>().max_value(8));
    tc.event(format!("interior spaces = {spaces}"));
    preserved(&format!("{left}{}{right}", " ".repeat(spaces)));
}

// These are the published limits. The generator supplies the scalar count
// independently of the encoded text and the production constants.
fn check_length(text: &str, actual: usize) {
    if actual <= 128 {
        identifiers(text, &Ok(()));
    } else {
        identifiers(
            text,
            &Err(IdentifierError::TooLong {
                maximum: 128,
                actual,
            }),
        );
    }
    if actual <= 200 {
        names(text, &Ok(()), &Ok(()), &Ok(()));
    } else {
        names(
            text,
            &Err(AssetError::NameTooLong {
                maximum: 200,
                actual,
            }),
            &Err(DeviceEndpointNameError::TooLong {
                maximum: 200,
                actual,
            }),
            &Err(DefinitionNameError::TooLong {
                maximum: 200,
                actual,
            }),
        );
    }
}

/// Replace the final ASCII scalar of a known-length body with a wider scalar,
/// then append one ASCII scalar. Check both lengths against the two contracts.
/// A combining mark can join the preceding grapheme and a supplementary scalar
/// takes two UTF-16 units. Each still counts once. For example, 127 'a's and
/// '💡' fit an identifier. One more 'a' yields TooLong(128, 129) only for IDs.
#[hegel::test(settings())]
fn limits_count_unicode_scalars_across_width_changes(tc: TestCase) {
    let count = if tc.draw(gs::booleans()) {
        tc.draw(gs::sampled_from(vec![127, 128, 129, 165, 199, 200, 201]))
    } else {
        tc.draw(gs::integers::<usize>().min_value(1).max_value(269))
    };
    let wide = tc.draw(gs::sampled_from(vec!['é', '\u{301}', '界', '💡']));
    tc.event(format!(
        "replacement = {wide:?} ({} bytes)",
        wide.len_utf8()
    ));
    tc.event(match count {
        1..=126 => "below both limits",
        127 => "one below identifier limit",
        128 => "at identifier limit",
        129..=198 => "names only",
        199 => "one below name limit",
        200 => "at name limit",
        _ => "over both limits",
    });
    let mut text = "a".repeat(count - 1);
    text.push(wide);
    check_length(&text, count);
    text.push('a');
    check_length(&text, count + 1);
}

fn control_error(text: &str) {
    identifiers(text, &Err(IdentifierError::ControlCharacter));
    names(
        text,
        &Err(AssetError::NameContainsControlCharacter),
        &Err(DeviceEndpointNameError::ControlCharacter),
        &Err(DefinitionNameError::ControlCharacter),
    );
}

fn non_whitespace_control(tc: &TestCase) -> char {
    // Exclude TAB through CR and NEXT LINE. Those have competing whitespace
    // semantics exercised separately below.
    tc.draw(gs::sampled_from(
        ('\0'..='\u{8}')
            .chain('\u{e}'..='\u{1f}')
            .chain('\u{7f}'..='\u{84}')
            .chain('\u{86}'..='\u{9f}')
            .collect::<Vec<_>>(),
    ))
}

/// Draw a non-whitespace control and vary its position independently of body
/// length. A lone control, either endpoint and every interior position must
/// produce the control error, even above both limits. For example, "\u{7f}0"
/// exposes a scan that accidentally skips the first scalar.
#[hegel::test(settings())]
fn non_whitespace_controls_are_rejected_at_every_position(tc: TestCase) {
    let control = non_whitespace_control(&tc);
    let length = tc.draw(gs::sampled_from(vec![0, 1, 2, 8, 128, 200, 201]));
    let index = tc.draw(gs::integers::<usize>().max_value(length));
    tc.event(match (index, length) {
        (_, 0) => "control alone",
        (0, _) => "first",
        (i, n) if i == n => "last",
        _ => "interior",
    });
    tc.event(match control {
        '\u{7f}' => "DEL",
        '\0'..='\u{1f}' => "C0",
        _ => "C1",
    });
    if length >= 200 {
        tc.event("control over both limits");
    }
    let mut text = "0".repeat(length);
    text.insert(index, control);
    control_error(&text);
}

fn whitespace(tc: &TestCase) -> (char, bool) {
    let is_control = tc.draw(gs::booleans());
    let scalar = if is_control {
        tc.draw(gs::sampled_from(vec![
            '\t', '\n', '\u{b}', '\u{c}', '\r', '\u{85}',
        ]))
    } else {
        tc.draw(gs::sampled_from(vec![
            ' ', '\u{a0}', '\u{2003}', '\u{2028}', '\u{3000}',
        ]))
    };
    tc.event(if is_control {
        "whitespace control"
    } else {
        "ordinary whitespace"
    });
    if scalar == '\u{85}' {
        tc.event("NEXT LINE");
    }
    (scalar, is_control)
}

/// Repeat a whitespace scalar zero or more times, crossing both limits.
/// Every type must report empty before padding, controls or length. For
/// example, 201 copies of U+0085 are simultaneously whitespace, controls
/// and overlong, so checking any of those competing errors first would fail.
#[hegel::test(settings())]
fn blank_text_is_empty_even_when_overlong_or_made_of_controls(tc: TestCase) {
    let (space, _) = whitespace(&tc);
    let length = tc.draw(gs::sampled_from(vec![0, 1, 3, 129, 201]));
    tc.event(format!("blank length = {length}"));
    let text = space.to_string().repeat(length);
    identifiers(&text, &Err(IdentifierError::Empty));
    names(
        &text,
        &Err(AssetError::EmptyName),
        &Err(DeviceEndpointNameError::Empty),
        &Err(DefinitionNameError::Empty),
    );
}

/// Pad one or both edges of a nonblank body, then move the same padding
/// inside. Edge whitespace wins over controls and length. Inside, controls
/// win over length and other spaces count normally. For example, "\u{85}aa"
/// has surrounding whitespace, "a\u{85}a" has a control and "a a" is valid.
/// This detects trimming, rejecting all spaces and checking length too soon.
#[hegel::test(settings())]
fn whitespace_placement_determines_error_precedence(tc: TestCase) {
    #[derive(Clone, Copy, Debug)]
    enum Edges {
        Left,
        Right,
        Both,
    }

    let (space, is_control) = whitespace(&tc);
    let length = tc.draw(gs::sampled_from(vec![2, 127, 128, 199, 200, 201]));
    let mut body = "a".repeat(length);
    let extra_control = tc.draw(gs::booleans());
    if extra_control {
        body.push(non_whitespace_control(&tc));
        tc.event("body contains a control");
    }
    let edges = tc.draw(gs::sampled_from(vec![
        Edges::Left,
        Edges::Right,
        Edges::Both,
    ]));
    let mut padded = body.clone();
    let padding = match edges {
        Edges::Left => {
            tc.event("left");
            padded.insert(0, space);
            1
        }
        Edges::Right => {
            tc.event("right");
            padded.push(space);
            1
        }
        Edges::Both => {
            tc.event("both");
            padded.insert(0, space);
            padded.push(space);
            2
        }
    };
    identifiers(&padded, &Err(IdentifierError::SurroundingWhitespace));
    names(
        &padded,
        &Err(AssetError::NameHasSurroundingWhitespace),
        &Err(DeviceEndpointNameError::SurroundingWhitespace),
        &Err(DefinitionNameError::SurroundingWhitespace),
    );

    body.insert_str(1, &space.to_string().repeat(padding));
    if is_control || extra_control {
        control_error(&body);
    } else {
        check_length(&body, length + padding);
    }
}

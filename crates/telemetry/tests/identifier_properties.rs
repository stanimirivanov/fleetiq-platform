//! Public laws for opaque telemetry identifiers, independent of domain validation.
#![cfg(test)]

use fleetiq_telemetry::{
    AcceptedMessageId, PipelineIdentifierError as Error, ProtocolPackageId, ProtocolPackageVersion,
};
use hegel::{TestCase, generators as gs};
use property_support::settings;

#[path = "../../domain/tests/property_support/mod.rs"]
mod property_support;

fn check(text: &str, expected: &Result<(), Error>) {
    macro_rules! observe {
        ($type:ty) => {
            for (entry, result) in [
                ("new", <$type>::new(text.to_owned())),
                ("parse", text.parse::<$type>()),
            ] {
                let actual = result.map(|value| {
                    assert_eq!(value.as_str(), text);
                    let borrowed: &str = value.as_ref();
                    assert_eq!(borrowed, text);
                    let displayed = value.to_string();
                    assert_eq!(displayed, text);
                    assert_eq!(displayed.parse::<$type>().as_ref(), Ok(&value));
                    assert_eq!(value.into_inner(), text);
                });
                assert_eq!(
                    &actual,
                    expected,
                    "{} {entry} on {text:?}",
                    stringify!($type)
                );
                if let Err(error) = actual {
                    assert!(
                        !error.to_string().is_empty(),
                        "missing diagnostic for {error:?}"
                    );
                }
            }
        };
    }

    observe!(AcceptedMessageId);
    observe!(ProtocolPackageId);
    observe!(ProtocolPackageVersion);
}

fn fragment(tc: &TestCase) -> String {
    if tc.draw(gs::booleans()) {
        tc.draw(gs::sampled_from(vec![
            "0", "é", "e\u{301}", "界", "💡", "V:/+",
        ]))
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

/// Join two short nonblank fragments with up to eight spaces. Both entry
/// points and every representation must preserve the original, even for
/// opaque versions. For example, "e\u{301}  V:/+" must neither compose the
/// accent nor collapse the spaces. Agreement between APIs could hide both.
#[hegel::test(settings())]
fn opaque_identifiers_preserve_spelling_and_interior_spaces(tc: TestCase) {
    let spaces = tc.draw(gs::integers::<usize>().max_value(8));
    tc.event(format!("interior spaces = {spaces}"));
    let text = format!("{}{}{}", fragment(&tc), " ".repeat(spaces), fragment(&tc));
    tc.note(&format!("original = {text:?}"));
    check(&text, &Ok(()));
}

/// Place a five-scalar block among individually counted padding scalars.
/// Check the original or the full `TooLong` error through both APIs. For
/// example, 123 'a's and "e\u{301}é界💡" fit exactly despite taking more
/// bytes and UTF-16 units. One more scalar must report 129, not 128 graphemes.
#[hegel::test(settings())]
fn mixed_width_limits_report_the_full_scalar_count(tc: TestCase) {
    let count = if tc.draw(gs::booleans()) {
        tc.draw(gs::sampled_from(vec![127, 128, 129]))
    } else {
        tc.draw(gs::integers::<usize>().min_value(130).max_value(300))
    };
    tc.event(match count {
        127 => "one below",
        128 => "at limit",
        129 => "one above",
        _ => "beyond 129",
    });
    let padding = tc.draw(gs::sampled_from(vec!["a", "ñ", "文", "🚀"]));
    let before = tc.draw(gs::integers::<usize>().max_value(count - 5));
    let text = format!(
        "{}e\u{301}é界💡{}",
        padding.repeat(before),
        padding.repeat(count - 5 - before),
    );
    let expected = if count <= 128 {
        Ok(())
    } else {
        Err(Error::TooLong {
            maximum: 128,
            actual: count,
        })
    };
    check(&text, &expected);
}

#[derive(Clone, Copy, Debug)]
enum Whitespace {
    Separator(char),
    Control(char),
}

fn whitespace(tc: &TestCase) -> Whitespace {
    if tc.draw(gs::booleans()) {
        tc.event("whitespace control");
        Whitespace::Control(tc.draw(gs::sampled_from(vec![
            '\t', '\n', '\r', '\u{b}', '\u{c}', '\u{85}',
        ])))
    } else {
        tc.event("separator");
        Whitespace::Separator(tc.draw(gs::sampled_from(vec![
            ' ', '\u{a0}', '\u{2003}', '\u{2028}', '\u{3000}',
        ])))
    }
}

/// Repeat a known whitespace scalar, including zero copies. Construction
/// and parsing must report `Empty` even for 129 copies of NEXT LINE (U+0085),
/// where checking padding, controls or length first would change the error.
#[hegel::test(settings())]
fn empty_and_blank_identifiers_take_priority_over_all_other_errors(tc: TestCase) {
    let (Whitespace::Control(space) | Whitespace::Separator(space)) = whitespace(&tc);
    let count = tc.draw(gs::sampled_from(vec![0, 1, 3, 128, 129, 200]));
    tc.event(format!("blank length = {count}"));
    check(&space.to_string().repeat(count), &Err(Error::Empty));
}

/// Move the same scalar from either edge into a nonblank body. The edge
/// always yields `SurroundingWhitespace`, even before length or control errors.
/// Inside, its construction tag determines the result for both APIs. For
/// example, "a\tb" is a control error but "ab\t" is a padding error, whereas
/// "a b" survives intact. This catches indiscriminate trimming and splitting.
#[hegel::test(settings())]
fn edge_whitespace_wins_but_interior_whitespace_depends_on_its_kind(tc: TestCase) {
    let count = tc.draw(gs::sampled_from(vec![1, 2, 126, 127, 128, 175]));
    let (space, interior) = match whitespace(&tc) {
        Whitespace::Control(c) => (c, Err(Error::ControlCharacter)),
        Whitespace::Separator(c) if count >= 127 => (
            c,
            Err(Error::TooLong {
                maximum: 128,
                actual: count + 2,
            }),
        ),
        Whitespace::Separator(c) => (c, Ok(())),
    };
    if count >= 127 {
        tc.event("overlong with whitespace");
    }
    let body = "a".repeat(count);
    check(
        &format!("{space}{body}b"),
        &Err(Error::SurroundingWhitespace),
    );
    check(
        &format!("{body}b{space}"),
        &Err(Error::SurroundingWhitespace),
    );
    check(&format!("{body}{space}b"), &interior);
}

/// Insert a non-whitespace control anywhere, including alone or beyond the
/// size limit. Both entry points must report `ControlCharacter` before length,
/// but adding separate padding must change the error. For example, 128 'a's
/// followed by U+009F exposes a truncated scan or an ASCII-only control check.
#[hegel::test(settings())]
fn non_whitespace_controls_at_any_position_outrank_length_but_not_padding(tc: TestCase) {
    // Omit TAB through CR and NEXT LINE, covered by the whitespace laws.
    let control = tc.draw(gs::sampled_from(
        ('\0'..='\u{8}')
            .chain('\u{e}'..='\u{1f}')
            .chain('\u{7f}'..='\u{84}')
            .chain('\u{86}'..='\u{9f}')
            .collect::<Vec<_>>(),
    ));
    let count = tc.draw(gs::sampled_from(vec![0, 1, 7, 127, 128, 200]));
    let index = tc.draw(gs::integers::<usize>().max_value(count));
    tc.event(if control.is_ascii() {
        "ASCII control"
    } else {
        "C1 control"
    });
    tc.event(match (index, count) {
        (_, 0) => "control alone",
        (0, _) => "leading control",
        (i, n) if i == n => "trailing control",
        _ => "interior control",
    });
    if index >= 128 {
        tc.event("control after scalar 128");
    }
    let mut text = "a".repeat(count);
    text.insert(index, control);
    check(&text, &Err(Error::ControlCharacter));
    check(
        &format!("{text}\u{2003}"),
        &Err(Error::SurroundingWhitespace),
    );
}

#[derive(Clone, Copy)]
pub(super) enum StrictTextError {
    Empty,
    SurroundingWhitespace,
    ControlCharacter,
    TooLong { maximum: usize, actual: usize },
}

pub(super) fn validate(value: &str, maximum: usize) -> Result<(), StrictTextError> {
    let actual = validated_scalar_count(value)?;
    if actual > maximum {
        return Err(StrictTextError::TooLong { maximum, actual });
    }

    Ok(())
}

pub(super) fn validated_scalar_count(value: &str) -> Result<usize, StrictTextError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(StrictTextError::Empty);
    }
    if trimmed != value {
        return Err(StrictTextError::SurroundingWhitespace);
    }
    if value.chars().any(char::is_control) {
        return Err(StrictTextError::ControlCharacter);
    }

    Ok(value.chars().count())
}

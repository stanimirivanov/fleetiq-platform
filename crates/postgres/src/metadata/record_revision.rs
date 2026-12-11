use bigdecimal::BigDecimal;
use fleetiq_domain::RecordRevision;

use crate::error::{PostgresRepositoryError, corrupt};

pub(super) fn parse_revision(
    field: &'static str,
    value: &BigDecimal,
) -> Result<RecordRevision, PostgresRepositoryError> {
    let value = value
        .to_string()
        .parse::<u64>()
        .map_err(|error| corrupt(field, error))?;
    RecordRevision::new(value).map_err(|error| corrupt(field, error))
}

#[cfg(test)]
mod tests {
    use bigdecimal::BigDecimal;

    use crate::error::PostgresRepositoryError;

    use super::parse_revision;

    #[test]
    fn stored_revisions_preserve_the_positive_u64_range() {
        const FIELD: &str = "test.revision";

        for expected in [1, u64::MAX] {
            let revision = parse_revision(FIELD, &BigDecimal::from(expected))
                .expect("positive u64 should remain representable");
            assert_eq!(revision.get(), expected);
        }

        for invalid in ["0", "-1", "1.5", "18446744073709551616"] {
            let stored: BigDecimal = invalid.parse().expect("invalid revision is a decimal");
            let error = parse_revision(FIELD, &stored).expect_err("invalid revision must fail");

            assert!(
                matches!(
                    error,
                    PostgresRepositoryError::CorruptData { field: FIELD, .. }
                ),
                "stored revision {invalid} must report corruption in {FIELD}: {error}"
            );
        }
    }
}

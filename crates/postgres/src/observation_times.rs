use crate::error::{PostgresRepositoryError, corrupt};
use fleetiq_domain::UnixTimeMillis;
use fleetiq_telemetry::{ObservationTimes, ResolvedAcquisition};

pub(crate) fn decode(
    device: Option<i64>,
    receipt: i64,
    basis: Option<&str>,
    resolved: Option<i64>,
) -> Result<ObservationTimes, PostgresRepositoryError> {
    let received_at = UnixTimeMillis::new(receipt);
    let acquisition = match (device, basis, resolved) {
        (device, None, None) => {
            return Ok(ObservationTimes::new(
                device.map(UnixTimeMillis::new),
                received_at,
            ));
        }
        (None, Some("estimated"), Some(at)) => {
            ResolvedAcquisition::Estimated(UnixTimeMillis::new(at))
        }
        (None, Some("anchored"), Some(at)) => {
            ResolvedAcquisition::Anchored(UnixTimeMillis::new(at))
        }
        _ => {
            return Err(corrupt(
                "decoded_observations.acquisition_basis",
                "inconsistent acquisition evidence",
            ));
        }
    };
    Ok(ObservationTimes::from_resolution(acquisition, received_at))
}

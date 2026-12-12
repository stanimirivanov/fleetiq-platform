use std::{error::Error, fmt};

use fleetiq_domain::{PropertyDefinition, SignalBinding};
use fleetiq_telemetry::DecodedObservation;

use super::{
    BindingCandidate, BoundObservation, PropertyDefinitionView, ResolutionContext,
    ResolutionOutcome, SignalBindingProvenance, SignalBindingSnapshotQuery, SignalBindingView,
    UnresolvedObservation, UnresolvedReason,
};

/// Resolves decoded sources through bitemporal binding and definition views.
#[derive(Clone, Debug)]
pub struct SignalBindingResolver<B, D> {
    bindings: B,
    definitions: D,
}

impl<B, D> SignalBindingResolver<B, D>
where
    B: SignalBindingView,
    D: PropertyDefinitionView,
{
    /// Constructs a resolver from consumer-owned semantic read views.
    ///
    /// Both views must implement their respective read ports.
    ///
    /// ```compile_fail,E0277
    /// use fleetiq_semantics::SignalBindingResolver;
    ///
    /// let _resolver = SignalBindingResolver::new((), ());
    /// ```
    pub const fn new(bindings: B, definitions: D) -> Self {
        Self {
            bindings,
            definitions,
        }
    }

    /// Attributes one decoded observation without guessing missing policy.
    ///
    /// Exactly one effective binding must exist. Value kind and source unit must
    /// equal the exact property's declared kind and canonical unit. Expected
    /// configuration problems return [`ResolutionOutcome::Unresolved`] so the
    /// observation can be diagnosed and retried.
    ///
    /// # Errors
    ///
    /// Returns [`ResolutionError`] for read failures and for responses that
    /// disagree with the requested binding snapshot or property reference.
    ///
    /// # Examples
    ///
    /// Attribute a decoded voltage to the battery using its device time and
    /// an explicit knowledge cutoff. The semantic history processor uses the
    /// selected event time as the binding effective time. This example follows
    /// that policy using views with one binding revision and its exact property
    /// definition.
    ///
    /// ```
    /// # use std::convert::Infallible;
    /// # use fleetiq_domain::{
    /// #     AssetId, DefinitionName, DefinitionVersion, DeviceEndpointId, EffectiveInterval,
    /// #     PropertyDefinition, PropertyDefinitionId, PropertyDefinitionRef, PropertyValueKind,
    /// #     RecordRevision, RecordedRevision, SignalBinding, SignalBindingId, SignalSource,
    /// #     SignalTarget, SourceSignalId, TenantId, UnitId,
    /// # };
    /// # use fleetiq_semantics::{PropertyDefinitionView, SignalBindingSnapshotQuery, SignalBindingView};
    /// # use fleetiq_telemetry::{
    /// #     AcceptedMessageId, DecodedMeasurement, DecodedObservation, DecodedObservationId,
    /// #     DecodedValue, ObservationQuality, ObservationTimes, ProtocolPackageId,
    /// #     ProtocolPackageRef, ProtocolPackageVersion,
    /// # };
    /// use fleetiq_domain::UnixTimeMillis;
    /// use fleetiq_semantics::{
    ///     AssetPropertyChange, EventTimeBasis, ResolutionContext, ResolutionOutcome,
    ///     SignalBindingResolver,
    /// };
    ///
    /// # struct Bindings(SignalBinding);
    /// # impl SignalBindingView for Bindings {
    /// #     type Error = Infallible;
    /// #     async fn find_for_source(
    /// #         &self, tenant: &TenantId, source: &SignalSource, query: SignalBindingSnapshotQuery,
    /// #     ) -> Result<Vec<SignalBinding>, Infallible> {
    /// #         let binding = &self.0;
    /// #         Ok(if binding.tenant_id() == tenant && binding.source() == source
    /// #             && binding.is_effective_at(query.effective_at())
    /// #             && binding.recorded_at() <= query.known_at()
    /// #         {
    /// #             vec![binding.clone()]
    /// #         } else {
    /// #             Vec::new()
    /// #         })
    /// #     }
    /// # }
    /// # struct Definitions(TenantId, PropertyDefinition);
    /// # impl PropertyDefinitionView for Definitions {
    /// #     type Error = Infallible;
    /// #     async fn find_property(
    /// #         &self, tenant: &TenantId, reference: &PropertyDefinitionRef,
    /// #     ) -> Result<Option<PropertyDefinition>, Infallible> {
    /// #         Ok((tenant == &self.0 && reference == self.1.reference()).then(|| self.1.clone()))
    /// #     }
    /// # }
    /// # #[tokio::main(flavor = "current_thread")]
    /// # async fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # let tenant = TenantId::new("tenant-a")?;
    /// # let source = SignalSource::new(
    /// #     AssetId::new("gateway-1")?, DeviceEndpointId::new("can")?,
    /// #     SourceSignalId::new("bus.voltage")?,
    /// # );
    /// # let reference = PropertyDefinitionRef::new(
    /// #     PropertyDefinitionId::new("electrical.voltage")?, DefinitionVersion::new(1)?,
    /// # );
    /// # let property = PropertyDefinition::new(
    /// #     reference.clone(), DefinitionName::new("Voltage")?,
    /// #     PropertyValueKind::Integer, Some(UnitId::new("volt")?),
    /// # )?;
    /// # let binding = SignalBinding::new(
    /// #     tenant.clone(), SignalBindingId::new("battery-voltage")?,
    /// #     RecordedRevision::new(RecordRevision::new(1)?, UnixTimeMillis::new(10)),
    /// #     source.clone(), SignalTarget::new(AssetId::new("battery-1")?, reference),
    /// #     EffectiveInterval::new(UnixTimeMillis::new(20), None)?,
    /// # );
    /// # let observation = DecodedObservation::new(
    /// #     DecodedObservationId::new(
    /// #         AcceptedMessageId::new("message-1")?,
    /// #         ProtocolPackageRef::new(
    /// #             ProtocolPackageId::new("example.can")?, ProtocolPackageVersion::new("1")?,
    /// #         ),
    /// #         0,
    /// #     ),
    /// #     tenant.clone(), source,
    /// #     DecodedMeasurement::new(
    /// #         DecodedValue::Integer(48), Some(UnitId::new("volt")?), ObservationQuality::Good,
    /// #     )?,
    /// #     ObservationTimes::new(Some(UnixTimeMillis::new(100)), UnixTimeMillis::new(110)),
    /// # );
    /// let resolver = SignalBindingResolver::new(Bindings(binding), Definitions(tenant, property));
    /// let basis = EventTimeBasis::DeviceRecorded;
    /// let event_at = basis.select(&observation)?;
    /// let context = ResolutionContext::new(event_at, UnixTimeMillis::new(120));
    /// let ResolutionOutcome::Bound(bound) = resolver.resolve(observation, context).await? else {
    ///     panic!("the example binding and property are compatible");
    /// };
    /// assert_eq!(bound.target().asset_id().as_str(), "battery-1");
    /// assert_eq!(bound.target().property().version().get(), 1);
    ///
    /// let change = AssetPropertyChange::new(bound, basis)?;
    /// assert_eq!(change.event_at(), UnixTimeMillis::new(100));
    /// assert_eq!(change.event_at(), change.bound_observation().context().effective_at());
    /// # Ok(())
    /// # }
    /// ```
    pub async fn resolve(
        &self,
        observation: DecodedObservation,
        context: ResolutionContext,
    ) -> Result<ResolutionOutcome, ResolutionError<B::Error, D::Error>> {
        let bindings = self
            .bindings
            .find_for_source(
                observation.tenant_id(),
                observation.source(),
                SignalBindingSnapshotQuery::new(context.effective_at(), context.known_at()),
            )
            .await
            .map_err(ResolutionError::BindingRepository)?;

        if bindings.iter().any(|binding| {
            binding.tenant_id() != observation.tenant_id()
                || binding.source() != observation.source()
                || !binding.is_effective_at(context.effective_at())
                || binding.recorded_at() > context.known_at()
        }) {
            return Err(ResolutionError::InvalidBindingResponse);
        }

        let binding = match select_binding(bindings) {
            Ok(binding) => binding,
            Err(reason) => return Ok(unresolved(observation, reason, context)),
        };

        let property_reference = binding.target().property();
        let property = PropertyDefinitionView::find_property(
            &self.definitions,
            observation.tenant_id(),
            property_reference,
        )
        .await
        .map_err(ResolutionError::DefinitionRepository)?;
        let Some(property) = property else {
            return Ok(unresolved(
                observation,
                UnresolvedReason::MissingPropertyDefinition {
                    property: property_reference.clone(),
                },
                context,
            ));
        };

        if property.reference() != property_reference {
            return Err(ResolutionError::InvalidDefinitionResponse);
        }

        if let Err(reason) = validate_compatibility(&observation, &property) {
            return Ok(unresolved(observation, reason, context));
        }

        let provenance = SignalBindingProvenance::new(binding.id().clone(), binding.revision());
        let target = binding.target().clone();
        Ok(ResolutionOutcome::Bound(BoundObservation::new(
            observation,
            target,
            provenance,
            context,
        )))
    }
}

/// Selects the single authoritative binding without consulting infrastructure.
fn select_binding(mut bindings: Vec<SignalBinding>) -> Result<SignalBinding, UnresolvedReason> {
    match bindings.len() {
        0 => Err(UnresolvedReason::NoEffectiveBinding),
        1 => bindings.pop().ok_or(UnresolvedReason::NoEffectiveBinding),
        _ => {
            let mut candidates: Vec<_> = bindings
                .into_iter()
                .map(|binding| BindingCandidate::new(binding.id().clone(), binding.revision()))
                .collect();
            candidates.sort_unstable();
            Err(UnresolvedReason::AmbiguousBindings { candidates })
        }
    }
}

/// Applies compatibility rules that need no repository or operational context.
fn validate_compatibility(
    observation: &DecodedObservation,
    property: &PropertyDefinition,
) -> Result<(), UnresolvedReason> {
    let actual_kind = observation.value().kind();
    let expected_kind = property.value_kind();
    if actual_kind != expected_kind {
        return Err(UnresolvedReason::ValueKindMismatch {
            actual: actual_kind,
            expected: expected_kind,
        });
    }

    if observation.source_unit() != property.canonical_unit() {
        return Err(UnresolvedReason::UnitConversionRequired {
            source: observation.source_unit().cloned(),
            target: property.canonical_unit().cloned(),
        });
    }

    Ok(())
}

fn unresolved(
    observation: DecodedObservation,
    reason: UnresolvedReason,
    context: ResolutionContext,
) -> ResolutionOutcome {
    ResolutionOutcome::Unresolved(UnresolvedObservation::new(observation, reason, context))
}

/// Read failure or adapter contract violation during semantic resolution.
#[derive(Debug)]
pub enum ResolutionError<B, D> {
    /// The signal-binding repository could not serve the requested snapshot.
    BindingRepository(B),
    /// The binding view returned a row outside the requested snapshot.
    InvalidBindingResponse,
    /// The semantic-definition repository could not load the target property.
    DefinitionRepository(D),
    /// The definition view returned a different property identity or version.
    InvalidDefinitionResponse,
}

impl<B: fmt::Display, D: fmt::Display> fmt::Display for ResolutionError<B, D> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BindingRepository(error) => {
                write!(formatter, "signal-binding lookup failed: {error}")
            }
            Self::InvalidBindingResponse => formatter
                .write_str("signal-binding lookup returned a row outside the requested snapshot"),
            Self::DefinitionRepository(error) => {
                write!(formatter, "property-definition lookup failed: {error}")
            }
            Self::InvalidDefinitionResponse => {
                formatter.write_str("property-definition lookup returned a different reference")
            }
        }
    }
}

impl<B: Error + 'static, D: Error + 'static> Error for ResolutionError<B, D> {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::BindingRepository(error) => Some(error),
            Self::DefinitionRepository(error) => Some(error),
            Self::InvalidBindingResponse | Self::InvalidDefinitionResponse => None,
        }
    }
}

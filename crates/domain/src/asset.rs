use std::{collections::HashSet, error::Error, fmt};

use crate::{
    AssetId, AssetTypeRef, ExternalIdentifierAuthority, ExternalIdentifierKind,
    ExternalIdentifierValue, TenantId,
    strict_text::{self, StrictTextError},
};

const MAX_ASSET_NAME_LENGTH: usize = 200;

/// A human-readable name used to distinguish an asset in operator workflows.
///
/// Names are labels rather than identities and do not need to be unique. `FleetIQ`
/// preserves the supplied text and rejects surrounding whitespace instead of
/// silently changing user input.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct AssetName(String);

impl AssetName {
    /// Constructs a validated asset name.
    ///
    /// # Errors
    ///
    /// Returns [`AssetError`] when the name is empty, has surrounding
    /// whitespace, contains a control character, or exceeds 200 Unicode scalar
    /// values.
    pub fn new(value: impl Into<String>) -> Result<Self, AssetError> {
        let value = value.into();
        validate_name(&value)?;
        Ok(Self(value))
    }

    /// Returns the name as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Consumes the name and returns its text representation.
    pub fn into_inner(self) -> String {
        self.0
    }
}

impl AsRef<str> for AssetName {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for AssetName {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// An identifier assigned to an asset by a system outside `FleetIQ`.
///
/// The kind states what the value means. The optional authority disambiguates
/// schemes whose values are unique only within a manufacturer, operator, or
/// another issuing system. Tenant scope comes from the owning [`Asset`].
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ExternalIdentifier {
    kind: ExternalIdentifierKind,
    authority: Option<ExternalIdentifierAuthority>,
    value: ExternalIdentifierValue,
}

impl ExternalIdentifier {
    /// Constructs an external identifier.
    pub fn new(
        kind: ExternalIdentifierKind,
        authority: Option<ExternalIdentifierAuthority>,
        value: ExternalIdentifierValue,
    ) -> Self {
        Self {
            kind,
            authority,
            value,
        }
    }

    /// Returns the scheme that defines the identifier's meaning.
    pub fn kind(&self) -> &ExternalIdentifierKind {
        &self.kind
    }

    /// Returns the system that issued the identifier, when separately required.
    pub fn authority(&self) -> Option<&ExternalIdentifierAuthority> {
        self.authority.as_ref()
    }

    /// Returns the externally assigned value.
    pub fn value(&self) -> &ExternalIdentifierValue {
        &self.value
    }
}

/// A physical or logical thing managed by `FleetIQ`.
///
/// Asset meaning comes from its configurable asset type. This aggregate does not
/// assume that an asset is a vehicle: machines, infrastructure, subsystems,
/// sensors, and communication devices use the same model.
///
/// Equality treats external identifiers as a set of kind, authority and value
/// tuples. The identifiers remain available in the order they were supplied.
#[derive(Clone, Debug, Eq)]
pub struct Asset {
    tenant_id: TenantId,
    id: AssetId,
    type_reference: AssetTypeRef,
    name: AssetName,
    external_identifiers: Vec<ExternalIdentifier>,
}

impl PartialEq for Asset {
    fn eq(&self, other: &Self) -> bool {
        // Registration compares complete asset contents, so new fields must be considered here.
        let Self {
            tenant_id,
            id,
            type_reference,
            name,
            external_identifiers,
        } = self;

        if tenant_id != &other.tenant_id
            || id != &other.id
            || type_reference != &other.type_reference
            || name != &other.name
            || external_identifiers.len() != other.external_identifiers.len()
        {
            return false;
        }

        if external_identifiers == &other.external_identifiers {
            return true;
        }

        let identifiers: HashSet<_> = external_identifiers.iter().collect();
        other
            .external_identifiers
            .iter()
            .all(|identifier| identifiers.contains(identifier))
    }
}

impl Asset {
    /// Creates an asset without external identifiers.
    pub fn new(
        tenant_id: TenantId,
        id: AssetId,
        type_reference: AssetTypeRef,
        name: AssetName,
    ) -> Self {
        Self {
            tenant_id,
            id,
            type_reference,
            name,
            external_identifiers: Vec::new(),
        }
    }

    /// Creates an asset with unique external identifiers in the supplied order.
    ///
    /// # Errors
    ///
    /// Returns [`AssetError::DuplicateExternalIdentifier`] when the same kind,
    /// authority and value occur more than once.
    pub fn with_external_identifiers(
        tenant_id: TenantId,
        id: AssetId,
        type_reference: AssetTypeRef,
        name: AssetName,
        external_identifiers: Vec<ExternalIdentifier>,
    ) -> Result<Self, AssetError> {
        let mut seen = HashSet::with_capacity(external_identifiers.len());
        if !external_identifiers
            .iter()
            .all(|identifier| seen.insert(identifier))
        {
            return Err(AssetError::DuplicateExternalIdentifier);
        }

        Ok(Self {
            tenant_id,
            id,
            type_reference,
            name,
            external_identifiers,
        })
    }

    /// Returns the tenant that owns the asset.
    pub fn tenant_id(&self) -> &TenantId {
        &self.tenant_id
    }

    /// Returns the asset's `FleetIQ` identity.
    pub fn id(&self) -> &AssetId {
        &self.id
    }

    /// Returns the configurable type that gives the asset semantic meaning.
    pub fn asset_type(&self) -> &AssetTypeRef {
        &self.type_reference
    }

    /// Returns the current operator-facing name.
    pub fn name(&self) -> &AssetName {
        &self.name
    }

    /// Changes the operator-facing name.
    pub fn rename(&mut self, name: AssetName) {
        self.name = name;
    }

    /// Returns the identifiers assigned by external systems.
    pub fn external_identifiers(&self) -> &[ExternalIdentifier] {
        &self.external_identifiers
    }

    /// Adds an identifier when the same kind, authority, and value are not
    /// already attached to this asset.
    ///
    /// Different identifier kinds may intentionally use the same textual value.
    /// Uniqueness across assets is a repository invariant because it requires
    /// tenant-wide knowledge.
    ///
    /// # Errors
    ///
    /// Returns [`AssetError::DuplicateExternalIdentifier`] when an identical
    /// identifier is already attached.
    pub fn add_external_identifier(
        &mut self,
        identifier: ExternalIdentifier,
    ) -> Result<(), AssetError> {
        if self.external_identifiers.contains(&identifier) {
            return Err(AssetError::DuplicateExternalIdentifier);
        }

        self.external_identifiers.push(identifier);
        Ok(())
    }
}

/// Describes a rejected asset operation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AssetError {
    /// The supplied name is empty or contains only whitespace.
    EmptyName,
    /// The supplied name begins or ends with whitespace.
    NameHasSurroundingWhitespace,
    /// The supplied name exceeds the supported size.
    NameTooLong {
        /// The maximum accepted Unicode scalar-value count.
        maximum: usize,
        /// The Unicode scalar-value count in the rejected name.
        actual: usize,
    },
    /// The supplied name contains a control character.
    NameContainsControlCharacter,
    /// The exact external identifier is already attached to the asset.
    DuplicateExternalIdentifier,
}

impl fmt::Display for AssetError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyName => formatter.write_str("asset name must not be empty"),
            Self::NameHasSurroundingWhitespace => {
                formatter.write_str("asset name must not have surrounding whitespace")
            }
            Self::NameTooLong { maximum, actual } => write!(
                formatter,
                "asset name contains {actual} characters; the maximum is {maximum}"
            ),
            Self::NameContainsControlCharacter => {
                formatter.write_str("asset name must not contain control characters")
            }
            Self::DuplicateExternalIdentifier => {
                formatter.write_str("external identifier is already attached to the asset")
            }
        }
    }
}

impl Error for AssetError {}

fn validate_name(value: &str) -> Result<(), AssetError> {
    strict_text::validate(value, MAX_ASSET_NAME_LENGTH).map_err(|error| match error {
        StrictTextError::Empty => AssetError::EmptyName,
        StrictTextError::SurroundingWhitespace => AssetError::NameHasSurroundingWhitespace,
        StrictTextError::ControlCharacter => AssetError::NameContainsControlCharacter,
        StrictTextError::TooLong { maximum, actual } => AssetError::NameTooLong { maximum, actual },
    })
}

#[cfg(test)]
mod tests;

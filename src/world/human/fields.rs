//! Formal field schemas for the M1 human-geography base layer.

use std::collections::BTreeMap;

use super::constants::HABITABILITY_THEORETICAL_MAX;
use crate::world::fields::{
    FieldDisplayMetadata, FieldDomain, FieldId, FieldPaletteHint, FieldRegistryBuilder,
    FieldSchema, FieldSchemaError, FieldUnit, FieldValueType, MissingValuePolicy, ValueRange,
};

const NAMESPACE: &str = "sekai.core.human";
const UNIT_NAMESPACE: &str = "sekai.core.units";
const SCHEMA_VERSION: u16 = 1;

/// Returns the stable per-cell physical habitability field ID.
pub fn habitability_field_id() -> FieldId {
    field_id("habitability")
}

/// Returns the stable per-edge static land-route cost field ID (km equivalent).
pub fn land_route_cost_field_id() -> FieldId {
    field_id("land_route_cost")
}

/// Registers the M1 human-geography field schemas onto an existing registry builder.
///
/// # Errors
///
/// Returns [`FieldSchemaError`] if any schema fails validation or collides with an existing ID.
pub fn register_human_habitat_schemas(
    builder: &mut FieldRegistryBuilder,
) -> Result<(), FieldSchemaError> {
    let habitability = habitability_field_id();
    let land_route_cost = land_route_cost_field_id();

    builder.register(FieldSchema {
        display: display(&habitability, FieldPaletteHint::Sequential, 1)?,
        id: habitability,
        domain: FieldDomain::Cells,
        value_type: FieldValueType::ScalarF32,
        unit: FieldUnit::Unitless,
        valid_range: Some(ValueRange::new(0.0, HABITABILITY_THEORETICAL_MAX)?),
        missing: MissingValuePolicy::Forbidden,
        dependencies: Vec::new(),
        category_labels: BTreeMap::new(),
    })?;

    builder.register(FieldSchema {
        display: display(&land_route_cost, FieldPaletteHint::Sequential, 0)?,
        id: land_route_cost,
        domain: FieldDomain::Edges,
        value_type: FieldValueType::ScalarF32,
        unit: FieldUnit::Custom {
            namespace: UNIT_NAMESPACE.to_owned(),
            name: "kilometer-equivalent".to_owned(),
            symbol: "km eq".to_owned(),
        },
        valid_range: None,
        missing: MissingValuePolicy::Forbidden,
        dependencies: Vec::new(),
        category_labels: BTreeMap::new(),
    })?;

    Ok(())
}

fn field_id(name: &str) -> FieldId {
    FieldId::new(NAMESPACE, name, SCHEMA_VERSION)
        .expect("static human field identifiers must satisfy FieldId invariants")
}

fn display(
    id: &FieldId,
    palette: FieldPaletteHint,
    decimal_places: u8,
) -> Result<FieldDisplayMetadata, FieldSchemaError> {
    FieldDisplayMetadata::new(
        format!("field.{}.{}", id.namespace(), id.name()),
        palette,
        decimal_places,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::natural::register_atlas_natural_schemas;

    #[test]
    fn human_habitat_schemas_compose_orthogonally_with_atlas_natural_schemas() {
        let mut builder = FieldRegistryBuilder::new();
        register_atlas_natural_schemas(&mut builder, 12).expect("natural atlas schemas");
        register_human_habitat_schemas(&mut builder).expect("human habitat schemas");
        let registry = builder.build().expect("composed registry");

        let hab = registry
            .get(&habitability_field_id())
            .expect("habitability field registered");
        assert_eq!(hab.domain, FieldDomain::Cells);
        assert_eq!(
            hab.valid_range,
            Some(ValueRange::new(0.0, HABITABILITY_THEORETICAL_MAX).unwrap())
        );

        let cost = registry
            .get(&land_route_cost_field_id())
            .expect("land_route_cost field registered");
        assert_eq!(cost.domain, FieldDomain::Edges);
        assert_eq!(cost.valid_range, None);
    }
}

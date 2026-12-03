pub mod fields;
pub mod human;
pub mod natural;
pub mod spatial;

pub(crate) mod fingerprint;
mod ids;
mod serde_bounded;
mod spec;
mod units;

pub use ids::{
    AuthorObjectId, BoundarySegmentId, CellId, DrainageBasinId, EdgeId, HotspotId, LakeId, PlateId,
    RiverSegmentId, RootSeed, SurfaceVertexId,
};
pub use spec::{
    BoundaryCondition, SphericalSpaceSpec, SphericalSpecError, MAX_CELL_COUNT,
    MAX_DIMENSION_METERS, MAX_GEODESIC_FREQUENCY, MAX_SPHERICAL_CELL_BOUNDARY_DEGREE,
    MAX_SPHERICAL_CELL_COUNT, MAX_SPHERICAL_EDGE_COUNT, MAX_SPHERICAL_TARGET_CELL_COUNT,
    MAX_SPHERICAL_VERTEX_COUNT, MIN_CELL_COUNT, MIN_DIMENSION_METERS, MIN_GEODESIC_FREQUENCY,
    MIN_SPHERICAL_CELL_COUNT, WORLD_SPEC_SCHEMA_V1,
};
pub use units::{Meters, SquareMeters, UnitError, WorldPoint, WorldRect};

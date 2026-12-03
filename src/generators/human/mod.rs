//! Deterministic human-geography generation stages built read-only atop `AtlasTerrainArtifact`.

mod habitat;

use std::sync::Arc;

use serde::Serialize;

use crate::engine::{
    Artifact, ArtifactError, ArtifactKey, ArtifactValidationError, BuildArtifacts, Diagnostic,
    GraphError, Stage, StageError, StageGraph, StageGraphBuilder, StageId, StageInputs, StageRng,
};
use crate::generators::natural::{
    AtlasMetallogenicEnvStage, AtlasTerrainArtifact, AtlasTerrainRequestArtifact, AtlasTerrainStage,
};
use crate::world::human::{HabitatSnapshot, HUMAN_HABITAT_MODEL_VERSION};

pub use habitat::{HabitatGenerationError, HabitatGenerator};

/// Validated M1 human-geography base artifact.
///
/// Hand-implements [`Serialize`] to emit identity `(KEY, version, fingerprint)`
/// only (matching `AtlasTerrainArtifact`), avoiding redundant JSON hashing of
/// dense cell/edge payloads during engine publication.
#[derive(Debug)]
pub struct HabitatArtifact {
    snapshot: HabitatSnapshot,
}

impl Serialize for HabitatArtifact {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        (
            Self::KEY.as_str(),
            HUMAN_HABITAT_MODEL_VERSION,
            self.snapshot.fingerprint(),
        )
            .serialize(serializer)
    }
}

impl HabitatArtifact {
    /// Wraps an already-validated [`HabitatSnapshot`].
    pub(crate) fn new(snapshot: HabitatSnapshot) -> Self {
        Self { snapshot }
    }

    /// Borrows the authoritative M1 habitat snapshot.
    pub const fn snapshot(&self) -> &HabitatSnapshot {
        &self.snapshot
    }
}

impl Artifact for HabitatArtifact {
    const KEY: ArtifactKey = ArtifactKey::new("human.habitat-current");

    fn validate(&self) -> Result<(), ArtifactValidationError> {
        self.snapshot
            .validate()
            .map_err(|e| ArtifactValidationError::new("human.invalid-habitat", e.to_string()))
    }
}

/// Read-only upstream dependencies of [`HabitatStage`].
pub struct HabitatStageInputs {
    atlas: Arc<AtlasTerrainArtifact>,
}

impl StageInputs for HabitatStageInputs {
    fn dependencies() -> &'static [ArtifactKey] {
        &[AtlasTerrainArtifact::KEY]
    }

    fn load(artifacts: &BuildArtifacts) -> Result<Self, ArtifactError> {
        Ok(Self {
            atlas: artifacts.get::<AtlasTerrainArtifact>()?,
        })
    }
}

/// Engine stage producing [`HabitatArtifact`] from one published [`AtlasTerrainArtifact`].
#[derive(Debug, Default)]
pub struct HabitatStage;

impl Stage for HabitatStage {
    type Inputs = HabitatStageInputs;
    type Output = HabitatArtifact;

    fn id(&self) -> StageId {
        StageId::new("human.habitat-current")
    }

    fn version(&self) -> u32 {
        HUMAN_HABITAT_MODEL_VERSION
    }

    fn namespace(&self) -> &'static str {
        "sekai.human"
    }

    fn run(
        &self,
        inputs: Self::Inputs,
        rng: &mut StageRng,
        _diagnostics: &mut Vec<Diagnostic>,
    ) -> Result<Self::Output, StageError> {
        let cancellation = rng.cancellation_signal();
        let snapshot = HabitatGenerator::generate(inputs.atlas.snapshot(), &cancellation).map_err(
            |error| {
                StageError::new(
                    if cancellation.is_cancelled() {
                        "engine.cancelled"
                    } else {
                        "human.habitat-generation-failed"
                    },
                    error.to_string(),
                )
            },
        )?;
        Ok(HabitatArtifact::new(snapshot))
    }
}

/// Composed Civ Atlas world graph combining the untouched natural terrain stage
/// with the parallel M1 human-geography base stage.
///
/// Leaving `generators::natural::atlas_terrain_graph` unmodified prevents any
/// reverse dependency from `natural` into `human`.
///
/// # Errors
///
/// Returns [`GraphError`] if static stage declarations are inconsistent.
pub fn civ_atlas_world_graph() -> Result<StageGraph, GraphError> {
    StageGraphBuilder::new()
        .external::<AtlasTerrainRequestArtifact>()
        .stage(AtlasTerrainStage)
        .stage(AtlasMetallogenicEnvStage)
        .stage(HabitatStage)
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civ_atlas_world_graph_contains_natural_and_human_habitat_stages() {
        let graph = civ_atlas_world_graph().expect("composed Civ Atlas graph");
        let stages: Vec<(&str, &str, u32)> = graph
            .descriptors()
            .iter()
            .map(|d| (d.namespace(), d.id().as_str(), d.version()))
            .collect();
        assert_eq!(stages.len(), 3);
        assert_eq!(stages[0].0, "sekai.civ-atlas");
        assert_eq!(stages[0].1, "natural.atlas-terrain-current");
        assert!(stages.contains(&(
            "sekai.human",
            "human.habitat-current",
            HUMAN_HABITAT_MODEL_VERSION
        )));
        assert!(stages
            .iter()
            .any(|stage| stage.1 == "natural.atlas-metallogenic-env"));
    }
}

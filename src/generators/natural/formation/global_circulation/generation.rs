use std::cell::Cell;

use thiserror::Error;

use super::project::{
    project_intensive_scalar_cancellable, project_monthly_extensive_rate_cancellable,
    project_monthly_intensive_scalar_cancellable, project_monthly_tangent_vectors_cancellable,
};
use super::{
    ClimateIntegratorError, ClimateProjectionError, ClimateStepResult, GlobalClimateForcing,
    LayeredClimateState, LayeredClimateTendency, LayeredStateError, LayeredTendencyError,
    LayeredTendencySystem, LayeredTendencyWorkspace, SplitExplicitRk3Integrator,
    SELECTED_PRODUCTION_INTEGRATOR,
};
use crate::engine::BuildCancellation;
use crate::generators::natural::circulation::{
    CirculationOperators, CubedSphereGrid, CubedSphereGridError,
};
use crate::generators::natural::surface_water_geometry::build_surface_water_geometry;
use crate::generators::spatial::{
    remap_extensive_f64_cancellable, remap_intensive_f32_cancellable, ConservativeRemapError,
    ConservativeSurfaceMapBuilder,
};
use crate::world::natural::atlas_terrain::{
    ATLAS_CURRENT_VERSION, ATLAS_GRAVITY_WAVE_SMALL_STEP_CFL_TARGET,
    ATLAS_MECHANICAL_COARSE_MIN_CYCLES, ATLAS_MECHANICAL_COARSE_RELATIVE_UPDATE_MAX,
    ATLAS_STANDARD_CLIMATE_FACE_RESOLUTION, ATLAS_STANDARD_MAXIMUM_SLOW_STEP_SECONDS,
};
use crate::world::natural::PlanetForcing;
use crate::world::natural::{
    atlas_standard_circulation_model_fingerprint, atmosphere_surface_wind_weights,
    expected_global_circulation_dense_state_bytes_at_resolution,
    global_circulation_schema_for_source, mechanical_coarse_face_resolution,
    reconstruct_atmosphere_surface_wind_m_s, water_cycle_relative_imbalance, ClimateBudgetReport,
    ClimateCapabilitySet, ClimateCheckpoint, ClimateCheckpointError, ClimateLayerLayout,
    ClimateLayerRole, ClimateModelProfile, ClimateQuantizationId, ClimateRemapReport,
    ClimateReportError, ClimateSolveReport, ClimateValidationError, ClimateWorkDomainSnapshot,
    ClimateWorkDomainValidationError, GlobalCirculationFields, GlobalCirculationSnapshot,
    GlobalCirculationValidationError, MonthlyScalarField, MonthlyVector3Field, CLIMATE_MONTH_COUNT,
    EARTH_NOMINAL_TOTAL_SOLAR_IRRADIANCE_W_M2, EARTH_ROTATION_RATE_RAD_S,
    GLOBAL_CIRCULATION_FAST_CFL_TARGET, GLOBAL_CIRCULATION_MACRO_STEP_SECONDS,
    GLOBAL_CIRCULATION_MAXIMUM_SLOW_STEP_SECONDS, GLOBAL_CIRCULATION_MECHANICAL_COARSE_CYCLES,
    GLOBAL_CIRCULATION_REFERENCE_WAVE_SPEED_M_S, GLOBAL_CIRCULATION_TOA_NET_ABS_MAX_W_M2,
    GLOBAL_CIRCULATION_WATER_CYCLE_RELATIVE_IMBALANCE_MAX, WATER_VAPORIZATION_LATENT_HEAT_J_KG,
};
use crate::world::spatial::{ConservativeSurfaceMap, SphericalSurfaceSnapshot, SurfaceRef};

pub(super) const FORMATION_RESIDUAL_TARGET: f64 = 0.24;

#[derive(Debug, Clone, Copy, Default)]
pub struct GlobalCirculationGenerator;

/// Stable coarse phases for progress reporting and deterministic cancellation
/// tests. Observers run synchronously on the solver thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GlobalCirculationPhase {
    SolverEntered,
    TransportStarted,
    TransportCompleted,
    FastSubstepsStarted,
    FastSubstepCompleted,
    ProjectionStarted,
    ProjectionFieldCompleted,
    ProjectionHalfway,
    PublicationStarted,
    FinalValidationStarted,
    StateFingerprintCompleted,
}

impl GlobalCirculationGenerator {
    pub fn generate(
        surface: &SphericalSurfaceSnapshot,
        domain: &ClimateWorkDomainSnapshot,
        forcing: &GlobalClimateForcing,
        profile: ClimateModelProfile,
        cancellation: &BuildCancellation,
    ) -> Result<GlobalCirculationSnapshot, GlobalCirculationGenerationError> {
        domain.validate_against_cancellable(surface, &|| cancellation.is_cancelled())?;
        Self::generate_from_validated(surface, domain, forcing, profile, cancellation)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn generate_with_phase_observer<F>(
        surface: &SphericalSurfaceSnapshot,
        domain: &ClimateWorkDomainSnapshot,
        forcing: &GlobalClimateForcing,
        profile: ClimateModelProfile,
        cancellation: &BuildCancellation,
        observer: F,
    ) -> Result<GlobalCirculationSnapshot, GlobalCirculationGenerationError>
    where
        F: FnMut(GlobalCirculationPhase),
    {
        domain.validate_against_cancellable(surface, &|| cancellation.is_cancelled())?;
        Self::generate_from_validated_with_phase_observer(
            surface,
            domain,
            forcing,
            profile,
            cancellation,
            observer,
        )
    }

    pub(crate) fn generate_from_validated(
        surface: &SphericalSurfaceSnapshot,
        domain: &ClimateWorkDomainSnapshot,
        forcing: &GlobalClimateForcing,
        profile: ClimateModelProfile,
        cancellation: &BuildCancellation,
    ) -> Result<GlobalCirculationSnapshot, GlobalCirculationGenerationError> {
        Self::generate_from_validated_with_phase_observer(
            surface,
            domain,
            forcing,
            profile,
            cancellation,
            |_| {},
        )
    }

    /// Tries the Atlas Standard C2 schedule on validated inputs.
    /// Returns the validated climate and whether the Atlas schedule produced it.
    /// The reference grid can retry its original schedule. A numerical rejection
    /// on the reduced grid is returned to Atlas to rebuild its reference forcing.
    pub(in crate::generators::natural::formation) fn generate_atlas_adaptive(
        surface: &SphericalSurfaceSnapshot,
        domain: &ClimateWorkDomainSnapshot,
        forcing: &GlobalClimateForcing,
        cancellation: &BuildCancellation,
    ) -> Result<(GlobalCirculationSnapshot, bool), GlobalCirculationGenerationError> {
        let profile = ClimateModelProfile::C2LayeredV1;
        let stopped_early = Cell::new(false);
        match Self::solve(
            surface,
            domain,
            forcing,
            profile,
            SolveRole::AtlasAdaptive(&stopped_early),
            cancellation,
            |_| {},
        ) {
            Ok(solved) => Ok((solved.snapshot, true)),
            Err(error)
                if !domain.uses_atlas_standard_resolution()
                    && !error.is_independent_of_initial_guess() =>
            {
                check_cancelled(cancellation)?;
                log::debug!("Atlas C2 retry with the original schedule: {error}");
                Self::generate_from_validated(surface, domain, forcing, profile, cancellation)
                    .map(|climate| (climate, false))
            }
            Err(error) => Err(error),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn generate_from_validated_with_phase_observer<F>(
        surface: &SphericalSurfaceSnapshot,
        domain: &ClimateWorkDomainSnapshot,
        forcing: &GlobalClimateForcing,
        profile: ClimateModelProfile,
        cancellation: &BuildCancellation,
        observer: F,
    ) -> Result<GlobalCirculationSnapshot, GlobalCirculationGenerationError>
    where
        F: FnMut(GlobalCirculationPhase),
    {
        Self::solve(
            surface,
            domain,
            forcing,
            profile,
            SolveRole::Standalone,
            cancellation,
            observer,
        )
        .map(|solved| solved.snapshot)
    }

    /// The causal start solve: today's product plus, when its optional FAS
    /// trial was accepted, the restricted correction for the endpoint
    /// (A8b §2.1). The caller has fully validated `domain` against `surface`.
    pub(crate) fn generate_capturing_start_correction(
        surface: &SphericalSurfaceSnapshot,
        domain: &ClimateWorkDomainSnapshot,
        forcing: &GlobalClimateForcing,
        profile: ClimateModelProfile,
        cancellation: &BuildCancellation,
    ) -> Result<
        (
            GlobalCirculationSnapshot,
            Option<StartAtmosphereFasCorrection>,
        ),
        GlobalCirculationGenerationError,
    > {
        let solved = Self::solve(
            surface,
            domain,
            forcing,
            profile,
            SolveRole::Start,
            cancellation,
            |_| {},
        )?;
        Ok((solved.snapshot, solved.start_correction))
    }

    /// The causal endpoint solve of `start`'s P5 terrain (A8b §2.2–§2.3).
    /// With a start correction it injects that correction in place of its
    /// own FAS block; without one it is today's cold endpoint.
    pub(crate) fn generate_endpoint(
        surface: &SphericalSurfaceSnapshot,
        domain: &ClimateWorkDomainSnapshot,
        forcing: &GlobalClimateForcing,
        start: &GlobalCirculationSnapshot,
        start_correction: Option<&StartAtmosphereFasCorrection>,
        cancellation: &BuildCancellation,
    ) -> Result<(GlobalCirculationSnapshot, MechanicalGuessOutcome), GlobalCirculationGenerationError>
    {
        let profile = start.profile();
        let cold = || {
            Self::solve(
                surface,
                domain,
                forcing,
                profile,
                SolveRole::Endpoint(MechanicalGuess::OwnFas),
                cancellation,
                |_| {},
            )
        };
        let Some(correction) = start_correction else {
            return cold().map(|solved| (solved.snapshot, solved.guess));
        };
        correction.validate_for(domain, start)?;
        match Self::solve(
            surface,
            domain,
            forcing,
            profile,
            SolveRole::Endpoint(MechanicalGuess::ReuseStart(correction)),
            cancellation,
            |_| {},
        ) {
            Ok(solved) => Ok((solved.snapshot, solved.guess)),
            Err(error) if error.is_independent_of_initial_guess() => Err(error),
            // A8b §2.3: any other failure may stem from the reused guess, so
            // the endpoint is re-solved once exactly as today. After a rejected
            // injection the failed solve already was today's, so the retry
            // repeats it bit for bit and returns the same error.
            Err(error) => {
                check_cancelled(cancellation)?;
                if p4_trace_enabled() {
                    eprintln!("[p4 endpoint] RetriedCold: {error}");
                }
                cold().map(|solved| (solved.snapshot, MechanicalGuessOutcome::RetriedCold))
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn solve<F>(
        surface: &SphericalSurfaceSnapshot,
        domain: &ClimateWorkDomainSnapshot,
        forcing: &GlobalClimateForcing,
        profile: ClimateModelProfile,
        role: SolveRole<'_>,
        cancellation: &BuildCancellation,
        mut observer: F,
    ) -> Result<CompletedSolve, GlobalCirculationGenerationError>
    where
        F: FnMut(GlobalCirculationPhase),
    {
        let trace = p4_trace_enabled().then(|| role.label());
        check_cancelled(cancellation)?;
        let surface_ref = SurfaceRef::try_for_spherical(surface).map_err(|error| {
            GlobalCirculationGenerationError::InvalidSurfaceIdentity {
                reason: error.to_string(),
            }
        })?;
        domain.validate_binding_against(surface)?;
        let atlas_standard_policy = matches!(role, SolveRole::AtlasAdaptive(_));
        let reduced_atlas_domain = domain.uses_atlas_standard_resolution();
        if reduced_atlas_domain && !atlas_standard_policy {
            return Err(ClimateWorkDomainValidationError::FaceResolutionMismatch {
                profile: domain.profile(),
                found: domain.face_resolution(),
                expected: domain.profile().climate_face_resolution(),
            }
            .into());
        }
        check_cancelled(cancellation)?;
        forcing.validate_payload_against_cancellable(domain, cancellation)?;
        check_cancelled(cancellation)?;
        let grid = CubedSphereGrid::new_cancellable(
            domain.face_resolution(),
            surface.radius().get(),
            &|| cancellation.is_cancelled(),
        )
        .map_err(map_grid_error)?;
        check_cancelled(cancellation)?;
        if grid.fingerprint() != domain.climate_grid_fingerprint()
            || grid
                .to_surface_snapshot_cancellable(&|| cancellation.is_cancelled())
                .map_err(map_grid_error)?
                != *domain.climate_surface()
        {
            return Err(GlobalCirculationGenerationError::GridReconstructionMismatch);
        }
        check_cancelled(cancellation)?;
        let layout = ClimateLayerLayout::for_profile(profile);
        layout
            .validate()
            .map_err(|error| GlobalCirculationGenerationError::InvalidLayout {
                reason: error.to_string(),
            })?;
        let maximum_formation_cycles = domain.profile().global_circulation_formation_cycles_max();
        #[cfg(test)]
        let maximum_formation_cycles = offline::schedule()
            .maximum_formation_cycles
            .unwrap_or(maximum_formation_cycles);
        let fast_step_seconds = stable_fast_step_seconds(&grid);
        let planet = forcing.planet_forcing();
        let terrain_floor_m = LayeredTendencySystem::lower_atmosphere_terrain_floor_m(
            forcing.relative_elevation_m(),
            planet.land_fraction(),
        );
        let integrator = SplitExplicitRk3Integrator::new_with_terrain(
            &grid,
            forcing,
            &terrain_floor_m,
            fast_step_seconds,
        )?;
        let integrator = if reduced_atlas_domain {
            integrator.with_time_splitting(
                ATLAS_STANDARD_MAXIMUM_SLOW_STEP_SECONDS,
                ATLAS_GRAVITY_WAVE_SMALL_STEP_CFL_TARGET,
            )
        } else if atlas_standard_policy {
            integrator.with_time_splitting(
                GLOBAL_CIRCULATION_MAXIMUM_SLOW_STEP_SECONDS,
                ATLAS_GRAVITY_WAVE_SMALL_STEP_CFL_TARGET,
            )
        } else {
            integrator
        };
        let mut state = LayeredClimateState::from_annual_mean_forcing_cancellable(
            &grid,
            &layout,
            planet,
            forcing.sea_level_m(),
            cancellation,
        )
        .map_err(map_state_error)?;
        check_cancelled(cancellation)?;
        let mut previous_cycle = state
            .clone_cancellable(cancellation)
            .map_err(map_state_error)?;
        let mut initial_residual = 0.0_f64;
        let mut final_residual = 0.0_f64;
        let mut continuation_steps = 0_u64;
        let mut fast_substeps = 0_u64;
        let mut maximum_cfl = 0.0_f64;
        let mut final_budgets = None;
        let mut final_cycle_budget = FinalCycleBudget::default();
        let mut work = WorkClimatology::new(grid.cell_count(), profile);
        let tendency_system = integrator.tendency_system();
        let (slow_step_count, slow_step_seconds) =
            integrator.slow_step_plan(GLOBAL_CIRCULATION_MACRO_STEP_SECONDS);
        observer(GlobalCirculationPhase::SolverEntered);
        check_cancelled(cancellation)?;

        let mut formation_cycles = 0_u16;
        let mut guess = MechanicalGuessOutcome::OwnFas;
        let mut start_correction = None;
        let parallel_entry = parallel_layer_evaluation(profile, &grid);
        for cycle in 0..maximum_formation_cycles {
            let cycle_timer = trace.map(|_| crate::engine::StageTimer::now());
            let mut cycle_budgets = BudgetAccumulator::new(&grid, &layout, &state, cancellation)?;
            let mut full_workspace = LayeredTendencyWorkspace::for_grid(&grid);
            let mut fast_workspace = LayeredTendencyWorkspace::for_grid(&grid);
            for month in 0..CLIMATE_MONTH_COUNT {
                for slow_step in 0..slow_step_count {
                    check_cancelled(cancellation)?;
                    let before = &state;
                    observer(GlobalCirculationPhase::TransportStarted);
                    check_cancelled(cancellation)?;
                    let (declared, initial_fast) = evaluate_slow_step(
                        &tendency_system,
                        (before, planet, forcing.ocean_edge_permeability()),
                        (month, slow_step_seconds, parallel_entry),
                        (&mut full_workspace, &mut fast_workspace),
                        cancellation,
                    )?;
                    observer(GlobalCirculationPhase::TransportCompleted);
                    let independent_layers = parallel_entry.then_some(&mut full_workspace);
                    let result = integrator.advance_with_declared_tendency_and_phase_observer(
                        before,
                        (planet, forcing.ocean_edge_permeability()),
                        slow_step_seconds,
                        (&declared, initial_fast),
                        (
                            cancellation,
                            &mut observer,
                            (&mut fast_workspace, independent_layers),
                        ),
                    )?;
                    let diagnostics = result.diagnostics();
                    cycle_budgets.record(
                        &grid,
                        &layout,
                        before,
                        &result,
                        &declared,
                        slow_step_seconds,
                        cancellation,
                    )?;
                    state = result.into_state();
                    state
                        .enforce_full_land_ocean_velocity(planet, cancellation)
                        .map_err(map_state_error)?;
                    state
                        .validate_against_cancellable(&grid, cancellation)
                        .map_err(map_state_error)?;
                    work.record_month(
                        &state,
                        &declared,
                        forcing,
                        (month, slow_step),
                        cancellation,
                    )?;
                    fast_substeps += u64::from(diagnostics.fast_substeps());
                    maximum_cfl = maximum_cfl.max(diagnostics.maximum_cfl());
                }
                // The time contract counts complete forcing phases; internal
                // numerical refinement must not extend the physical interval.
                continuation_steps += 1;
            }
            // The optional FAS solve owns its own grid workspaces. Release
            // these before entering it to preserve the peak owner inventory.
            drop(full_workspace);
            drop(fast_workspace);
            let residual = relative_state_residual(&grid, &previous_cycle, &state, cancellation)?;
            if cycle == 0 {
                initial_residual = residual;
            }
            final_residual = residual;
            #[cfg(test)]
            offline::record(|capture| capture.residuals.push(residual));
            formation_cycles = cycle + 1;
            final_cycle_budget = work.final_cycle_budget(&grid, forcing, cancellation)?;
            let hard_closures_pass = final_cycle_budget.hard_closures_pass();
            final_budgets = Some(cycle_budgets);
            if let (Some(label), Some(cycle_timer)) = (trace, cycle_timer) {
                eprintln!(
                    "[p4 {label}] cycle {formation_cycles} residual {residual:.6} E {:.4} P {:.4} mm/day elapsed_ms={}",
                    final_cycle_budget.evaporation_global_mean_mm_day,
                    final_cycle_budget.precipitation_global_mean_mm_day,
                    cycle_timer.elapsed().as_millis(),
                );
            }
            // Publish only after the private initial guess has run a coupled cycle.
            // The profile horizon and every final coupled-cycle gate stay unchanged.
            if profile == ClimateModelProfile::C2LayeredV1
                && cycle == 0
                && cycle + 1 < maximum_formation_cycles
            {
                let context = (&grid, &integrator, terrain_floor_m.as_slice());
                match role {
                    SolveRole::Endpoint(MechanicalGuess::ReuseStart(correction)) => {
                        // A8b §2.2b: x_e0 + δ_s through the same checked step
                        // as today's FAS tail, in place of this solve's own
                        // FAS block; any rejection leaves `state` untouched
                        // and runs today's block instead.
                        match apply_atmosphere_amount_correction(
                            &grid,
                            &state,
                            &terrain_floor_m,
                            &correction.amounts,
                            cancellation,
                        ) {
                            Ok(trial) => {
                                state = trial;
                                guess = MechanicalGuessOutcome::Reused;
                            }
                            Err(GlobalCirculationGenerationError::Cancelled) => {
                                return Err(GlobalCirculationGenerationError::Cancelled);
                            }
                            Err(error) => {
                                if let Some(label) = trace {
                                    eprintln!("[p4 {label}] injection rejected: {error}");
                                }
                                initialize_atmosphere_mechanics(
                                    context,
                                    forcing,
                                    &work,
                                    (&mut state, None),
                                    cancellation,
                                )?;
                                guess = MechanicalGuessOutcome::InjectionRejected;
                            }
                        }
                    }
                    _ => {
                        let guess_timer = trace.map(|_| crate::engine::StageTimer::now());
                        let adaptive = match role {
                            SolveRole::AtlasAdaptive(stopped) => Some(stopped),
                            _ => None,
                        };
                        let accepted = initialize_atmosphere_mechanics(
                            context,
                            forcing,
                            &work,
                            (&mut state, adaptive),
                            cancellation,
                        )?;
                        if let (Some(label), Some(guess_timer)) = (trace, guess_timer) {
                            eprintln!(
                                "[p4 {label}] mechanical guess accepted={} elapsed_ms={}",
                                accepted.is_some(),
                                guess_timer.elapsed().as_millis()
                            );
                        }
                        #[cfg(test)]
                        offline::record(|capture| {
                            capture.fas_correction = accepted.clone();
                        });
                        if matches!(role, SolveRole::Start) {
                            start_correction = accepted.map(|correction| {
                                StartAtmosphereFasCorrection::new(
                                    &grid, profile, forcing, correction,
                                )
                            });
                        }
                    }
                }
                previous_cycle = state
                    .clone_cancellable(cancellation)
                    .map_err(map_state_error)?;
                continue;
            }
            let needs_moisture_preconditioning = continuation_needs_moisture_preconditioning(
                profile,
                final_residual,
                final_cycle_budget,
                cycle + 1,
                maximum_formation_cycles,
            );
            if needs_moisture_preconditioning {
                precondition_periodic_moisture(
                    &grid,
                    &integrator,
                    planet,
                    forcing.ocean_edge_permeability(),
                    &work,
                    &mut state,
                    cancellation,
                )?;
            }
            previous_cycle = state
                .clone_cancellable(cancellation)
                .map_err(map_state_error)?;
            let converged =
                cycle >= 3 && final_residual <= FORMATION_RESIDUAL_TARGET && hard_closures_pass;
            #[cfg(test)]
            let converged = converged && !offline::schedule().run_every_cycle;
            if converged {
                break;
            }
        }
        if final_residual > initial_residual + 1.0e-12 {
            return Err(
                GlobalCirculationGenerationError::FormationResidualIncreased {
                    initial: initial_residual,
                    final_value: final_residual,
                },
            );
        }
        if final_residual > FORMATION_RESIDUAL_TARGET {
            return Err(GlobalCirculationGenerationError::FormationNotConverged {
                cycles: formation_cycles,
                residual: final_residual,
                target: FORMATION_RESIDUAL_TARGET,
            });
        }
        check_cancelled(cancellation)?;

        observer(GlobalCirculationPhase::ProjectionStarted);
        check_cancelled(cancellation)?;
        let budget_report = final_budgets
            .expect("at least one formation cycle is required")
            .finish(final_cycle_budget)?;
        let (fields, published_precipitation_relative_error) = work.project(
            surface,
            (&grid, domain),
            forcing,
            cancellation,
            &mut observer,
        )?;
        #[cfg(test)]
        offline::record(|capture| capture.fields = Some(fields.clone()));
        let dense_state_bytes = expected_global_circulation_dense_state_bytes_at_resolution(
            domain.face_resolution(),
            profile,
            surface.cells().len() as u32,
        )
        .ok_or(GlobalCirculationGenerationError::AllocationOverflow)?;
        let solve_report = ClimateSolveReport::new(
            formation_cycles,
            continuation_steps,
            fast_substeps,
            0,
            initial_residual,
            final_residual,
            maximum_cfl,
            dense_state_bytes,
        )?;
        let remap_report = remap_report(domain, published_precipitation_relative_error)?;
        observer(GlobalCirculationPhase::FinalValidationStarted);
        let cancelled = || cancellation.is_cancelled();
        let fields = fields.seal_cancellable(&cancelled)?;
        let state_fingerprint = *fields.state_fingerprint();
        observer(GlobalCirculationPhase::StateFingerprintCompleted);
        // A8b §6.2: only a guess that actually came from the start solve is
        // recorded; a rejected injection keeps today's v1 identity.
        let reused = match role {
            SolveRole::Endpoint(MechanicalGuess::ReuseStart(correction))
                if guess == MechanicalGuessOutcome::Reused =>
            {
                Some(correction)
            }
            _ => None,
        };
        let model_fingerprint = if reduced_atlas_domain {
            atlas_standard_circulation_model_fingerprint()
        } else {
            super::global_circulation_model_fingerprint(profile)
        };
        let input_fingerprint = input_fingerprint(
            surface_ref,
            domain,
            forcing,
            &model_fingerprint,
            (reused, atlas_standard_policy),
            cancellation,
        )?;
        let checkpoint = ClimateCheckpoint::new(
            domain.profile(),
            profile,
            SELECTED_PRODUCTION_INTEGRATOR,
            *grid.fingerprint(),
            *forcing.fingerprint(),
            model_fingerprint,
            input_fingerprint,
            ClimateQuantizationId::DeterministicF64V1,
            u32::from(formation_cycles) * CLIMATE_MONTH_COUNT as u32,
            state_fingerprint,
        )?;
        let snapshot = GlobalCirculationSnapshot::new_cancellable(
            global_circulation_schema_for_source(forcing.source_ref().geometry_kind())
                .expect("validated climate domain has a supported source schema"),
            surface_ref,
            layout,
            SELECTED_PRODUCTION_INTEGRATOR,
            ClimateCapabilitySet::for_profile(profile),
            checkpoint,
            solve_report,
            budget_report,
            remap_report,
            fields,
            &cancelled,
        )?;
        snapshot.validate_against_cancellable(surface, &cancelled)?;
        if let Some(label) = trace {
            // A start line also tells whether its endpoint can reuse a carrier.
            let carrier = match (role, &start_correction) {
                (SolveRole::Start, Some(_)) => " carrier captured",
                (SolveRole::Start, None) => " no carrier",
                _ => "",
            };
            eprintln!("[p4 {label}] {guess:?}{carrier} cycles {formation_cycles} residual {initial_residual:.6} -> {final_residual:.6}");
        }
        Ok(CompletedSolve {
            snapshot,
            start_correction,
            guess,
        })
    }
}

/// Resting-state fast step from the wave and Coriolis Courant limits; the
/// integrator tightens it further from the measured flow speed of each
/// macro step.
fn stable_fast_step_seconds(grid: &CubedSphereGrid) -> f64 {
    let wave_limit = GLOBAL_CIRCULATION_FAST_CFL_TARGET * grid.minimum_center_distance_m()
        / GLOBAL_CIRCULATION_REFERENCE_WAVE_SPEED_M_S;
    let rotation_limit = GLOBAL_CIRCULATION_FAST_CFL_TARGET / (2.0 * EARTH_ROTATION_RATE_RAD_S);
    wave_limit.min(rotation_limit)
}

// Projected mechanical block iteration; this is not an independent
// frozen-scalar mechanical RHS. The production split still applies its scalar
// endpoint before fast thermal pressure, and recomputes Q at every declaration.
// Preceding-month endpoints approximate both slow-step scalar inputs. Therefore
// no equivalence to an exact coupled periodic fixed point is claimed.
// Only atmospheric H/u are injected; the caller must run another coupled cycle.
// Returns the injected fine atmosphere correction, or `None` when the optional
// coarse attempt was rejected and the entry is unchanged.
fn initialize_atmosphere_mechanics(
    context: (&CubedSphereGrid, &SplitExplicitRk3Integrator<'_>, &[f32]),
    forcing: &GlobalClimateForcing,
    background: &WorkClimatology,
    (state, adaptive): (&mut LayeredClimateState, Option<&Cell<bool>>),
    cancellation: &BuildCancellation,
) -> Result<Option<MechanicalAmounts>, GlobalCirculationGenerationError> {
    let (fine_grid, fine_integrator, fine_terrain_floor) = context;
    let reduced_atlas_grid = fine_grid.face_resolution() == ATLAS_STANDARD_CLIMATE_FACE_RESOLUTION;
    let cancelled = || cancellation.is_cancelled();
    let fine_planet = forcing.planet_forcing();
    let fine_context = MechanicalCycleContext {
        grid: fine_grid,
        integrator: fine_integrator,
        forcing: fine_planet,
        ocean_edge_permeability: forcing.ocean_edge_permeability(),
        terrain_floor: fine_terrain_floor,
        temperature: [
            &background.air_temperature,
            background
                .upper_air_temperature
                .as_ref()
                .expect("C2 upper temperature"),
            &background.sea_temperature,
            background
                .thermocline_temperature
                .as_ref()
                .expect("C2 thermocline temperature"),
        ],
        humidity: [
            &background.humidity,
            background
                .upper_humidity
                .as_ref()
                .expect("C2 upper humidity"),
        ],
        deep_temperature: background
            .deep_temperature
            .as_ref()
            .expect("C2 deep temperature"),
    };
    // A failure of the true fine map is not hidden as an optional coarse failure.
    // Do not pack x until this expensive call has released its RK stacks.
    let mut fine_image = state
        .clone_cancellable(cancellation)
        .map_err(map_state_error)?;
    advance_mechanical_cycle(
        &fine_context,
        &mut fine_image,
        (
            &mut LayeredTendencyWorkspace::for_grid(fine_grid),
            &mut LayeredTendencyWorkspace::for_grid(fine_grid),
        ),
        cancellation,
    )?;
    let fine_image_amounts =
        pack_mechanical_amounts(fine_grid, &fine_image, fine_terrain_floor, cancellation)?;
    drop(fine_image);
    // Everything inside the attempt is private. Rejection leaves the original
    // fine entry, including all its scalars, completely unchanged.
    let attempt = (|| -> Result<
        (LayeredClimateState, MechanicalAmounts),
        GlobalCirculationGenerationError,
    > {
        let coarse_grid = CubedSphereGrid::new_cancellable(
            mechanical_coarse_face_resolution(fine_grid.face_resolution()),
            fine_grid.radius_m(),
            &cancelled,
        )
        .map_err(map_grid_error)?;
        let fine_surface = fine_grid
            .to_surface_snapshot_cancellable(&cancelled)
            .map_err(map_grid_error)?;
        let coarse_surface = coarse_grid
            .to_surface_snapshot_cancellable(&cancelled)
            .map_err(map_grid_error)?;
        let restriction = ConservativeSurfaceMapBuilder::build_cancellable(
            &fine_surface,
            &coarse_surface,
            &cancelled,
        )
        .map_err(map_mechanical_remap_error)?;
        let prolongation = ConservativeSurfaceMapBuilder::build_cancellable(
            &coarse_surface,
            &fine_surface,
            &cancelled,
        )
        .map_err(map_mechanical_remap_error)?;
        let restrict = |values: &[f32]| {
            remap_intensive_f32_cancellable(&restriction, values, &cancelled)
                .map_err(map_mechanical_remap_error)
        };
        let monthly = |values: &[[f32; CLIMATE_MONTH_COUNT]]| {
            remap_mechanical_monthly_background(&restriction, values, cancellation)
        };

        let coarse_planet = PlanetForcing::new_cancellable_with_ocean_depth(
            *coarse_grid.fingerprint(),
            restrict(fine_planet.elevation_m())?,
            restrict(fine_planet.land_fraction())?,
            restrict(fine_planet.ocean_depth_m())?,
            restrict(fine_planet.surface_albedo())?,
            restrict(fine_planet.surface_moisture_availability())?,
            monthly(fine_planet.monthly_absorbed_shortwave_w_m2())?,
            monthly(fine_planet.equilibrium_air_temperature_c())?,
            monthly(fine_planet.equilibrium_surface_temperature_c())?,
            monthly(fine_planet.equilibrium_specific_humidity())?,
            &cancelled,
        )
        .map_err(|error| map_mechanical_input_error(error, cancellation))?;
        let relative_elevation = restrict(forcing.relative_elevation_m())?;
        // Recompute the coarse production floor; transferring actual H below
        // keeps this nonlinear terrain diagnostic from silently creating mass.
        let terrain_floor = LayeredTendencySystem::lower_atmosphere_terrain_floor_m(
            &relative_elevation,
            coarse_planet.land_fraction(),
        );
        let terrain_gradient = CirculationOperators::new(&coarse_grid)
            .gradient_cancellable(&relative_elevation, cancellation)
            .map_err(|error| map_mechanical_input_error(error, cancellation))?;
        let evapotranspiration = restrict(forcing.land_evapotranspiration_fraction())?;
        let legacy_water_geometry;
        let coarse_wet_edges = match forcing.mechanical_ocean_edge_permeability() {
            Some(edges) => edges,
            None => {
                legacy_water_geometry = build_surface_water_geometry(
                    &coarse_surface, coarse_planet.elevation_m(), forcing.sea_level_m(), cancellation,
                ).map_err(|error| map_mechanical_input_error(error, cancellation))?;
                legacy_water_geometry.wet_edge_fraction()
            }
        };
        let coarse_integrator = SplitExplicitRk3Integrator::with_tendency_system(
            &coarse_grid,
            LayeredTendencySystem::with_terrain(
                &coarse_grid,
                &terrain_gradient,
                &terrain_floor,
                &evapotranspiration,
                forcing.sea_level_m(),
            ),
            stable_fast_step_seconds(&coarse_grid),
        )?
        .with_inherited_time_splitting(fine_integrator);
        let air_temperature = monthly(&background.air_temperature)?;
        let upper_temperature = monthly(
            background
                .upper_air_temperature
                .as_ref()
                .expect("C2 upper temperature background"),
        )?;
        let sea_temperature = monthly(&background.sea_temperature)?;
        let thermocline_temperature = monthly(
            background
                .thermocline_temperature
                .as_ref()
                .expect("C2 thermocline temperature background"),
        )?;
        let humidity = monthly(&background.humidity)?;
        let upper_humidity = monthly(
            background
                .upper_humidity
                .as_ref()
                .expect("C2 upper humidity background"),
        )?;
        let deep_temperature = monthly(
            background
                .deep_temperature
                .as_ref()
                .expect("C2 deep temperature background"),
        )?;
        let layout = ClimateLayerLayout::for_profile(state.profile());
        let mut candidate = LayeredClimateState::from_annual_mean_forcing_cancellable(
            &coarse_grid,
            &layout,
            &coarse_planet,
            forcing.sea_level_m(),
            cancellation,
        )
        .map_err(map_state_error)?;
        let tau = remap_mechanical_amounts(
            &restriction,
            &coarse_grid,
            &fine_image_amounts,
            cancellation,
        )?;
        drop(fine_image_amounts);
        // Packing is a pure read of the unchanged entry, so the correction
        // step below repacks the identical x instead of holding it.
        let fine_amounts =
            pack_mechanical_amounts(fine_grid, state, fine_terrain_floor, cancellation)?;
        let restricted_entry =
            remap_mechanical_amounts(&restriction, &coarse_grid, &fine_amounts, cancellation)?;
        drop(fine_amounts);
        drop(restriction);
        drop(fine_surface);
        drop(coarse_surface);
        let coarse_context = MechanicalCycleContext {
            grid: &coarse_grid,
            integrator: &coarse_integrator,
            forcing: &coarse_planet,
            ocean_edge_permeability: coarse_wet_edges,
            terrain_floor: &terrain_floor,
            temperature: [
                &air_temperature,
                &upper_temperature,
                &sea_temperature,
                &thermocline_temperature,
            ],
            humidity: [&humidity, &upper_humidity],
            deep_temperature: &deep_temperature,
        };
        unpack_mechanical_amounts(
            &coarse_grid,
            (candidate.active_roles(), &restricted_entry),
            &mut candidate,
            &terrain_floor,
            cancellation,
        )?;
        candidate.enforce_full_land_ocean_velocity(&coarse_planet, cancellation)?;
        let mut full_workspace = LayeredTendencyWorkspace::for_grid(&coarse_grid);
        let mut fast_workspace = LayeredTendencyWorkspace::for_grid(&coarse_grid);
        advance_mechanical_cycle(
            &coarse_context,
            &mut candidate,
            (&mut full_workspace, &mut fast_workspace),
            cancellation,
        )?;
        let first_coarse_image =
            pack_mechanical_amounts(&coarse_grid, &candidate, &terrain_floor, cancellation)?;
        // PETSc FAS: Nc(y)=Nc(Rx)-R Nf(x), with N=x-Phi(x).
        // Thus tau=R Phi_f(x)-Phi_c(Rx), and y_next=Phi_c(y)+tau.
        // This first coarse evaluation serves both tau and update number one.
        let (tau, mut y) = fas_first_coarse_update(tau, first_coarse_image, cancellation)?;
        let coarse_cycles = if reduced_atlas_grid {
            ATLAS_MECHANICAL_COARSE_MIN_CYCLES
        } else {
            GLOBAL_CIRCULATION_MECHANICAL_COARSE_CYCLES
        };
        #[cfg(test)]
        let coarse_cycles = offline::schedule()
            .mechanical_coarse_cycles
            .unwrap_or(coarse_cycles);
        for coarse_cycle in 0..coarse_cycles {
            let completed = coarse_cycle + 1;
            let previous = adaptive
                .filter(|_| completed >= ATLAS_MECHANICAL_COARSE_MIN_CYCLES && completed < coarse_cycles)
                .map(|stop| (stop, std::mem::take(&mut y)));
            if coarse_cycle != 0 {
                advance_mechanical_cycle(
                    &coarse_context,
                    &mut candidate,
                    (&mut full_workspace, &mut fast_workspace),
                    cancellation,
                )?;
                y = pack_mechanical_amounts(
                    &coarse_grid,
                    &candidate,
                    &terrain_floor,
                    cancellation,
                )?;
                add_scaled_mechanical_amounts(&mut y, 1.0, &tau, cancellation)?;
            }
            // Preserve raw y for the final correction. Packing the rounded
            // state here would perturb even an exact fine fixed point.
            unpack_mechanical_amounts(
                &coarse_grid,
                (candidate.active_roles(), &y),
                &mut candidate,
                &terrain_floor,
                cancellation,
            )?;
            candidate.enforce_full_land_ocean_velocity(&coarse_planet, cancellation)?;
            if let Some((stop, previous)) = previous {
                if coarse_atmosphere_update_is_small(&coarse_grid, (&restricted_entry, &previous, &y)) {
                    stop.set(true);
                    log::debug!("Atlas C2 coarse guess stopped after {completed} cycles");
                    break;
                }
            }
        }
        drop((full_workspace, fast_workspace));
        add_scaled_mechanical_amounts(&mut y, -1.0, &restricted_entry, cancellation)?;
        // Restricted nonlinear correction: the coupled coarse solve supplies
        // only atmospheric H/P to the fine trial. Its ocean state stays local.
        let correction = remap_mechanical_amounts(
            &prolongation,
            fine_grid,
            &y[..FAS_ATMOSPHERE_ROLES.len()],
            cancellation,
        )?;
        let trial = apply_atmosphere_amount_correction(
            fine_grid,
            state,
            fine_terrain_floor,
            &correction,
            cancellation,
        )?;
        Ok((trial, correction))
    })();
    let correction = match attempt {
        Ok((trial, correction)) => {
            *state = trial;
            Some(correction)
        }
        Err(GlobalCirculationGenerationError::Cancelled) => {
            return Err(GlobalCirculationGenerationError::Cancelled);
        }
        Err(error) if reduced_atlas_grid || adaptive.is_some_and(Cell::get) => return Err(error),
        // Optional coarse rejection leaves the original fine entry unchanged.
        Err(_) => None,
    };
    check_cancelled(cancellation)?;
    Ok(correction)
}

/// Adds a fine atmosphere amount correction to a private copy of `state`.
/// Only the two atmosphere layers are unpacked, so ocean H/u and every scalar
/// stay unchanged; any rejection leaves `state` itself untouched.
fn apply_atmosphere_amount_correction(
    grid: &CubedSphereGrid,
    state: &LayeredClimateState,
    terrain_floor: &[f32],
    correction: &[Vec<[f64; 4]>],
    cancellation: &BuildCancellation,
) -> Result<LayeredClimateState, GlobalCirculationGenerationError> {
    let atmosphere = FAS_ATMOSPHERE_ROLES.len();
    let mut amounts = pack_mechanical_amounts(grid, state, terrain_floor, cancellation)?;
    let fine_volume: f64 = amounts[..atmosphere]
        .iter()
        .flatten()
        .map(|cell| cell[0])
        .sum();
    add_scaled_mechanical_amounts(&mut amounts[..atmosphere], 1.0, correction, cancellation)?;
    let mut trial = state
        .clone_cancellable(cancellation)
        .map_err(map_state_error)?;
    let retained_volume = unpack_mechanical_amounts(
        grid,
        (&FAS_ATMOSPHERE_ROLES, &amounts[..atmosphere]),
        &mut trial,
        terrain_floor,
        cancellation,
    )?;
    // The original fine ocean H/u were never unpacked or reprojected;
    // its already-enforced land constraint therefore remains unchanged.
    let volume_error = (retained_volume - fine_volume).abs() / fine_volume;
    if !volume_error.is_finite()
        || volume_error > crate::world::natural::GLOBAL_CIRCULATION_BUDGET_RELATIVE_ERROR_MAX
    {
        return Err(ClimateProjectionError::InvalidDomain {
            reason: format!(
                "FAS atmosphere volume relative error {volume_error} exceeds existing budget limit"
            ),
        }
        .into());
    }
    Ok(trial)
}

/// The start solve's accepted restricted FAS correction `δ_s`, carried
/// through P5 to the endpoint solve in place of that solve's own FAS block
/// (A8b §2.1, §3). Crate-private and transient: never published, cached, or
/// persisted. Its size is `2 N (32 B)`.
#[derive(Debug, Clone)]
pub(crate) struct StartAtmosphereFasCorrection {
    grid_fingerprint: [u8; 32],
    profile: ClimateModelProfile,
    model_fingerprint: [u8; 32],
    start_forcing_fingerprint: [u8; 32],
    /// `δ_s` per `FAS_ATMOSPHERE_ROLES` layer and fine cell, as `(V, P)`.
    amounts: MechanicalAmounts,
}

impl StartAtmosphereFasCorrection {
    fn new(
        grid: &CubedSphereGrid,
        profile: ClimateModelProfile,
        forcing: &GlobalClimateForcing,
        amounts: MechanicalAmounts,
    ) -> Self {
        Self {
            grid_fingerprint: *grid.fingerprint(),
            profile,
            model_fingerprint: super::global_circulation_model_fingerprint(profile),
            start_forcing_fingerprint: *forcing.fingerprint(),
            amounts,
        }
    }

    /// A8b §2.2a: a carrier from any other solve is a programming error.
    fn validate_for(
        &self,
        domain: &ClimateWorkDomainSnapshot,
        start: &GlobalCirculationSnapshot,
    ) -> Result<(), GlobalCirculationGenerationError> {
        let cells = domain.climate_surface().cells().len();
        let field = if self.grid_fingerprint != *domain.climate_grid_fingerprint() {
            "grid"
        } else if self.profile != start.profile() {
            "profile"
        } else if self.amounts.len() != FAS_ATMOSPHERE_ROLES.len() {
            "roles"
        } else if self.amounts.iter().any(|layer| layer.len() != cells) {
            "cell_count"
        } else if self.model_fingerprint
            != super::global_circulation_model_fingerprint(self.profile)
        {
            "model"
        } else if self.start_forcing_fingerprint != *start.checkpoint().forcing_fingerprint() {
            "start_forcing"
        } else {
            return Ok(());
        };
        Err(GlobalCirculationGenerationError::StartCorrectionMismatch { field })
    }

    /// Appends the A8b §6.2 reuse record: the start forcing and the bits of
    /// the injected `δ_s`.
    fn record_reuse(
        &self,
        hasher: &mut blake3::Hasher,
        cancellation: &BuildCancellation,
    ) -> Result<(), GlobalCirculationGenerationError> {
        let mut data = blake3::Hasher::new();
        for layer in &self.amounts {
            for (cell, value) in layer.iter().enumerate() {
                if cell % 256 == 0 {
                    check_cancelled(cancellation)?;
                }
                for component in value {
                    data.update(&component.to_le_bytes());
                }
            }
        }
        hasher.update(b"endpoint-start-fas-atmosphere-correction.v1\0");
        hasher.update(&self.start_forcing_fingerprint);
        hasher.update(data.finalize().as_bytes());
        Ok(())
    }
}

/// The endpoint's cycle-0 mechanical initial guess.
#[derive(Debug, Clone, Copy)]
pub(crate) enum MechanicalGuess<'a> {
    /// Today's restricted FAS block on this solve's own coarse problem.
    OwnFas,
    /// The start solve's correction `δ_s`, injected as `x_e0 + δ_s`.
    ReuseStart(&'a StartAtmosphereFasCorrection),
}

/// Which guess the published solve actually used (A8b §9.3 trace tags).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MechanicalGuessOutcome {
    OwnFas,
    Reused,
    /// The injected state failed its checks; the same solve ran its own FAS.
    InjectionRejected,
    /// The reuse solve failed; the published endpoint is a cold re-solve.
    RetriedCold,
}

/// One P4 solve's place in the causal chain: it selects the cycle-0 guess,
/// whether an accepted FAS correction is kept, and the trace label.
#[derive(Debug, Clone, Copy)]
enum SolveRole<'a> {
    Standalone,
    AtlasAdaptive(&'a Cell<bool>),
    Start,
    Endpoint(MechanicalGuess<'a>),
}

impl SolveRole<'_> {
    fn label(self) -> &'static str {
        match self {
            Self::Standalone => "standalone",
            Self::AtlasAdaptive(_) => "atlas-adaptive",
            Self::Start => "start",
            Self::Endpoint(_) => "endpoint",
        }
    }
}

struct CompletedSolve {
    snapshot: GlobalCirculationSnapshot,
    start_correction: Option<StartAtmosphereFasCorrection>,
    guess: MechanicalGuessOutcome,
}

/// `SEKAI_P4_TRACE` prints each solve's guess and per-cycle residual, E and
/// P to stderr (the `SEKAI_P5_TRACE` precedent); it never changes a result.
fn p4_trace_enabled() -> bool {
    std::env::var_os("SEKAI_P4_TRACE").is_some()
}

/// Offline-only solver schedule and capture for the A8b §9.2 reference
/// comparison. The reference schedules are temporary offline constants (A5
/// §7.50 convention); they exist only in test builds, so the product solve is
/// unchanged. Both cells are thread-local, so concurrent tests never interact.
#[cfg(test)]
pub(crate) mod offline {
    use std::cell::{Cell, RefCell};

    use super::MechanicalAmounts;
    use crate::world::natural::GlobalCirculationFields;

    /// Replacements for production schedule constants; `Default` is production.
    #[derive(Debug, Clone, Copy, Default)]
    pub(crate) struct OfflineSchedule {
        /// Replaces the profile's maximum formation cycles.
        pub(crate) maximum_formation_cycles: Option<u16>,
        /// Disables the converged stop, so every cycle up to the maximum runs.
        pub(crate) run_every_cycle: bool,
        /// Replaces the mechanical coarse cycles of the FAS block.
        pub(crate) mechanical_coarse_cycles: Option<u16>,
    }

    /// What one solve exposed; `fields` are the projection before any
    /// checkpoint or publication check, so a schedule beyond the profile
    /// horizon still yields them.
    #[derive(Debug, Default)]
    pub(crate) struct OfflineCapture {
        pub(crate) residuals: Vec<f64>,
        pub(crate) strain_geometry_builds: u32,
        pub(crate) strain_geometry_seconds: f64,
        /// The last accepted fine FAS correction `δ` of this solve, if any.
        pub(crate) fas_correction: Option<MechanicalAmounts>,
        pub(crate) fields: Option<GlobalCirculationFields>,
    }

    thread_local! {
        /// `Some` only inside `run`; every other test solve records nothing.
        static SCHEDULE: Cell<Option<OfflineSchedule>> = const { Cell::new(None) };
        static CAPTURE: RefCell<OfflineCapture> = RefCell::new(OfflineCapture::default());
    }

    /// Runs `solve` under `schedule` and returns what it captured.
    pub(crate) fn run<T>(
        schedule: OfflineSchedule,
        solve: impl FnOnce() -> T,
    ) -> (T, OfflineCapture) {
        CAPTURE.with(|capture| capture.take());
        SCHEDULE.with(|cell| cell.set(Some(schedule)));
        let result = solve();
        SCHEDULE.with(|cell| cell.set(None));
        (result, CAPTURE.with(|capture| capture.take()))
    }

    pub(super) fn schedule() -> OfflineSchedule {
        SCHEDULE.with(Cell::get).unwrap_or_default()
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn is_recording() -> bool {
        SCHEDULE.with(Cell::get).is_some()
    }

    pub(crate) fn record(update: impl FnOnce(&mut OfflineCapture)) {
        if SCHEDULE.with(Cell::get).is_some() {
            CAPTURE.with(|capture| update(&mut capture.borrow_mut()));
        }
    }
}

fn map_mechanical_remap_error(error: ConservativeRemapError) -> GlobalCirculationGenerationError {
    if error == ConservativeRemapError::Cancelled {
        GlobalCirculationGenerationError::Cancelled
    } else {
        ClimateProjectionError::Remap(error).into()
    }
}

fn map_mechanical_input_error(
    error: impl std::fmt::Display,
    cancellation: &BuildCancellation,
) -> GlobalCirculationGenerationError {
    if cancellation.is_cancelled() {
        GlobalCirculationGenerationError::Cancelled
    } else {
        GlobalCirculationGenerationError::InvalidForcing {
            reason: error.to_string(),
        }
    }
}

fn remap_mechanical_monthly_background(
    map: &ConservativeSurfaceMap,
    source: &[[f32; CLIMATE_MONTH_COUNT]],
    cancellation: &BuildCancellation,
) -> Result<Vec<[f32; CLIMATE_MONTH_COUNT]>, GlobalCirculationGenerationError> {
    let mut result = vec![[0.0; CLIMATE_MONTH_COUNT]; map.target_ref().cell_count() as usize];
    let mut column = vec![0.0; source.len()];
    for month in 0..CLIMATE_MONTH_COUNT {
        check_cancelled(cancellation)?;
        for (target, row) in column.iter_mut().zip(source) {
            *target = row[month];
        }
        let mapped = remap_intensive_f32_cancellable(map, &column, &|| cancellation.is_cancelled())
            .map_err(map_mechanical_remap_error)?;
        for (row, value) in result.iter_mut().zip(mapped) {
            row[month] = value;
        }
    }
    Ok(result)
}

// The seven monthly backgrounds are borrowed by both real grid consumers.
// A cycle always starts at January and resets the preceding-month endpoint
// before each production slow step; it is the existing projected map.
struct MechanicalCycleContext<'a, 'grid> {
    grid: &'grid CubedSphereGrid,
    integrator: &'a SplitExplicitRk3Integrator<'grid>,
    forcing: &'a PlanetForcing,
    ocean_edge_permeability: &'a [f32],
    terrain_floor: &'a [f32],
    temperature: [&'a [[f32; CLIMATE_MONTH_COUNT]]; 4],
    humidity: [&'a [[f32; CLIMATE_MONTH_COUNT]]; 2],
    deep_temperature: &'a [[f32; CLIMATE_MONTH_COUNT]],
}

fn parallel_layer_evaluation(profile: ClimateModelProfile, grid: &CubedSphereGrid) -> bool {
    #[cfg(test)]
    if offline::is_recording() {
        return false;
    }
    cfg!(not(target_arch = "wasm32"))
        && profile == ClimateModelProfile::C2LayeredV1
        && grid.face_resolution() >= ATLAS_STANDARD_CLIMATE_FACE_RESOLUTION
}

fn evaluate_slow_step(
    tendency: &LayeredTendencySystem<'_>,
    (state, forcing, ocean_edge_permeability): (&LayeredClimateState, &PlanetForcing, &[f32]),
    (month, duration_seconds, _parallel): (usize, f64, bool),
    (full_workspace, _fast_workspace): (
        &mut LayeredTendencyWorkspace,
        &mut LayeredTendencyWorkspace,
    ),
    cancellation: &BuildCancellation,
) -> Result<(LayeredClimateTendency, Option<LayeredClimateTendency>), ClimateIntegratorError> {
    let mut evaluate_full = || {
        tendency.evaluate_with_workspace_for_step(
            state,
            forcing,
            ocean_edge_permeability,
            month,
            duration_seconds,
            cancellation,
            full_workspace,
        )
    };
    #[cfg(not(target_arch = "wasm32"))]
    if _parallel {
        let (full, fast) = rayon::join(evaluate_full, || {
            tendency.evaluate_fast_with_workspace_validated(
                state,
                forcing,
                ocean_edge_permeability,
                cancellation,
                _fast_workspace,
            )
        });
        return Ok((full?, Some(fast?)));
    }
    Ok((evaluate_full()?, None))
}

fn advance_mechanical_cycle(
    context: &MechanicalCycleContext<'_, '_>,
    state: &mut LayeredClimateState,
    (full_workspace, fast_workspace): (
        &mut LayeredTendencyWorkspace,
        &mut LayeredTendencyWorkspace,
    ),
    cancellation: &BuildCancellation,
) -> Result<(), GlobalCirculationGenerationError> {
    let (slow_steps, dt) = context
        .integrator
        .slow_step_plan(GLOBAL_CIRCULATION_MACRO_STEP_SECONDS);
    let parallel_entry = parallel_layer_evaluation(state.profile(), context.grid);
    for month in 0..CLIMATE_MONTH_COUNT {
        let previous = (month + CLIMATE_MONTH_COUNT - 1) % CLIMATE_MONTH_COUNT;
        for _ in 0..slow_steps {
            check_cancelled(cancellation)?;
            for (layer, &role) in state.active_roles().iter().enumerate() {
                for (cell, (target, background)) in state
                    .temperature_c_mut(role)
                    .expect("C2 active temperature")
                    .iter_mut()
                    .zip(context.temperature[layer])
                    .enumerate()
                {
                    if cell % 256 == 0 {
                        check_cancelled(cancellation)?;
                    }
                    *target = background[previous];
                }
            }
            for (cell, (target, background)) in state
                .specific_humidity_mut()
                .iter_mut()
                .zip(context.humidity[0])
                .enumerate()
            {
                if cell % 256 == 0 {
                    check_cancelled(cancellation)?;
                }
                *target = background[previous];
            }
            for (cell, (target, background)) in state
                .upper_specific_humidity_mut()
                .expect("C2 upper humidity")
                .iter_mut()
                .zip(context.humidity[1])
                .enumerate()
            {
                if cell % 256 == 0 {
                    check_cancelled(cancellation)?;
                }
                *target = background[previous];
            }
            for (cell, (target, background)) in state
                .deep_ocean_temperature_c_mut()
                .expect("C2 deep temperature")
                .iter_mut()
                .zip(context.deep_temperature)
                .enumerate()
            {
                if cell % 256 == 0 {
                    check_cancelled(cancellation)?;
                }
                *target = background[previous];
            }
            let (declared, initial_fast) = evaluate_slow_step(
                &context.integrator.tendency_system(),
                (state, context.forcing, context.ocean_edge_permeability),
                (month, dt, parallel_entry),
                (full_workspace, fast_workspace),
                cancellation,
            )?;
            let independent_layers = parallel_entry.then_some(&mut *full_workspace);
            let result = context
                .integrator
                .advance_with_declared_tendency_and_phase_observer(
                    state,
                    (context.forcing, context.ocean_edge_permeability),
                    dt,
                    (&declared, initial_fast),
                    (
                        cancellation,
                        &mut |_| {},
                        (fast_workspace, independent_layers),
                    ),
                )?;
            *state = result.into_state();
            state.enforce_full_land_ocean_velocity(context.forcing, cancellation)?;
            state
                .validate_against_cancellable(context.grid, cancellation)
                .map_err(map_state_error)?;
            for &role in state.active_roles() {
                for (cell, &height) in state
                    .height_anomaly_m(role)
                    .expect("active height")
                    .iter()
                    .enumerate()
                {
                    if cell % 256 == 0 {
                        check_cancelled(cancellation)?;
                    }
                    LayeredTendencySystem::validated_fluid_layer_thickness_m(
                        f64::from(state.reference_thickness_m(role).expect("active reference")),
                        height,
                        if role == ClimateLayerRole::LowerAtmosphere {
                            context.terrain_floor[cell]
                        } else {
                            0.0
                        },
                        role,
                        cell,
                    )?;
                }
            }
        }
    }
    Ok(())
}

// Each active layer stores per-cell (V, Px, Py, Pz), with V=A*H_actual.
// This transient f64 coordinate is also used for signed defects. It is never
// interpreted as a physical state until explicitly unpacked and validated.
type MechanicalAmounts = Vec<Vec<[f64; 4]>>;

/// The leading active roles that a restricted FAS correction may write.
const FAS_ATMOSPHERE_ROLES: [ClimateLayerRole; 2] = [
    ClimateLayerRole::LowerAtmosphere,
    ClimateLayerRole::UpperAtmosphere,
];

// Each layer's area-weighted update must be small relative to the accumulated
// correction. Dividing the squared extensive difference by area yields the
// same norm as weighting an intensive difference by area.
fn coarse_atmosphere_update_is_small(
    grid: &CubedSphereGrid,
    (origin, previous, current): (&MechanicalAmounts, &MechanicalAmounts, &MechanicalAmounts),
) -> bool {
    let squared_limit = ATLAS_MECHANICAL_COARSE_RELATIVE_UPDATE_MAX.powi(2);
    (0..FAS_ATMOSPHERE_ROLES.len()).all(|layer| {
        let mut increment = [0.0; 2];
        let mut correction = [0.0; 2];
        for (cell, geometry) in grid.cells().iter().enumerate() {
            let inverse_area = geometry.area_m2().recip();
            for axis in 0..4 {
                let quantity = usize::from(axis != 0);
                let current = current[layer][cell][axis];
                increment[quantity] +=
                    inverse_area * (current - previous[layer][cell][axis]).powi(2);
                correction[quantity] +=
                    inverse_area * (current - origin[layer][cell][axis]).powi(2);
            }
        }
        increment
            .into_iter()
            .zip(correction)
            .all(|(step, total)| step <= squared_limit * total)
    })
}

fn pack_mechanical_amounts(
    grid: &CubedSphereGrid,
    state: &LayeredClimateState,
    floor: &[f32],
    cancellation: &BuildCancellation,
) -> Result<MechanicalAmounts, GlobalCirculationGenerationError> {
    let layout = ClimateLayerLayout::for_profile(state.profile());
    let mut amounts = Vec::with_capacity(state.active_roles().len());
    for &role in state.active_roles() {
        let rho = layout
            .layers()
            .iter()
            .find(|spec| spec.role() == role)
            .expect("active layer")
            .density_kg_m3();
        let mut values = Vec::with_capacity(grid.cell_count());
        for (cell, geometry) in grid.cells().iter().enumerate() {
            if cell % 256 == 0 {
                check_cancelled(cancellation)?;
            }
            let h = LayeredTendencySystem::validated_fluid_layer_thickness_m(
                f64::from(state.reference_thickness_m(role).expect("active reference")),
                state.height_anomaly_m(role).expect("active height")[cell],
                if role == ClimateLayerRole::LowerAtmosphere {
                    floor[cell]
                } else {
                    0.0
                },
                role,
                cell,
            )?;
            let volume = geometry.area_m2() * h;
            let velocity = state.velocity_m_s(role).expect("active velocity")[cell];
            values.push([
                volume,
                rho * volume * f64::from(velocity[0]),
                rho * volume * f64::from(velocity[1]),
                rho * volume * f64::from(velocity[2]),
            ]);
        }
        amounts.push(values);
    }
    Ok(amounts)
}

fn remap_mechanical_amounts(
    map: &ConservativeSurfaceMap,
    target_grid: &CubedSphereGrid,
    source: &[Vec<[f64; 4]>],
    cancellation: &BuildCancellation,
) -> Result<MechanicalAmounts, GlobalCirculationGenerationError> {
    let mut result = Vec::with_capacity(source.len());
    for layer in source {
        let mut target = vec![[0.0; 4]; map.target_ref().cell_count() as usize];
        let mut column = Vec::with_capacity(layer.len());
        for component in 0..4 {
            check_cancelled(cancellation)?;
            column.clear();
            for (cell, value) in layer.iter().enumerate() {
                if cell % 256 == 0 {
                    check_cancelled(cancellation)?;
                }
                column.push(value[component]);
            }
            let mapped =
                remap_extensive_f64_cancellable(map, &column, &|| cancellation.is_cancelled())
                    .map_err(map_mechanical_remap_error)?;
            for (cell, (value, &amount)) in target.iter_mut().zip(mapped.values()).enumerate() {
                if cell % 256 == 0 {
                    check_cancelled(cancellation)?;
                }
                value[component] = amount;
            }
        }
        for (cell, value) in target.iter_mut().enumerate() {
            if cell % 256 == 0 {
                check_cancelled(cancellation)?;
            }
            let radial = target_grid.cells()[cell].center_unit();
            let radial = crate::world::spatial::UnitVector3::new(radial[0], radial[1], radial[2])
                .expect("validated grid center has a finite nonzero direction");
            let tangent =
                crate::world::spatial::project_tangent([value[1], value[2], value[3]], radial);
            value[1..].copy_from_slice(&tangent);
        }
        result.push(target);
    }
    Ok(result)
}

fn add_scaled_mechanical_amounts(
    target: &mut [Vec<[f64; 4]>],
    scale: f64,
    increment: &[Vec<[f64; 4]>],
    cancellation: &BuildCancellation,
) -> Result<(), GlobalCirculationGenerationError> {
    for (layer, change) in target.iter_mut().zip(increment) {
        for (cell, (value, delta)) in layer.iter_mut().zip(change).enumerate() {
            if cell % 256 == 0 {
                check_cancelled(cancellation)?;
            }
            for component in 0..4 {
                value[component] += scale * delta[component];
            }
        }
    }
    Ok(())
}

fn fas_first_coarse_update(
    mut restricted_fine_image: MechanicalAmounts,
    mut first_coarse_image: MechanicalAmounts,
    cancellation: &BuildCancellation,
) -> Result<(MechanicalAmounts, MechanicalAmounts), GlobalCirculationGenerationError> {
    add_scaled_mechanical_amounts(
        &mut restricted_fine_image,
        -1.0,
        &first_coarse_image,
        cancellation,
    )?;
    add_scaled_mechanical_amounts(
        &mut first_coarse_image,
        1.0,
        &restricted_fine_image,
        cancellation,
    )?;
    Ok((restricted_fine_image, first_coarse_image))
}

fn unpack_mechanical_amounts(
    grid: &CubedSphereGrid,
    (roles, amounts): (&[ClimateLayerRole], &[Vec<[f64; 4]>]),
    state: &mut LayeredClimateState,
    floor: &[f32],
    cancellation: &BuildCancellation,
) -> Result<f64, GlobalCirculationGenerationError> {
    let layout = ClimateLayerLayout::for_profile(state.profile());
    let operators = CirculationOperators::new(grid);
    let mut atmosphere_volume = 0.0;
    for (&role, layer_amounts) in roles.iter().zip(amounts) {
        let rho = layout
            .layers()
            .iter()
            .find(|spec| spec.role() == role)
            .expect("active layer")
            .density_kg_m3();
        let reference = f64::from(state.reference_thickness_m(role).expect("active reference"));
        let mut intended_volume = 0.0;
        let mut retained_volume = 0.0;
        let mut representation_bound = 0.0;
        for (cell, (geometry, value)) in grid.cells().iter().zip(layer_amounts).enumerate() {
            if cell % 256 == 0 {
                check_cancelled(cancellation)?;
            }
            if value.iter().any(|value| !value.is_finite()) || value[0] <= 0.0 {
                return Err(ClimateProjectionError::InvalidDomain {
                    reason: format!("nonphysical FAS amount at {role:?}[{cell}]: {value:?}"),
                }
                .into());
            }
            let terrain = if role == ClimateLayerRole::LowerAtmosphere {
                floor[cell]
            } else {
                0.0
            };
            let exact_eta = value[0] / geometry.area_m2() - reference + f64::from(terrain);
            let eta = exact_eta as f32;
            let h = LayeredTendencySystem::validated_fluid_layer_thickness_m(
                reference, eta, terrain, role, cell,
            )?;
            let mass = rho * geometry.area_m2() * h;
            let velocity = [
                (value[1] / mass) as f32,
                (value[2] / mass) as f32,
                (value[3] / mass) as f32,
            ];
            if velocity.iter().any(|value| !value.is_finite()) {
                return Err(ClimateProjectionError::InvalidDomain {
                    reason: format!("nonfinite FAS velocity at {role:?}[{cell}]"),
                }
                .into());
            }
            state.height_anomaly_m_mut(role).expect("active height")[cell] = eta;
            state.velocity_m_s_mut(role).expect("active velocity")[cell] =
                operators.tangentize_cell_validated(cell, velocity);
            intended_volume += value[0];
            retained_volume += geometry.area_m2() * h;
            representation_bound += geometry.area_m2()
                * (f64::from(f32::EPSILON) * exact_eta.abs() + f64::from(f32::MIN_POSITIVE));
        }
        let count = grid.cell_count() as f64;
        representation_bound += count * f64::EPSILON / (1.0 - count * f64::EPSILON)
            * (intended_volume.abs() + retained_volume.abs());
        if (retained_volume - intended_volume).abs() > representation_bound {
            return Err(ClimateProjectionError::InvalidDomain {
                reason: format!("FAS amount quantization {role:?}: volume error {} exceeds {representation_bound}",
                    retained_volume - intended_volume),
            }.into());
        }
        if matches!(
            role,
            ClimateLayerRole::LowerAtmosphere | ClimateLayerRole::UpperAtmosphere
        ) {
            atmosphere_volume += retained_volume;
        }
    }
    state
        .validate_against_cancellable(grid, cancellation)
        .map_err(map_state_error)?;
    Ok(atmosphere_volume)
}

fn relative_state_residual(
    grid: &CubedSphereGrid,
    previous: &LayeredClimateState,
    current: &LayeredClimateState,
    cancellation: &BuildCancellation,
) -> Result<f64, GlobalCirculationGenerationError> {
    super::climate_state_formation_residual_cancellable(grid, previous, current, cancellation)
        .map_err(Into::into)
}

struct WorkClimatology {
    lower_wind: Vec<[[f32; 3]; CLIMATE_MONTH_COUNT]>,
    upper_wind: Option<Vec<[[f32; 3]; CLIMATE_MONTH_COUNT]>>,
    ocean_current: Vec<[[f32; 3]; CLIMATE_MONTH_COUNT]>,
    thermocline_current: Option<Vec<[[f32; 3]; CLIMATE_MONTH_COUNT]>>,
    air_temperature: Vec<[f32; CLIMATE_MONTH_COUNT]>,
    upper_air_temperature: Option<Vec<[f32; CLIMATE_MONTH_COUNT]>>,
    upper_humidity: Option<Vec<[f32; CLIMATE_MONTH_COUNT]>>,
    sea_temperature: Vec<[f32; CLIMATE_MONTH_COUNT]>,
    thermocline_temperature: Option<Vec<[f32; CLIMATE_MONTH_COUNT]>>,
    humidity: Vec<[f32; CLIMATE_MONTH_COUNT]>,
    evaporation: Vec<[f32; CLIMATE_MONTH_COUNT]>,
    precipitation: Vec<[f32; CLIMATE_MONTH_COUNT]>,
    orographic_precipitation: Vec<[f32; CLIMATE_MONTH_COUNT]>,
    absorbed_shortwave: Vec<[f32; CLIMATE_MONTH_COUNT]>,
    outgoing_longwave: Vec<[f32; CLIMATE_MONTH_COUNT]>,
    lower_height: Vec<[f32; CLIMATE_MONTH_COUNT]>,
    upper_height: Option<Vec<[f32; CLIMATE_MONTH_COUNT]>>,
    sea_height: Vec<[f32; CLIMATE_MONTH_COUNT]>,
    thermocline_height: Option<Vec<[f32; CLIMATE_MONTH_COUNT]>>,
    deep_temperature: Option<Vec<[f32; CLIMATE_MONTH_COUNT]>>,
}

#[derive(Debug, Clone, Copy, Default)]
struct FinalCycleBudget {
    evaporation_global_mean_mm_day: f64,
    precipitation_global_mean_mm_day: f64,
    absorbed_shortwave_global_mean_w_m2: f64,
    outgoing_longwave_global_mean_w_m2: f64,
    planetary_albedo_global_mean: f64,
}

impl FinalCycleBudget {
    fn water_closure_passes(self) -> bool {
        water_cycle_relative_imbalance(
            self.evaporation_global_mean_mm_day,
            self.precipitation_global_mean_mm_day,
        ) <= GLOBAL_CIRCULATION_WATER_CYCLE_RELATIVE_IMBALANCE_MAX
    }

    fn radiative_closure_passes(self) -> bool {
        (self.absorbed_shortwave_global_mean_w_m2 - self.outgoing_longwave_global_mean_w_m2).abs()
            <= GLOBAL_CIRCULATION_TOA_NET_ABS_MAX_W_M2
    }

    fn hard_closures_pass(self) -> bool {
        self.water_closure_passes() && self.radiative_closure_passes()
    }
}

fn continuation_needs_moisture_preconditioning(
    profile: ClimateModelProfile,
    state_residual: f64,
    budget: FinalCycleBudget,
    completed_cycles: u16,
    maximum_cycles: u16,
) -> bool {
    let background_ready = match profile {
        ClimateModelProfile::C1SingleLayerV1 | ClimateModelProfile::DiagnosticSeasonalV1 => {
            state_residual <= GLOBAL_CIRCULATION_WATER_CYCLE_RELATIVE_IMBALANCE_MAX
        }
        ClimateModelProfile::C2LayeredV1 => {
            state_residual <= FORMATION_RESIDUAL_TARGET
                && (budget.radiative_closure_passes() || completed_cycles >= maximum_cycles / 2)
        }
    };
    completed_cycles < maximum_cycles && background_ready && !budget.hard_closures_pass()
}

fn moisture_root_residual(budget: FinalCycleBudget) -> f64 {
    let scale = budget
        .evaporation_global_mean_mm_day
        .max(budget.precipitation_global_mean_mm_day);
    if scale == 0.0 {
        return 0.0;
    }
    (budget.evaporation_global_mean_mm_day - budget.precipitation_global_mean_mm_day) / scale
}

fn periodic_moisture_root_target() -> f64 {
    0.0
}

/// Chooses only a moisture initial guess for the next coupled cycle.
///
/// Candidate budgets replay the exact production thermodynamic/moisture
/// tendency over the latest monthly velocity path. The approximation is
/// never published: the normal split-explicit cycle must independently pass
/// the state, water, and TOA gates. Ridders' bracket-preserving method (1979),
/// DOI `10.1109/TCS.1979.1084580`, projects toward exact periodic balance
/// (`E - P = 0`). Any probe already inside the public feasible interval is
/// accepted; the following full coupled cycle remains the authoritative
/// verification.
/// The number of probes is bounded by the precision of the `f32` state it
/// scales, rather than an independently tuned iteration count. A still-open
/// budget may invoke the same bounded correction again within the profile's
/// existing formation-cycle horizon.
fn precondition_periodic_moisture(
    grid: &CubedSphereGrid,
    integrator: &SplitExplicitRk3Integrator<'_>,
    forcing: &crate::world::natural::PlanetForcing,
    ocean_edge_permeability: &[f32],
    monthly_background: &WorkClimatology,
    state: &mut LayeredClimateState,
    cancellation: &BuildCancellation,
) -> Result<(), GlobalCirculationGenerationError> {
    let base = state
        .clone_cancellable(cancellation)
        .map_err(map_state_error)?;
    let base_budget = probe_thermodynamic_water_cycle(
        grid,
        integrator,
        forcing,
        ocean_edge_permeability,
        monthly_background,
        &base,
        cancellation,
    )?;
    if base_budget.water_closure_passes() {
        return Ok(());
    }
    let base_residual = moisture_root_residual(base_budget);
    let wet = base_residual > 0.0;
    let mut boundary = base
        .clone_cancellable(cancellation)
        .map_err(map_state_error)?;
    set_moisture_boundary(&mut boundary, wet);
    let (initial_boundary_scale, initial_midpoint_scale) = initial_moisture_probe_scales(wet);
    let mut boundary_probe = evaluate_scaled_moisture_probe(
        grid,
        integrator,
        forcing,
        ocean_edge_permeability,
        monthly_background,
        &base,
        &boundary,
        initial_boundary_scale,
        cancellation,
    )?;
    let midpoint_probe = evaluate_scaled_moisture_probe(
        grid,
        integrator,
        forcing,
        ocean_edge_permeability,
        monthly_background,
        &base,
        &boundary,
        initial_midpoint_scale,
        cancellation,
    )?;
    let target_residual = periodic_moisture_root_target();
    let objective = |budget| moisture_root_residual(budget) - target_residual;
    let base_difference = objective(base_budget);
    let midpoint_residual = moisture_root_residual(midpoint_probe.budget);
    if midpoint_residual.abs() <= GLOBAL_CIRCULATION_WATER_CYCLE_RELATIVE_IMBALANCE_MAX {
        *state = midpoint_probe.initial;
        return Ok(());
    }
    let boundary_residual = moisture_root_residual(boundary_probe.budget);
    if boundary_residual.abs() <= GLOBAL_CIRCULATION_WATER_CYCLE_RELATIVE_IMBALANCE_MAX {
        *state = boundary_probe.initial;
        return Ok(());
    }
    let mut boundary_scale = boundary_probe.scale;
    let mut boundary_difference = objective(boundary_probe.budget);
    let mut cached_midpoint = None;
    if boundary_difference.signum() != base_difference.signum() {
        cached_midpoint = Some(midpoint_probe);
    } else {
        for _ in 1..f32::MANTISSA_DIGITS {
            check_cancelled(cancellation)?;
            boundary_scale = if wet {
                2.0 * boundary_scale
            } else {
                0.5 * boundary_scale
            };
            boundary_probe = evaluate_scaled_moisture_probe(
                grid,
                integrator,
                forcing,
                ocean_edge_permeability,
                monthly_background,
                &base,
                &boundary,
                boundary_scale,
                cancellation,
            )?;
            let residual = moisture_root_residual(boundary_probe.budget);
            if residual.abs() <= GLOBAL_CIRCULATION_WATER_CYCLE_RELATIVE_IMBALANCE_MAX {
                *state = boundary_probe.initial;
                return Ok(());
            }
            boundary_difference = objective(boundary_probe.budget);
            if boundary_difference.signum() != base_difference.signum() {
                break;
            }
        }
    }
    let boundary_difference =
        (boundary_difference.signum() != base_difference.signum()).then_some(boundary_difference);
    let Some(boundary_difference) = boundary_difference else {
        return Ok(());
    };

    let (mut left_scale, mut left_difference, mut right_scale, mut right_difference) =
        if boundary_scale < 1.0 {
            (boundary_scale, boundary_difference, 1.0, base_difference)
        } else {
            (1.0, base_difference, boundary_scale, boundary_difference)
        };
    let mut best_scale = if base_difference.abs() <= boundary_difference.abs() {
        1.0
    } else {
        boundary_scale
    };
    let mut best_difference = base_difference.abs().min(boundary_difference.abs());
    for _ in 0..f32::MANTISSA_DIGITS {
        check_cancelled(cancellation)?;
        let midpoint_scale = 0.5 * (left_scale + right_scale);
        let midpoint = if let Some(probe) = cached_midpoint.take() {
            debug_assert_eq!(probe.scale.to_bits(), midpoint_scale.to_bits());
            probe
        } else {
            evaluate_scaled_moisture_probe(
                grid,
                integrator,
                forcing,
                ocean_edge_permeability,
                monthly_background,
                &base,
                &boundary,
                midpoint_scale,
                cancellation,
            )?
        };
        let midpoint_budget = midpoint.budget;
        let midpoint_residual = moisture_root_residual(midpoint_budget);
        let midpoint_difference = objective(midpoint_budget);
        if midpoint_difference.abs() < best_difference {
            best_difference = midpoint_difference.abs();
            best_scale = midpoint_scale;
        }
        if midpoint_residual.abs() <= GLOBAL_CIRCULATION_WATER_CYCLE_RELATIVE_IMBALANCE_MAX {
            *state = midpoint.initial;
            return Ok(());
        }
        let Some(scale) = ridders_candidate(
            left_scale,
            left_difference,
            midpoint_scale,
            midpoint_difference,
            right_scale,
            right_difference,
        ) else {
            if midpoint_difference.signum() == left_difference.signum() {
                left_scale = midpoint_scale;
                left_difference = midpoint_difference;
            } else {
                right_scale = midpoint_scale;
                right_difference = midpoint_difference;
            }
            continue;
        };
        let candidate = evaluate_scaled_moisture_probe(
            grid,
            integrator,
            forcing,
            ocean_edge_permeability,
            monthly_background,
            &base,
            &boundary,
            scale,
            cancellation,
        )?;
        let budget = candidate.budget;
        let residual = moisture_root_residual(budget);
        let difference = objective(budget);
        if difference.abs() < best_difference {
            best_difference = difference.abs();
            best_scale = scale;
        }
        if residual.abs() <= GLOBAL_CIRCULATION_WATER_CYCLE_RELATIVE_IMBALANCE_MAX {
            *state = candidate.initial;
            return Ok(());
        }
        if midpoint_difference.signum() != difference.signum() {
            if midpoint_scale < scale {
                left_scale = midpoint_scale;
                left_difference = midpoint_difference;
                right_scale = scale;
                right_difference = difference;
            } else {
                left_scale = scale;
                left_difference = difference;
                right_scale = midpoint_scale;
                right_difference = midpoint_difference;
            }
        } else if left_difference.signum() != difference.signum() {
            right_scale = scale;
            right_difference = difference;
        } else {
            left_scale = scale;
            left_difference = difference;
        }
    }
    scale_moisture(&base, &boundary, best_scale, state);
    Ok(())
}

struct MoistureProbe {
    scale: f64,
    initial: LayeredClimateState,
    budget: FinalCycleBudget,
}

const fn initial_moisture_probe_scales(wet: bool) -> (f64, f64) {
    let boundary = if wet { 2.0 } else { 0.5 };
    (boundary, 0.5 * (1.0 + boundary))
}

#[allow(clippy::too_many_arguments)]
fn evaluate_scaled_moisture_probe(
    grid: &CubedSphereGrid,
    integrator: &SplitExplicitRk3Integrator<'_>,
    forcing: &crate::world::natural::PlanetForcing,
    ocean_edge_permeability: &[f32],
    monthly_background: &WorkClimatology,
    base: &LayeredClimateState,
    boundary: &LayeredClimateState,
    scale: f64,
    cancellation: &BuildCancellation,
) -> Result<MoistureProbe, GlobalCirculationGenerationError> {
    let mut initial = base
        .clone_cancellable(cancellation)
        .map_err(map_state_error)?;
    scale_moisture(base, boundary, scale, &mut initial);
    let budget = probe_thermodynamic_water_cycle(
        grid,
        integrator,
        forcing,
        ocean_edge_permeability,
        monthly_background,
        &initial,
        cancellation,
    )?;
    Ok(MoistureProbe {
        scale,
        initial,
        budget,
    })
}

/// Ridders' (1979) bracket-preserving exponential interpolation step.
///
/// DOI `10.1109/TCS.1979.1084580`. Returning `None` leaves the caller with
/// the already-evaluated bisection midpoint, so numerical degeneracy never
/// weakens the enclosing sign bracket or adds an ad-hoc tolerance.
fn ridders_candidate(
    left: f64,
    left_value: f64,
    midpoint: f64,
    midpoint_value: f64,
    right: f64,
    right_value: f64,
) -> Option<f64> {
    let radicand = midpoint_value.mul_add(midpoint_value, -left_value * right_value);
    if !radicand.is_finite() || radicand <= 0.0 {
        return None;
    }
    let candidate = midpoint
        + (midpoint - left) * (left_value - right_value).signum() * midpoint_value
            / radicand.sqrt();
    (candidate.is_finite() && candidate > left && candidate < right).then_some(candidate)
}

fn set_moisture_boundary(state: &mut LayeredClimateState, wet: bool) {
    if wet {
        let lower_temperature = state
            .temperature_c(ClimateLayerRole::LowerAtmosphere)
            .expect("lower atmosphere")
            .to_vec();
        for (humidity, temperature) in state
            .specific_humidity_mut()
            .iter_mut()
            .zip(lower_temperature)
        {
            *humidity = (*humidity).max(crate::world::natural::saturation_specific_humidity_kg_kg(
                f64::from(temperature),
            ) as f32);
        }
        if let Some(upper_temperature) = state
            .temperature_c(ClimateLayerRole::UpperAtmosphere)
            .map(<[f32]>::to_vec)
        {
            for (humidity, temperature) in state
                .upper_specific_humidity_mut()
                .expect("C2 upper humidity")
                .iter_mut()
                .zip(upper_temperature)
            {
                *humidity =
                    (*humidity).max(crate::world::natural::saturation_specific_humidity_kg_kg(
                        f64::from(temperature),
                    ) as f32);
            }
        }
    } else {
        state.specific_humidity_mut().fill(0.0);
        if let Some(upper) = state.upper_specific_humidity_mut() {
            upper.fill(0.0);
        }
    }
}

fn scale_moisture(
    base: &LayeredClimateState,
    boundary: &LayeredClimateState,
    scale: f64,
    target: &mut LayeredClimateState,
) {
    for (target, (base, boundary)) in target.specific_humidity_mut().iter_mut().zip(
        base.specific_humidity()
            .iter()
            .zip(boundary.specific_humidity()),
    ) {
        *target = scale_moisture_value(*base, *boundary, scale);
    }
    if let (Some(target), Some(base), Some(boundary)) = (
        target.upper_specific_humidity_mut(),
        base.upper_specific_humidity(),
        boundary.upper_specific_humidity(),
    ) {
        for (target, (base, boundary)) in target.iter_mut().zip(base.iter().zip(boundary)) {
            *target = scale_moisture_value(*base, *boundary, scale);
        }
    }
}

/// Parameterizes the scalar water-inventory search without changing its
/// normalized spatial tracer pattern before a cell reaches saturation.
///
/// Drying and wetting apply one common multiplier and wet cells cap only at
/// the physical saturation boundary. This is the unique one-parameter
/// homotopy with those two invariants; unlike additive
/// interpolation toward saturation, it cannot inject most of the trial water
/// into an already-hot, initially dry mountain cell merely because that
/// cell's saturation value is large.
fn scale_moisture_value(base: f32, boundary: f32, scale: f64) -> f32 {
    debug_assert!(scale.is_finite() && scale >= 0.0);
    let scaled = f64::from(base) * scale;
    if scale <= 1.0 {
        scaled as f32
    } else {
        scaled.min(f64::from(boundary)) as f32
    }
}

fn probe_thermodynamic_water_cycle(
    grid: &CubedSphereGrid,
    integrator: &SplitExplicitRk3Integrator<'_>,
    forcing: &crate::world::natural::PlanetForcing,
    ocean_edge_permeability: &[f32],
    monthly_background: &WorkClimatology,
    initial: &LayeredClimateState,
    cancellation: &BuildCancellation,
) -> Result<FinalCycleBudget, GlobalCirculationGenerationError> {
    let mut state = initial
        .clone_cancellable(cancellation)
        .map_err(map_state_error)?;
    let mut evaluation_state = state
        .clone_cancellable(cancellation)
        .map_err(map_state_error)?;
    let mut tendency_workspace = LayeredTendencyWorkspace::for_grid(grid);
    let total_area = grid.cells().iter().map(|cell| cell.area_m2()).sum::<f64>();
    let mut evaporation = 0.0_f64;
    let mut precipitation = 0.0_f64;
    let tendency_system = integrator.tendency_system();
    let (slow_step_count, slow_step_seconds) =
        integrator.slow_step_plan(GLOBAL_CIRCULATION_MACRO_STEP_SECONDS);
    let phase_weight = slow_step_seconds / GLOBAL_CIRCULATION_MACRO_STEP_SECONDS;
    for month in 0..CLIMATE_MONTH_COUNT {
        check_cancelled(cancellation)?;
        let background_month = (month + CLIMATE_MONTH_COUNT - 1) % CLIMATE_MONTH_COUNT;
        for _ in 0..slow_step_count {
            evaluation_state
                .specific_humidity_mut()
                .copy_from_slice(state.specific_humidity());
            if let (Some(target), Some(source)) = (
                evaluation_state.upper_specific_humidity_mut(),
                state.upper_specific_humidity(),
            ) {
                target.copy_from_slice(source);
            }
            for role in state.active_roles() {
                evaluation_state
                    .temperature_c_mut(*role)
                    .expect("active temperature role")
                    .copy_from_slice(state.temperature_c(*role).expect("active temperature role"));
            }
            if let (Some(target), Some(source)) = (
                evaluation_state.deep_ocean_temperature_c_mut(),
                state.deep_ocean_temperature_c(),
            ) {
                target.copy_from_slice(source);
            }
            for cell in 0..grid.cell_count() {
                if cell % 256 == 0 {
                    check_cancelled(cancellation)?;
                }
                evaluation_state
                    .velocity_m_s_mut(ClimateLayerRole::LowerAtmosphere)
                    .expect("lower atmosphere")[cell] =
                    monthly_background.lower_wind[cell][background_month];
                evaluation_state
                    .velocity_m_s_mut(ClimateLayerRole::OceanMixedLayer)
                    .expect("mixed layer")[cell] =
                    monthly_background.ocean_current[cell][background_month];
                if let (Some(target), Some(source)) = (
                    evaluation_state.velocity_m_s_mut(ClimateLayerRole::UpperAtmosphere),
                    monthly_background.upper_wind.as_ref(),
                ) {
                    target[cell] = source[cell][background_month];
                }
                if let (Some(target), Some(source)) = (
                    evaluation_state.velocity_m_s_mut(ClimateLayerRole::OceanThermocline),
                    monthly_background.thermocline_current.as_ref(),
                ) {
                    target[cell] = source[cell][background_month];
                }
                evaluation_state
                    .height_anomaly_m_mut(ClimateLayerRole::LowerAtmosphere)
                    .expect("lower atmosphere")[cell] =
                    monthly_background.lower_height[cell][background_month];
                evaluation_state
                    .height_anomaly_m_mut(ClimateLayerRole::OceanMixedLayer)
                    .expect("mixed layer")[cell] =
                    monthly_background.sea_height[cell][background_month];
                if let (Some(target), Some(source)) = (
                    evaluation_state.height_anomaly_m_mut(ClimateLayerRole::UpperAtmosphere),
                    monthly_background.upper_height.as_ref(),
                ) {
                    target[cell] = source[cell][background_month];
                }
                if let (Some(target), Some(source)) = (
                    evaluation_state.height_anomaly_m_mut(ClimateLayerRole::OceanThermocline),
                    monthly_background.thermocline_height.as_ref(),
                ) {
                    target[cell] = source[cell][background_month];
                }
            }
            let tendency = tendency_system
                .evaluate_thermodynamic_moisture_with_workspace_for_step(
                    &evaluation_state,
                    forcing,
                    ocean_edge_permeability,
                    month,
                    slow_step_seconds,
                    cancellation,
                    &mut tendency_workspace,
                )?;
            for (cell, record) in grid.cells().iter().enumerate() {
                if cell % 256 == 0 {
                    check_cancelled(cancellation)?;
                }
                evaporation += phase_weight
                    * record.area_m2()
                    * f64::from(tendency.evaporation_rate_mm_s()[cell]);
                precipitation += phase_weight
                    * record.area_m2()
                    * f64::from(tendency.precipitation_rate_mm_s()[cell]);
            }
            for (humidity, rate) in state
                .specific_humidity_mut()
                .iter_mut()
                .zip(tendency.specific_humidity_tendency_s_inv())
            {
                *humidity =
                    (f64::from(*humidity) + slow_step_seconds * f64::from(*rate)).max(0.0) as f32;
            }
            if let (Some(humidity), Some(rate)) = (
                state.upper_specific_humidity_mut(),
                tendency.upper_specific_humidity_tendency_s_inv(),
            ) {
                for (humidity, rate) in humidity.iter_mut().zip(rate) {
                    *humidity = (f64::from(*humidity) + slow_step_seconds * f64::from(*rate))
                        .max(0.0) as f32;
                }
            }
            for role in state.active_roles().to_vec() {
                for (temperature, rate) in state
                    .temperature_c_mut(role)
                    .expect("active temperature role")
                    .iter_mut()
                    .zip(
                        tendency
                            .temperature_tendency_k_s(role)
                            .expect("active temperature tendency"),
                    )
                {
                    *temperature =
                        (f64::from(*temperature) + slow_step_seconds * f64::from(*rate)) as f32;
                }
            }
            if let (Some(temperature), Some(rate)) = (
                state.deep_ocean_temperature_c_mut(),
                tendency.deep_ocean_temperature_tendency_k_s(),
            ) {
                for (temperature, rate) in temperature.iter_mut().zip(rate) {
                    *temperature =
                        (f64::from(*temperature) + slow_step_seconds * f64::from(*rate)) as f32;
                }
            }
            state
                .validate_against_cancellable(grid, cancellation)
                .map_err(map_state_error)?;
        }
    }
    let weight = total_area * CLIMATE_MONTH_COUNT as f64;
    Ok(FinalCycleBudget {
        evaporation_global_mean_mm_day: evaporation * 86_400.0 / weight,
        precipitation_global_mean_mm_day: precipitation * 86_400.0 / weight,
        ..FinalCycleBudget::default()
    })
}

impl WorkClimatology {
    fn new(count: usize, profile: ClimateModelProfile) -> Self {
        let c2 = profile == ClimateModelProfile::C2LayeredV1;
        Self {
            lower_wind: vec![[[0.0; 3]; CLIMATE_MONTH_COUNT]; count],
            upper_wind: c2.then(|| vec![[[0.0; 3]; CLIMATE_MONTH_COUNT]; count]),
            ocean_current: vec![[[0.0; 3]; CLIMATE_MONTH_COUNT]; count],
            thermocline_current: c2.then(|| vec![[[0.0; 3]; CLIMATE_MONTH_COUNT]; count]),
            air_temperature: vec![[0.0; CLIMATE_MONTH_COUNT]; count],
            upper_air_temperature: c2.then(|| vec![[0.0; CLIMATE_MONTH_COUNT]; count]),
            upper_humidity: c2.then(|| vec![[0.0; CLIMATE_MONTH_COUNT]; count]),
            sea_temperature: vec![[0.0; CLIMATE_MONTH_COUNT]; count],
            thermocline_temperature: c2.then(|| vec![[0.0; CLIMATE_MONTH_COUNT]; count]),
            humidity: vec![[0.0; CLIMATE_MONTH_COUNT]; count],
            evaporation: vec![[0.0; CLIMATE_MONTH_COUNT]; count],
            precipitation: vec![[0.0; CLIMATE_MONTH_COUNT]; count],
            orographic_precipitation: vec![[0.0; CLIMATE_MONTH_COUNT]; count],
            absorbed_shortwave: vec![[0.0; CLIMATE_MONTH_COUNT]; count],
            outgoing_longwave: vec![[0.0; CLIMATE_MONTH_COUNT]; count],
            lower_height: vec![[0.0; CLIMATE_MONTH_COUNT]; count],
            upper_height: c2.then(|| vec![[0.0; CLIMATE_MONTH_COUNT]; count]),
            sea_height: vec![[0.0; CLIMATE_MONTH_COUNT]; count],
            thermocline_height: c2.then(|| vec![[0.0; CLIMATE_MONTH_COUNT]; count]),
            deep_temperature: c2.then(|| vec![[0.0; CLIMATE_MONTH_COUNT]; count]),
        }
    }

    fn record_month(
        &mut self,
        state: &LayeredClimateState,
        tendency: &super::LayeredClimateTendency,
        forcing: &GlobalClimateForcing,
        phase_substep: (usize, u32),
        cancellation: &BuildCancellation,
    ) -> Result<(), GlobalCirculationGenerationError> {
        let (month, slow_step) = phase_substep;
        if let Some(target) = &mut self.upper_air_temperature {
            copy_scalar_month(
                target,
                state
                    .temperature_c(ClimateLayerRole::UpperAtmosphere)
                    .expect("C2 upper temperature"),
                month,
                cancellation,
            )?;
        }
        if let Some(target) = &mut self.upper_humidity {
            copy_scalar_month(
                target,
                state.upper_specific_humidity().expect("C2 upper humidity"),
                month,
                cancellation,
            )?;
        }
        // Equal-duration steps come from the integrator's shared plan. Reset
        // on the first sample of each new cycle; retain month-end state fields
        // while averaging fluxes over the complete forcing phase.
        let mean_flux =
            |previous: f32, sample: f64| mean_monthly_substep_flux(previous, sample, slow_step);
        copy_vector_month(
            &mut self.lower_wind,
            state
                .velocity_m_s(ClimateLayerRole::LowerAtmosphere)
                .expect("lower atmosphere"),
            month,
            cancellation,
        )?;
        copy_vector_month(
            &mut self.ocean_current,
            state
                .velocity_m_s(ClimateLayerRole::OceanMixedLayer)
                .expect("mixed layer"),
            month,
            cancellation,
        )?;
        if let Some(target) = &mut self.thermocline_current {
            copy_vector_month(
                target,
                state
                    .velocity_m_s(ClimateLayerRole::OceanThermocline)
                    .expect("C2 thermocline"),
                month,
                cancellation,
            )?;
        }
        copy_scalar_month(
            &mut self.air_temperature,
            state
                .temperature_c(ClimateLayerRole::LowerAtmosphere)
                .expect("lower atmosphere"),
            month,
            cancellation,
        )?;
        copy_scalar_month(
            &mut self.sea_temperature,
            state
                .physical_view()
                .temperature_c(ClimateLayerRole::OceanMixedLayer)
                .expect("mixed layer"),
            month,
            cancellation,
        )?;
        copy_scalar_month(
            &mut self.humidity,
            state.specific_humidity(),
            month,
            cancellation,
        )?;
        for (cell, (target, rate)) in self
            .evaporation
            .iter_mut()
            .zip(tendency.evaporation_rate_mm_s())
            .enumerate()
        {
            if cell % 256 == 0 {
                check_cancelled(cancellation)?;
            }
            target[month] = mean_flux(target[month], f64::from(*rate) * 86_400.0);
        }
        for (cell, (target, rate)) in self
            .precipitation
            .iter_mut()
            .zip(tendency.precipitation_rate_mm_s())
            .enumerate()
        {
            if cell % 256 == 0 {
                check_cancelled(cancellation)?;
            }
            target[month] = mean_flux(target[month], f64::from(*rate) * 86_400.0);
        }
        for cell in 0..self.absorbed_shortwave.len() {
            if cell % 256 == 0 {
                check_cancelled(cancellation)?;
            }
            let absorbed_shortwave =
                f64::from(forcing.planet_forcing().monthly_absorbed_shortwave_w_m2()[cell][month]);
            let outgoing_longwave =
                absorbed_shortwave - tendency.external_radiative_heat_flux_w_m2()[cell];
            if !absorbed_shortwave.is_finite()
                || absorbed_shortwave < 0.0
                || !outgoing_longwave.is_finite()
                || outgoing_longwave < 0.0
            {
                return Err(GlobalCirculationGenerationError::InvalidRadiativeFlux {
                    cell,
                    month,
                    absorbed_shortwave,
                    outgoing_longwave,
                });
            }
            self.absorbed_shortwave[cell][month] =
                mean_flux(self.absorbed_shortwave[cell][month], absorbed_shortwave);
            self.outgoing_longwave[cell][month] =
                mean_flux(self.outgoing_longwave[cell][month], outgoing_longwave);
        }
        for (cell, (target, rate)) in self
            .orographic_precipitation
            .iter_mut()
            .zip(tendency.orographic_precipitation_rate_mm_s())
            .enumerate()
        {
            if cell % 256 == 0 {
                check_cancelled(cancellation)?;
            }
            target[month] = mean_flux(target[month], f64::from(*rate) * 86_400.0);
        }
        copy_scalar_month(
            &mut self.lower_height,
            state
                .height_anomaly_m(ClimateLayerRole::LowerAtmosphere)
                .expect("lower atmosphere"),
            month,
            cancellation,
        )?;
        copy_scalar_month(
            &mut self.sea_height,
            state
                .height_anomaly_m(ClimateLayerRole::OceanMixedLayer)
                .expect("mixed layer"),
            month,
            cancellation,
        )?;
        if let Some(target) = &mut self.upper_wind {
            copy_vector_month(
                target,
                state
                    .velocity_m_s(ClimateLayerRole::UpperAtmosphere)
                    .expect("C2 upper atmosphere"),
                month,
                cancellation,
            )?;
        }
        if let Some(target) = &mut self.thermocline_temperature {
            copy_scalar_month(
                target,
                state
                    .temperature_c(ClimateLayerRole::OceanThermocline)
                    .expect("C2 thermocline"),
                month,
                cancellation,
            )?;
        }
        if let Some(target) = &mut self.upper_height {
            copy_scalar_month(
                target,
                state
                    .height_anomaly_m(ClimateLayerRole::UpperAtmosphere)
                    .expect("C2 upper atmosphere"),
                month,
                cancellation,
            )?;
        }
        if let Some(target) = &mut self.thermocline_height {
            copy_scalar_month(
                target,
                state
                    .height_anomaly_m(ClimateLayerRole::OceanThermocline)
                    .expect("C2 thermocline"),
                month,
                cancellation,
            )?;
        }
        if let (Some(target), Some(deep)) =
            (&mut self.deep_temperature, state.deep_ocean_temperature_c())
        {
            copy_scalar_month(target, deep, month, cancellation)?;
        }
        check_cancelled(cancellation)?;
        Ok(())
    }

    fn final_cycle_budget(
        &self,
        grid: &CubedSphereGrid,
        forcing: &GlobalClimateForcing,
        cancellation: &BuildCancellation,
    ) -> Result<FinalCycleBudget, GlobalCirculationGenerationError> {
        let mut evaporation = 0.0_f64;
        let mut precipitation = 0.0_f64;
        let mut absorbed_shortwave = 0.0_f64;
        let mut outgoing_longwave = 0.0_f64;
        let mut incoming_shortwave = 0.0_f64;
        let mut reflected_shortwave = 0.0_f64;
        let mut area_months = 0.0_f64;
        for (cell, record) in grid.cells().iter().enumerate() {
            if cell % 256 == 0 {
                check_cancelled(cancellation)?;
            }
            let area = record.area_m2();
            let planetary_albedo = crate::world::natural::planetary_albedo_from_surface(f64::from(
                forcing.planet_forcing().surface_albedo()[cell],
            ));
            for month in 0..CLIMATE_MONTH_COUNT {
                evaporation += area * f64::from(self.evaporation[cell][month]);
                precipitation += area * f64::from(self.precipitation[cell][month]);
                absorbed_shortwave += area * f64::from(self.absorbed_shortwave[cell][month]);
                outgoing_longwave += area * f64::from(self.outgoing_longwave[cell][month]);
                let incoming = EARTH_NOMINAL_TOTAL_SOLAR_IRRADIANCE_W_M2
                    * f64::from(forcing.monthly_insolation_fraction()[cell][month]);
                incoming_shortwave += area * incoming;
                reflected_shortwave += area * incoming * planetary_albedo;
                area_months += area;
            }
        }
        check_cancelled(cancellation)?;
        if !area_months.is_finite() || area_months <= 0.0 || incoming_shortwave <= 0.0 {
            return Err(GlobalCirculationGenerationError::InvalidFinalCycleBudget);
        }
        Ok(FinalCycleBudget {
            evaporation_global_mean_mm_day: evaporation / area_months,
            precipitation_global_mean_mm_day: precipitation / area_months,
            absorbed_shortwave_global_mean_w_m2: absorbed_shortwave / area_months,
            outgoing_longwave_global_mean_w_m2: outgoing_longwave / area_months,
            planetary_albedo_global_mean: reflected_shortwave / incoming_shortwave,
        })
    }

    fn project(
        mut self,
        surface: &SphericalSurfaceSnapshot,
        (grid, domain): (&CubedSphereGrid, &ClimateWorkDomainSnapshot),
        forcing: &GlobalClimateForcing,
        cancellation: &BuildCancellation,
        observer: &mut impl FnMut(GlobalCirculationPhase),
    ) -> Result<(GlobalCirculationFields, f64), GlobalCirculationGenerationError> {
        if let Some(upper_wind) = &self.upper_wind {
            let layout = ClimateLayerLayout::for_profile(ClimateModelProfile::C2LayeredV1);
            let reference_depths = [
                ClimateLayerRole::LowerAtmosphere,
                ClimateLayerRole::UpperAtmosphere,
            ]
            .map(|role| {
                layout
                    .layers()
                    .iter()
                    .find(|layer| layer.role() == role)
                    .expect("C2 atmosphere is declared")
                    .reference_thickness_m()
            });
            let terrain_floor = LayeredTendencySystem::lower_atmosphere_terrain_floor_m(
                forcing.relative_elevation_m(),
                forcing.planet_forcing().land_fraction(),
            );
            let upper_height = self.upper_height.as_ref().expect("C2 upper height");
            // Monthly backgrounds retain layer means for solver replay. Only
            // the consumed publication buffer becomes a surface diagnostic;
            // reconstruct on the work grid before horizontal remapping.
            for (cell, lower_months) in self.lower_wind.iter_mut().enumerate() {
                if cell % 256 == 0 {
                    check_cancelled(cancellation)?;
                }
                for (month, lower) in lower_months.iter_mut().enumerate() {
                    let lower_depth = LayeredTendencySystem::validated_fluid_layer_thickness_m(
                        reference_depths[0],
                        self.lower_height[cell][month],
                        terrain_floor[cell],
                        ClimateLayerRole::LowerAtmosphere,
                        cell,
                    )?;
                    let upper_depth = LayeredTendencySystem::validated_fluid_layer_thickness_m(
                        reference_depths[1],
                        upper_height[cell][month],
                        0.0,
                        ClimateLayerRole::UpperAtmosphere,
                        cell,
                    )?;
                    *lower = reconstruct_atmosphere_surface_wind_m_s(
                        *lower,
                        upper_wind[cell][month],
                        atmosphere_surface_wind_weights(lower_depth, upper_depth),
                    )
                    .map(|value| value as f32);
                }
            }
        }
        // Refined source cells receive the footprint mean of the continuous wind
        // reconstruction between the work-grid centres.
        // On coarser targets retain the existing area average.
        let average = |wind: &[[[f32; 3]; CLIMATE_MONTH_COUNT]]| {
            project_monthly_tangent_vectors_cancellable(domain, surface, wind, cancellation)
        };
        let (lower_wind, upper_wind) = match self.upper_wind {
            Some(upper) if surface.cells().len() > grid.cell_count() => {
                let [low, high] = super::wind_projection::refine(
                    grid,
                    domain,
                    surface,
                    [&self.lower_wind, &upper],
                    cancellation,
                )?;
                (low, Some(high))
            }
            Some(upper) => (average(&self.lower_wind)?, Some(average(&upper)?)),
            None => (average(&self.lower_wind)?, None),
        };
        observer(GlobalCirculationPhase::ProjectionFieldCompleted);
        let mut ocean_current = project_monthly_tangent_vectors_cancellable(
            domain,
            surface,
            &self.ocean_current,
            cancellation,
        )?;
        observer(GlobalCirculationPhase::PublicationStarted);
        // The ocean current is defined on water only. Conservative remapping
        // from the coarse work grid spreads a wet work cell's velocity across
        // every source cell it covers, including the dry ones, so publication
        // masks the field with the released land/ocean classification rather
        // than with the sub-cell land area fraction: a cell can sit above sea
        // level, and therefore publish as land, while still holding some water
        // area (design 2026-09-03 A4 Task 7).
        for (cell, (vectors, &publishes_land)) in ocean_current
            .iter_mut()
            .zip(forcing.source_publishes_land())
            .enumerate()
        {
            if cell % 256 == 0 {
                check_cancelled(cancellation)?;
            }
            if publishes_land == 1.0 {
                *vectors = [[0.0; 3]; CLIMATE_MONTH_COUNT];
            }
        }
        let air = project_monthly_intensive_scalar_cancellable(
            domain,
            &self.air_temperature,
            cancellation,
        )?;
        let sea = project_monthly_intensive_scalar_cancellable(
            domain,
            &self.sea_temperature,
            cancellation,
        )?;
        let humidity =
            project_monthly_intensive_scalar_cancellable(domain, &self.humidity, cancellation)?;
        let evaporation =
            project_monthly_extensive_rate_cancellable(domain, &self.evaporation, cancellation)?;
        let precipitation =
            project_monthly_extensive_rate_cancellable(domain, &self.precipitation, cancellation)?;
        let orographic_precipitation = project_monthly_extensive_rate_cancellable(
            domain,
            &self.orographic_precipitation,
            cancellation,
        )?;
        let surface_albedo = project_intensive_scalar_cancellable(
            domain,
            forcing.planet_forcing().surface_albedo(),
            cancellation,
        )?;
        let absorbed_shortwave = project_monthly_extensive_rate_cancellable(
            domain,
            &self.absorbed_shortwave,
            cancellation,
        )?;
        let outgoing_longwave = project_monthly_extensive_rate_cancellable(
            domain,
            &self.outgoing_longwave,
            cancellation,
        )?;
        let precipitation_relative_error = precipitation
            .max_relative_conservation_error()
            .max(evaporation.max_relative_conservation_error())
            .max(orographic_precipitation.max_relative_conservation_error());
        let lower_height =
            project_monthly_intensive_scalar_cancellable(domain, &self.lower_height, cancellation)?;
        let sea_height =
            project_monthly_intensive_scalar_cancellable(domain, &self.sea_height, cancellation)?;
        observer(GlobalCirculationPhase::ProjectionHalfway);
        check_cancelled(cancellation)?;
        if let (
            Some(upper_wind),
            Some(thermocline_temperature),
            Some(upper_height),
            Some(thermocline_height),
            Some(deep_temperature),
        ) = (
            upper_wind,
            self.thermocline_temperature,
            self.upper_height,
            self.thermocline_height,
            self.deep_temperature,
        ) {
            let mut shear = Vec::with_capacity(upper_wind.len());
            for (cell, (upper, lower)) in upper_wind.iter().zip(&lower_wind).enumerate() {
                if cell % 256 == 0 {
                    check_cancelled(cancellation)?;
                }
                shear.push(std::array::from_fn(|month| {
                    std::array::from_fn(|component| {
                        upper[month][component] - lower[month][component]
                    })
                }));
            }
            let projected_thermocline_height = project_monthly_intensive_scalar_cancellable(
                domain,
                &thermocline_height,
                cancellation,
            )?;
            let reference_depth = ClimateLayerLayout::for_profile(ClimateModelProfile::C2LayeredV1)
                .layers()
                .iter()
                .find(|layer| layer.role() == ClimateLayerRole::OceanThermocline)
                .expect("locked C2 thermocline")
                .reference_thickness_m() as f32;
            let mut thermocline_depth =
                Vec::with_capacity(projected_thermocline_height.values().len());
            for (cell, months) in projected_thermocline_height.values().iter().enumerate() {
                if cell % 256 == 0 {
                    check_cancelled(cancellation)?;
                }
                thermocline_depth.push(months.map(|height| reference_depth + height));
            }
            let thermocline_temperature = project_monthly_intensive_scalar_cancellable(
                domain,
                &thermocline_temperature,
                cancellation,
            )?;
            let upper_height =
                project_monthly_intensive_scalar_cancellable(domain, &upper_height, cancellation)?;
            let deep_temperature = project_monthly_intensive_scalar_cancellable(
                domain,
                &deep_temperature,
                cancellation,
            )?;
            let cancelled = || cancellation.is_cancelled();
            let fields = GlobalCirculationFields::new_c2_cancellable(
                MonthlyVector3Field::from_values_cancellable(lower_wind, &cancelled)?,
                MonthlyVector3Field::from_values_cancellable(upper_wind, &cancelled)?,
                MonthlyVector3Field::from_values_cancellable(shear, &cancelled)?,
                MonthlyVector3Field::from_values_cancellable(ocean_current, &cancelled)?,
                MonthlyScalarField::from_values_cancellable(air.into_values(), &cancelled)?,
                MonthlyScalarField::from_values_cancellable(sea.into_values(), &cancelled)?,
                surface_albedo,
                MonthlyScalarField::from_values_cancellable(
                    absorbed_shortwave.into_values(),
                    &cancelled,
                )?,
                MonthlyScalarField::from_values_cancellable(
                    outgoing_longwave.into_values(),
                    &cancelled,
                )?,
                MonthlyScalarField::from_values_cancellable(
                    thermocline_temperature.into_values(),
                    &cancelled,
                )?,
                MonthlyScalarField::from_values_cancellable(thermocline_depth, &cancelled)?,
                MonthlyScalarField::from_values_cancellable(humidity.into_values(), &cancelled)?,
                MonthlyScalarField::from_values_cancellable(evaporation.into_values(), &cancelled)?,
                MonthlyScalarField::from_values_cancellable(
                    precipitation.into_values(),
                    &cancelled,
                )?,
                MonthlyScalarField::from_values_cancellable(
                    orographic_precipitation.into_values(),
                    &cancelled,
                )?,
                MonthlyScalarField::from_values_cancellable(
                    lower_height.into_values(),
                    &cancelled,
                )?,
                MonthlyScalarField::from_values_cancellable(
                    upper_height.into_values(),
                    &cancelled,
                )?,
                MonthlyScalarField::from_values_cancellable(sea_height.into_values(), &cancelled)?,
                MonthlyScalarField::from_values_cancellable(
                    projected_thermocline_height.into_values(),
                    &cancelled,
                )?,
                MonthlyScalarField::from_values_cancellable(
                    deep_temperature.into_values(),
                    &cancelled,
                )?,
                &cancelled,
            )?;
            Ok((fields, precipitation_relative_error))
        } else {
            let cancelled = || cancellation.is_cancelled();
            let fields = GlobalCirculationFields::new_c1_cancellable(
                MonthlyVector3Field::from_values_cancellable(lower_wind, &cancelled)?,
                MonthlyVector3Field::from_values_cancellable(ocean_current, &cancelled)?,
                MonthlyScalarField::from_values_cancellable(air.into_values(), &cancelled)?,
                MonthlyScalarField::from_values_cancellable(sea.into_values(), &cancelled)?,
                surface_albedo,
                MonthlyScalarField::from_values_cancellable(
                    absorbed_shortwave.into_values(),
                    &cancelled,
                )?,
                MonthlyScalarField::from_values_cancellable(
                    outgoing_longwave.into_values(),
                    &cancelled,
                )?,
                MonthlyScalarField::from_values_cancellable(humidity.into_values(), &cancelled)?,
                MonthlyScalarField::from_values_cancellable(evaporation.into_values(), &cancelled)?,
                MonthlyScalarField::from_values_cancellable(
                    precipitation.into_values(),
                    &cancelled,
                )?,
                MonthlyScalarField::from_values_cancellable(
                    orographic_precipitation.into_values(),
                    &cancelled,
                )?,
                MonthlyScalarField::from_values_cancellable(
                    lower_height.into_values(),
                    &cancelled,
                )?,
                MonthlyScalarField::from_values_cancellable(sea_height.into_values(), &cancelled)?,
                &cancelled,
            )?;
            Ok((fields, precipitation_relative_error))
        }
    }
}

fn mean_monthly_substep_flux(previous: f32, sample: f64, slow_step: u32) -> f32 {
    ((f64::from(previous) * f64::from(slow_step) + sample) / f64::from(slow_step + 1)) as f32
}

fn copy_scalar_month(
    target: &mut [[f32; CLIMATE_MONTH_COUNT]],
    source: &[f32],
    month: usize,
    cancellation: &BuildCancellation,
) -> Result<(), GlobalCirculationGenerationError> {
    for (cell, (target, source)) in target.iter_mut().zip(source).enumerate() {
        if cell % 256 == 0 {
            check_cancelled(cancellation)?;
        }
        target[month] = *source;
    }
    Ok(())
}

fn copy_vector_month(
    target: &mut [[[f32; 3]; CLIMATE_MONTH_COUNT]],
    source: &[[f32; 3]],
    month: usize,
    cancellation: &BuildCancellation,
) -> Result<(), GlobalCirculationGenerationError> {
    for (cell, (target, source)) in target.iter_mut().zip(source).enumerate() {
        if cell % 256 == 0 {
            check_cancelled(cancellation)?;
        }
        target[month] = *source;
    }
    Ok(())
}

struct BudgetAccumulator {
    atmosphere_residual: f64,
    ocean_residual: f64,
    moisture_residual: f64,
    energy_residual: f64,
    paired_heat_residual: f64,
    paired_momentum_residual: f64,
    paired_moisture_residual: f64,
    atmosphere_scale: f64,
    ocean_scale: f64,
    moisture_scale: f64,
    energy_scale: f64,
    paired_heat_scale: f64,
    paired_momentum_scale: f64,
    paired_moisture_scale: f64,
    external_heat_scale: f64,
    external_moisture_scale: f64,
}

impl BudgetAccumulator {
    fn new(
        grid: &CubedSphereGrid,
        layout: &ClimateLayerLayout,
        state: &LayeredClimateState,
        cancellation: &BuildCancellation,
    ) -> Result<Self, GlobalCirculationGenerationError> {
        Ok(Self {
            atmosphere_residual: 0.0,
            ocean_residual: 0.0,
            moisture_residual: 0.0,
            energy_residual: 0.0,
            paired_heat_residual: 0.0,
            paired_momentum_residual: 0.0,
            paired_moisture_residual: 0.0,
            atmosphere_scale: layer_amount_total(grid, state, true, cancellation)?
                .abs()
                .max(1.0),
            ocean_scale: layer_amount_total(grid, state, false, cancellation)?
                .abs()
                .max(1.0),
            moisture_scale: moisture_total(grid, state, cancellation)?.abs().max(1.0),
            energy_scale: energy_total(grid, layout, state, cancellation)?
                .abs()
                .max(1.0),
            paired_heat_scale: 0.0,
            paired_momentum_scale: 0.0,
            paired_moisture_scale: 0.0,
            external_heat_scale: 0.0,
            external_moisture_scale: 0.0,
        })
    }

    fn record(
        &mut self,
        grid: &CubedSphereGrid,
        layout: &ClimateLayerLayout,
        before: &LayeredClimateState,
        step_result: &ClimateStepResult,
        tendency: &super::LayeredClimateTendency,
        dt: f64,
        cancellation: &BuildCancellation,
    ) -> Result<(), GlobalCirculationGenerationError> {
        let after = step_result.state();
        let tendency_budget = tendency.budget();
        let atmosphere_expected = tendency_budget.external_atmosphere_amount_rate_m3_s() * dt;
        let ocean_expected = tendency_budget.external_ocean_amount_rate_m3_s() * dt;
        // Accumulate the signed global closure over the complete formation
        // interval. Computing per-cell deltas avoids subtracting two planet-
        // scale totals, and deferring the absolute value until `finish` avoids
        // turning unbiased f32 integration roundoff into an artificial drift
        // that grows with resolution and macro-step count.
        self.atmosphere_residual +=
            layer_amount_change_total(grid, before, after, true, cancellation)?
                - atmosphere_expected;
        self.ocean_residual +=
            layer_amount_change_total(grid, before, after, false, cancellation)? - ocean_expected;
        let moisture_expected = tendency_budget.external_moisture_net_rate_kg_s() * dt;
        self.moisture_residual +=
            moisture_change_total(grid, before, after, cancellation)? - moisture_expected;
        let energy_expected =
            tendency_budget.external_heat_rate_w() * dt + step_result.ocean_mass_source_heat_j();
        self.energy_residual +=
            energy_change_total(grid, layout, before, after, cancellation)? - energy_expected;
        self.paired_heat_residual += tendency_budget.paired_heat_residual_w().abs();
        self.paired_momentum_residual += tendency_budget.paired_momentum_residual_n().abs();
        self.paired_moisture_residual += tendency_budget.paired_moisture_residual_kg_s().abs();
        self.paired_heat_scale += tendency_budget.paired_heat_absolute_w();
        self.external_heat_scale += tendency_budget.external_heat_absolute_w();
        self.paired_momentum_scale += tendency_budget.paired_momentum_absolute_n();
        self.paired_moisture_scale += tendency_budget.paired_moisture_absolute_kg_s();
        self.external_moisture_scale += tendency_budget.external_moisture_source_rate_kg_s().abs()
            + tendency_budget
                .external_precipitation_sink_rate_kg_s()
                .abs();
        check_cancelled(cancellation)?;
        Ok(())
    }

    fn finish(
        self,
        final_cycle: FinalCycleBudget,
    ) -> Result<ClimateBudgetReport, ClimateReportError> {
        let component_pair_errors = [
            // Milestone A4 (§6.4): the paired heat residual is `f32`
            // quantization of increments added to a lattice that also carries
            // the external radiative term, so its floor is set by that term,
            // not by the exchange. Measuring it against the exchange alone is
            // ill posed: as the layers approach mutual equilibrium the
            // exchange legitimately goes to zero while the quantization floor
            // does not. It is measured against all the heat the same lattice
            // carries.
            relative_exchange_error(
                self.paired_heat_residual,
                self.paired_heat_scale + self.external_heat_scale,
            ),
            relative_exchange_error(self.paired_momentum_residual, self.paired_momentum_scale),
            // Same well-posedness argument as the heat component above
            // (design 2026-09-03 A4 §6.4): the residual is `f32` quantization
            // of a lattice that also carries evaporation and precipitation,
            // and the inter-layer moisture exchange legitimately shrinks as
            // the layers equilibrate, so it is measured against all the water
            // the lattice carries.
            relative_exchange_error(
                self.paired_moisture_residual,
                self.paired_moisture_scale + self.external_moisture_scale,
            ),
        ];
        let paired_relative_error = component_pair_errors.into_iter().fold(0.0_f64, f64::max);
        ClimateBudgetReport::new_with_climatology(
            self.atmosphere_residual.abs() / self.atmosphere_scale,
            self.ocean_residual.abs() / self.ocean_scale,
            self.moisture_residual.abs() / self.moisture_scale,
            self.energy_residual.abs() / self.energy_scale,
            paired_relative_error,
            final_cycle.evaporation_global_mean_mm_day,
            final_cycle.precipitation_global_mean_mm_day,
            final_cycle.absorbed_shortwave_global_mean_w_m2,
            final_cycle.outgoing_longwave_global_mean_w_m2,
            final_cycle.planetary_albedo_global_mean,
        )
    }
}

fn relative_exchange_error(residual: f64, scale: f64) -> f64 {
    if scale > 0.0 {
        residual / scale
    } else {
        residual.abs()
    }
}

fn is_atmosphere(role: ClimateLayerRole) -> bool {
    matches!(
        role,
        ClimateLayerRole::LowerAtmosphere | ClimateLayerRole::UpperAtmosphere
    )
}

fn layer_amount_total(
    grid: &CubedSphereGrid,
    state: &LayeredClimateState,
    atmosphere: bool,
    cancellation: &BuildCancellation,
) -> Result<f64, GlobalCirculationGenerationError> {
    let mut total = 0.0;
    for role in state
        .active_roles()
        .iter()
        .filter(|role| is_atmosphere(**role) == atmosphere)
    {
        let reference = f64::from(state.reference_thickness_m(*role).expect("active role"));
        for (index, (cell, anomaly)) in grid
            .cells()
            .iter()
            .zip(state.height_anomaly_m(*role).expect("active role"))
            .enumerate()
        {
            if index % 256 == 0 {
                check_cancelled(cancellation)?;
            }
            total += cell.area_m2() * (reference + f64::from(*anomaly));
        }
    }
    Ok(total)
}

fn layer_amount_change_total(
    grid: &CubedSphereGrid,
    before: &LayeredClimateState,
    after: &LayeredClimateState,
    atmosphere: bool,
    cancellation: &BuildCancellation,
) -> Result<f64, GlobalCirculationGenerationError> {
    let mut total = 0.0;
    for role in before
        .active_roles()
        .iter()
        .filter(|role| is_atmosphere(**role) == atmosphere)
    {
        for (index, (cell, (before_value, after_value))) in grid
            .cells()
            .iter()
            .zip(
                before
                    .height_anomaly_m(*role)
                    .expect("active before role")
                    .iter()
                    .zip(after.height_anomaly_m(*role).expect("active after role")),
            )
            .enumerate()
        {
            if index % 256 == 0 {
                check_cancelled(cancellation)?;
            }
            total += cell.area_m2() * (f64::from(*after_value) - f64::from(*before_value));
        }
    }
    Ok(total)
}

fn layer_spec(
    layout: &ClimateLayerLayout,
    role: ClimateLayerRole,
) -> Option<&crate::world::natural::ClimateLayerSpec> {
    layout.layers().iter().find(|layer| layer.role() == role)
}

fn layer_mass_per_area(layout: &ClimateLayerLayout, role: ClimateLayerRole) -> f64 {
    let layer = layer_spec(layout, role).expect("fixed layout role");
    layer.density_kg_m3() * layer.reference_thickness_m()
}

fn layer_heat_capacity_per_area(layout: &ClimateLayerLayout, role: ClimateLayerRole) -> f64 {
    let layer = layer_spec(layout, role).expect("fixed layout role");
    layer_mass_per_area(layout, role) * layer.heat_capacity_j_kg_k()
}

/// Water mass, so every conversion below uses the moisture column mass rather
/// than the dry-air one (design 2026-09-03 A5 Task 1).
fn moisture_total(
    grid: &CubedSphereGrid,
    state: &LayeredClimateState,
    cancellation: &BuildCancellation,
) -> Result<f64, GlobalCirculationGenerationError> {
    let layout = ClimateLayerLayout::for_profile(state.profile());
    let lower_mass = layout.moisture_column_mass_per_area(ClimateLayerRole::LowerAtmosphere);
    let mut total = 0.0;
    for (index, (cell, value)) in grid
        .cells()
        .iter()
        .zip(state.specific_humidity())
        .enumerate()
    {
        if index % 256 == 0 {
            check_cancelled(cancellation)?;
        }
        total += cell.area_m2() * lower_mass * f64::from(*value);
    }
    if let Some(upper) = state.upper_specific_humidity() {
        let upper_mass = layout.moisture_column_mass_per_area(ClimateLayerRole::UpperAtmosphere);
        for (index, (cell, value)) in grid.cells().iter().zip(upper).enumerate() {
            if index % 256 == 0 {
                check_cancelled(cancellation)?;
            }
            total += cell.area_m2() * upper_mass * f64::from(*value);
        }
    }
    Ok(total)
}

fn moisture_change_total(
    grid: &CubedSphereGrid,
    before: &LayeredClimateState,
    after: &LayeredClimateState,
    cancellation: &BuildCancellation,
) -> Result<f64, GlobalCirculationGenerationError> {
    let layout = ClimateLayerLayout::for_profile(before.profile());
    let lower_mass = layout.moisture_column_mass_per_area(ClimateLayerRole::LowerAtmosphere);
    let mut total = 0.0;
    for (index, (cell, (before_value, after_value))) in grid
        .cells()
        .iter()
        .zip(
            before
                .specific_humidity()
                .iter()
                .zip(after.specific_humidity()),
        )
        .enumerate()
    {
        if index % 256 == 0 {
            check_cancelled(cancellation)?;
        }
        total += cell.area_m2() * lower_mass * (f64::from(*after_value) - f64::from(*before_value));
    }
    if let (Some(before), Some(after)) = (
        before.upper_specific_humidity(),
        after.upper_specific_humidity(),
    ) {
        let upper_mass = layout.moisture_column_mass_per_area(ClimateLayerRole::UpperAtmosphere);
        for (index, (cell, (before_value, after_value))) in grid
            .cells()
            .iter()
            .zip(before.iter().zip(after))
            .enumerate()
        {
            if index % 256 == 0 {
                check_cancelled(cancellation)?;
            }
            total +=
                cell.area_m2() * upper_mass * (f64::from(*after_value) - f64::from(*before_value));
        }
    }
    Ok(total)
}

fn energy_total(
    grid: &CubedSphereGrid,
    layout: &ClimateLayerLayout,
    state: &LayeredClimateState,
    cancellation: &BuildCancellation,
) -> Result<f64, GlobalCirculationGenerationError> {
    let mut total = 0.0_f64;
    for role in state.active_roles() {
        let layer = layer_spec(layout, *role).expect("active energy layer");
        for (index, (cell, value)) in grid
            .cells()
            .iter()
            .zip(state.temperature_c(*role).expect("active role"))
            .enumerate()
        {
            if index % 256 == 0 {
                check_cancelled(cancellation)?;
            }
            let capacity = super::tendency::cell_heat_capacity_per_area(state, layer, index)?;
            total += cell.area_m2()
                * capacity
                * (f64::from(*value) + crate::world::natural::CELSIUS_TO_KELVIN_OFFSET_K);
        }
    }
    if let Some(deep) = state.deep_ocean_temperature_c() {
        let capacity = layer_heat_capacity_per_area(layout, ClimateLayerRole::DeepOceanReservoir);
        for (index, (cell, value)) in grid.cells().iter().zip(deep).enumerate() {
            if index % 256 == 0 {
                check_cancelled(cancellation)?;
            }
            total += cell.area_m2()
                * capacity
                * (f64::from(*value) + crate::world::natural::CELSIUS_TO_KELVIN_OFFSET_K);
        }
    }
    total += WATER_VAPORIZATION_LATENT_HEAT_J_KG * moisture_total(grid, state, cancellation)?;
    Ok(total)
}

fn energy_change_total(
    grid: &CubedSphereGrid,
    layout: &ClimateLayerLayout,
    before: &LayeredClimateState,
    after: &LayeredClimateState,
    cancellation: &BuildCancellation,
) -> Result<f64, GlobalCirculationGenerationError> {
    let mut total = 0.0_f64;
    for role in before.active_roles() {
        let layer = layer_spec(layout, *role).expect("active energy layer");
        for (index, (cell, (before_value, after_value))) in grid
            .cells()
            .iter()
            .zip(
                before
                    .temperature_c(*role)
                    .expect("active before role")
                    .iter()
                    .zip(after.temperature_c(*role).expect("active after role")),
            )
            .enumerate()
        {
            if index % 256 == 0 {
                check_cancelled(cancellation)?;
            }
            let before_capacity =
                super::tendency::cell_heat_capacity_per_area(before, layer, index)?;
            let after_capacity = super::tendency::cell_heat_capacity_per_area(after, layer, index)?;
            total += cell.area_m2()
                * (after_capacity * (f64::from(*after_value) - f64::from(*before_value))
                    + (after_capacity - before_capacity)
                        * (f64::from(*before_value)
                            + crate::world::natural::CELSIUS_TO_KELVIN_OFFSET_K));
        }
    }
    if let (Some(before), Some(after)) = (
        before.deep_ocean_temperature_c(),
        after.deep_ocean_temperature_c(),
    ) {
        let capacity = layer_heat_capacity_per_area(layout, ClimateLayerRole::DeepOceanReservoir);
        for (index, (cell, (before_value, after_value))) in grid
            .cells()
            .iter()
            .zip(before.iter().zip(after))
            .enumerate()
        {
            if index % 256 == 0 {
                check_cancelled(cancellation)?;
            }
            total +=
                cell.area_m2() * capacity * (f64::from(*after_value) - f64::from(*before_value));
        }
    }
    total += WATER_VAPORIZATION_LATENT_HEAT_J_KG
        * moisture_change_total(grid, before, after, cancellation)?;
    Ok(total)
}

fn remap_report(
    domain: &ClimateWorkDomainSnapshot,
    published_precipitation_relative_error: f64,
) -> Result<ClimateRemapReport, GlobalCirculationGenerationError> {
    let forward = domain.source_to_climate();
    let reverse = domain.climate_to_source();
    Ok(ClimateRemapReport::new(
        forward.solve_stats().max_source_margin_relative_error(),
        forward.solve_stats().max_target_margin_relative_error(),
        reverse.solve_stats().max_source_margin_relative_error(),
        reverse.solve_stats().max_target_margin_relative_error(),
        published_precipitation_relative_error,
        u32::try_from(forward.overlap_count())
            .map_err(|_| GlobalCirculationGenerationError::AllocationOverflow)?,
        u32::try_from(reverse.overlap_count())
            .map_err(|_| GlobalCirculationGenerationError::AllocationOverflow)?,
    )?)
}

fn input_fingerprint(
    surface_ref: SurfaceRef,
    domain: &ClimateWorkDomainSnapshot,
    forcing: &GlobalClimateForcing,
    model_fingerprint: &[u8; 32],
    (reused, atlas_standard_policy): (Option<&StartAtmosphereFasCorrection>, bool),
    cancellation: &BuildCancellation,
) -> Result<[u8; 32], GlobalCirculationGenerationError> {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"sekai.global-circulation-input.v1\0");
    hasher.update(&surface_ref.fingerprint());
    let domain_fingerprint = domain
        .fingerprint_cancellable(&|| cancellation.is_cancelled())
        .map_err(|error| {
            if error == crate::world::spatial::ConservativeSurfaceMapError::Cancelled {
                GlobalCirculationGenerationError::Cancelled
            } else {
                GlobalCirculationGenerationError::InputFingerprint {
                    reason: error.to_string(),
                }
            }
        })?;
    hasher.update(&domain_fingerprint);
    hasher.update(forcing.fingerprint());
    hasher.update(model_fingerprint);
    // A8b §6.2 (correcting A1 §4.2): a guess taken from another solve is an
    // input, so the reused data are appended after the v1 bytes.
    if let Some(correction) = reused {
        correction.record_reuse(&mut hasher, cancellation)?;
    }
    if atlas_standard_policy {
        hasher.update(b"sekai.atlas-standard-policy\0");
        hasher.update(&ATLAS_CURRENT_VERSION.to_le_bytes());
    }
    Ok(*hasher.finalize().as_bytes())
}

fn check_cancelled(
    cancellation: &BuildCancellation,
) -> Result<(), GlobalCirculationGenerationError> {
    if cancellation.is_cancelled() {
        Err(GlobalCirculationGenerationError::Cancelled)
    } else {
        Ok(())
    }
}

fn map_grid_error(error: CubedSphereGridError) -> GlobalCirculationGenerationError {
    if error == CubedSphereGridError::Cancelled {
        GlobalCirculationGenerationError::Cancelled
    } else {
        GlobalCirculationGenerationError::Grid(error)
    }
}

fn map_state_error(error: LayeredStateError) -> GlobalCirculationGenerationError {
    if error == LayeredStateError::Cancelled {
        GlobalCirculationGenerationError::Cancelled
    } else {
        GlobalCirculationGenerationError::State(error)
    }
}

#[derive(Debug, Clone, PartialEq, Error)]
pub enum GlobalCirculationGenerationError {
    #[error("global circulation generation was cancelled")]
    Cancelled,
    #[error("invalid authoritative surface identity: {reason}")]
    InvalidSurfaceIdentity { reason: String },
    #[error("climate input fingerprint failed: {reason}")]
    InputFingerprint { reason: String },
    #[error("climate work grid reconstruction changed identity")]
    GridReconstructionMismatch,
    #[error("invalid climate layer layout: {reason}")]
    InvalidLayout { reason: String },
    #[error("invalid climate forcing: {reason}")]
    InvalidForcing { reason: String },
    #[error(
        "invalid radiative flux at [{cell}][{month}]: ASR {absorbed_shortwave}, OLR {outgoing_longwave} W/m2"
    )]
    InvalidRadiativeFlux {
        cell: usize,
        month: usize,
        absorbed_shortwave: f64,
        outgoing_longwave: f64,
    },
    #[error("final-cycle climate budget has a non-positive integration weight")]
    InvalidFinalCycleBudget,
    #[error("annual formation residual increased from {initial} to {final_value}")]
    FormationResidualIncreased { initial: f64, final_value: f64 },
    #[error(
        "global circulation did not converge after {cycles} formation cycles: residual {residual} exceeds {target}"
    )]
    FormationNotConverged {
        cycles: u16,
        residual: f64,
        target: f64,
    },
    #[error("global circulation dense allocation size overflowed")]
    AllocationOverflow,
    /// A8b §2.2a: the carried start FAS correction belongs to another solve.
    #[error("start FAS correction {field} does not match this endpoint solve")]
    StartCorrectionMismatch { field: &'static str },
    #[error(transparent)]
    WorkDomain(ClimateWorkDomainValidationError),
    #[error(transparent)]
    Grid(CubedSphereGridError),
    #[error(transparent)]
    Forcing(super::GlobalClimateForcingError),
    #[error(transparent)]
    State(LayeredStateError),
    #[error(transparent)]
    Tendency(LayeredTendencyError),
    #[error(transparent)]
    Integrator(ClimateIntegratorError),
    #[error(transparent)]
    Projection(ClimateProjectionError),
    #[error(transparent)]
    ClimateField(ClimateValidationError),
    #[error(transparent)]
    Validation(GlobalCirculationValidationError),
    #[error(transparent)]
    Report(#[from] ClimateReportError),
    #[error(transparent)]
    Checkpoint(#[from] ClimateCheckpointError),
}

impl GlobalCirculationGenerationError {
    /// A8b §2.3: input failures that a cold endpoint re-solve would repeat.
    pub(in crate::generators::natural::formation) fn is_independent_of_initial_guess(
        &self,
    ) -> bool {
        matches!(
            self,
            Self::Cancelled
                | Self::InvalidSurfaceIdentity { .. }
                | Self::InputFingerprint { .. }
                | Self::GridReconstructionMismatch
                | Self::InvalidLayout { .. }
                | Self::InvalidForcing { .. }
                | Self::AllocationOverflow
                | Self::StartCorrectionMismatch { .. }
                | Self::WorkDomain(_)
                | Self::Grid(_)
                | Self::Forcing(_)
        )
    }
}

impl From<ClimateWorkDomainValidationError> for GlobalCirculationGenerationError {
    fn from(error: ClimateWorkDomainValidationError) -> Self {
        if error == ClimateWorkDomainValidationError::Cancelled {
            Self::Cancelled
        } else {
            Self::WorkDomain(error)
        }
    }
}

impl From<CubedSphereGridError> for GlobalCirculationGenerationError {
    fn from(error: CubedSphereGridError) -> Self {
        map_grid_error(error)
    }
}

impl From<super::GlobalClimateForcingError> for GlobalCirculationGenerationError {
    fn from(error: super::GlobalClimateForcingError) -> Self {
        if error == super::GlobalClimateForcingError::Cancelled {
            Self::Cancelled
        } else {
            Self::Forcing(error)
        }
    }
}

impl From<LayeredStateError> for GlobalCirculationGenerationError {
    fn from(error: LayeredStateError) -> Self {
        map_state_error(error)
    }
}

impl From<LayeredTendencyError> for GlobalCirculationGenerationError {
    fn from(error: LayeredTendencyError) -> Self {
        if error == LayeredTendencyError::Cancelled {
            Self::Cancelled
        } else {
            Self::Tendency(error)
        }
    }
}

impl From<ClimateIntegratorError> for GlobalCirculationGenerationError {
    fn from(error: ClimateIntegratorError) -> Self {
        if error == ClimateIntegratorError::Cancelled {
            Self::Cancelled
        } else {
            Self::Integrator(error)
        }
    }
}

impl From<ClimateProjectionError> for GlobalCirculationGenerationError {
    fn from(error: ClimateProjectionError) -> Self {
        if error == ClimateProjectionError::Cancelled {
            Self::Cancelled
        } else {
            Self::Projection(error)
        }
    }
}

impl From<GlobalCirculationValidationError> for GlobalCirculationGenerationError {
    fn from(error: GlobalCirculationValidationError) -> Self {
        if error == GlobalCirculationValidationError::Cancelled {
            Self::Cancelled
        } else {
            Self::Validation(error)
        }
    }
}

impl From<ClimateValidationError> for GlobalCirculationGenerationError {
    fn from(error: ClimateValidationError) -> Self {
        if error == ClimateValidationError::Cancelled {
            Self::Cancelled
        } else {
            Self::ClimateField(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::natural::global_circulation_tendency_cell_bytes;

    #[test]
    fn atlas_coarse_stop_requires_stability_in_both_atmosphere_layers_and_quantities() {
        let grid =
            CubedSphereGrid::new(2, crate::world::natural::EARTH_WATER_REFERENCE_RADIUS_M).unwrap();
        let amounts = |volume, momentum| {
            vec![vec![[volume, momentum, 0.0, 0.0]; grid.cell_count()]; FAS_ATMOSPHERE_ROLES.len()]
        };
        let origin = amounts(100.0, 0.0);
        let current = amounts(120.0, 30.0);
        let tolerance = ATLAS_MECHANICAL_COARSE_RELATIVE_UPDATE_MAX;
        let near = amounts(120.0 - 10.0 * tolerance, 30.0 - 15.0 * tolerance);
        assert!(coarse_atmosphere_update_is_small(
            &grid,
            (&origin, &near, &current)
        ));
        for (component, scale) in [(0, 20.0), (1, 30.0)] {
            let mut far = near.clone();
            far[1][0][component] -= 2.0 * scale * tolerance * grid.cell_count() as f64;
            assert!(!coarse_atmosphere_update_is_small(
                &grid,
                (&origin, &far, &current)
            ));
        }
    }

    #[test]
    fn fas_first_coarse_update_has_the_restricted_fine_image_and_fixed_point() {
        let cancellation = BuildCancellation::new();
        let restricted_fine = vec![vec![[8.0, 1.0, 4.0, 0.0]]];
        let first_coarse = vec![vec![[2.0, 3.0, -1.0, 0.0]]];
        let (tau, mut first_update) =
            fas_first_coarse_update(restricted_fine.clone(), first_coarse, &cancellation).unwrap();
        assert_eq!(tau, vec![vec![[6.0, -2.0, 5.0, 0.0]]]);
        assert_eq!(first_update, restricted_fine);
        // At a fine fixed point R Phi_f(x)=Rx. Its coarse correction is zero,
        // even though the uncorrected coarse map has a different fixed point.
        add_scaled_mechanical_amounts(&mut first_update, -1.0, &restricted_fine, &cancellation)
            .unwrap();
        assert_eq!(first_update, vec![vec![[0.0; 4]]]);
    }

    #[test]
    fn fas_signed_transfer_preserves_actual_volume_and_dissipates_projection_energy() {
        // No time stepping: the new risk is transfer of H/P across different
        // terrain floors, not any already-tested circulation source.
        let cancellation = BuildCancellation::new();
        let layout = ClimateLayerLayout::for_profile(ClimateModelProfile::C2LayeredV1);
        let make = |n, elevation| {
            let grid = CubedSphereGrid::new(n, 6_371_000.0).unwrap();
            let count = grid.cell_count();
            let forcing = PlanetForcing::new(
                *grid.fingerprint(),
                vec![elevation; count],
                vec![1.0; count],
                vec![0.3; count],
                vec![0.0; count],
                vec![[240.0; CLIMATE_MONTH_COUNT]; count],
                vec![[10.0; CLIMATE_MONTH_COUNT]; count],
                vec![[14.0; CLIMATE_MONTH_COUNT]; count],
                vec![[0.0; CLIMATE_MONTH_COUNT]; count],
            )
            .unwrap();
            let state = LayeredClimateState::from_forcing(&grid, &layout, &forcing, 0).unwrap();
            let floor = LayeredTendencySystem::lower_atmosphere_terrain_floor_m(
                forcing.elevation_m(),
                forcing.land_fraction(),
            );
            (grid, forcing, state, floor)
        };
        let (source_grid, _, mut source, source_floor) = make(2, 500.0);
        let (target_grid, _, mut target, target_floor) = make(4, 200.0);
        let ocean_roles = [
            ClimateLayerRole::OceanMixedLayer,
            ClimateLayerRole::OceanThermocline,
        ];
        for role in ocean_roles {
            for (cell, height) in target
                .height_anomaly_m_mut(role)
                .unwrap()
                .iter_mut()
                .enumerate()
            {
                *height = (cell % 3 + 1) as f32 * 0.125;
            }
            // Signed zero detects an unnecessary velocity rewrite while still
            // satisfying the fixture's full-land zero-ocean-current constraint.
            target
                .velocity_m_s_mut(role)
                .unwrap()
                .fill([-0.0, 0.0, -0.0]);
        }
        let original_ocean_bits = ocean_roles.map(|role| {
            (
                target
                    .height_anomaly_m(role)
                    .unwrap()
                    .iter()
                    .map(|value| value.to_bits())
                    .collect::<Vec<_>>(),
                target
                    .velocity_m_s(role)
                    .unwrap()
                    .iter()
                    .map(|value| value.map(f32::to_bits))
                    .collect::<Vec<_>>(),
            )
        });
        for role in [
            ClimateLayerRole::LowerAtmosphere,
            ClimateLayerRole::UpperAtmosphere,
        ] {
            let reference = f64::from(source.reference_thickness_m(role).unwrap());
            for (cell, geometry) in source_grid.cells().iter().enumerate() {
                let radial = geometry.center_unit();
                // Nonuniform actual H catches remapping u instead of rho H u.
                let depth = reference * (1.0 + 0.125 * radial[2]);
                source.height_anomaly_m_mut(role).unwrap()[cell] = (depth - reference) as f32
                    + if role == ClimateLayerRole::LowerAtmosphere {
                        source_floor[cell]
                    } else {
                        0.0
                    };
                source.velocity_m_s_mut(role).unwrap()[cell] =
                    CirculationOperators::new(&source_grid).tangentize_cell_validated(
                        cell,
                        [(-10.0 * radial[1]) as f32, (10.0 * radial[0]) as f32, 0.0],
                    );
            }
        }
        let original_target_temperature = target
            .temperature_c(ClimateLayerRole::LowerAtmosphere)
            .unwrap()
            .to_vec();
        let map = ConservativeSurfaceMapBuilder::build_cancellable(
            &source_grid.to_surface_snapshot().unwrap(),
            &target_grid.to_surface_snapshot().unwrap(),
            || false,
        )
        .unwrap();
        let source_amounts =
            pack_mechanical_amounts(&source_grid, &source, &source_floor, &cancellation).unwrap();
        let mapped =
            remap_mechanical_amounts(&map, &target_grid, &source_amounts, &cancellation).unwrap();
        let mut negative = source_amounts.clone();
        for layer in &mut negative {
            for cell in layer {
                for component in cell {
                    *component = -*component;
                }
            }
        }
        let negative_mapped =
            remap_mechanical_amounts(&map, &target_grid, &negative, &cancellation).unwrap();
        for (positive, negative) in mapped
            .iter()
            .flatten()
            .zip(negative_mapped.iter().flatten())
        {
            assert_eq!(positive.map(|value| -value), *negative,
                "signed FAS restriction/prolongation must stay linear, including f64 tangent projection");
        }
        let atmosphere_roles = [
            ClimateLayerRole::LowerAtmosphere,
            ClimateLayerRole::UpperAtmosphere,
        ];
        let retained_air_volume = unpack_mechanical_amounts(
            &target_grid,
            (&atmosphere_roles, &mapped[..atmosphere_roles.len()]),
            &mut target,
            &target_floor,
            &cancellation,
        )
        .unwrap();
        for (role, (height_bits, velocity_bits)) in ocean_roles.into_iter().zip(original_ocean_bits)
        {
            assert!(
                target
                    .height_anomaly_m(role)
                    .unwrap()
                    .iter()
                    .map(|value| value.to_bits())
                    .eq(height_bits),
                "atmosphere-only FAS injection must not rewrite ocean height"
            );
            assert!(
                target
                    .velocity_m_s(role)
                    .unwrap()
                    .iter()
                    .map(|value| value.map(f32::to_bits))
                    .eq(velocity_bits),
                "atmosphere-only FAS injection must not rewrite ocean velocity"
            );
        }
        assert!(retained_air_volume > 0.0);
        assert_eq!(
            target
                .temperature_c(ClimateLayerRole::LowerAtmosphere)
                .unwrap(),
            original_target_temperature
        );
        let retained =
            pack_mechanical_amounts(&target_grid, &target, &target_floor, &cancellation).unwrap();
        for (layer, &role) in source.active_roles()[..2].iter().enumerate() {
            let rho = layout
                .layers()
                .iter()
                .find(|spec| spec.role() == role)
                .unwrap()
                .density_kg_m3();
            let kinetic_energy = |values: &[[f64; 4]]| -> f64 {
                values
                    .iter()
                    .map(|value| {
                        value[1..].iter().map(|p| p * p).sum::<f64>() / (2.0 * rho * value[0])
                    })
                    .sum()
            };
            assert!(
                kinetic_energy(&retained[layer]) < kinetic_energy(&source_amounts[layer]),
                "positive mass remap and tangent projection cannot create kinetic energy"
            );
        }
    }

    #[test]
    fn monthly_flux_retains_both_substeps_and_resets_the_previous_cycle() {
        // The monthly ledger must retain the first half-step flux and must
        // not average it with the same month's previous formation cycle.
        let first = mean_monthly_substep_flux(99.0, 2.0, 0);
        let whole_phase = mean_monthly_substep_flux(first, 10.0, 1);
        assert_eq!(whole_phase, 6.0);
        assert_eq!(mean_monthly_substep_flux(whole_phase, 4.0, 0), 4.0);
    }

    #[test]
    fn c2_tendency_owner_formula_includes_f64_momentum_and_all_retained_fields() {
        // Four mixed-precision layer records; lower/upper humidity, deep
        // temperature and five water rates; two external ledgers and Q.
        assert_eq!(
            global_circulation_tendency_cell_bytes(ClimateModelProfile::C2LayeredV1),
            4 * (2 * std::mem::size_of::<f32>() + std::mem::size_of::<[f64; 3]>()) as u64
                + 8 * std::mem::size_of::<f32>() as u64
                + 3 * std::mem::size_of::<f64>() as u64
        );
    }

    #[test]
    fn wet_moisture_homotopy_preserves_the_existing_spatial_pattern_until_saturation() {
        let scale = 2.0;
        let first = scale_moisture_value(0.01, 0.20, scale);
        let second = scale_moisture_value(0.02, 0.40, scale);

        assert_eq!(first.to_bits(), 0.02_f32.to_bits());
        assert_eq!(second.to_bits(), 0.04_f32.to_bits());
        assert_eq!((second / first).to_bits(), 2.0_f32.to_bits());
        assert_eq!(
            scale_moisture_value(0.15, 0.20, scale).to_bits(),
            0.20_f32.to_bits()
        );
    }

    #[test]
    fn dry_moisture_homotopy_removes_the_same_fraction_everywhere() {
        assert_eq!(
            scale_moisture_value(0.08, 0.0, 0.75).to_bits(),
            0.06_f32.to_bits()
        );
    }

    #[test]
    fn an_open_toa_budget_still_preconditions_the_next_water_cycle() {
        let budget = FinalCycleBudget {
            evaporation_global_mean_mm_day: 3.0,
            precipitation_global_mean_mm_day: 3.0,
            absorbed_shortwave_global_mean_w_m2: 240.0,
            outgoing_longwave_global_mean_w_m2: 229.0,
            planetary_albedo_global_mean: 0.3,
        };

        assert!(continuation_needs_moisture_preconditioning(
            ClimateModelProfile::C2LayeredV1,
            FORMATION_RESIDUAL_TARGET,
            budget,
            6,
            8,
        ));
    }

    #[test]
    fn moisture_projection_root_is_exact_periodic_balance() {
        assert_eq!(periodic_moisture_root_target().to_bits(), 0.0_f64.to_bits());
    }

    #[test]
    fn initial_probes_cover_the_geometric_boundary_and_its_midpoint() {
        assert_eq!(initial_moisture_probe_scales(true), (2.0, 1.5));
        assert_eq!(initial_moisture_probe_scales(false), (0.5, 0.75));
    }

    #[test]
    fn ridders_candidate_improves_a_bracketed_nonlinear_root_without_a_tolerance() {
        let candidate = ridders_candidate(1.0, -1.0, 1.5, 0.25, 2.0, 2.0).unwrap();

        assert!(candidate > 1.0 && candidate < 2.0);
        assert!((candidate * candidate - 2.0).abs() < (1.5_f64 * 1.5 - 2.0).abs());
    }

    #[test]
    fn radiative_energy_ledger_matches_the_compressed_thermal_step() {
        // A uniform dry land column isolates radiation without a full world
        // solve or a deep-ocean energy scale that could hide the clock error.
        let grid = CubedSphereGrid::new(2, 6_371_000.0).unwrap();
        let count = grid.cell_count();
        let forcing = PlanetForcing::new(
            *grid.fingerprint(),
            vec![0.0; count],
            vec![1.0; count],
            vec![0.0; count],
            vec![0.0; count],
            vec![[240.0; CLIMATE_MONTH_COUNT]; count],
            vec![[0.0; CLIMATE_MONTH_COUNT]; count],
            vec![[0.0; CLIMATE_MONTH_COUNT]; count],
            vec![[0.0; CLIMATE_MONTH_COUNT]; count],
        )
        .unwrap();
        let layout = ClimateLayerLayout::for_profile(ClimateModelProfile::C1SingleLayerV1);
        let mut before = LayeredClimateState::from_forcing(&grid, &layout, &forcing, 0).unwrap();
        before
            .temperature_c_mut(ClimateLayerRole::LowerAtmosphere)
            .unwrap()
            .fill(4.0);
        let cancellation = BuildCancellation::new();
        let step = GLOBAL_CIRCULATION_MACRO_STEP_SECONDS;
        let tendency = LayeredTendencySystem::new(&grid)
            .evaluate_for_step(
                &before,
                &forcing,
                &vec![0.0; grid.edges().len()],
                0,
                step,
                &cancellation,
            )
            .unwrap();
        assert_eq!(tendency.budget().external_moisture_net_rate_kg_s(), 0.0);
        let mut after = before.clone();
        for role in before.active_roles() {
            for (temperature, rate) in after
                .temperature_c_mut(*role)
                .unwrap()
                .iter_mut()
                .zip(tendency.temperature_tendency_k_s(*role).unwrap())
            {
                *temperature = (f64::from(*temperature) + step * f64::from(*rate)) as f32;
            }
        }
        let observed = energy_change_total(&grid, &layout, &before, &after, &cancellation).unwrap();
        let expected = step * tendency.budget().external_heat_rate_w();
        assert!(observed.abs() > 0.0);
        let relative_error = (observed - expected).abs() / observed.abs();
        assert!(
            relative_error <= crate::world::natural::GLOBAL_CIRCULATION_ENERGY_RELATIVE_ERROR_MAX,
            "radiation clock mismatch: observed={observed}, ledger={expected}, error={relative_error}"
        );
    }

    #[test]
    fn thermal_energy_scale_uses_a_positive_absolute_temperature_origin() {
        let grid = CubedSphereGrid::new(2, 6_371_000.0).unwrap();
        let count = grid.cell_count();
        let forcing = PlanetForcing::new(
            *grid.fingerprint(),
            vec![0.0; count],
            vec![0.0; count],
            vec![0.0; count],
            vec![1.0; count],
            vec![[240.0; CLIMATE_MONTH_COUNT]; count],
            vec![[0.0; CLIMATE_MONTH_COUNT]; count],
            vec![[0.0; CLIMATE_MONTH_COUNT]; count],
            vec![[0.0; CLIMATE_MONTH_COUNT]; count],
        )
        .unwrap();
        let layout = ClimateLayerLayout::for_profile(ClimateModelProfile::C1SingleLayerV1);
        let state = LayeredClimateState::from_forcing(&grid, &layout, &forcing, 0).unwrap();
        let total = energy_total(&grid, &layout, &state, &BuildCancellation::new()).unwrap();
        assert!(total.is_finite() && total > 0.0);
    }

    #[test]
    fn ocean_heat_and_mass_endpoint_close_the_actual_capacity_energy_ledger() {
        // A uniform wet column has no transport. This isolates simultaneous
        // local heating and the existing ocean thickness source; a dry or
        // zero-height fixture would miss the mass source's carried heat.
        let grid = CubedSphereGrid::new(2, 6_371_000.0).unwrap();
        let count = grid.cell_count();
        let forcing = PlanetForcing::new(
            *grid.fingerprint(),
            vec![0.0; count],
            vec![0.0; count],
            vec![0.25; count],
            vec![1.0; count],
            vec![[240.0; CLIMATE_MONTH_COUNT]; count],
            vec![[15.0; CLIMATE_MONTH_COUNT]; count],
            vec![[15.0; CLIMATE_MONTH_COUNT]; count],
            vec![[0.0; CLIMATE_MONTH_COUNT]; count],
        )
        .unwrap();
        let layout = ClimateLayerLayout::for_profile(ClimateModelProfile::C2LayeredV1);
        let mut before = LayeredClimateState::from_forcing(&grid, &layout, &forcing, 0).unwrap();
        before
            .height_anomaly_m_mut(ClimateLayerRole::OceanMixedLayer)
            .unwrap()
            .fill(20.0);
        before
            .temperature_c_mut(ClimateLayerRole::OceanMixedLayer)
            .unwrap()
            .fill(35.0);
        let cancellation = BuildCancellation::new();
        let permeability = vec![1.0; grid.edges().len()];
        let integrator = SplitExplicitRk3Integrator::new(&grid, 300.0).unwrap();
        let step = integrator
            .slow_step_plan(GLOBAL_CIRCULATION_MACRO_STEP_SECONDS)
            .1;
        let declared = integrator
            .tendency_system()
            .evaluate_for_step(&before, &forcing, &permeability, 0, step, &cancellation)
            .unwrap();
        let result = integrator
            .advance_with_declared_tendency_and_phase_observer(
                &before,
                (&forcing, &permeability),
                step,
                (&declared, None),
                (
                    &cancellation,
                    &mut |_| {},
                    (&mut LayeredTendencyWorkspace::for_grid(&grid), None),
                ),
            )
            .unwrap();
        let observed =
            energy_change_total(&grid, &layout, &before, result.state(), &cancellation).unwrap();
        // Isolate the retained local thermal endpoint. The radiation-clock
        // and pair tests already cover its requested heat; this contract
        // checks the extra heat carried by changing H, without treating
        // the temperature's final f32 storage rounding as another source.
        let fast = integrator
            .tendency_system()
            .evaluate_fast(&before, &forcing, &permeability, 0, &cancellation)
            .unwrap();
        let full_derivative =
            super::super::rk3::ClimateDerivative::from_tendency(&before, &declared, &cancellation)
                .unwrap();
        let fast_derivative =
            super::super::rk3::ClimateDerivative::from_tendency(&before, &fast, &cancellation)
                .unwrap();
        let local = full_derivative
            .subtract(&fast_derivative, &cancellation)
            .unwrap();
        let mut thermal_endpoint = before.clone();
        super::super::rk3::apply_scalar_endpoint(
            &before,
            &local,
            step,
            &mut thermal_endpoint,
            &cancellation,
        )
        .unwrap();
        for role in [
            ClimateLayerRole::OceanMixedLayer,
            ClimateLayerRole::OceanThermocline,
        ] {
            thermal_endpoint
                .height_anomaly_m_mut(role)
                .unwrap()
                .copy_from_slice(before.height_anomaly_m(role).unwrap());
        }
        let retained_heat =
            energy_change_total(&grid, &layout, &before, &thermal_endpoint, &cancellation).unwrap();
        let carried = result.ocean_mass_source_heat_j();
        assert!(carried != 0.0);
        let error =
            (observed - retained_heat - carried).abs() / (retained_heat.abs() + carried.abs());
        assert!(
            error <= crate::world::natural::GLOBAL_CIRCULATION_ENERGY_RELATIVE_ERROR_MAX,
            "actual ocean energy does not close: error={error}, observed={observed}, local={retained_heat}, carried={carried}"
        );
    }

    #[test]
    fn public_budget_rejects_an_unledgered_internal_moisture_leak() {
        let grid = CubedSphereGrid::new(2, 6_371_000.0).unwrap();
        let cell_count = grid.cell_count();
        let forcing = PlanetForcing::new(
            *grid.fingerprint(),
            vec![0.0; cell_count],
            vec![0.0; cell_count],
            vec![0.0; cell_count],
            vec![1.0; cell_count],
            vec![[240.0; CLIMATE_MONTH_COUNT]; cell_count],
            vec![[15.0; CLIMATE_MONTH_COUNT]; cell_count],
            vec![[15.0; CLIMATE_MONTH_COUNT]; cell_count],
            // Below the condensation threshold so the state is quiescent and
            // any moisture change is the injected leak (design A5 Task 1).
            vec![[0.006; CLIMATE_MONTH_COUNT]; cell_count],
        )
        .unwrap();
        let layout = ClimateLayerLayout::for_profile(ClimateModelProfile::C1SingleLayerV1);
        let before = LayeredClimateState::from_forcing(&grid, &layout, &forcing, 0).unwrap();
        let tendency = LayeredTendencySystem::new(&grid)
            .evaluate_for_step(
                &before,
                &forcing,
                &vec![1.0; grid.edges().len()],
                0,
                GLOBAL_CIRCULATION_MACRO_STEP_SECONDS,
                &BuildCancellation::new(),
            )
            .unwrap();
        assert_eq!(tendency.budget().external_moisture_net_rate_kg_s(), 0.0);

        let mut leaked = before.clone();
        leaked.specific_humidity_mut()[0] += 0.001;
        let leaked = ClimateStepResult::new(
            leaked,
            super::super::ClimateIntegratorDiagnostics::default(),
            vec![0.0; cell_count],
        );
        let cancellation = BuildCancellation::new();
        let mut budgets = BudgetAccumulator::new(&grid, &layout, &before, &cancellation).unwrap();
        budgets
            .record(
                &grid,
                &layout,
                &before,
                &leaked,
                &tendency,
                GLOBAL_CIRCULATION_MACRO_STEP_SECONDS,
                &cancellation,
            )
            .unwrap();
        assert!(matches!(
            budgets.finish(FinalCycleBudget::default()),
            Err(ClimateReportError::StatisticAboveMaximum {
                field: "moisture_relative_error",
                ..
            })
        ));
    }

    /// The A8b start solve of the shared small Draft fixture and its carrier.
    struct ReuseFixture {
        forcing: GlobalClimateForcing,
        start: GlobalCirculationSnapshot,
        correction: StartAtmosphereFasCorrection,
    }

    fn reuse_fixture() -> &'static ReuseFixture {
        static FIXTURE: std::sync::OnceLock<ReuseFixture> = std::sync::OnceLock::new();
        FIXTURE.get_or_init(|| {
            let base = super::super::forcing::formation_tests::fixture();
            let cancellation = BuildCancellation::new();
            let forcing = super::super::GlobalClimateForcingBuilder::build(
                &base.surface,
                &base.relief,
                &base.permeability,
                &crate::world::natural::ClimateSpec::default(),
                &base.domain,
                &cancellation,
            )
            .unwrap();
            let (start, correction) =
                GlobalCirculationGenerator::generate_capturing_start_correction(
                    &base.surface,
                    &base.domain,
                    &forcing,
                    ClimateModelProfile::C2LayeredV1,
                    &cancellation,
                )
                .unwrap();
            ReuseFixture {
                forcing,
                start,
                correction: correction.expect("the start FAS trial is accepted"),
            }
        })
    }

    fn reuse_endpoint(
        correction: &StartAtmosphereFasCorrection,
    ) -> Result<(GlobalCirculationSnapshot, MechanicalGuessOutcome), GlobalCirculationGenerationError>
    {
        let base = super::super::forcing::formation_tests::fixture();
        let fixture = reuse_fixture();
        GlobalCirculationGenerator::generate_endpoint(
            &base.surface,
            &base.domain,
            &fixture.forcing,
            &fixture.start,
            Some(correction),
            &BuildCancellation::new(),
        )
    }

    // A8b §9.1-1: on the start forcing x_e0 = x_s0 bitwise, so δ_e = δ_s and
    // only the recorded input may differ from the cold solve.
    #[test]
    fn same_forcing_reuse_is_bitwise_the_cold_solve_except_the_recorded_input() {
        let base = super::super::forcing::formation_tests::fixture();
        let fixture = reuse_fixture();
        let cold = GlobalCirculationGenerator::generate(
            &base.surface,
            &base.domain,
            &fixture.forcing,
            ClimateModelProfile::C2LayeredV1,
            &BuildCancellation::new(),
        )
        .unwrap();
        assert_eq!(cold, fixture.start);

        let (reused, guess) = reuse_endpoint(&fixture.correction).unwrap();
        assert_eq!(guess, MechanicalGuessOutcome::Reused);
        assert_eq!(reused.fields(), cold.fields());
        assert_eq!(reused.solve_report(), cold.solve_report());
        assert_eq!(reused.budget_report(), cold.budget_report());
        assert_eq!(
            reused.checkpoint().state_fingerprint(),
            cold.checkpoint().state_fingerprint()
        );
        assert_ne!(
            reused.checkpoint().input_fingerprint(),
            cold.checkpoint().input_fingerprint()
        );
    }

    // A8b §9.1-2: a raised floor keeps the injected atmosphere volume and
    // leaves every ocean amount and every scalar bitwise untouched.
    #[test]
    fn injection_on_a_raised_floor_keeps_volume_and_every_non_atmosphere_bit() {
        let base = super::super::forcing::formation_tests::fixture();
        let fixture = reuse_fixture();
        let cancellation = BuildCancellation::new();
        let grid = CubedSphereGrid::new_cancellable(
            base.domain.face_resolution(),
            base.surface.radius().get(),
            &|| false,
        )
        .unwrap();
        let planet = fixture.forcing.planet_forcing();
        let entry = LayeredClimateState::from_annual_mean_forcing_cancellable(
            &grid,
            &ClimateLayerLayout::for_profile(ClimateModelProfile::C2LayeredV1),
            planet,
            fixture.forcing.sea_level_m(),
            &cancellation,
        )
        .unwrap();
        let mut floor = LayeredTendencySystem::lower_atmosphere_terrain_floor_m(
            fixture.forcing.relative_elevation_m(),
            planet.land_fraction(),
        );
        for value in floor.iter_mut().step_by(5) {
            *value += 4.0;
        }
        let atmosphere_volume = |state: &LayeredClimateState| -> f64 {
            pack_mechanical_amounts(&grid, state, &floor, &cancellation).unwrap()
                [..FAS_ATMOSPHERE_ROLES.len()]
                .iter()
                .flatten()
                .map(|value| value[0])
                .sum()
        };
        let trial = apply_atmosphere_amount_correction(
            &grid,
            &entry,
            &floor,
            &fixture.correction.amounts,
            &cancellation,
        )
        .unwrap();
        let volume_error = (atmosphere_volume(&trial) - atmosphere_volume(&entry)).abs()
            / atmosphere_volume(&entry);
        assert!(
            volume_error <= crate::world::natural::GLOBAL_CIRCULATION_BUDGET_RELATIVE_ERROR_MAX,
            "{volume_error}"
        );
        assert_ne!(
            trial.height_anomaly_m(ClimateLayerRole::LowerAtmosphere),
            entry.height_anomaly_m(ClimateLayerRole::LowerAtmosphere)
        );
        for &role in entry.active_roles() {
            assert_eq!(trial.temperature_c(role), entry.temperature_c(role));
            if !FAS_ATMOSPHERE_ROLES.contains(&role) {
                assert_eq!(trial.height_anomaly_m(role), entry.height_anomaly_m(role));
                assert_eq!(trial.velocity_m_s(role), entry.velocity_m_s(role));
            }
        }
        assert_eq!(trial.specific_humidity(), entry.specific_humidity());
        assert_eq!(
            trial.upper_specific_humidity(),
            entry.upper_specific_humidity()
        );
        assert_eq!(
            trial.deep_ocean_temperature_c(),
            entry.deep_ocean_temperature_c()
        );
    }

    // A8b §9.1-3: a nonphysical injected amount runs the solve's own FAS, so
    // the endpoint and its v1 input record are exactly the cold ones.
    #[test]
    fn rejected_injection_falls_back_to_the_bitwise_cold_endpoint() {
        let fixture = reuse_fixture();
        let mut correction = fixture.correction.clone();
        correction.amounts[0][0][0] = -1.0e30;
        let (endpoint, guess) = reuse_endpoint(&correction).unwrap();
        assert_eq!(guess, MechanicalGuessOutcome::InjectionRejected);
        assert_eq!(endpoint, fixture.start);
    }

    // A8b §9.1-4: a carrier from another solve is a typed error, not retried.
    #[test]
    fn a_mismatched_start_correction_is_a_typed_identity_error() {
        let fixture = reuse_fixture();
        type Corrupt = fn(&mut StartAtmosphereFasCorrection);
        let mismatches: [(&str, Corrupt); 6] = [
            ("grid", |c| c.grid_fingerprint[0] ^= 1),
            ("profile", |c| {
                c.profile = ClimateModelProfile::C1SingleLayerV1
            }),
            ("roles", |c| c.amounts.push(c.amounts[0].clone())),
            ("cell_count", |c| {
                c.amounts[1].pop();
            }),
            ("model", |c| c.model_fingerprint[0] ^= 1),
            ("start_forcing", |c| c.start_forcing_fingerprint[0] ^= 1),
        ];
        for (field, corrupt) in mismatches {
            let mut correction = fixture.correction.clone();
            corrupt(&mut correction);
            assert_eq!(
                reuse_endpoint(&correction).unwrap_err(),
                GlobalCirculationGenerationError::StartCorrectionMismatch { field }
            );
        }
    }
}

use super::rk3::{
    apply_scalar_endpoint, combine_state_with_wave_endpoint, conservative_ocean_layer, copy_field,
    estimate_cfl, estimate_reference_wave_cfl, ocean_mass_source_heat_j, rk3_step_with,
    rk3_step_with_first, validate_step, ClimateDerivative, ClimateIntegratorDiagnostics,
    ClimateIntegratorError, ClimateStepResult,
};
use super::tendency::{AtmosphericGravityWaves, FastWorkspaces};
use super::{
    ClimateConservationInterpretation, ClimateIntegrationProcedure, FormationProcedureIdentity,
    GlobalCirculationPhase, LayeredClimateState, LayeredClimateTendency, LayeredTendencySystem,
    LayeredTendencyWorkspace,
};
use crate::engine::BuildCancellation;
use crate::generators::natural::circulation::{CirculationOperators, CubedSphereGrid};
use crate::world::natural::{
    ClimateCapabilitySet, ClimateLayerRole, ClimateModelProfile, PlanetForcing,
    GLOBAL_CIRCULATION_FAST_CFL_TARGET, GLOBAL_CIRCULATION_GRAVITY_WAVE_SMALL_STEP_CFL_TARGET,
    GLOBAL_CIRCULATION_MAXIMUM_SLOW_STEP_SECONDS,
};

/// Slow/fast additive RK3 with one frozen slow tendency per macro step.
#[derive(Debug, Clone, Copy)]
pub struct SplitExplicitRk3Integrator<'grid> {
    grid: &'grid CubedSphereGrid,
    tendency_system: LayeredTendencySystem<'grid>,
    maximum_fast_step_seconds: f64,
    maximum_slow_step_seconds: f64,
    gravity_wave_small_step_cfl: f64,
}

impl<'grid> SplitExplicitRk3Integrator<'grid> {
    /// Splits a validated forcing-phase duration into equal slow steps.
    /// Generation uses this same plan to account for every retained endpoint.
    pub(super) fn slow_step_plan(&self, macro_step_seconds: f64) -> (u32, f64) {
        let count = (macro_step_seconds / self.maximum_slow_step_seconds).ceil() as u32;
        (count, macro_step_seconds / f64::from(count))
    }

    pub fn new(
        grid: &'grid CubedSphereGrid,
        maximum_fast_step_seconds: f64,
    ) -> Result<Self, ClimateIntegratorError> {
        if !maximum_fast_step_seconds.is_finite() || maximum_fast_step_seconds <= 0.0 {
            return Err(ClimateIntegratorError::InvalidFastStep {
                found: maximum_fast_step_seconds,
            });
        }
        Ok(Self {
            grid,
            tendency_system: LayeredTendencySystem::new(grid),
            maximum_fast_step_seconds,
            maximum_slow_step_seconds: GLOBAL_CIRCULATION_MAXIMUM_SLOW_STEP_SECONDS,
            gravity_wave_small_step_cfl: GLOBAL_CIRCULATION_GRAVITY_WAVE_SMALL_STEP_CFL_TARGET,
        })
    }

    pub(crate) fn new_with_terrain(
        grid: &'grid CubedSphereGrid,
        forcing: &'grid super::forcing::GlobalClimateForcing,
        terrain_floor_m: &'grid [f32],
        maximum_fast_step_seconds: f64,
    ) -> Result<Self, ClimateIntegratorError> {
        Self::with_tendency_system(
            grid,
            LayeredTendencySystem::with_terrain(
                grid,
                forcing.terrain_gradient_m_per_m(),
                terrain_floor_m,
                forcing.land_evapotranspiration_fraction(),
                forcing.sea_level_m(),
            ),
            maximum_fast_step_seconds,
        )
    }

    /// Uses a tendency system constructed for this same grid and validated
    /// terrain fields. Returns the existing invalid-fast-step error when the
    /// supplied fast-step bound is not finite and positive.
    pub(super) fn with_tendency_system(
        grid: &'grid CubedSphereGrid,
        tendency_system: LayeredTendencySystem<'grid>,
        maximum_fast_step_seconds: f64,
    ) -> Result<Self, ClimateIntegratorError> {
        let mut integrator = Self::new(grid, maximum_fast_step_seconds)?;
        integrator.tendency_system = tendency_system;
        Ok(integrator)
    }

    /// Returns an integrator using the validated slow duration bound and wave CFL target.
    pub(super) fn with_time_splitting(
        mut self,
        maximum_slow_step_seconds: f64,
        gravity_wave_small_step_cfl: f64,
    ) -> Self {
        debug_assert!(maximum_slow_step_seconds.is_finite() && maximum_slow_step_seconds > 0.0);
        debug_assert!(gravity_wave_small_step_cfl.is_finite() && gravity_wave_small_step_cfl > 0.0);
        self.maximum_slow_step_seconds = maximum_slow_step_seconds;
        self.gravity_wave_small_step_cfl = gravity_wave_small_step_cfl;
        self
    }

    /// Inherits the fine time splitting and keeps this grid's fast-step bound.
    pub(super) fn with_inherited_time_splitting(
        self,
        fine: &SplitExplicitRk3Integrator<'_>,
    ) -> Self {
        self.with_time_splitting(
            fine.maximum_slow_step_seconds,
            fine.gravity_wave_small_step_cfl,
        )
    }

    pub(crate) const fn tendency_system(&self) -> LayeredTendencySystem<'grid> {
        self.tendency_system
    }

    /// Declares the scientific capabilities and conservation ledger owned by
    /// the actual selected split-explicit implementation.
    pub fn formation_procedure_identity(
        &self,
        profile: ClimateModelProfile,
    ) -> FormationProcedureIdentity {
        FormationProcedureIdentity::new(
            ClimateIntegrationProcedure::SplitExplicitRk3V1,
            ClimateCapabilitySet::for_profile(profile),
            ClimateConservationInterpretation::SharedTendencyExtensiveV1,
            super::global_circulation_model_fingerprint(profile),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn advance(
        &self,
        state: &LayeredClimateState,
        forcing: &PlanetForcing,
        ocean_edge_permeability: &[f32],
        month: usize,
        macro_step_seconds: f64,
        cancellation: &BuildCancellation,
    ) -> Result<ClimateStepResult, ClimateIntegratorError> {
        self.advance_with_phase_observer(
            state,
            forcing,
            ocean_edge_permeability,
            month,
            macro_step_seconds,
            cancellation,
            &mut |_| {},
        )
    }

    /// Advances only the closed pressure/divergence/Coriolis subsystem.
    ///
    /// This uses the same split-explicit RK3 fast kernel as production while
    /// deliberately excluding every declared external source or sink. It is
    /// the locked analytic conservation path, not a product integration mode.
    #[allow(clippy::too_many_arguments)]
    pub fn advance_closed_no_source(
        &self,
        state: &LayeredClimateState,
        forcing: &PlanetForcing,
        ocean_edge_permeability: &[f32],
        month: usize,
        macro_step_seconds: f64,
        cancellation: &BuildCancellation,
    ) -> Result<ClimateStepResult, ClimateIntegratorError> {
        validate_step(self.grid, state, macro_step_seconds, cancellation)?;
        let system = self.tendency_system;
        let mut fast_workspace = LayeredTendencyWorkspace::for_grid(self.grid);
        system.validate_fast_inputs(
            state,
            forcing,
            ocean_edge_permeability,
            month,
            cancellation,
            &fast_workspace,
        )?;
        let initial_fast = system.evaluate_fast_with_workspace_validated(
            state,
            forcing,
            ocean_edge_permeability,
            cancellation,
            &mut fast_workspace,
        )?;
        let (substeps, fast_step_seconds) = self.fast_substep_plan(
            state,
            macro_step_seconds,
            initial_fast.momentum_transport_rate_s_inv(),
            false,
            cancellation,
        )?;
        drop(initial_fast);
        let mut advanced = state.clone_cancellable(cancellation)?;
        let mut evaluations = 0_u64;
        for _ in 0..substeps {
            if cancellation.is_cancelled() {
                return Err(ClimateIntegratorError::Cancelled);
            }
            advanced = rk3_step_with(
                self.grid,
                &advanced,
                fast_step_seconds,
                cancellation,
                |stage| {
                    evaluations += 1;
                    let value = system.evaluate_fast_with_workspace_validated(
                        stage,
                        forcing,
                        ocean_edge_permeability,
                        cancellation,
                        &mut fast_workspace,
                    )?;
                    ClimateDerivative::from_tendency(stage, &value, cancellation)
                },
            )?;
        }
        advanced.validate_against_cancellable(self.grid, cancellation)?;
        Ok(ClimateStepResult::new(
            advanced,
            ClimateIntegratorDiagnostics::split(
                evaluations,
                0,
                substeps,
                estimate_cfl(self.grid, state, fast_step_seconds, cancellation)?,
            ),
            vec![0.0; self.grid.cell_count()],
        ))
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn advance_with_phase_observer<F>(
        &self,
        state: &LayeredClimateState,
        forcing: &PlanetForcing,
        ocean_edge_permeability: &[f32],
        month: usize,
        macro_step_seconds: f64,
        cancellation: &BuildCancellation,
        observer: &mut F,
    ) -> Result<ClimateStepResult, ClimateIntegratorError>
    where
        F: FnMut(GlobalCirculationPhase),
    {
        validate_step(self.grid, state, macro_step_seconds, cancellation)?;
        let mut full_workspace = LayeredTendencyWorkspace::for_grid(self.grid);
        let mut fast_workspace = LayeredTendencyWorkspace::for_grid(self.grid);
        let (slow_step_count, slow_step_seconds) = self.slow_step_plan(macro_step_seconds);
        if slow_step_count == 1 {
            validate_step(self.grid, state, macro_step_seconds, cancellation)?;
            let full = self.tendency_system.evaluate_with_workspace_for_step(
                state,
                forcing,
                ocean_edge_permeability,
                month,
                macro_step_seconds,
                cancellation,
                &mut full_workspace,
            )?;
            return self.advance_single_slow_step_with_phase_observer(
                state,
                forcing,
                ocean_edge_permeability,
                macro_step_seconds,
                cancellation,
                observer,
                (&full, None),
                (&mut fast_workspace, None),
            );
        }

        let mut advanced: Option<LayeredClimateState> = None;
        let mut diagnostics = ClimateIntegratorDiagnostics::default();
        let mut precipitation_integral = vec![0.0_f64; self.grid.cell_count()];
        let mut source_heat = 0.0;
        for _ in 0..slow_step_count {
            if cancellation.is_cancelled() {
                return Err(ClimateIntegratorError::Cancelled);
            }
            let input = advanced.as_ref().unwrap_or(state);
            validate_step(self.grid, input, slow_step_seconds, cancellation)?;
            let full = self.tendency_system.evaluate_with_workspace_for_step(
                input,
                forcing,
                ocean_edge_permeability,
                month,
                slow_step_seconds,
                cancellation,
                &mut full_workspace,
            )?;
            let result = self.advance_single_slow_step_with_phase_observer(
                input,
                forcing,
                ocean_edge_permeability,
                slow_step_seconds,
                cancellation,
                observer,
                (&full, None),
                (&mut fast_workspace, None),
            )?;
            drop(full);
            diagnostics.accumulate(result.diagnostics());
            source_heat += result.ocean_mass_source_heat_j();
            for (cell, precipitation) in result.mean_precipitation_rate_mm_s().iter().enumerate() {
                if cell % 256 == 0 && cancellation.is_cancelled() {
                    return Err(ClimateIntegratorError::Cancelled);
                }
                precipitation_integral[cell] += f64::from(*precipitation) * slow_step_seconds;
            }
            advanced = Some(result.into_state());
        }
        let mut mean_precipitation_rate_mm_s = Vec::with_capacity(self.grid.cell_count());
        for (cell, integral) in precipitation_integral.into_iter().enumerate() {
            if cell % 256 == 0 && cancellation.is_cancelled() {
                return Err(ClimateIntegratorError::Cancelled);
            }
            mean_precipitation_rate_mm_s.push((integral / macro_step_seconds) as f32);
        }
        Ok(ClimateStepResult::new(
            advanced.expect("positive slow-step count"),
            diagnostics,
            mean_precipitation_rate_mm_s,
        )
        .with_ocean_mass_source_heat_j(source_heat))
    }

    /// Advances one production macro step from the exact full tendency that
    /// the generation driver already retained for its conservation ledger.
    /// The caller retains scratch storage across steps on this same grid.
    /// An optional fast tendency must have been evaluated at this same entry
    /// state with `fast_workspace`, before adding the declared overturning.
    pub(crate) fn advance_with_declared_tendency_and_phase_observer<F>(
        &self,
        state: &LayeredClimateState,
        (forcing, ocean_edge_permeability): (&PlanetForcing, &[f32]),
        macro_step_seconds: f64,
        entry: (&LayeredClimateTendency, Option<LayeredClimateTendency>),
        (cancellation, observer, workspaces): (&BuildCancellation, &mut F, FastWorkspaces<'_>),
    ) -> Result<ClimateStepResult, ClimateIntegratorError>
    where
        F: FnMut(GlobalCirculationPhase),
    {
        validate_step(self.grid, state, macro_step_seconds, cancellation)?;
        if self.slow_step_plan(macro_step_seconds).0 != 1 {
            return Err(ClimateIntegratorError::InvalidTimeStep {
                found: macro_step_seconds,
            });
        }
        self.advance_single_slow_step_with_phase_observer(
            state,
            forcing,
            ocean_edge_permeability,
            macro_step_seconds,
            cancellation,
            observer,
            entry,
            workspaces,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn advance_single_slow_step_with_phase_observer<F>(
        &self,
        state: &LayeredClimateState,
        forcing: &PlanetForcing,
        ocean_edge_permeability: &[f32],
        macro_step_seconds: f64,
        cancellation: &BuildCancellation,
        observer: &mut F,
        (full, initial_fast): (&LayeredClimateTendency, Option<LayeredClimateTendency>),
        (fast_workspace, independent_layers): FastWorkspaces<'_>,
    ) -> Result<ClimateStepResult, ClimateIntegratorError>
    where
        F: FnMut(GlobalCirculationPhase),
    {
        let system = self.tendency_system;
        // C2 leaves its atmospheric gravity waves to forward-backward small
        // steps inside Wicker-Skamarock stages (A7 §2); C1 keeps classic RK3.
        let time_split = state.profile() == ClimateModelProfile::C2LayeredV1;

        let (mut substeps, mut fast_step_seconds) = self.fast_substep_plan(
            state,
            macro_step_seconds,
            full.momentum_transport_rate_s_inv(),
            time_split,
            cancellation,
        )?;
        let mut endpoint_cfl = 0.0_f64;
        let mut fast = match initial_fast {
            Some(fast) => fast,
            None => system.evaluate_fast_with_workspace_validated(
                state,
                forcing,
                ocean_edge_permeability,
                cancellation,
                fast_workspace,
            )?,
        };
        if let Some(exchange) = full.overturning_exchange_m_s() {
            system.apply_declared_overturning_momentum(state, exchange, cancellation, &mut fast)?;
        }
        let full_derivative = ClimateDerivative::from_tendency(state, full, cancellation)?;
        let fast_derivative = ClimateDerivative::from_tendency(state, &fast, cancellation)?;
        let mut slow = full_derivative.subtract(&fast_derivative, cancellation)?;
        // Transport and phase-change closures diagnose a conservative scalar
        // endpoint over the declared physical step; they are not autonomous
        // RK stage derivatives. Apply that endpoint once, replace the frozen
        // thermal-pressure contribution with its post-endpoint value, then
        // retain that slow dynamical background through the fast stages.
        drop(fast);
        let mut advanced = state.clone_cancellable(cancellation)?;
        apply_scalar_endpoint(
            state,
            &slow,
            macro_step_seconds,
            &mut advanced,
            cancellation,
        )?;
        let source_heat = ocean_mass_source_heat_j(self.grid, state, &advanced, cancellation)?;
        if state.profile() == ClimateModelProfile::C1SingleLayerV1 {
            let thermal_pressure_difference = system
                .evaluate_thermal_pressure_endpoint_difference_with_workspace_validated(
                    state,
                    &advanced,
                    ocean_edge_permeability,
                    cancellation,
                    fast_workspace,
                )?;
            let thermal_pressure_difference = ClimateDerivative::from_tendency(
                &advanced,
                &thermal_pressure_difference,
                cancellation,
            )?;
            slow = slow.add(&thermal_pressure_difference, cancellation)?;
        }
        clear_scalar_components(&mut slow, state.profile());
        if time_split {
            drop(fast_derivative);
            return self.advance_time_split_fast_cycle(
                (state, advanced),
                forcing,
                ocean_edge_permeability,
                (macro_step_seconds, substeps, fast_step_seconds),
                (full, &slow, source_heat),
                cancellation,
                observer,
                (fast_workspace, independent_layers),
            );
        }
        // Atmospheric T is fixed from this scalar endpoint through the fast
        // stages. These two arrays live only for this slow step; H and ocean T
        // remain stage-dependent, and no cache survives into the next endpoint.
        let endpoint_temperature = if state.profile() == ClimateModelProfile::C2LayeredV1 {
            Some(system.atmospheric_temperature_gradients(
                &advanced,
                Some(forcing),
                cancellation,
            )?)
        } else {
            None
        };
        let first_fast_plus_slow = if state.profile() == ClimateModelProfile::C2LayeredV1 {
            drop(fast_derivative);
            let mut endpoint_fast = system.evaluate_fast_with_temperature_gradients_validated(
                &advanced,
                forcing,
                ocean_edge_permeability,
                cancellation,
                (&mut *fast_workspace, endpoint_temperature.as_ref()),
            )?;
            if let Some(exchange) = full.overturning_exchange_m_s() {
                system.apply_declared_overturning_momentum(
                    &advanced,
                    exchange,
                    cancellation,
                    &mut endpoint_fast,
                )?;
            }
            // The scalar endpoint can change thermal wave speed and actual
            // ocean depth. Retain the stricter of entry and endpoint plans.
            let endpoint_plan = self.fast_substep_plan(
                &advanced,
                macro_step_seconds,
                endpoint_fast.momentum_transport_rate_s_inv(),
                false,
                cancellation,
            )?;
            if endpoint_plan.0 > substeps {
                (substeps, fast_step_seconds) = endpoint_plan;
            }
            endpoint_cfl = estimate_cfl(self.grid, &advanced, fast_step_seconds, cancellation)?;
            ClimateDerivative::from_tendency(&advanced, &endpoint_fast, cancellation)?
                .add(&slow, cancellation)?
        } else {
            fast_derivative.add(&slow, cancellation)?
        };
        let mut evaluations = 3_u64;
        let mut first_fast_plus_slow = Some(first_fast_plus_slow);
        observer(GlobalCirculationPhase::FastSubstepsStarted);
        if cancellation.is_cancelled() {
            return Err(ClimateIntegratorError::Cancelled);
        }
        for _ in 0..substeps {
            if cancellation.is_cancelled() {
                return Err(ClimateIntegratorError::Cancelled);
            }
            let mut evaluate = |stage: &LayeredClimateState| {
                evaluations += 1;
                let mut value = system.evaluate_fast_with_temperature_gradients_validated(
                    stage,
                    forcing,
                    ocean_edge_permeability,
                    cancellation,
                    (&mut *fast_workspace, endpoint_temperature.as_ref()),
                )?;
                if let Some(exchange) = full.overturning_exchange_m_s() {
                    system.apply_declared_overturning_momentum(
                        stage,
                        exchange,
                        cancellation,
                        &mut value,
                    )?;
                }
                ClimateDerivative::from_tendency(stage, &value, cancellation)?
                    .add(&slow, cancellation)
            };
            advanced = if let Some(first) = first_fast_plus_slow.take() {
                rk3_step_with_first(
                    self.grid,
                    &advanced,
                    fast_step_seconds,
                    cancellation,
                    first,
                    &mut evaluate,
                )?
            } else {
                rk3_step_with(
                    self.grid,
                    &advanced,
                    fast_step_seconds,
                    cancellation,
                    &mut evaluate,
                )?
            };
            observer(GlobalCirculationPhase::FastSubstepCompleted);
        }
        advanced.validate_against_cancellable(self.grid, cancellation)?;
        Ok(ClimateStepResult::new(
            advanced,
            ClimateIntegratorDiagnostics::split(
                evaluations,
                1,
                substeps,
                estimate_cfl(self.grid, state, fast_step_seconds, cancellation)?.max(endpoint_cfl),
            ),
            copy_field(full.precipitation_rate_mm_s(), cancellation)?,
        )
        .with_ocean_mass_source_heat_j(source_heat))
    }

    /// Wicker-Skamarock RK3 over the slow step (A7 §2): stages of `Δt/3`,
    /// `Δt/2` and `Δt` all start from the large-step state and re-evaluate the
    /// fast tensor without its gravity waves, which take forward-backward
    /// small steps under the operator frozen at that stage.
    #[allow(clippy::too_many_arguments)]
    fn advance_time_split_fast_cycle<F>(
        &self,
        (state, mut advanced): (&LayeredClimateState, LayeredClimateState),
        forcing: &PlanetForcing,
        ocean_edge_permeability: &[f32],
        (macro_step_seconds, mut substeps, mut fast_step_seconds): (f64, u32, f64),
        (full, slow, source_heat): (&LayeredClimateTendency, &ClimateDerivative, f64),
        cancellation: &BuildCancellation,
        observer: &mut F,
        (fast_workspace, mut independent_layers): FastWorkspaces<'_>,
    ) -> Result<ClimateStepResult, ClimateIntegratorError>
    where
        F: FnMut(GlobalCirculationPhase),
    {
        let system = self.tendency_system;
        // Atmospheric T is fixed from this scalar endpoint through the fast
        // stages, exactly as in the classic cycle.
        let endpoint_temperature =
            system.atmospheric_temperature_gradients(&advanced, Some(forcing), cancellation)?;
        let evaluate = |stage: &LayeredClimateState,
                        workspaces: FastWorkspaces<'_>|
         -> Result<
            (ClimateDerivative, AtmosphericGravityWaves, f64),
            ClimateIntegratorError,
        > {
            let (mut value, waves) = system.evaluate_fast_without_gravity_waves_validated(
                stage,
                forcing,
                ocean_edge_permeability,
                cancellation,
                (workspaces, Some(&endpoint_temperature)),
            )?;
            if let Some(exchange) = full.overturning_exchange_m_s() {
                system.apply_declared_overturning_momentum(
                    stage,
                    exchange,
                    cancellation,
                    &mut value,
                )?;
            }
            let derivative = ClimateDerivative::from_tendency(stage, &value, cancellation)?
                .add(slow, cancellation)?;
            Ok((derivative, waves, value.momentum_transport_rate_s_inv()))
        };
        let first = evaluate(
            &advanced,
            (fast_workspace, independent_layers.as_deref_mut()),
        )?;
        // The scalar endpoint can change the actual depths; retain the
        // stricter of the entry and endpoint plans.
        let endpoint_plan =
            self.fast_substep_plan(&advanced, macro_step_seconds, first.2, true, cancellation)?;
        if endpoint_plan.0 > substeps {
            (substeps, fast_step_seconds) = endpoint_plan;
        }
        let mut maximum_cfl =
            estimate_reference_wave_cfl(self.grid, state, fast_step_seconds, cancellation)?.max(
                estimate_reference_wave_cfl(self.grid, &advanced, fast_step_seconds, cancellation)?,
            );
        let mut evaluations = 3_u64;
        let mut first = Some(first);
        observer(GlobalCirculationPhase::FastSubstepsStarted);
        for _ in 0..substeps {
            if cancellation.is_cancelled() {
                return Err(ClimateIntegratorError::Cancelled);
            }
            // The fast-mode CFL is linear in the step; one bound per large
            // step sizes all three stages' small steps.
            let wave_cfl_per_second = estimate_cfl(self.grid, &advanced, 1.0, cancellation)?;
            let mut stage: Option<LayeredClimateState> = None;
            for fraction in [1.0 / 3.0, 0.5, 1.0] {
                let (derivative, waves, _) = match first.take() {
                    Some(first) => first,
                    None => {
                        evaluations += 1;
                        evaluate(
                            stage.as_ref().unwrap_or(&advanced),
                            (fast_workspace, independent_layers.as_deref_mut()),
                        )?
                    }
                };
                let stage_seconds = fast_step_seconds * fraction;
                let small_steps = (stage_seconds * wave_cfl_per_second
                    / self.gravity_wave_small_step_cfl)
                    .ceil()
                    .max(1.0);
                if small_steps > f64::from(u32::MAX) {
                    return Err(ClimateIntegratorError::InvalidTimeStep {
                        found: macro_step_seconds,
                    });
                }
                maximum_cfl = maximum_cfl.max(stage_seconds / small_steps * wave_cfl_per_second);
                stage = Some(self.time_split_stage(
                    &advanced,
                    &derivative,
                    &waves,
                    (stage_seconds, small_steps as u32),
                    fast_workspace,
                    cancellation,
                )?);
            }
            advanced = stage.expect("three stages");
            observer(GlobalCirculationPhase::FastSubstepCompleted);
        }
        advanced.validate_against_cancellable(self.grid, cancellation)?;
        Ok(ClimateStepResult::new(
            advanced,
            ClimateIntegratorDiagnostics::split(evaluations, 1, substeps, maximum_cfl),
            copy_field(full.precipitation_rate_mm_s(), cancellation)?,
        )
        .with_ocean_mass_source_heat_j(source_heat))
    }

    /// One Wicker-Skamarock stage from `base`: every variable advances by the
    /// stage tendency over `stage_seconds`, except the C2 atmospheric heights
    /// and velocities, which take `small_steps` Störmer-Verlet steps (Hairer,
    /// Lubich & Wanner 2003): a half kick of the velocity from the current
    /// heights, the flux-form continuity with that velocity, then a half kick
    /// from the new heights.
    fn time_split_stage(
        &self,
        base: &LayeredClimateState,
        derivative: &ClimateDerivative,
        waves: &AtmosphericGravityWaves,
        (stage_seconds, small_steps): (f64, u32),
        workspace: &mut LayeredTendencyWorkspace,
        cancellation: &BuildCancellation,
    ) -> Result<LayeredClimateState, ClimateIntegratorError> {
        const ROLES: [ClimateLayerRole; 2] = [
            ClimateLayerRole::LowerAtmosphere,
            ClimateLayerRole::UpperAtmosphere,
        ];
        let grid = self.grid;
        let operators = CirculationOperators::new(grid);
        let mut heights =
            ROLES.map(|role| base.height_anomaly_m(role).expect("C2 atmosphere").to_vec());
        let mut velocities =
            ROLES.map(|role| base.velocity_m_s(role).expect("C2 atmosphere").to_vec());
        let small_step_seconds = stage_seconds / f64::from(small_steps);
        let mut gradients = std::array::from_fn(|_| vec![[0.0_f32; 3]; grid.cell_count()]);
        let mut upper_sum = vec![[0.0_f64; 3]; grid.cell_count()];
        let velocity_tendencies = ROLES.map(|role| &derivative.layer(role).velocity);
        let height_tendencies = ROLES.map(|role| &derivative.layer(role).height);
        let half_step_seconds = 0.5 * small_step_seconds;
        // Consecutive half kicks share the pressure and slow tendency. Each
        // still projects and rounds its own velocity before the next kick.
        let kick = |velocities: &mut [Vec<[f32; 3]>; 2],
                    gradient: &[Vec<[f32; 3]>; 2],
                    opens_next: bool| {
            for cell in 0..grid.cell_count() {
                let accelerations =
                    waves.accelerations(grid, cell, gradient[0][cell], gradient[1][cell]);
                for (layer, velocity) in velocities.iter_mut().enumerate() {
                    let rest = velocity_tendencies[layer][cell];
                    let delta: [f64; 3] = std::array::from_fn(|component| {
                        half_step_seconds * (rest[component] + accelerations[layer][component])
                    });
                    let advance = |previous: [f32; 3]| {
                        let next = std::array::from_fn(|component| {
                            (f64::from(previous[component]) + delta[component]) as f32
                        });
                        operators.project_tangent_cell_validated(cell, next)
                    };
                    let velocity = &mut velocity[cell];
                    *velocity = advance(*velocity);
                    if opens_next {
                        *velocity = advance(*velocity);
                    }
                }
            }
        };
        workspace.atmospheric_height_gradients_into(
            &operators,
            [&heights[0], &heights[1]],
            &mut gradients,
            &mut upper_sum,
            cancellation,
        )?;
        kick(&mut velocities, &gradients, false);
        for step in 0..small_steps {
            if cancellation.is_cancelled() {
                return Err(ClimateIntegratorError::Cancelled);
            }
            let thickness_tendencies =
                waves.thickness_tendency(grid, [&velocities[0], &velocities[1]], workspace);
            for (layer, height) in heights.iter_mut().enumerate() {
                let rest = height_tendencies[layer];
                for ((height, &rest), &thickness) in
                    height.iter_mut().zip(rest).zip(thickness_tendencies[layer])
                {
                    let value =
                        f64::from(*height) + small_step_seconds * (f64::from(rest) + thickness);
                    if !value.is_finite() {
                        return Err(ClimateIntegratorError::LinearSolveBreakdown);
                    }
                    *height = value as f32;
                }
            }
            workspace.atmospheric_height_gradients_into(
                &operators,
                [&heights[0], &heights[1]],
                &mut gradients,
                &mut upper_sum,
                cancellation,
            )?;
            kick(&mut velocities, &gradients, step + 1 < small_steps);
        }
        combine_state_with_wave_endpoint(
            grid,
            base,
            &[(stage_seconds, derivative)],
            cancellation,
            Some([(&heights[0], &velocities[0]), (&heights[1], &velocities[1])]),
        )
    }

    /// One fast step of the time-split C2 cycle, or one classic fast RK3
    /// substep: the reference-wave CFL plans the former (A7 §3).
    fn fast_substep_plan(
        &self,
        state: &LayeredClimateState,
        macro_step_seconds: f64,
        momentum_exchange_rate_s_inv: f64,
        time_split: bool,
        cancellation: &BuildCancellation,
    ) -> Result<(u32, f64), ClimateIntegratorError> {
        let wave_cfl = if time_split {
            estimate_reference_wave_cfl
        } else {
            estimate_cfl
        };
        let configured_cfl = wave_cfl(
            self.grid,
            state,
            self.maximum_fast_step_seconds,
            cancellation,
        )?
        .max(self.maximum_fast_step_seconds * momentum_exchange_rate_s_inv);
        let cfl_limited_step = if configured_cfl > GLOBAL_CIRCULATION_FAST_CFL_TARGET {
            self.maximum_fast_step_seconds * GLOBAL_CIRCULATION_FAST_CFL_TARGET / configured_cfl
        } else {
            self.maximum_fast_step_seconds
        };
        let substeps_f64 = (macro_step_seconds / cfl_limited_step).ceil().max(1.0);
        if substeps_f64 > f64::from(u32::MAX) {
            return Err(ClimateIntegratorError::InvalidTimeStep {
                found: macro_step_seconds,
            });
        }
        let substeps = substeps_f64 as u32;
        Ok((substeps, macro_step_seconds / f64::from(substeps)))
    }
}

fn clear_scalar_components(derivative: &mut ClimateDerivative, profile: ClimateModelProfile) {
    for layer in &mut derivative.layers {
        layer.temperature.fill(0.0);
        if conservative_ocean_layer(profile, layer.role) {
            layer.height.fill(0.0);
        }
    }
    derivative.humidity.fill(0.0);
    if let Some(upper_humidity) = &mut derivative.upper_humidity {
        upper_humidity.fill(0.0);
    }
    if let Some(deep_temperature) = &mut derivative.deep_temperature {
        deep_temperature.fill(0.0);
    }
}

#[cfg(test)]
mod tests {
    use super::SplitExplicitRk3Integrator;
    use crate::generators::natural::circulation::CubedSphereGrid;
    use crate::world::natural::atlas_terrain::{
        ATLAS_GRAVITY_WAVE_SMALL_STEP_CFL_TARGET, ATLAS_STANDARD_MAXIMUM_SLOW_STEP_SECONDS,
    };
    use crate::world::natural::GLOBAL_CIRCULATION_MACRO_STEP_SECONDS;

    #[test]
    fn reduced_atlas_step_plan_keeps_the_complete_forcing_phase() {
        let grid = CubedSphereGrid::new(2, 6_371_000.0).unwrap();
        let reference = SplitExplicitRk3Integrator::new(&grid, 300.0).unwrap();
        let candidate = reference.with_time_splitting(
            ATLAS_STANDARD_MAXIMUM_SLOW_STEP_SECONDS,
            ATLAS_GRAVITY_WAVE_SMALL_STEP_CFL_TARGET,
        );
        let coarse = reference.with_inherited_time_splitting(&candidate);
        let phase = GLOBAL_CIRCULATION_MACRO_STEP_SECONDS;
        assert_eq!(reference.slow_step_plan(phase), (2, phase / 2.0));
        assert_eq!(candidate.slow_step_plan(phase), (1, phase));
        assert_eq!(coarse.slow_step_plan(phase), (1, phase));
    }
}

use std::{
    collections::{BTreeSet, HashSet},
    io,
    path::PathBuf,
    time::{Duration, Instant, SystemTime},
};

use chrono::{DateTime, Duration as ChronoDuration, NaiveDate, Utc};
use crossterm::event::{self, Event};
use ratatui::layout::Rect;
use serde::{Deserialize, Serialize};

use crate::{
    appearance::{AppearanceState, ThemeAppearance, UiColorRef},
    constants::{APP_LAYOUT_SETTINGS, CATCHUP_SETTINGS, RUNTIME_LOOP_SETTINGS, TIME_SETTINGS},
    domain::{
        Category, CategoryId, DRIFT_CATEGORY_DISPLAY_NAME, DRIFT_CATEGORY_ID, FirstDayOfWeek,
        OperationalDayPolicy, ReportPeriod, ReportWindow, RuntimeSettings, TimeTracker,
        is_drift_category_id, operational_day_key_for_utc, set_runtime_settings,
    },
    keybindings::{self, Action, ActionBindingState, KeyBinding},
    runtime_identity::transition_identity,
    sand::{
        ClassicProductionEngine, RecoveryTiming, SandEngine, SandState, SandStateGrain,
        SedimentSnapshot, settle_transition_sediment,
    },
    sqlite, storage, temporal,
};

mod balance_instrument;
mod category_modal_view;
mod category_state;
mod command_palette_view;
mod date_input;
mod event_handlers;
mod ledger_state;
mod overlay_layout;
mod persistence_recovery;
mod recovery_gap;
mod recovery_statement;
mod render_views;
mod report_modal_view;
mod report_state;
mod settings_view;
mod system_dialog;
mod tagging;
mod terminal_lifecycle;
mod time_format;
mod ui_helpers;
mod view_style;

#[cfg(debug_assertions)]
use crate::sand::{ClassicRainMode, ClassicSandboxEngine, OsloBoundaryMode, OsloSandboxEngine};
use ledger_state::{LedgerEntryEditKind, LedgerEntryEditState, LedgerEntryField};
use persistence_recovery::{PersistenceOperation, PersistenceRecoveryState, RecoveryAction};
use system_dialog::SystemDialogSeverity;
use terminal_lifecycle::{ManagedTerminal, TerminalSession};

#[cfg(debug_assertions)]
const TESTING_CHEATS_FRAME_BUDGET: Duration = Duration::from_millis(4);
#[cfg(debug_assertions)]
const TESTING_CHEATS_PERCEPTUAL_FRAME_BUDGET: Duration = Duration::from_millis(12);
#[cfg(debug_assertions)]
const TESTING_CHEATS_ACCELERATED_FRAME_BUDGET_16X: Duration = Duration::from_millis(8);
#[cfg(debug_assertions)]
const TESTING_CHEATS_ACCELERATED_FRAME_BUDGET_64X: Duration = Duration::from_millis(16);
#[cfg(debug_assertions)]
const TESTING_CHEATS_ACCELERATED_FRAME_BUDGET_128X: Duration = Duration::from_millis(32);

#[cfg(debug_assertions)]
fn testing_cheats_frame_budget(speed_multiplier: u32, perceptual: bool) -> Duration {
    if perceptual {
        return TESTING_CHEATS_PERCEPTUAL_FRAME_BUDGET;
    }
    match speed_multiplier {
        0..=4 => TESTING_CHEATS_FRAME_BUDGET,
        5..=16 => TESTING_CHEATS_ACCELERATED_FRAME_BUDGET_16X,
        17..=64 => TESTING_CHEATS_ACCELERATED_FRAME_BUDGET_64X,
        _ => TESTING_CHEATS_ACCELERATED_FRAME_BUDGET_128X,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UiMode {
    Main,
    CategoryModal,
    BalanceModal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SessionClockMode {
    LiveMonotonic,
    HistoricalWall,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SettingsSelectable {
    Theme,
    WeekStartDay,
    Action(keybindings::Action),
}

#[derive(Clone, Debug)]
enum SettingsOverlay {
    CaptureKey { action: keybindings::Action },
    SelectTheme { selected: usize },
    SelectWeekStartDay { selected: usize },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PaletteCommand {
    Action(keybindings::Action),
    SetReportPeriod(ReportPeriod),
    SwitchLayer(CategoryId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReportRangeField {
    From,
    To,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReportRangeBoundary {
    Start,
    End,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ReportRangeBoundarySnapshot {
    period: ReportPeriod,
    period_offset: usize,
    custom_window: Option<ReportWindow>,
    selected_category_id: Option<CategoryId>,
    selected_index: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ReportTagFacet {
    Tag(String),
    Untagged,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum LedgerSelectionIdentity {
    Session(usize),
    Active(String),
    Add,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ReportRangeEditState {
    from: String,
    to: String,
    active_field: ReportRangeField,
    select_all: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SystemNoticeState {
    severity: SystemDialogSeverity,
    subtitle: String,
    message: String,
    restore_selected_index: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct LedgerCorrectionConfirmation {
    plan_token: String,
    changes: Vec<sqlite::TuiHistoricalCollateralChange>,
}

impl ReportRangeEditState {
    fn append(&mut self, character: char) {
        let target = match self.active_field {
            ReportRangeField::From => &mut self.from,
            ReportRangeField::To => &mut self.to,
        };
        if self.select_all {
            target.clear();
            self.select_all = false;
        }
        let mut candidate = target.clone();
        candidate.push(character);
        if date_input::date_candidate_is_well_shaped(&candidate) {
            *target = candidate;
        }
    }

    fn backspace(&mut self) {
        let target = match self.active_field {
            ReportRangeField::From => &mut self.from,
            ReportRangeField::To => &mut self.to,
        };
        if self.select_all {
            target.clear();
            self.select_all = false;
        } else {
            target.pop();
        }
    }

    fn normalize_active(&mut self, current: NaiveDate) -> Result<(), String> {
        let target = match self.active_field {
            ReportRangeField::From => &mut self.from,
            ReportRangeField::To => &mut self.to,
        };
        *target = date_input::normalize_date_text(target, current)?;
        self.select_all = false;
        Ok(())
    }

    fn normalize_all(&mut self, current: NaiveDate) -> Result<(), String> {
        self.from = date_input::normalize_date_text(&self.from, current)?;
        self.to = date_input::normalize_date_text(&self.to, current)?;
        Ok(())
    }

    fn switch_field(&mut self) {
        self.active_field = match self.active_field {
            ReportRangeField::From => ReportRangeField::To,
            ReportRangeField::To => ReportRangeField::From,
        };
        self.select_all = true;
    }
}

#[derive(Clone, Debug)]
struct PaletteEntry {
    command: PaletteCommand,
    title: String,
    search_text: String,
    hint: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TransitionSedimentSettlement {
    state: SandState,
    spawn_remainder: Duration,
    physics_remainder: Duration,
    added_grains: usize,
    skipped_physics_events: usize,
}

fn settle_transition_sediment_segment(
    base_state: &SandState,
    valid_category_ids: &HashSet<CategoryId>,
    active_category_id: CategoryId,
    timing: RecoveryTiming,
) -> Result<TransitionSedimentSettlement, String> {
    let recovered =
        settle_transition_sediment(base_state, valid_category_ids, active_category_id, timing)?;
    Ok(TransitionSedimentSettlement {
        state: recovered.state,
        spawn_remainder: recovered.spawn_remainder,
        physics_remainder: recovered.physics_remainder,
        added_grains: recovered.added_grains,
        skipped_physics_events: recovered.skipped_physics_events,
    })
}

fn valid_category_ids_for_catalog(
    active_categories: impl IntoIterator<Item = Category>,
    archived_categories: &[Category],
) -> HashSet<u64> {
    let mut category_ids = active_categories
        .into_iter()
        .map(|category| category.id.0)
        .collect::<HashSet<_>>();
    category_ids.extend(archived_categories.iter().map(|category| category.id.0));
    category_ids
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum RuntimeMutation {
    SwitchLayer {
        category_id: CategoryId,
        description: String,
    },
    ClearAllSand,
    ClearDriftSand,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct DetachedRuntimeCheckpoint {
    schema_version: u8,
    #[serde(default)]
    profile_id: Option<String>,
    detached_at_utc: DateTime<Utc>,
    simulation_time_utc: DateTime<Utc>,
    spawn_accumulator_nanos: u64,
    physics_accumulator_nanos: u64,
    active_category_id: u64,
    active_description: String,
    active_session_started_at_utc: Option<DateTime<Utc>>,
    sand_state: crate::sand::SandState,
    pending_mutations: Vec<serde_json::Value>,
    #[serde(default)]
    recovery_target_utc: Option<DateTime<Utc>>,
    /// The owner left on purpose with the detach key, expecting the Layer to keep running.
    #[serde(default)]
    detached_by_owner: bool,
}

impl DetachedRuntimeCheckpoint {
    const VERSION: u8 = 2;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
#[allow(dead_code)]
enum RecoveredIntervalClass {
    Exact,
    Reconstructed,
}

impl RecoveredIntervalClass {
    fn label(self) -> &'static str {
        match self {
            Self::Exact => "EXACT",
            Self::Reconstructed => "RECONSTRUCTED",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
#[allow(dead_code)]
enum PostTargetClass {
    ProvisionalLiveTime,
}

impl PostTargetClass {
    fn label(self) -> &'static str {
        "PROVISIONAL LIVE TIME"
    }
}

#[derive(Clone, Debug)]
struct RecoveryGapState {
    checkpoint: DetachedRuntimeCheckpoint,
    target_utc: DateTime<Utc>,
    expected_stable_id: String,
    active_category_id: CategoryId,
    active_started_at_utc: DateTime<Utc>,
}

#[derive(Clone, Debug, Serialize)]
struct RecoveryStatement {
    profile_id: String,
    checkpoint_captured_at_utc: DateTime<Utc>,
    checkpoint_simulation_at_utc: DateTime<Utc>,
    recovery_target_utc: DateTime<Utc>,
    reconstructed_duration_nanos: u64,
    recovered_interval_class: RecoveredIntervalClass,
    post_target_class: PostTargetClass,
    active_stable_id: Option<String>,
    active_category_id: u64,
    active_description: String,
    active_session_started_at_utc: DateTime<Utc>,
    cutoff_policy: String,
}

fn should_use_bounded_catchup(backlog: Duration) -> bool {
    backlog > Duration::from_secs(CATCHUP_SETTINGS.bounded_catchup_after_secs)
}

/// Puts a claimed checkpoint's timestamps in order and returns the recovery target.
///
/// The simulation clock, the session clock, and the wall clock are separate, so a
/// checkpoint can be saved a moment out of order, or much further when the wall
/// clock is corrected. That never justifies refusing to open the profile: time the
/// simulation did not observe becomes part of the recovery gap the owner classifies.
/// The target persisted by an earlier claim is kept unless it lies in the future.
fn order_checkpoint_timestamps(
    checkpoint: &mut DetachedRuntimeCheckpoint,
    claim_time_utc: DateTime<Utc>,
) -> Result<DateTime<Utc>, String> {
    let started_at_utc = checkpoint
        .active_session_started_at_utc
        .ok_or_else(|| "detached checkpoint has no active-session start timestamp".to_string())?;
    if started_at_utc > claim_time_utc {
        return Err(format!(
            "active session starts in the future ({}); check this computer's clock",
            started_at_utc.to_rfc3339()
        ));
    }
    let target_utc = checkpoint
        .recovery_target_utc
        .unwrap_or(claim_time_utc)
        .clamp(started_at_utc, claim_time_utc);
    checkpoint.simulation_time_utc = checkpoint
        .simulation_time_utc
        .clamp(started_at_utc, target_utc);
    checkpoint.detached_at_utc = checkpoint
        .detached_at_utc
        .clamp(checkpoint.simulation_time_utc, target_utc);
    checkpoint.recovery_target_utc = Some(target_utc);
    Ok(target_utc)
}

#[allow(dead_code)]
fn build_recovery_statement(
    checkpoint: &DetachedRuntimeCheckpoint,
    active_stable_id: Option<String>,
    target_utc: DateTime<Utc>,
) -> Result<RecoveryStatement, String> {
    if checkpoint.simulation_time_utc > checkpoint.detached_at_utc
        || checkpoint.detached_at_utc > target_utc
    {
        return Err("recovery statement timestamps are not monotonic".to_string());
    }
    let started_at_utc = checkpoint
        .active_session_started_at_utc
        .ok_or_else(|| "recovery statement has no active-session start".to_string())?;
    if started_at_utc > checkpoint.simulation_time_utc {
        return Err(
            "recovery statement active session starts after durable simulation time".to_string(),
        );
    }
    let reconstructed = (target_utc - checkpoint.simulation_time_utc)
        .to_std()
        .map_err(|error| format!("invalid recovery statement interval: {error}"))?;
    let reconstructed_duration_nanos = u64::try_from(reconstructed.as_nanos())
        .map_err(|_| "recovery statement interval exceeds the supported range".to_string())?;
    let recovered_interval_class = if reconstructed_duration_nanos == 0 {
        RecoveredIntervalClass::Exact
    } else {
        RecoveredIntervalClass::Reconstructed
    };
    Ok(RecoveryStatement {
        profile_id: checkpoint
            .profile_id
            .clone()
            .unwrap_or_else(crate::profile::profile_id),
        checkpoint_captured_at_utc: checkpoint.detached_at_utc,
        checkpoint_simulation_at_utc: checkpoint.simulation_time_utc,
        recovery_target_utc: target_utc,
        reconstructed_duration_nanos,
        recovered_interval_class,
        post_target_class: PostTargetClass::ProvisionalLiveTime,
        active_stable_id,
        active_category_id: checkpoint.active_category_id,
        active_description: checkpoint.active_description.clone(),
        active_session_started_at_utc: started_at_utc,
        cutoff_policy: "persisted target; no post-target time is counted as recovered".to_string(),
    })
}

fn clear_all_affected_days_for_interval(
    operation_day: NaiveDate,
    idle_reset: bool,
    previous_started_at_utc: DateTime<Utc>,
    applied_at_utc: DateTime<Utc>,
    previous_elapsed_seconds: usize,
    policy: OperationalDayPolicy,
) -> Result<BTreeSet<NaiveDate>, String> {
    let mut days = BTreeSet::from([operation_day]);
    if idle_reset {
        days.extend(
            temporal::allocate_operational_day_slices(
                previous_started_at_utc,
                applied_at_utc,
                previous_elapsed_seconds,
                policy,
            )?
            .into_iter()
            .map(|slice| slice.operational_day),
        );
    }
    Ok(days)
}

#[derive(Clone)]
struct SessionState {
    active_session_stable_id: Option<String>,
    active_session_started_at_utc: Option<DateTime<Utc>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingDayEndSnapshot {
    operational_day: NaiveDate,
    captured_at_utc: DateTime<Utc>,
    snapshot: SedimentSnapshot,
}

fn stage_pending_day_end_snapshot(
    pending: &mut Vec<PendingDayEndSnapshot>,
    operational_day: NaiveDate,
    captured_at_utc: DateTime<Utc>,
    state: SandState,
) -> Result<(), String> {
    let snapshot =
        SedimentSnapshot::day_end_checkpoint(operational_day.format("%Y-%m-%d").to_string(), state);
    if let Some(existing) = pending
        .iter()
        .find(|pending| pending.operational_day == operational_day)
    {
        if existing.snapshot != snapshot || existing.captured_at_utc != captured_at_utc {
            return Err(format!(
                "operational-day {operational_day} produced conflicting in-memory day-end snapshots"
            ));
        }
        return Ok(());
    }
    pending.push(PendingDayEndSnapshot {
        operational_day,
        captured_at_utc,
        snapshot,
    });
    Ok(())
}

struct SimulationState {
    simulation_time_utc: DateTime<Utc>,
    spawn_accumulator: Duration,
    physics_accumulator: Duration,
    catchup_cadence_accumulator: Duration,
    catchup_visual_engine: Option<SandEngine>,
    catchup_visual_last_refresh: Instant,
    catchup_progress_anchor: Option<Duration>,
    catchup_gauge_hold_until: Option<Instant>,
    catchup_was_active: bool,
}

struct HistoricalPreviewState {
    source_key: String,
    engine: ClassicProductionEngine,
    physics_accumulator: Duration,
}

#[cfg(debug_assertions)]
const TESTING_CHEATS_DEFAULT_MODEL: &str = "classic";

#[cfg(debug_assertions)]
#[allow(clippy::large_enum_variant)]
enum TestingSandEngine {
    H4(SandEngine),
    Classic(ClassicSandboxEngine),
    Oslo(Box<OsloSandboxEngine>),
}

#[cfg(debug_assertions)]
impl TestingSandEngine {
    fn model_name(&self) -> &'static str {
        match self {
            Self::H4(_) => "h4",
            Self::Classic(engine) => engine.model_name(),
            Self::Oslo(engine) => engine.model_name(),
        }
    }

    fn spawn(&mut self, category_id: CategoryId) {
        match self {
            Self::H4(engine) => engine.spawn(category_id),
            Self::Classic(engine) => engine.spawn(category_id),
            Self::Oslo(engine) => engine.spawn(category_id),
        }
    }

    fn update_deferred(&mut self) -> bool {
        match self {
            Self::H4(engine) => {
                engine.update();
                true
            }
            Self::Classic(engine) => {
                engine.update();
                true
            }
            Self::Oslo(engine) => engine.update_deferred(),
        }
    }

    fn explicit_flow_active(&self) -> bool {
        matches!(self, Self::Oslo(engine) if engine.explicit_flow_active())
    }

    fn visible_flow_active(&self) -> bool {
        matches!(self, Self::Oslo(engine) if engine.visible_flow_active())
    }

    fn latent_flow_active(&self) -> bool {
        matches!(self, Self::Oslo(engine) if engine.latent_flow_active())
    }

    fn rolling_visual_motion_active(&self) -> bool {
        matches!(self, Self::Oslo(engine) if engine.rolling_visual_motion_active())
    }

    fn unit_perceptual_flowviz_enabled(&self) -> bool {
        matches!(self, Self::Oslo(engine) if engine.flowviz_unit_perceptual_enabled())
    }

    fn unit_truthful_flowviz_enabled(&self) -> bool {
        matches!(self, Self::Oslo(engine) if engine.flowviz_unit_truthful_enabled())
    }

    fn unit_coherent_flowviz_enabled(&self) -> bool {
        matches!(self, Self::Oslo(engine) if engine.flowviz_unit_coherent_enabled())
    }

    fn unit_presentation_substeps(&self) -> usize {
        match self {
            Self::Oslo(engine) => engine.flowviz_unit_presentation_substeps(),
            _ => 1,
        }
    }

    fn advance_testing_perceptual_flow_frame(&mut self) -> bool {
        match self {
            Self::Oslo(engine) => engine.advance_testing_perceptual_flow_frame(),
            Self::H4(engine) => {
                engine.update();
                true
            }
            Self::Classic(engine) => {
                engine.update();
                true
            }
        }
    }

    fn advance_testing_truthful_flow_frame(&mut self) -> bool {
        match self {
            Self::Oslo(engine) => engine.advance_testing_truthful_flow_frame(),
            Self::H4(engine) => {
                engine.update();
                true
            }
            Self::Classic(engine) => {
                engine.update();
                true
            }
        }
    }

    fn advance_testing_coherent_flow_frame(&mut self) -> bool {
        match self {
            Self::Oslo(engine) => engine.advance_testing_coherent_flow_frame(),
            Self::H4(engine) => {
                engine.update();
                true
            }
            Self::Classic(engine) => {
                engine.update();
                true
            }
        }
    }

    fn advance_testing_truthful_visual_frame(&mut self) -> bool {
        match self {
            Self::Oslo(engine) => engine.advance_testing_truthful_visual_frame(),
            _ => false,
        }
    }

    fn advance_testing_perceptual_visual_frame(&mut self) -> bool {
        match self {
            Self::Oslo(engine) => engine.advance_testing_perceptual_visual_frame(),
            _ => false,
        }
    }

    fn advance_testing_flow_frame(&mut self) -> bool {
        match self {
            Self::Oslo(engine) => engine.advance_testing_flow_frame(),
            Self::H4(engine) => {
                engine.update();
                true
            }
            Self::Classic(engine) => {
                engine.update();
                true
            }
        }
    }

    fn advance_testing_visual_frame(&mut self) -> bool {
        match self {
            Self::Oslo(engine) => engine.advance_testing_visual_frame(),
            _ => false,
        }
    }

    fn advance_testing_latent_fluid_once(&mut self) -> bool {
        match self {
            Self::Oslo(engine) => engine.advance_testing_latent_fluid_once(),
            _ => false,
        }
    }

    fn fill_rainbow_80(&mut self, category_ids: &[CategoryId]) -> Result<usize, String> {
        match self {
            Self::Classic(engine) => engine.debug_fill_rainbow_80(category_ids),
            Self::Oslo(engine) => engine.debug_fill_rainbow_80(category_ids),
            Self::H4(_) => Err(
                "testingcheats fill is available for classic/hybrid and Oslo sandbox models"
                    .to_string(),
            ),
        }
    }

    fn fill_rainbow_80_centered_half(
        &mut self,
        category_ids: &[CategoryId],
    ) -> Result<usize, String> {
        match self {
            Self::Classic(engine) => engine.debug_fill_rainbow_80_centered_half(category_ids),
            Self::Oslo(engine) => engine.debug_fill_rainbow_80_centered_half(category_ids),
            Self::H4(_) => Err(
                "testingcheats fillhalf is available for classic/hybrid and Oslo sandbox models"
                    .to_string(),
            ),
        }
    }

    fn classic_texture_profile(&self) -> Result<&'static str, String> {
        match self {
            Self::Classic(engine) => Ok(engine.texture_profile_name()),
            _ => Err(
                "testingcheats classic texture is available only for classic/hybrid".to_string(),
            ),
        }
    }

    fn set_classic_texture_profile(&mut self, profile: &str) -> Result<(), String> {
        match self {
            Self::Classic(engine) => engine.set_texture_profile_name(profile),
            _ => Err(
                "testingcheats classic texture is available only for classic/hybrid".to_string(),
            ),
        }
    }

    fn classic_experiment_profile(&self) -> Result<&'static str, String> {
        match self {
            Self::Classic(engine) => Ok(engine.experiment_profile_name()),
            _ => Err(
                "testingcheats classic experiment is available only for classic/hybrid".to_string(),
            ),
        }
    }

    fn set_classic_experiment_profile(&mut self, profile: &str) -> Result<(), String> {
        match self {
            Self::Classic(engine) => engine.set_experiment_profile_name(profile),
            _ => Err(
                "testingcheats classic experiment is available only for classic/hybrid".to_string(),
            ),
        }
    }

    fn classic_color_blend_profile(&self) -> Result<&'static str, String> {
        match self {
            Self::Classic(engine) => Ok(engine.color_blend_profile_name()),
            _ => Err(
                "testingcheats classic colorblend is available only for classic/hybrid".to_string(),
            ),
        }
    }

    fn set_classic_color_blend_profile(&mut self, profile: &str) -> Result<(), String> {
        match self {
            Self::Classic(engine) => engine.set_color_blend_profile_name(profile),
            _ => Err(
                "testingcheats classic colorblend is available only for classic/hybrid".to_string(),
            ),
        }
    }

    fn classic_color_background_policy(&self) -> Result<&'static str, String> {
        match self {
            Self::Classic(engine) => Ok(engine.color_background_policy_name()),
            _ => Err(
                "testingcheats classic colorbackground is available only for classic/hybrid"
                    .to_string(),
            ),
        }
    }

    fn set_classic_color_background_policy(&mut self, policy: &str) -> Result<(), String> {
        match self {
            Self::Classic(engine) => engine.set_color_background_policy_name(policy),
            _ => Err(
                "testingcheats classic colorbackground is available only for classic/hybrid"
                    .to_string(),
            ),
        }
    }

    fn classic_stratigraphy_report(&self, categories: &[Category]) -> Result<String, String> {
        match self {
            Self::Classic(engine) => engine.rainbow_stratigraphy_report(categories),
            _ => Err(
                "testingcheats classic stratigraphy is available only for classic/hybrid after testingcheats fill or fillhalf"
                    .to_string(),
            ),
        }
    }

    fn classic_rain_morphology_diagnostics_report(
        &self,
        categories: &[Category],
    ) -> Result<String, String> {
        match self {
            Self::Classic(engine) => engine.rain_morphology_diagnostics_report(categories),
            _ => Err(
                "testingcheats classic rainmetrics is available only for classic/hybrid"
                    .to_string(),
            ),
        }
    }

    fn sync_for_render(&mut self) {
        if let Self::Oslo(engine) = self {
            engine.sync_for_render();
        }
    }

    fn resize(&mut self, width: u16, height: u16) {
        match self {
            Self::H4(engine) => engine.resize(width, height),
            Self::Classic(engine) => engine.resize(width, height),
            Self::Oslo(engine) => engine.resize(width, height),
        }
    }

    fn dimensions(&self) -> (u16, u16) {
        match self {
            Self::H4(engine) => (engine.cell_width, engine.cell_height),
            Self::Classic(engine) => engine.dimensions(),
            Self::Oslo(engine) => engine.dimensions(),
        }
    }

    fn render(&self, categories: &[Category]) -> Vec<ratatui::text::Line<'static>> {
        match self {
            Self::H4(engine) => engine.render(categories),
            Self::Classic(engine) => engine.render(categories),
            Self::Oslo(engine) => engine.render(categories),
        }
    }

    fn clear(&mut self) {
        match self {
            Self::H4(engine) => engine.clear(),
            Self::Classic(engine) => engine.clear(),
            Self::Oslo(engine) => engine.clear(),
        }
    }

    fn grain_count(&self) -> usize {
        match self {
            Self::H4(engine) => engine.grain_count,
            Self::Classic(engine) => engine.grain_count(),
            Self::Oslo(engine) => engine.grain_count(),
        }
    }

    fn detail_status(&self) -> String {
        match self {
            Self::H4(_) => "H4 production physics clone".to_string(),
            Self::Classic(engine) => {
                let (canonical_w, canonical_h) = engine.canonical_dimensions();
                let (vertical, diagonal) = engine.movement_counts();
                let (rain_left, rain_center, rain_right) = engine.rain_region_counts();
                format!(
                    "{} sandbox · physical={} · pending={} · canonical={}x{} · vertical_moves={} · diagonal_moves={} · texture={} · experiment={} · rain={} targets={}/{}/{} · colorblend={} · colorbackground={} · closed VW walls · no discharge",
                    engine.model_name(),
                    engine.physical_grain_count(),
                    engine.pending_count(),
                    canonical_w,
                    canonical_h,
                    vertical,
                    diagonal,
                    engine.texture_profile_name(),
                    engine.experiment_profile_name(),
                    engine.rain_profile_name(),
                    rain_left,
                    rain_center,
                    rain_right,
                    engine.color_blend_profile_name(),
                    engine.color_background_policy_name()
                )
            }
            Self::Oslo(engine) => {
                let (canonical_w, canonical_h) = engine.canonical_dimensions();
                let (min_h, max_h, left_h, right_h) = engine.visible_profile();
                let (rain_left, rain_center, rain_right) = engine.rain_region_counts();
                let flowviz = if engine.flowviz_unit_enabled() {
                    format!(
                        " · grains=active:{} peak:{} segments:{} reveals:{} egress:{} misses:{} shadow:{}",
                        engine.flowviz_unit_carrier_count(),
                        engine.flowviz_unit_peak(),
                        engine.flowviz_unit_segments(),
                        engine.flowviz_unit_reveals(),
                        engine.flowviz_unit_egress_pending(),
                        engine.flowviz_unit_misses(),
                        engine.flowviz_shadow_mass()
                    )
                } else if engine.flowviz_conservative_enabled() {
                    format!(
                        " · parcels=count:{} mass:{} shadow:{} due:{} route_due:{} flux_edges:{} peak_count:{} peak_mass:{} withdrawals:{} deposits:{} reused:{} coalesced:{} misses:{}",
                        engine.flowviz_tracer_count(),
                        engine.flowviz_parcel_mass(),
                        engine.flowviz_shadow_mass(),
                        engine.flowviz_total_deposit_due(),
                        engine.flowviz_total_transport_due_status(),
                        engine.flowviz_active_flux_edges(),
                        engine.flowviz_peak_tracers(),
                        engine.flowviz_peak_mobile_mass(),
                        engine.flowviz_visual_withdrawals(),
                        engine.flowviz_visual_deposits(),
                        engine.flowviz_reused_deposits(),
                        engine.flowviz_coalesced_mass(),
                        engine.flowviz_shadow_misses()
                    )
                } else if engine.flowviz_enabled() {
                    format!(
                        " · flowviz=tracers:{} flux_edges:{} spawned:{} peak:{} dropped:{}",
                        engine.flowviz_tracer_count(),
                        engine.flowviz_active_flux_edges(),
                        engine.flowviz_spawned(),
                        engine.flowviz_peak_tracers(),
                        engine.flowviz_dropped_samples()
                    )
                } else {
                    String::new()
                };
                let momentum = if engine.momentum_enabled() {
                    let front = if engine.front_enabled() {
                        format!(
                            " front=erosion:{} uphill:{} last={}/{}",
                            engine.front_erosions(),
                            engine.front_support_recruits(),
                            engine.front_last_erosions(),
                            engine.front_last_support_recruits()
                        )
                    } else {
                        String::new()
                    };
                    let fluid = if engine.fluid_enabled() {
                        format!(
                            " fluid=active:{} activations:{} releases:{} peak:{} last={}/{}",
                            engine.fluid_active_sites(),
                            engine.fluid_activations(),
                            engine.fluid_releases(),
                            engine.fluid_peak_active_sites(),
                            engine.fluid_last_activations(),
                            engine.fluid_last_releases()
                        )
                    } else {
                        String::new()
                    };
                    format!(
                        " · momentum=rolling:{} transit:{} seeds:{} hops:{} settles:{} peak:{} last={}/{}/{}{}{}",
                        engine.rolling_count(),
                        engine.rolling_in_transit_count(),
                        engine.momentum_seeds(),
                        engine.momentum_hops(),
                        engine.momentum_settles(),
                        engine.momentum_peak_active(),
                        engine.momentum_last_seeds(),
                        engine.momentum_last_hops(),
                        engine.momentum_last_peak_active(),
                        front,
                        fluid
                    )
                } else {
                    String::new()
                };
                format!(
                    "{} · current={} generated={} settled={} pending={} discharged={} · canonical={}x{} visible-h={} wall={} · profile={}..{} edges={}/{} · avalanches={} last={} p95={} peak={} · rain={}/{}/{}{}{}",
                    engine.model_name(),
                    engine.grain_count(),
                    engine.generated_count(),
                    engine.settled_count(),
                    engine.pending_count(),
                    engine.discharged_count(),
                    canonical_w,
                    canonical_h,
                    engine.visible_height(),
                    engine.canonical_wall_height(),
                    min_h,
                    max_h,
                    left_h,
                    right_h,
                    engine.avalanche_completed(),
                    engine.avalanche_last_moves(),
                    engine.avalanche_recent_p95(),
                    engine.avalanche_peak_moves(),
                    rain_left,
                    rain_center,
                    rain_right,
                    momentum,
                    flowviz
                )
            }
        }
    }

    fn live_rainbow_provenance_report(&self) -> Result<String, String> {
        match self {
            Self::Oslo(engine) => engine.live_rainbow_provenance_report(),
            _ => Err("testingcheats provenance is available only for oslo-vessel-front-grains after testingcheats fill".to_string()),
        }
    }
}

#[cfg(debug_assertions)]
struct TestingCheatsState {
    engine: TestingSandEngine,
    spawn_accumulator: Duration,
    physics_accumulator: Duration,
    speed_multiplier: u32,
    queued_speed_simulated: Duration,
    queued_explicit_simulated: Duration,
    flow_wall_accumulator: Duration,
    flow_spawn_wall_accumulator: Duration,
    visual_dirty: bool,
}

#[cfg(debug_assertions)]
impl TestingCheatsState {
    fn accumulate_wall_time(&mut self, wall_delta: Duration) {
        if self.engine.explicit_flow_active()
            || self.engine.visible_flow_active()
            || self.engine.rolling_visual_motion_active()
        {
            let visual_frame_ms = TIME_SETTINGS.physics_ms.saturating_mul(2);
            let flow_clock_multiplier = if self.engine.unit_perceptual_flowviz_enabled() {
                match self.speed_multiplier {
                    1 => 1,
                    2..=4 => 2,
                    5..=16 => 4,
                    17..=64 => 8,
                    _ => 12,
                }
            } else {
                1
            };
            let flow_delta = wall_delta.saturating_mul(flow_clock_multiplier);
            self.flow_wall_accumulator = self
                .flow_wall_accumulator
                .saturating_add(flow_delta)
                .min(Duration::from_millis(visual_frame_ms.saturating_mul(64)));
            if self.engine.unit_perceptual_flowviz_enabled()
                && !self.engine.unit_truthful_flowviz_enabled()
            {
                // 015C control behavior: ingress was intentionally frozen.
                self.flow_spawn_wall_accumulator = Duration::ZERO;
            } else {
                // 015D restores live baseline rain while avalanche presentation
                // is active. This clock is wall-time only and never accelerated.
                self.flow_spawn_wall_accumulator = self
                    .flow_spawn_wall_accumulator
                    .saturating_add(wall_delta)
                    .min(Duration::from_millis(
                        TIME_SETTINGS.tick_ms.saturating_mul(2),
                    ));
            }
        } else {
            let accelerated = wall_delta.saturating_mul(self.speed_multiplier);
            self.queued_speed_simulated = self.queued_speed_simulated.saturating_add(accelerated);
            self.flow_wall_accumulator = Duration::ZERO;
            self.flow_spawn_wall_accumulator = Duration::ZERO;
        }
    }

    fn total_queued_simulated(&self) -> Duration {
        self.queued_speed_simulated
            .saturating_add(self.queued_explicit_simulated)
    }

    fn queue_explicit_simulated(&mut self, delta: Duration) {
        self.queued_explicit_simulated = self.queued_explicit_simulated.saturating_add(delta);
    }

    fn set_speed_multiplier(&mut self, speed_multiplier: u32) {
        self.speed_multiplier = speed_multiplier;
        // A fallspeed command changes the live preview rate now. Synthetic time
        // accrued only because of the previous multiplier is stale preview debt
        // and must not keep the sandbox racing after a slowdown. Explicit
        // `testingcheats advance` debt remains authoritative to the user's request.
        self.queued_speed_simulated = Duration::ZERO;
    }

    fn consume_queued_simulated(&mut self, amount: Duration) {
        let explicit = amount.min(self.queued_explicit_simulated);
        self.queued_explicit_simulated = self.queued_explicit_simulated.saturating_sub(explicit);
        let speed = amount.saturating_sub(explicit);
        self.queued_speed_simulated = self.queued_speed_simulated.saturating_sub(speed);
    }
}

struct App {
    time_tracker: TimeTracker,
    appearance: AppearanceState,
    sand_engine: ClassicProductionEngine,
    session: SessionState,
    ui_mode: UiMode,
    selected_index: usize,
    new_category_name: String,
    new_category_color_cursor: usize,
    modal_description: String,
    modal_active_description_snapshot: String,
    modal_tag_text_editing: bool,
    modal_category_name_draft: String,
    modal_active_description_dirty: bool,
    modal_renaming_category: bool,
    category_tags: storage::CategoryTagsState,
    modal_tag_index: Option<usize>,
    modal_tag_cycle_prefix: Option<String>,
    report_selected_index: usize,
    report_selected_category_id: Option<CategoryId>,
    report_period: ReportPeriod,
    report_period_offset: usize,
    report_custom_window: Option<ReportWindow>,
    report_range_boundary: Option<ReportRangeBoundary>,
    report_range_boundary_original: Option<ReportRangeBoundarySnapshot>,
    report_range_edit: Option<ReportRangeEditState>,
    report_layer_delete_confirmation: Option<CategoryId>,
    report_entry_delete_confirmation: Option<LedgerSelectionIdentity>,
    system_dialog_selected_index: usize,
    system_notice: Option<SystemNoticeState>,
    report_logs_category_id: Option<CategoryId>,
    report_log_selected_index: usize,
    report_log_selected_identity: Option<LedgerSelectionIdentity>,
    report_tag_filter: Vec<ReportTagFacet>,
    report_filter_tag_index: Option<usize>,
    ledger_entry_edit: Option<LedgerEntryEditState>,
    report_snapshot_end_day: Option<String>,
    report_snapshot_artifact: Option<SedimentSnapshot>,
    report_snapshot_preview_key: Option<String>,
    report_snapshot_preview_lines: Option<Vec<ratatui::text::Line<'static>>>,
    report_snapshot_physics_preview: Option<HistoricalPreviewState>,
    pending_day_end_snapshots: Vec<PendingDayEndSnapshot>,
    simulation: SimulationState,
    #[cfg(debug_assertions)]
    testing_cheats: Option<TestingCheatsState>,
    detach_requested: bool,
    keymap: keybindings::Keymap,
    runtime_settings: RuntimeSettings,
    show_command_palette: bool,
    command_palette_query: String,
    command_palette_feedback: Option<String>,
    command_palette_selected_index: usize,
    command_palette_scroll: usize,
    show_settings: bool,
    settings_scroll: usize,
    settings_selected_index: usize,
    settings_overlay: Option<SettingsOverlay>,
    keymap_last_modified: Option<SystemTime>,
    keymap_last_poll: Instant,
    render_needed: bool,
    sqlite_database_path: Option<PathBuf>,
    archived_categories: Vec<Category>,
    checkpoint_recovery_active: bool,
    checkpoint_recovery_payload: Option<DetachedRuntimeCheckpoint>,
    recovery_statement: Option<RecoveryStatement>,
    recovery_gap: Option<RecoveryGapState>,
    persistence_recovery: Option<PersistenceRecoveryState>,
    last_durable_save_utc: DateTime<Utc>,
    recovery_exit_requested: bool,
    recovery_exit_error: Option<String>,
}

impl App {
    fn new(
        width: u16,
        height: u16,
        loaded: keybindings::LoadedKeybindings,
        ignore_config: bool,
    ) -> Result<Self, String> {
        let keymap_path = storage::get_keymap_path();
        let keymap_last_modified = std::fs::metadata(&keymap_path)
            .and_then(|metadata| metadata.modified())
            .ok();
        let keybindings::LoadedKeybindings {
            keymap,
            runtime_settings,
        } = loaded;
        let appearance = AppearanceState::load(ignore_config)?;

        let mut tracker = TimeTracker::new();
        let database_path = sqlite::resolve_runtime_database()?;
        let state = sqlite::load_tui_state(&database_path)?;
        let sqlite_database_path = Some(database_path);
        let loaded_categories = state.loaded_categories;
        let loaded_sessions = state.loaded_sessions;
        let mut category_tags = state.category_tags;
        let archived_categories = state.archived_categories;
        let sqlite_active_session = state.active_session;
        tracker.apply_loaded_state(
            loaded_categories.categories,
            loaded_categories.next_category_id,
            loaded_sessions.sessions,
            loaded_sessions.next_session_id,
        );

        let valid_category_ids =
            valid_category_ids_for_catalog(tracker.categories_for_storage(), &archived_categories);
        category_tags
            .tags_by_category
            .retain(|category_id, _| valid_category_ids.contains(category_id));

        let mut app = Self {
            time_tracker: tracker,
            appearance,
            sand_engine: ClassicProductionEngine::new_production(width, height),
            session: SessionState {
                active_session_stable_id: None,
                active_session_started_at_utc: None,
            },
            ui_mode: UiMode::Main,
            selected_index: 0,
            new_category_name: String::new(),
            new_category_color_cursor: 0,
            modal_description: String::new(),
            modal_active_description_snapshot: String::new(),
            modal_tag_text_editing: false,
            modal_category_name_draft: String::new(),
            modal_active_description_dirty: false,
            modal_renaming_category: false,
            category_tags,
            modal_tag_index: None,
            modal_tag_cycle_prefix: None,
            report_selected_index: 0,
            report_selected_category_id: None,
            report_period: ReportPeriod::Today,
            report_period_offset: 0,
            report_custom_window: None,
            report_range_boundary: None,
            report_range_boundary_original: None,
            report_range_edit: None,
            report_layer_delete_confirmation: None,
            report_entry_delete_confirmation: None,
            system_dialog_selected_index: 0,
            system_notice: None,
            report_logs_category_id: None,
            report_log_selected_index: 0,
            report_log_selected_identity: None,
            report_tag_filter: Vec::new(),
            report_filter_tag_index: None,
            ledger_entry_edit: None,
            report_snapshot_end_day: None,
            report_snapshot_artifact: None,
            report_snapshot_preview_key: None,
            report_snapshot_preview_lines: None,
            report_snapshot_physics_preview: None,
            pending_day_end_snapshots: Vec::new(),
            simulation: SimulationState {
                simulation_time_utc: Utc::now(),
                spawn_accumulator: Duration::ZERO,
                physics_accumulator: Duration::ZERO,
                catchup_cadence_accumulator: Duration::ZERO,
                catchup_visual_engine: None,
                catchup_visual_last_refresh: Instant::now(),
                catchup_progress_anchor: None,
                catchup_gauge_hold_until: None,
                catchup_was_active: false,
            },
            #[cfg(debug_assertions)]
            testing_cheats: None,
            detach_requested: false,
            keymap,
            runtime_settings,
            show_command_palette: false,
            command_palette_query: String::new(),
            command_palette_feedback: None,
            command_palette_selected_index: 0,
            command_palette_scroll: 0,
            show_settings: false,
            settings_scroll: 0,
            settings_selected_index: 0,
            settings_overlay: None,
            keymap_last_modified,
            keymap_last_poll: Instant::now(),
            render_needed: true,
            sqlite_database_path,
            archived_categories,
            checkpoint_recovery_active: false,
            checkpoint_recovery_payload: None,
            recovery_statement: None,
            recovery_gap: None,
            persistence_recovery: None,
            last_durable_save_utc: Utc::now(),
            recovery_exit_requested: false,
            recovery_exit_error: None,
        };

        app.persist_category_tags();

        let had_sqlite_active_session = sqlite_active_session.is_some();
        let mut initial_checkpoint_published = false;
        if !app.restore_from_detached_checkpoint() && !app.has_persistence_recovery() {
            if let Some(active) = sqlite_active_session {
                if !app
                    .time_tracker
                    .set_active_category_by_id(active.category_id)
                {
                    return Err(format!(
                        "SQLite active session references unavailable category {}",
                        active.category_id.0
                    ));
                }
                app.time_tracker.set_active_description(active.description);
                app.session.active_session_stable_id = Some(active.stable_id);
                app.begin_active_session_at(
                    active.started_at_utc,
                    is_drift_category_id(active.category_id),
                )?;
            } else {
                app.begin_active_session_now();
            }
            app.restore_sand_state();
            if !had_sqlite_active_session
                && app.sqlite_database_path.is_some()
                && !app.has_persistence_recovery()
            {
                initial_checkpoint_published = app.persist_initial_active_generation();
            }
        }

        app.commit_checkpoint_recovery_if_ready();
        if app.recovery_gap.is_none()
            && !app.has_persistence_recovery()
            && !initial_checkpoint_published
        {
            app.persist_runtime_checkpoint();
        }
        if let Some(recovery) = app.persistence_recovery.take() {
            return Err(recovery.failure.summary());
        }

        Ok(app)
    }

    fn persist_initial_active_generation(&mut self) -> bool {
        let Some(database_path) = self.sqlite_database_path.clone() else {
            return true;
        };
        let category_id = self.time_tracker.active_category_id();
        let description = self.time_tracker.active_description().to_string();
        let Some(started_at_utc) = self.session.active_session_started_at_utc else {
            self.record_storage_result_for::<()>(
                PersistenceOperation::ActiveStart,
                RecoveryAction::ReloadAuthority,
                Err("initial active generation has no UTC start timestamp".to_string()),
            );
            return false;
        };
        let stable_id = sqlite::initial_tui_active_stable_id(started_at_utc);
        self.session.active_session_stable_id = Some(stable_id.clone());
        let checkpoint = match self.build_runtime_checkpoint() {
            Ok(checkpoint) => checkpoint,
            Err(error) => {
                self.session.active_session_stable_id = None;
                self.record_storage_result_for::<()>(
                    PersistenceOperation::CheckpointSave,
                    RecoveryAction::ReloadAuthority,
                    Err(error),
                );
                return false;
            }
        };
        let result = sqlite::start_tui_active_session_with_checkpoint(
            &database_path,
            sqlite::TuiInitialActiveGenerationRequest {
                active_stable_id: &stable_id,
                category_id,
                description: &description,
                started_at_utc,
                detached_at_utc: checkpoint.detached_at_utc,
                simulation_time_utc: checkpoint.simulation_time_utc,
                checkpoint: &checkpoint,
            },
        );
        if self
            .record_storage_result_for(
                PersistenceOperation::ActiveStart,
                RecoveryAction::ReloadAuthority,
                result,
            )
            .is_none()
        {
            self.session.active_session_stable_id = None;
            return false;
        }
        true
    }

    fn reload_sqlite_sessions(&mut self) -> bool {
        let Some(database_path) = self.sqlite_database_path.clone() else {
            return true;
        };
        let reload_result = sqlite::inject_tui_test_fault("session-reload", "before-read")
            .and_then(|()| sqlite::load_tui_state(&database_path));
        let Some(state) = self.record_storage_result_for(
            PersistenceOperation::StateReload,
            RecoveryAction::ReloadAuthority,
            reload_result,
        ) else {
            return false;
        };
        self.time_tracker.sessions = state.loaded_sessions.sessions;
        self.time_tracker.session_id_counter = state.loaded_sessions.next_session_id;
        self.archived_categories = state.archived_categories;
        true
    }

    fn open_modal(&mut self) {
        self.ui_mode = UiMode::CategoryModal;
        self.selected_index = self.time_tracker.active_category_index().unwrap_or(0);
        self.new_category_name = String::new();
        self.new_category_color_cursor = 0;
        self.modal_active_description_snapshot = self.time_tracker.active_description().to_string();
        self.modal_active_description_dirty = false;
        self.modal_tag_text_editing = false;
        self.sync_modal_description_from_selection();
        self.render_needed = true;
    }

    fn persist_modal_active_description(&mut self) -> bool {
        if !self.modal_active_description_dirty {
            return true;
        }
        let Some(database_path) = self.sqlite_database_path.clone() else {
            self.record_storage_result_for::<()>(
                PersistenceOperation::ActiveDescription,
                RecoveryAction::ReloadAuthority,
                Err("SQLite authority is unavailable".to_string()),
            );
            return false;
        };
        let Some(stable_id) = self.session.active_session_stable_id.clone() else {
            self.record_storage_result_for::<()>(
                PersistenceOperation::ActiveDescription,
                RecoveryAction::ReloadAuthority,
                Err("active session has no stable identity".to_string()),
            );
            return false;
        };
        let description = self.time_tracker.active_description().to_string();
        let result =
            sqlite::update_tui_active_description(&database_path, &stable_id, &description);
        if self
            .record_storage_result_for(
                PersistenceOperation::ActiveDescription,
                RecoveryAction::ReloadAuthority,
                result,
            )
            .is_none()
        {
            return false;
        }
        self.modal_active_description_dirty = false;
        self.refresh_active_runtime_checkpoint();
        !self.has_persistence_recovery()
    }

    fn cancel_modal(&mut self) {
        let cancelled_active_preview = self.modal_active_description_dirty;
        if cancelled_active_preview {
            self.time_tracker
                .set_active_description(self.modal_active_description_snapshot.clone());
            self.modal_active_description_dirty = false;
        }
        self.close_modal();
        if cancelled_active_preview && !self.has_persistence_recovery() {
            self.refresh_active_runtime_checkpoint();
        }
    }

    fn close_modal(&mut self) {
        if !self.persist_modal_active_description() {
            self.render_needed = true;
            return;
        }
        self.ui_mode = UiMode::Main;
        self.modal_description = String::new();
        self.modal_active_description_snapshot.clear();
        self.modal_tag_text_editing = false;
        self.modal_category_name_draft.clear();
        self.modal_renaming_category = false;
        self.modal_tag_index = None;
        self.modal_tag_cycle_prefix = None;
        self.render_needed = true;
    }

    fn open_report_modal(&mut self) {
        self.ui_mode = UiMode::BalanceModal;
        self.report_selected_index = 0;
        self.report_selected_category_id = None;
        self.report_period = ReportPeriod::Today;
        self.report_period_offset = 0;
        self.report_custom_window = None;
        self.report_range_boundary = None;
        self.report_range_boundary_original = None;
        self.report_range_edit = None;
        self.report_layer_delete_confirmation = None;
        self.report_entry_delete_confirmation = None;
        self.system_dialog_selected_index = 0;
        self.report_logs_category_id = None;
        self.report_log_selected_index = 0;
        self.report_log_selected_identity = None;
        self.report_tag_filter.clear();
        self.report_filter_tag_index = None;
        self.ledger_entry_edit = None;
        self.report_snapshot_end_day = None;
        self.report_snapshot_artifact = None;
        self.report_snapshot_preview_key = None;
        self.report_snapshot_preview_lines = None;
        self.report_snapshot_physics_preview = None;
        self.focus_none_report_row();
        self.render_needed = true;
    }

    fn close_report_modal(&mut self) {
        self.ui_mode = UiMode::Main;
        self.report_logs_category_id = None;
        self.report_log_selected_index = 0;
        self.report_log_selected_identity = None;
        self.report_tag_filter.clear();
        self.report_filter_tag_index = None;
        self.ledger_entry_edit = None;
        self.report_range_boundary = None;
        self.report_range_boundary_original = None;
        self.report_range_edit = None;
        self.report_layer_delete_confirmation = None;
        self.report_snapshot_end_day = None;
        self.report_snapshot_artifact = None;
        self.report_snapshot_preview_key = None;
        self.report_snapshot_preview_lines = None;
        self.report_snapshot_physics_preview = None;
        self.render_needed = true;
    }

    fn in_category_modal(&self) -> bool {
        matches!(self.ui_mode, UiMode::CategoryModal)
    }

    fn in_balance_modal(&self) -> bool {
        matches!(self.ui_mode, UiMode::BalanceModal)
    }

    fn is_drift_name(name: &str) -> bool {
        crate::domain::is_drift_name(name)
    }

    fn display_layer_name(&self, name: &str) -> String {
        if Self::is_drift_name(name) {
            DRIFT_CATEGORY_DISPLAY_NAME.to_string()
        } else {
            name.to_string()
        }
    }

    pub(super) fn resolved_category_color(
        &self,
        category_id: CategoryId,
        anchor: ratatui::style::Color,
    ) -> ratatui::style::Color {
        if is_drift_category_id(category_id) {
            self.appearance.idle_color()
        } else {
            self.appearance.resolve_category_color(anchor)
        }
    }

    pub(super) fn categories_for_render(&self) -> Vec<Category> {
        self.time_tracker
            .categories_ordered()
            .into_iter()
            .map(|mut category| {
                category.color = self.resolved_category_color(category.id, category.color);
                category
            })
            .collect()
    }

    pub(super) fn resolve_ui_ref(&self, color: UiColorRef) -> ratatui::style::Color {
        match color {
            UiColorRef::Default => ratatui::style::Color::Reset,
            UiColorRef::Color(color) => color,
        }
    }

    pub(super) fn theme_background(&self) -> ratatui::style::Color {
        self.resolve_ui_ref(self.appearance.background_ref())
    }

    pub(super) fn theme_foreground(&self) -> ratatui::style::Color {
        self.resolve_ui_ref(self.appearance.foreground_ref())
    }

    pub(super) fn theme_status(&self) -> ratatui::style::Color {
        self.resolve_ui_ref(self.appearance.status_ref())
    }

    pub(super) fn theme_border(&self) -> ratatui::style::Color {
        self.resolve_ui_ref(self.appearance.border_ref())
    }

    pub(super) fn theme_accent(&self) -> ratatui::style::Color {
        self.resolve_ui_ref(self.appearance.accent_ref())
    }

    pub(super) fn theme_report(&self) -> ratatui::style::Color {
        self.resolve_ui_ref(self.appearance.report_ref())
    }

    pub(super) fn theme_warning(&self) -> ratatui::style::Color {
        self.resolve_ui_ref(self.appearance.warning_ref())
    }

    pub(super) fn theme_error(&self) -> ratatui::style::Color {
        self.resolve_ui_ref(self.appearance.error_ref())
    }

    pub(super) fn theme_success(&self) -> ratatui::style::Color {
        self.resolve_ui_ref(self.appearance.success_ref())
    }

    pub(super) fn theme_selection(&self) -> ratatui::style::Color {
        self.appearance.selection_color()
    }

    pub(super) fn theme_selection_text(&self) -> ratatui::style::Color {
        crate::appearance::contrasting_text_color(self.theme_selection(), self.theme_foreground())
    }

    fn settings_items(&self) -> Vec<SettingsSelectable> {
        let mut items = vec![SettingsSelectable::Theme, SettingsSelectable::WeekStartDay];
        items.extend(
            keybindings::Action::all()
                .iter()
                .copied()
                .map(SettingsSelectable::Action),
        );
        items
    }

    fn selected_settings_item(&self) -> SettingsSelectable {
        let items = self.settings_items();
        items
            .get(self.settings_selected_index)
            .copied()
            .unwrap_or(SettingsSelectable::Action(keybindings::Action::all()[0]))
    }

    fn total_settings_items(&self) -> usize {
        self.settings_items().len()
    }

    pub(super) fn effective_keys_for_action(&self, action: Action) -> Vec<KeyBinding> {
        let mut keys = self.keymap.keys_for_action(action);
        keys.extend(self.keymap.mandatory_keys_for_action(action));
        keys.sort_by_key(|key| key.to_string());
        keys.dedup();
        keys
    }

    pub(super) fn keymap_state_for_action(&self, action: Action) -> ActionBindingState {
        self.keymap.action_state(action)
    }

    pub(super) fn contextual_labels_for_action(&self, action: Action) -> Vec<String> {
        self.keymap
            .aliases_for_action(action)
            .into_iter()
            .map(|alias| alias.display_label())
            .collect()
    }
    fn settings_item_description(&self, item: SettingsSelectable) -> String {
        match item {
            SettingsSelectable::Theme => format!(
                "Theme palette and UI colors. User themes: {}",
                storage::get_themes_dir().display()
            ),
            SettingsSelectable::WeekStartDay => {
                "First weekday used by the Week range in Balance.".to_string()
            }
            SettingsSelectable::Action(action) => action.description().to_string(),
        }
    }

    fn settings_item_color(&self, item: SettingsSelectable) -> ratatui::style::Color {
        match item {
            SettingsSelectable::Theme => self.theme_accent(),
            SettingsSelectable::WeekStartDay => self.theme_success(),
            SettingsSelectable::Action(action) => match action.category() {
                keybindings::ActionCategory::Global => self.theme_border(),
                keybindings::ActionCategory::Navigation => self.theme_warning(),
                keybindings::ActionCategory::CategoryModal => self.theme_success(),
                keybindings::ActionCategory::ReportModal => self.theme_report(),
                keybindings::ActionCategory::Settings => self.theme_accent(),
            },
        }
    }

    fn active_theme_label(&self) -> String {
        self.appearance.active_theme_name().to_string()
    }

    fn theme_appearance_label(appearance: ThemeAppearance) -> &'static str {
        match appearance {
            ThemeAppearance::Dark => "dark",
            ThemeAppearance::Light => "light",
            ThemeAppearance::Any => "any",
        }
    }

    fn week_start_options() -> [FirstDayOfWeek; 7] {
        [
            FirstDayOfWeek::Monday,
            FirstDayOfWeek::Tuesday,
            FirstDayOfWeek::Wednesday,
            FirstDayOfWeek::Thursday,
            FirstDayOfWeek::Friday,
            FirstDayOfWeek::Saturday,
            FirstDayOfWeek::Sunday,
        ]
    }

    fn first_day_of_week_label(&self) -> String {
        let raw = self.runtime_settings.first_day_of_week.as_config_name();
        let mut chars = raw.chars();
        let Some(first) = chars.next() else {
            return "Monday".to_string();
        };

        format!("{}{}", first.to_ascii_uppercase(), chars.as_str())
    }

    fn toggle_settings(&mut self) {
        self.show_settings = !self.show_settings;
        if self.show_settings {
            if self.in_balance_modal() {
                self.cancel_report_range_boundary();
                self.report_filter_tag_index = None;
            }
            self.settings_selected_index = 0;
            self.settings_scroll = 0;
            self.settings_overlay = None;
            self.close_command_palette();
        }
        self.render_needed = true;
    }

    fn close_settings(&mut self) {
        self.show_settings = false;
        self.settings_overlay = None;
        self.render_needed = true;
    }

    fn toggle_command_palette(&mut self) {
        self.show_command_palette = !self.show_command_palette;
        if self.show_command_palette {
            if self.in_balance_modal() {
                self.cancel_report_range_boundary();
                self.report_filter_tag_index = None;
            }
            self.command_palette_query.clear();
            self.command_palette_feedback = None;
            self.command_palette_selected_index = 0;
            self.command_palette_scroll = 0;
            self.close_settings();
        }
        self.render_needed = true;
    }

    fn close_command_palette(&mut self) {
        self.show_command_palette = false;
        self.command_palette_query.clear();
        self.command_palette_feedback = None;
        self.command_palette_selected_index = 0;
        self.command_palette_scroll = 0;
        self.render_needed = true;
    }

    fn clamp_command_palette_selection(&mut self, row_count: usize) {
        if row_count == 0 {
            self.command_palette_selected_index = 0;
        } else if self.command_palette_selected_index >= row_count {
            self.command_palette_selected_index = row_count - 1;
        }
    }

    fn select_previous_settings_item(&mut self) {
        let total = self.total_settings_items();
        if total == 0 {
            return;
        }
        self.settings_selected_index = (self.settings_selected_index + total - 1) % total;
        self.render_needed = true;
    }

    fn select_next_settings_item(&mut self) {
        let total = self.total_settings_items();
        if total == 0 {
            return;
        }
        self.settings_selected_index = (self.settings_selected_index + 1) % total;
        self.render_needed = true;
    }

    fn jump_settings_top(&mut self) {
        self.settings_selected_index = 0;
        self.settings_scroll = 0;
        self.render_needed = true;
    }

    fn jump_settings_bottom(&mut self) {
        let total = self.total_settings_items();
        if total == 0 {
            return;
        }
        self.settings_selected_index = total - 1;
        self.render_needed = true;
    }

    fn open_settings_editor_for_selection(&mut self) {
        match self.selected_settings_item() {
            SettingsSelectable::Theme => {
                let descriptors = self.appearance.theme_descriptors();
                let selected = descriptors
                    .iter()
                    .position(|theme| theme.id == self.appearance.active_theme_id())
                    .unwrap_or(0);
                self.settings_overlay = Some(SettingsOverlay::SelectTheme { selected });
            }
            SettingsSelectable::Action(action) => {
                self.settings_overlay = Some(SettingsOverlay::CaptureKey { action });
            }
            SettingsSelectable::WeekStartDay => {
                let selected = Self::week_start_options()
                    .iter()
                    .position(|day| *day == self.runtime_settings.first_day_of_week)
                    .unwrap_or(0);
                self.settings_overlay = Some(SettingsOverlay::SelectWeekStartDay { selected });
            }
        }

        self.render_needed = true;
    }

    fn close_settings_overlay(&mut self) {
        self.settings_overlay = None;
        self.render_needed = true;
    }

    fn apply_loaded_keybindings(&mut self, loaded: keybindings::LoadedKeybindings) {
        self.keymap = loaded.keymap;
        self.runtime_settings = loaded.runtime_settings;
        set_runtime_settings(self.runtime_settings);
        self.render_needed = true;
    }

    fn refresh_keymap_if_changed(&mut self) {
        let poll_interval = Duration::from_millis(RUNTIME_LOOP_SETTINGS.keymap_poll_ms);
        if self.keymap_last_poll.elapsed() < poll_interval {
            return;
        }
        self.keymap_last_poll = Instant::now();

        let keymap_path = storage::get_keymap_path();
        let modified = std::fs::metadata(&keymap_path)
            .and_then(|metadata| metadata.modified())
            .ok();

        if modified == self.keymap_last_modified {
            return;
        }

        self.keymap_last_modified = modified;

        match keybindings::load_keybindings(&keymap_path) {
            Ok(loaded) => {
                self.apply_loaded_keybindings(loaded);
            }
            Err(err) => {
                self.present_error("Settings reload failed", err);
            }
        }

        self.render_needed = true;
    }

    fn modal_rect(&self, terminal_size: Rect) -> Rect {
        overlay_layout::centered_overlay_rect(
            terminal_size,
            0,
            APP_LAYOUT_SETTINGS.modal_min_height.saturating_sub(2),
            1,
            3,
            APP_LAYOUT_SETTINGS.frame_margin,
        )
    }

    fn modal_rect_ratio(&self, terminal_size: Rect, numerator: u16, denominator: u16) -> Rect {
        overlay_layout::centered_overlay_rect(
            terminal_size,
            0,
            APP_LAYOUT_SETTINGS.modal_min_height.saturating_sub(2),
            numerator,
            denominator,
            APP_LAYOUT_SETTINGS.frame_margin,
        )
    }

    fn report_modal_rect(
        &self,
        terminal_size: Rect,
        row_count: usize,
        min_inner_width: usize,
    ) -> Rect {
        let compact = self.modal_rect(terminal_size);
        let inner_width = compact.width.saturating_sub(2) as usize;
        let inner_height = compact.height.saturating_sub(2);
        let visible_rows = inner_height as usize;

        let breathing_room = APP_LAYOUT_SETTINGS.report_breathing_room;
        let width_is_cramped = inner_width <= min_inner_width.saturating_add(breathing_room);
        let rows_are_cramped = row_count > visible_rows;

        let content_is_cramped = width_is_cramped || rows_are_cramped;
        if content_is_cramped {
            let target_width = terminal_size.width.saturating_mul(2) / 3;
            let frame_padding = APP_LAYOUT_SETTINGS.frame_margin;
            let max_width = terminal_size
                .width
                .saturating_sub(frame_padding)
                .saturating_sub(frame_padding)
                .max(1);
            let modal_width = target_width.clamp(1, max_width);
            let modal_x = (terminal_size.width.saturating_sub(modal_width)) / 2;

            Rect::new(modal_x, compact.y, modal_width, compact.height)
        } else {
            compact
        }
    }

    fn begin_active_session_now(&mut self) {
        let now = Utc::now();
        self.time_tracker.start_session();
        self.session.active_session_started_at_utc = Some(now);
        if now > self.simulation.simulation_time_utc {
            self.simulation.simulation_time_utc = now;
        }
    }

    fn begin_active_session_at(
        &mut self,
        started_at_utc: DateTime<Utc>,
        accept_large_wall_interval: bool,
    ) -> Result<(), String> {
        let interval = temporal::checked_wall_interval(
            started_at_utc,
            Utc::now(),
            accept_large_wall_interval,
        )?;
        self.time_tracker
            .start_session_with_elapsed(interval.elapsed_seconds)?;
        self.session.active_session_started_at_utc = Some(started_at_utc);
        Ok(())
    }

    fn begin_transition_session(
        &mut self,
        started_at_utc: DateTime<Utc>,
        clock_mode: SessionClockMode,
    ) -> Result<(), String> {
        match clock_mode {
            SessionClockMode::LiveMonotonic => {
                self.time_tracker.start_session();
                self.session.active_session_started_at_utc = Some(started_at_utc);
                Ok(())
            }
            SessionClockMode::HistoricalWall => self.begin_active_session_at(started_at_utc, true),
        }
    }

    fn reconciled_active_interval(
        &self,
        observed_end_utc: DateTime<Utc>,
        clock_mode: SessionClockMode,
    ) -> Result<temporal::ReconciledInterval, String> {
        let started_at_utc = self
            .session
            .active_session_started_at_utc
            .ok_or_else(|| "active session is missing its UTC start timestamp".to_string())?;
        match clock_mode {
            SessionClockMode::LiveMonotonic => temporal::reconcile_live_interval(
                started_at_utc,
                observed_end_utc,
                self.time_tracker.current_elapsed().unwrap_or_default(),
            ),
            SessionClockMode::HistoricalWall => {
                temporal::checked_wall_interval(started_at_utc, observed_end_utc, true)
            }
        }
    }

    fn prepare_active_finish_for_exit(&mut self) -> Option<usize> {
        let finished_at_utc = Utc::now();
        if let Err(error) = self.settle_transition_boundary(finished_at_utc) {
            self.record_storage_result_for::<()>(
                PersistenceOperation::ActiveFinish,
                RecoveryAction::FinishAndExit,
                Err(error),
            );
            return None;
        }
        self.end_active_session_at(finished_at_utc, SessionClockMode::LiveMonotonic)
    }

    fn end_active_session_at(
        &mut self,
        observed_end_utc: DateTime<Utc>,
        clock_mode: SessionClockMode,
    ) -> Option<usize> {
        let interval = match self.reconciled_active_interval(observed_end_utc, clock_mode) {
            Ok(interval) => interval,
            Err(error) => {
                self.record_storage_result_for::<()>(
                    PersistenceOperation::ActiveFinish,
                    RecoveryAction::ReloadAuthority,
                    Err(error),
                );
                return None;
            }
        };
        let elapsed = interval.elapsed_seconds;
        let Some(expected_stable_id) = self.session.active_session_stable_id.clone() else {
            self.record_storage_result_for::<()>(
                PersistenceOperation::ActiveFinish,
                RecoveryAction::ReloadAuthority,
                Err("SQLite runtime has no active stable identity to finish".to_string()),
            );
            return None;
        };
        let database_path = self.sqlite_database_path.clone()?;
        let operational_day = operational_day_key_for_utc(interval.ended_at_utc)
            .format("%Y-%m-%d")
            .to_string();
        let operation_id = transition_identity(
            "finish",
            &expected_stable_id,
            interval.ended_at_utc,
            "completed",
        )
        .operation_id;
        self.record_storage_result_for(
            PersistenceOperation::ActiveFinish,
            RecoveryAction::ReloadAuthority,
            sqlite::finish_tui_active_session(
                &database_path,
                &expected_stable_id,
                &operation_id,
                interval.ended_at_utc,
                &operational_day,
                elapsed,
            ),
        )?;
        self.time_tracker.set_active_description(String::new());
        self.time_tracker.current_session_start = None;
        self.session.active_session_stable_id = None;
        self.session.active_session_started_at_utc = None;
        self.reload_sqlite_sessions();
        Some(elapsed)
    }

    fn switch_active_category_at(
        &mut self,
        category_id: CategoryId,
        next_description: String,
        switched_at_utc: DateTime<Utc>,
        clock_mode: SessionClockMode,
    ) -> bool {
        if self.time_tracker.active_category_id() == category_id
            || self.time_tracker.category_by_id(category_id).is_none()
        {
            return false;
        }
        let Some(database_path) = self.sqlite_database_path.clone() else {
            return false;
        };
        let Some(expected_stable_id) = self.session.active_session_stable_id.clone() else {
            self.record_storage_result_for::<()>(
                PersistenceOperation::ActiveSwitch,
                RecoveryAction::ReloadAuthority,
                Err("SQLite runtime has no active stable identity to switch".to_string()),
            );
            return false;
        };
        let interval = match self.reconciled_active_interval(switched_at_utc, clock_mode) {
            Ok(interval) => interval,
            Err(error) => {
                self.record_storage_result_for::<()>(
                    PersistenceOperation::ActiveSwitch,
                    RecoveryAction::ReloadAuthority,
                    Err(error),
                );
                return false;
            }
        };
        let elapsed = interval.elapsed_seconds;
        let operational_day = operational_day_key_for_utc(interval.ended_at_utc)
            .format("%Y-%m-%d")
            .to_string();
        let identity = transition_identity(
            "switch",
            &expected_stable_id,
            interval.ended_at_utc,
            &category_id.0.to_string(),
        );
        let next_stable_id = identity.tui_active_stable_id();
        let result = sqlite::switch_tui_active_session(
            &database_path,
            &expected_stable_id,
            &identity.operation_id,
            &next_stable_id,
            category_id,
            &next_description,
            interval.ended_at_utc,
            &operational_day,
            elapsed,
        );
        let Some(receipt) = self.record_storage_result_for(
            PersistenceOperation::ActiveSwitch,
            RecoveryAction::ReloadAuthority,
            result,
        ) else {
            return false;
        };
        if !self.time_tracker.set_active_category_by_id(category_id) {
            return false;
        }
        self.time_tracker.set_active_description(next_description);
        self.session.active_session_stable_id = receipt.resulting_active_stable_id;
        if let Err(error) = self.begin_transition_session(interval.ended_at_utc, clock_mode) {
            self.record_storage_result_for::<()>(
                PersistenceOperation::ActiveStart,
                RecoveryAction::ReloadAuthority,
                Err(error),
            );
            return false;
        }
        // The outgoing session is settled through the scheduled instant, but the
        // incoming one starts at the monotonic end of that session, slightly later.
        self.simulation.simulation_time_utc = self
            .simulation
            .simulation_time_utc
            .max(interval.ended_at_utc);
        self.reload_sqlite_sessions();
        self.refresh_active_runtime_checkpoint();
        !self.has_persistence_recovery()
    }

    fn simulation_backlog_duration_at(&self, now_utc: DateTime<Utc>) -> Duration {
        if now_utc <= self.simulation.simulation_time_utc {
            Duration::ZERO
        } else {
            (now_utc - self.simulation.simulation_time_utc)
                .to_std()
                .unwrap_or(Duration::ZERO)
        }
    }

    fn simulation_backlog_duration(&self) -> Duration {
        self.simulation_backlog_duration_at(Utc::now())
    }

    fn current_catchup_multiplier(&self, backlog: Duration) -> u32 {
        if backlog.is_zero() {
            return 1;
        }

        CATCHUP_SETTINGS.accelerated_multiplier.max(2)
    }

    fn catchup_visibility_threshold(&self) -> Duration {
        Duration::from_millis(CATCHUP_SETTINGS.cadence_ms)
    }

    fn is_catching_up(&self) -> bool {
        self.simulation_backlog_duration() > self.catchup_visibility_threshold()
    }

    fn clear_all_effect(
        &self,
        applied_at_utc: DateTime<Utc>,
        clock_mode: SessionClockMode,
    ) -> Result<(BTreeSet<NaiveDate>, usize), String> {
        let interval = self.reconciled_active_interval(applied_at_utc, clock_mode)?;
        let previous_started_at_utc = self
            .session
            .active_session_started_at_utc
            .ok_or_else(|| "active session is missing its UTC start timestamp".to_string())?;
        let days = clear_all_affected_days_for_interval(
            operational_day_key_for_utc(applied_at_utc),
            is_drift_category_id(self.time_tracker.active_category_id()),
            previous_started_at_utc,
            interval.ended_at_utc,
            interval.elapsed_seconds,
            OperationalDayPolicy::from_config(self.runtime_settings.day_boundary),
        )?;
        Ok((days, interval.elapsed_seconds))
    }

    fn apply_clear_all_at(&mut self, applied_at_utc: DateTime<Utc>, clock_mode: SessionClockMode) {
        let (affected_days, _previous_elapsed_seconds) =
            match self.clear_all_effect(applied_at_utc, clock_mode) {
                Ok(effect) => effect,
                Err(error) => {
                    self.record_storage_result_for::<()>(
                        PersistenceOperation::SandStateSave,
                        RecoveryAction::ReloadAuthority,
                        Err(error),
                    );
                    return;
                }
            };
        let previous_tracker = self.time_tracker.clone();
        let previous_session = self.session.clone();
        let previous_sand = self.sand_engine.snapshot_state();
        let rollback = |app: &mut Self| {
            app.time_tracker = previous_tracker.clone();
            app.session = previous_session.clone();
            app.sand_engine
                .restore_state(
                    &previous_sand,
                    &app.time_tracker
                        .categories_for_storage()
                        .into_iter()
                        .chain(app.archived_categories.iter().cloned())
                        .map(|category| category.id)
                        .collect(),
                )
                .expect("captured rollback sediment must remain valid");
        };

        let idle_reset = is_drift_category_id(self.time_tracker.active_category_id());
        self.sand_engine.clear();
        if idle_reset && let Err(error) = self.begin_transition_session(applied_at_utc, clock_mode)
        {
            rollback(self);
            self.record_storage_result_for::<()>(
                PersistenceOperation::ActiveReset,
                RecoveryAction::ReloadAuthority,
                Err(error),
            );
            return;
        }

        let checkpoint = match self.build_runtime_checkpoint() {
            Ok(value) => value,
            Err(error) => {
                rollback(self);
                self.record_storage_result_for::<()>(
                    PersistenceOperation::CheckpointSave,
                    RecoveryAction::ReloadAuthority,
                    Err(error),
                );
                return;
            }
        };
        let Some(database_path) = self.sqlite_database_path.clone() else {
            rollback(self);
            self.record_storage_result_for::<()>(
                PersistenceOperation::SandStateSave,
                RecoveryAction::ReloadAuthority,
                Err("SQLite authority is unavailable".to_string()),
            );
            return;
        };
        let Some(expected_stable_id) = previous_session.active_session_stable_id.clone() else {
            rollback(self);
            self.record_storage_result_for::<()>(
                PersistenceOperation::ActiveReset,
                RecoveryAction::ReloadAuthority,
                Err("SQLite clear-all has no active stable identity".to_string()),
            );
            return;
        };
        let resulting_stable_id = if idle_reset {
            transition_identity(
                "clear-all",
                &expected_stable_id,
                applied_at_utc,
                "idle-reset",
            )
            .tui_active_stable_id()
        } else {
            expected_stable_id.clone()
        };
        let Some(resulting_started_at_utc) = self.session.active_session_started_at_utc else {
            rollback(self);
            self.record_storage_result_for::<()>(
                PersistenceOperation::ActiveReset,
                RecoveryAction::ReloadAuthority,
                Err("SQLite clear-all has no resulting active start timestamp".to_string()),
            );
            return;
        };
        let daily_updates = affected_days
            .iter()
            .map(|day| {
                (
                    day.format("%Y-%m-%d").to_string(),
                    self.daily_contribution_from_time_log(*day),
                )
            })
            .collect::<Vec<_>>();
        let result = sqlite::clear_tui_state(
            &database_path,
            sqlite::TuiClearAllStateRequest {
                expected_active_stable_id: &expected_stable_id,
                resulting_active_stable_id: &resulting_stable_id,
                resulting_started_at_utc,
                state: &checkpoint.sand_state,
                daily_updates: &daily_updates,
                detached_at_utc: checkpoint.detached_at_utc,
                simulation_time_utc: checkpoint.simulation_time_utc,
                checkpoint: &checkpoint,
            },
        );
        if self
            .record_storage_result_for(
                PersistenceOperation::SandStateSave,
                RecoveryAction::ReloadAuthority,
                result,
            )
            .is_none()
        {
            rollback(self);
            return;
        }
        self.session.active_session_stable_id = Some(resulting_stable_id);
    }

    /// Looks for wall time that passed without the monotonic clock, as when the computer
    /// slept, and returns whether the owner now has to say what that time was.
    ///
    /// This runs before anything else handles a wake-up. Otherwise the sleep would be
    /// simulated as the running Layer, and every later transition would be refused
    /// because the two clocks no longer agree.
    fn notice_sleep(&mut self) -> bool {
        if self.recovery_gap.is_some()
            || self.checkpoint_recovery_active
            || self.has_persistence_recovery()
        {
            return false;
        }
        let (Some(started_at_utc), Some(elapsed)) = (
            self.session.active_session_started_at_utc,
            self.time_tracker.current_elapsed(),
        ) else {
            return false;
        };
        let now_utc = Utc::now();
        if !temporal::wall_clock_ran_ahead(started_at_utc, now_utc, elapsed) {
            return false;
        }

        // Idle stays Idle while the computer sleeps, and small corrections that only add
        // up over a long session leave nothing to ask about.
        let unobserved = self.simulation_backlog_duration_at(now_utc);
        if is_drift_category_id(self.time_tracker.active_category_id())
            || unobserved <= temporal::MAX_LIVE_CLOCK_SKEW
        {
            if let Err(error) = self.begin_active_session_at(started_at_utc, true) {
                self.record_storage_result_for::<()>(
                    PersistenceOperation::StateReload,
                    RecoveryAction::ReloadAuthority,
                    Err(error),
                );
            }
            return false;
        }

        // The simulation stopped at the last instant before the sleep, so this is the same
        // question as reopening a detached runtime.
        self.persist_runtime_checkpoint();
        !self.has_persistence_recovery() && self.restore_from_detached_checkpoint()
    }

    fn settle_simulation_segment_to(&mut self, target_utc: DateTime<Utc>) -> Result<(), String> {
        if target_utc <= self.simulation.simulation_time_utc {
            return Ok(());
        }
        let elapsed = (target_utc - self.simulation.simulation_time_utc)
            .to_std()
            .map_err(|error| error.to_string())?;
        let mut valid_category_ids = self
            .time_tracker
            .categories_for_storage()
            .into_iter()
            .chain(self.archived_categories.iter().cloned())
            .map(|category| category.id)
            .collect::<HashSet<_>>();
        valid_category_ids.insert(DRIFT_CATEGORY_ID);
        let settlement = settle_transition_sediment_segment(
            &self.sand_engine.snapshot_state(),
            &valid_category_ids,
            self.time_tracker.active_category_id(),
            RecoveryTiming {
                elapsed,
                spawn_accumulator: self.simulation.spawn_accumulator,
                physics_accumulator: self.simulation.physics_accumulator,
                spawn_period: Duration::from_millis(TIME_SETTINGS.tick_ms),
                physics_period: Duration::from_millis(TIME_SETTINGS.physics_ms),
            },
        )?;
        self.sand_engine
            .restore_state(&settlement.state, &valid_category_ids)?;
        self.simulation.spawn_accumulator = settlement.spawn_remainder;
        self.simulation.physics_accumulator = settlement.physics_remainder;
        self.simulation.simulation_time_utc = target_utc;
        if settlement.added_grains > 0 || settlement.skipped_physics_events > 0 {
            self.render_needed = true;
        }
        Ok(())
    }

    fn settle_transition_boundary(&mut self, boundary_utc: DateTime<Utc>) -> Result<(), String> {
        self.settle_simulation_segment_to(boundary_utc)
    }

    fn apply_runtime_mutation(&mut self, mutation: RuntimeMutation) {
        let scheduled_at_utc = Utc::now();
        let clock_mode = if self.is_catching_up() {
            SessionClockMode::HistoricalWall
        } else {
            SessionClockMode::LiveMonotonic
        };

        if let Err(error) = self.settle_transition_boundary(scheduled_at_utc) {
            if !self.has_persistence_recovery() {
                self.record_storage_result_for::<()>(
                    PersistenceOperation::SandStateSave,
                    RecoveryAction::ReloadAuthority,
                    Err(error),
                );
            }
        } else {
            self.apply_mutation_at(mutation, scheduled_at_utc, clock_mode);
        }
        self.render_needed = true;
    }

    fn apply_mutation_at(
        &mut self,
        mutation: RuntimeMutation,
        scheduled_at_utc: DateTime<Utc>,
        clock_mode: SessionClockMode,
    ) {
        match mutation {
            RuntimeMutation::SwitchLayer {
                category_id,
                description,
            } => {
                self.apply_switch_layer_at(category_id, description, scheduled_at_utc, clock_mode);
            }
            RuntimeMutation::ClearAllSand => {
                self.apply_clear_all_at(scheduled_at_utc, clock_mode);
            }
            RuntimeMutation::ClearDriftSand => {
                self.sand_engine.clear_category(DRIFT_CATEGORY_ID);
                self.persist_sand_state();
                self.persist_daily_sand_snapshot();
            }
        }
    }

    fn apply_switch_layer_at(
        &mut self,
        category_id: CategoryId,
        description: String,
        scheduled_at_utc: DateTime<Utc>,
        clock_mode: SessionClockMode,
    ) {
        self.switch_active_category_at(category_id, description, scheduled_at_utc, clock_mode);
    }

    fn advance_runtime(
        &mut self,
        wall_delta: Duration,
        tick_rate: Duration,
        physics_rate: Duration,
    ) {
        #[cfg(debug_assertions)]
        self.advance_testing_cheats_wall_time(wall_delta);

        // A detached/offline interval is intentionally unclassified until the
        // owner chooses how to reconstruct it. Do not let ordinary runtime
        // catch-up silently make that decision while the warning is open.
        if self.recovery_gap.is_some() {
            self.render_needed = true;
            return;
        }

        let was_catching = self.simulation.catchup_was_active;
        let cadence = Duration::from_millis(CATCHUP_SETTINGS.cadence_ms);
        self.simulation.catchup_cadence_accumulator = self
            .simulation
            .catchup_cadence_accumulator
            .saturating_add(wall_delta);

        let target_utc = Utc::now();
        let backlog = self.simulation_backlog_duration_at(target_utc);

        if should_use_bounded_catchup(backlog) {
            if let Err(error) = self.settle_transition_boundary(target_utc) {
                if !self.has_persistence_recovery() {
                    self.record_storage_result_for::<()>(
                        PersistenceOperation::SandStateSave,
                        RecoveryAction::ReloadAuthority,
                        Err(error),
                    );
                }
            } else {
                self.simulation.catchup_cadence_accumulator = Duration::ZERO;
                self.render_needed = true;
            }
        } else if backlog.is_zero() {
            if let Err(error) = self.advance_simulation_by(Duration::ZERO, tick_rate, physics_rate)
            {
                self.record_storage_result_for::<()>(
                    PersistenceOperation::DailySnapshotSave,
                    RecoveryAction::FlushCurrentState,
                    Err(error),
                );
                return;
            }
            self.simulation.catchup_cadence_accumulator =
                self.simulation.catchup_cadence_accumulator.min(cadence);
        } else {
            while self.simulation.catchup_cadence_accumulator >= cadence {
                self.simulation.catchup_cadence_accumulator = self
                    .simulation
                    .catchup_cadence_accumulator
                    .saturating_sub(cadence);

                let step_target_utc = Utc::now();
                let step_backlog = self.simulation_backlog_duration_at(step_target_utc);
                if step_backlog.is_zero() {
                    if let Err(error) =
                        self.advance_simulation_by(Duration::ZERO, tick_rate, physics_rate)
                    {
                        self.record_storage_result_for::<()>(
                            PersistenceOperation::DailySnapshotSave,
                            RecoveryAction::FlushCurrentState,
                            Err(error),
                        );
                        return;
                    }
                    break;
                }

                let speed = self.current_catchup_multiplier(step_backlog);
                let step_budget = cadence.saturating_mul(speed);
                let advance_by = step_backlog.min(step_budget);
                if advance_by.is_zero() {
                    break;
                }

                if let Err(error) = self.advance_simulation_by(advance_by, tick_rate, physics_rate)
                {
                    self.record_storage_result_for::<()>(
                        PersistenceOperation::DailySnapshotSave,
                        RecoveryAction::FlushCurrentState,
                        Err(error),
                    );
                    return;
                }
                self.render_needed = true;
            }
        }

        if let Err(error) = self.persist_pending_day_end_snapshots() {
            self.record_storage_result_for::<()>(
                PersistenceOperation::DailySnapshotSave,
                RecoveryAction::FlushCurrentState,
                Err(error),
            );
            return;
        }

        let now_catching = self.is_catching_up();
        if was_catching && !now_catching {
            self.finalize_catchup_transition();
            self.simulation.catchup_gauge_hold_until =
                Some(Instant::now() + Duration::from_millis(CATCHUP_SETTINGS.gauge_hold_ms));
        }
        self.simulation.catchup_was_active = now_catching;
        self.commit_checkpoint_recovery_if_ready();

        #[cfg(debug_assertions)]
        self.process_testing_cheats_budget();

        self.advance_historical_preview(wall_delta, physics_rate);
    }

    fn advance_historical_preview(&mut self, wall_delta: Duration, physics_rate: Duration) {
        if !self.in_balance_modal() || !self.should_use_report_snapshot() {
            self.report_snapshot_physics_preview = None;
            return;
        }
        if physics_rate.is_zero() {
            return;
        }
        let Some(preview) = self.report_snapshot_physics_preview.as_mut() else {
            return;
        };

        // Historical animation is disposable view state, not elapsed-time replay.
        // Keep at most one physics step of debt so suspend/resume cannot trigger
        // a large catch-up loop for a purely visual projection.
        preview.physics_accumulator = preview
            .physics_accumulator
            .saturating_add(wall_delta)
            .min(physics_rate);
        if preview.physics_accumulator >= physics_rate {
            preview.physics_accumulator = preview.physics_accumulator.saturating_sub(physics_rate);
            preview.engine.update_physics_only();
            self.render_needed = true;
        }
    }

    fn finalize_catchup_transition(&mut self) {
        self.simulation.catchup_visual_engine = None;
        self.simulation.catchup_progress_anchor = None;
        self.simulation.catchup_visual_last_refresh = Instant::now();
        self.simulation.catchup_cadence_accumulator = Duration::ZERO;
        self.render_needed = true;
    }

    fn catchup_visual_lines(
        &mut self,
        cell_width: u16,
        cell_height: u16,
        categories: &[Category],
    ) -> Option<Vec<ratatui::prelude::Line<'static>>> {
        if !self.is_catching_up() {
            self.simulation.catchup_visual_engine = None;
            return None;
        }

        let visual_cadence = Duration::from_millis(CATCHUP_SETTINGS.visual_refresh_ms);

        let should_recreate = self
            .simulation
            .catchup_visual_engine
            .as_ref()
            .map(|engine| engine.cell_width != cell_width || engine.cell_height != cell_height)
            .unwrap_or(true);
        if should_recreate {
            self.simulation.catchup_visual_engine = Some(SandEngine::new(cell_width, cell_height));
            self.simulation.catchup_visual_last_refresh = Instant::now() - visual_cadence;
        }

        let should_refresh =
            self.simulation.catchup_visual_last_refresh.elapsed() >= visual_cadence;
        if should_refresh {
            let state = self.sand_engine.snapshot_state();
            let projected_state = self.build_catchup_projection_state(&state);

            let valid_category_ids = categories
                .iter()
                .map(|category| category.id)
                .collect::<HashSet<_>>();

            if let Some(engine) = self.simulation.catchup_visual_engine.as_mut() {
                engine
                    .restore_state(&projected_state, &valid_category_ids)
                    .ok()?;
            }
            self.simulation.catchup_visual_last_refresh = Instant::now();
        }

        self.simulation
            .catchup_visual_engine
            .as_ref()
            .map(|engine| engine.render(categories))
    }

    fn build_catchup_projection_state(&self, state: &SandState) -> SandState {
        if state.grid_width == 0 || state.grid_height == 0 {
            return state.clone();
        }

        let mut columns: Vec<Vec<u64>> = vec![Vec::new(); state.grid_width];
        let mut grains = state.grains.clone();
        grains.sort_by(|a, b| a.x.cmp(&b.x).then(b.y.cmp(&a.y)));

        for grain in grains {
            if grain.x < state.grid_width && grain.y < state.grid_height {
                columns[grain.x].push(grain.category_id);
            }
        }

        self.relax_projection_columns(&mut columns, state.grid_height);

        let mut projected_grains = Vec::with_capacity(state.grains.len());
        for (x, column) in columns.into_iter().enumerate() {
            for (index, category_id) in column.into_iter().take(state.grid_height).enumerate() {
                let y = state.grid_height - 1 - index;
                projected_grains.push(SandStateGrain { x, y, category_id });
            }
        }

        SandState {
            version: state.version,
            grid_width: state.grid_width,
            grid_height: state.grid_height,
            grains: projected_grains,
            frame_count: state.frame_count,
            pending_grains: state.pending_grains.clone(),
            pending_runs: state.pending_runs.clone(),
            active_avalanche_columns: state.active_avalanche_columns.clone(),
            mobilized_grains: Vec::new(),
            classic_runtime: None,
            sweep_left_to_right: state.sweep_left_to_right,
            rng_state: state.rng_state,
            ingress_focus_x: state.ingress_focus_x,
        }
    }

    fn relax_projection_columns(&self, columns: &mut [Vec<u64>], max_height: usize) {
        if columns.len() < 2 {
            return;
        }

        let threshold = CATCHUP_SETTINGS.repose_threshold.max(1);
        for _ in 0..CATCHUP_SETTINGS.relax_passes {
            let mut moved = false;

            for idx in 0..(columns.len() - 1) {
                moved |= Self::relax_projection_pair(columns, idx, idx + 1, threshold, max_height);
            }

            for idx in (1..columns.len()).rev() {
                moved |= Self::relax_projection_pair(columns, idx, idx - 1, threshold, max_height);
            }

            if !moved {
                break;
            }
        }
    }

    fn relax_projection_pair(
        columns: &mut [Vec<u64>],
        from: usize,
        to: usize,
        threshold: usize,
        max_height: usize,
    ) -> bool {
        let from_height = columns[from].len();
        let to_height = columns[to].len();

        if from_height <= to_height + threshold || to_height >= max_height {
            return false;
        }

        if let Some(grain) = columns[from].pop() {
            columns[to].push(grain);
            true
        } else {
            false
        }
    }

    fn advance_simulation_by(
        &mut self,
        delta: Duration,
        tick_rate: Duration,
        physics_rate: Duration,
    ) -> Result<(), String> {
        let target_time = self.simulation.simulation_time_utc
            + ChronoDuration::from_std(delta).unwrap_or(ChronoDuration::zero());

        if delta.is_zero() {
            return Ok(());
        }

        while self.simulation.simulation_time_utc < target_time {
            let config = crate::domain::day_boundary_config();
            let (ending_day, next_boundary) = temporal::next_operational_day_boundary_after(
                self.simulation.simulation_time_utc,
                &config,
            )?;
            let segment_target = target_time.min(next_boundary);
            let remaining = (segment_target - self.simulation.simulation_time_utc)
                .to_std()
                .map_err(|error| error.to_string())?;

            self.process_simulation_delta(remaining, tick_rate, physics_rate);
            self.simulation.simulation_time_utc = segment_target;

            if segment_target == next_boundary {
                stage_pending_day_end_snapshot(
                    &mut self.pending_day_end_snapshots,
                    ending_day,
                    next_boundary,
                    self.sand_engine.snapshot_state(),
                )?;
            }
        }
        Ok(())
    }

    fn process_simulation_delta(
        &mut self,
        mut delta: Duration,
        tick_rate: Duration,
        physics_rate: Duration,
    ) {
        while !delta.is_zero() {
            let spawn_left = tick_rate.saturating_sub(self.simulation.spawn_accumulator);
            let physics_left = physics_rate.saturating_sub(self.simulation.physics_accumulator);
            let next_event = spawn_left.min(physics_left);

            let step = delta.min(next_event);
            self.simulation.spawn_accumulator += step;
            self.simulation.physics_accumulator += step;
            delta = delta.saturating_sub(step);

            let spawn_due = self.simulation.spawn_accumulator >= tick_rate;
            let physics_due = self.simulation.physics_accumulator >= physics_rate;

            if spawn_due {
                self.simulation.spawn_accumulator =
                    self.simulation.spawn_accumulator.saturating_sub(tick_rate);
                self.run_spawn_tick();
            }

            if physics_due {
                self.simulation.physics_accumulator = self
                    .simulation
                    .physics_accumulator
                    .saturating_sub(physics_rate);
                self.run_physics_tick();
            }

            if step.is_zero() && !spawn_due && !physics_due {
                break;
            }
        }
    }

    fn run_spawn_tick(&mut self) {
        let should_spawn = self.time_tracker.current_session_start.is_some()
            && self.time_tracker.active_category_index().is_some();

        if should_spawn {
            let cat_id = self.time_tracker.active_category_id();
            self.sand_engine.spawn(cat_id);
        }
    }

    fn run_physics_tick(&mut self) {
        self.sand_engine.update();
    }

    #[cfg(debug_assertions)]
    fn testing_cheats_valid_category_ids(&self) -> HashSet<CategoryId> {
        let mut ids = self
            .time_tracker
            .categories_for_storage()
            .into_iter()
            .chain(self.archived_categories.iter().cloned())
            .map(|category| category.id)
            .collect::<HashSet<_>>();
        ids.insert(DRIFT_CATEGORY_ID);
        ids
    }

    #[cfg(debug_assertions)]
    fn testing_h4_clone(&self) -> Result<SandEngine, String> {
        let state = self.sand_engine.snapshot_state();
        let valid_category_ids = self.testing_cheats_valid_category_ids();
        let (cell_width, cell_height) = self.sand_engine.dimensions();
        let mut engine = SandEngine::new(cell_width, cell_height);
        engine.restore_state(&state, &valid_category_ids)?;
        Ok(engine)
    }

    #[cfg(debug_assertions)]
    fn build_testing_model(&self, model: &str) -> Result<TestingSandEngine, String> {
        match model {
            "h4" => Ok(TestingSandEngine::H4(self.testing_h4_clone()?)),
            "classic" | "hybrid" => {
                let mode = if model == "classic" {
                    ClassicRainMode::Uniform
                } else {
                    ClassicRainMode::WanderingFocus
                };
                let (cell_width, cell_height) = self.sand_engine.dimensions();
                Ok(TestingSandEngine::Classic(ClassicSandboxEngine::new(
                    cell_width,
                    cell_height,
                    self.sand_engine.snapshot_state().rng_state,
                    mode,
                )))
            }
            "oslo-zero" | "oslo-box" | "oslo-vessel" => {
                let boundary = match model {
                    "oslo-zero" => OsloBoundaryMode::ZeroOutside,
                    "oslo-box" => OsloBoundaryMode::ClosedBox,
                    "oslo-vessel" => OsloBoundaryMode::CanonicalWallOverflow,
                    _ => unreachable!("matched Oslo sandbox model"),
                };
                Ok(TestingSandEngine::Oslo(Box::new(OsloSandboxEngine::new(
                    self.sand_engine.dimensions().0,
                    self.sand_engine.dimensions().1,
                    self.sand_engine.snapshot_state().rng_state,
                    boundary,
                ))))
            }
            "oslo-vessel-momentum" => Ok(TestingSandEngine::Oslo(Box::new(
                OsloSandboxEngine::new_momentum_vessel(
                    self.sand_engine.dimensions().0,
                    self.sand_engine.dimensions().1,
                    self.sand_engine.snapshot_state().rng_state,
                ),
            ))),
            "oslo-vessel-front" => Ok(TestingSandEngine::Oslo(Box::new(
                OsloSandboxEngine::new_front_vessel(
                    self.sand_engine.dimensions().0,
                    self.sand_engine.dimensions().1,
                    self.sand_engine.snapshot_state().rng_state,
                ),
            ))),
            "oslo-vessel-front-flowviz" => Ok(TestingSandEngine::Oslo(Box::new(
                OsloSandboxEngine::new_front_flowviz_vessel(
                    self.sand_engine.dimensions().0,
                    self.sand_engine.dimensions().1,
                    self.sand_engine.snapshot_state().rng_state,
                ),
            ))),
            "oslo-vessel-front-parcels" => Ok(TestingSandEngine::Oslo(Box::new(
                OsloSandboxEngine::new_front_conservative_flowviz_vessel(
                    self.sand_engine.dimensions().0,
                    self.sand_engine.dimensions().1,
                    self.sand_engine.snapshot_state().rng_state,
                ),
            ))),
            "oslo-vessel-front-grains" => Ok(TestingSandEngine::Oslo(Box::new(
                OsloSandboxEngine::new_front_unit_distance_aware_flowviz_vessel(
                    self.sand_engine.dimensions().0,
                    self.sand_engine.dimensions().1,
                    self.sand_engine.snapshot_state().rng_state,
                ),
            ))),
            "oslo-vessel-fluid" => Ok(TestingSandEngine::Oslo(Box::new(
                OsloSandboxEngine::new_fluid_vessel(
                    self.sand_engine.dimensions().0,
                    self.sand_engine.dimensions().1,
                    self.sand_engine.snapshot_state().rng_state,
                ),
            ))),
            _ => Err(
                "testingcheats model must be h4, classic, hybrid, oslo-zero, oslo-box, oslo-vessel, oslo-vessel-momentum, oslo-vessel-front, oslo-vessel-front-flowviz, oslo-vessel-front-parcels, oslo-vessel-front-grains, or oslo-vessel-fluid"
                    .to_string(),
            ),
        }
    }

    #[cfg(debug_assertions)]
    fn ensure_testing_cheats_preview(&mut self) -> Result<(), String> {
        if self.testing_cheats.is_some() {
            return Ok(());
        }
        if self.is_catching_up() {
            return Err("testingcheats is unavailable while catch-up is active".to_string());
        }
        let engine = self.build_testing_model(TESTING_CHEATS_DEFAULT_MODEL)?;
        self.testing_cheats = Some(TestingCheatsState {
            engine,
            spawn_accumulator: self.simulation.spawn_accumulator,
            physics_accumulator: self.simulation.physics_accumulator,
            speed_multiplier: 1,
            queued_speed_simulated: Duration::ZERO,
            queued_explicit_simulated: Duration::ZERO,
            flow_wall_accumulator: Duration::ZERO,
            flow_spawn_wall_accumulator: Duration::ZERO,
            visual_dirty: false,
        });
        self.simulation.catchup_progress_anchor = None;
        self.simulation.catchup_gauge_hold_until = None;
        self.render_needed = true;
        Ok(())
    }

    #[cfg(debug_assertions)]
    fn set_testing_cheats_model(&mut self, model: &str) -> Result<(), String> {
        if self.is_catching_up() {
            return Err("testingcheats is unavailable while catch-up is active".to_string());
        }
        let engine = self.build_testing_model(model)?;
        let speed_multiplier = self
            .testing_cheats
            .as_ref()
            .map_or(1, |testing| testing.speed_multiplier);
        self.testing_cheats = Some(TestingCheatsState {
            engine,
            spawn_accumulator: self.simulation.spawn_accumulator,
            physics_accumulator: self.simulation.physics_accumulator,
            speed_multiplier,
            queued_speed_simulated: Duration::ZERO,
            queued_explicit_simulated: Duration::ZERO,
            flow_wall_accumulator: Duration::ZERO,
            flow_spawn_wall_accumulator: Duration::ZERO,
            visual_dirty: false,
        });
        self.simulation.catchup_progress_anchor = None;
        self.simulation.catchup_gauge_hold_until = None;
        self.render_needed = true;
        Ok(())
    }

    #[cfg(debug_assertions)]
    fn advance_testing_cheats_wall_time(&mut self, wall_delta: Duration) {
        let Some(testing) = self.testing_cheats.as_mut() else {
            return;
        };

        // Drive/fast-forward time and avalanche playback are deliberately
        // separate clocks. Once an explicit moving phase begins, preserve any
        // already-requested synthetic-time debt but stop adding accelerated
        // wall time to it. The avalanche then plays on the visual grain clock;
        // once quiescent, ordinary accelerated draining resumes. This prevents
        // the old 64x/128x runaway backlog where debt accumulated much faster
        // than a deliberately throttled flow could consume it.
        testing.accumulate_wall_time(wall_delta);
    }

    #[cfg(debug_assertions)]
    fn queue_testing_cheats_simulated(&mut self, delta: Duration) {
        if delta.is_zero() {
            return;
        }
        if let Some(testing) = self.testing_cheats.as_mut() {
            testing.queue_explicit_simulated(delta);
        }
    }

    #[cfg(debug_assertions)]
    fn process_testing_cheats_budget(&mut self) {
        let Some(testing) = self.testing_cheats.as_mut() else {
            return;
        };

        let physics_rate = Duration::from_millis(TIME_SETTINGS.physics_ms);
        // Oslo's historical sandbox advances visible grains on every second
        // 32 ms internal frame. 015C keeps that physical quantum but can spend
        // multiple quanta and presentation substeps inside a bounded wall-clock
        // budget when accelerated testing has debt to consume.
        let grain_visual_rate = physics_rate.saturating_mul(2);
        let tick_rate = Duration::from_millis(TIME_SETTINGS.tick_ms);
        let perceptual = testing.engine.unit_perceptual_flowviz_enabled();
        let truthful = testing.engine.unit_truthful_flowviz_enabled();
        let coherent = testing.engine.unit_coherent_flowviz_enabled();
        let frame_budget = testing_cheats_frame_budget(testing.speed_multiplier, perceptual);
        let deadline = Instant::now() + frame_budget;
        let category_id = self.time_tracker.active_category_id();
        let mut changed = false;

        let special_phase = testing.engine.explicit_flow_active()
            || testing.engine.visible_flow_active()
            || testing.engine.rolling_visual_motion_active();

        // Do not make the sky go dead while an avalanche is being shown. Keep a
        // baseline one-dot-per-second live rain clock during special playback,
        // independent of 64x/128x. Deposition is still guarded by the engine's
        // quiescence contract, so these grains can coexist visibly in flight
        // without driving the static pile through the active avalanche.
        if special_phase
            && (!perceptual || truthful)
            && testing.flow_spawn_wall_accumulator >= tick_rate
        {
            testing.flow_spawn_wall_accumulator = testing
                .flow_spawn_wall_accumulator
                .saturating_sub(tick_rate);
            testing.engine.spawn(category_id);
            changed = true;
        }

        // Visible moving avalanche mass advances one effective Oslo quantum at
        // a stable wall-clock grain cadence. Legacy profiles can pipeline visual
        // debt; SEDIMENT-015E instead inserts a global *batch* barrier so every
        // grain in one quantum remains concurrent but the next quantum cannot be
        // consumed before this one has had a render pass.
        if testing.engine.visible_flow_active() {
            if coherent {
                // 015E deliberately permits only one coherent authoritative/visual
                // batch per app render pass. Even if 64x has accumulated several
                // physics quanta of wall-clock debt, the next physical quantum
                // cannot be consumed invisibly in the same render pass after the
                // previous batch catches up. The UI gets a chance to present each
                // coherent stage before Oslo advances again.
                if testing.flow_wall_accumulator >= grain_visual_rate {
                    testing.flow_wall_accumulator = testing
                        .flow_wall_accumulator
                        .saturating_sub(grain_visual_rate);
                    changed |= testing.engine.advance_testing_coherent_flow_frame();
                    let substeps = testing.engine.unit_presentation_substeps();
                    for _ in 1..substeps {
                        if Instant::now() >= deadline {
                            break;
                        }
                        changed |= testing.engine.advance_testing_perceptual_visual_frame();
                    }
                }
            } else if perceptual {
                while testing.flow_wall_accumulator >= grain_visual_rate
                    && Instant::now() < deadline
                    && testing.engine.visible_flow_active()
                {
                    testing.flow_wall_accumulator = testing
                        .flow_wall_accumulator
                        .saturating_sub(grain_visual_rate);
                    changed |= if truthful {
                        testing.engine.advance_testing_truthful_flow_frame()
                    } else {
                        testing.engine.advance_testing_perceptual_flow_frame()
                    };
                    let substeps = testing.engine.unit_presentation_substeps();
                    for _ in 1..substeps {
                        if Instant::now() >= deadline {
                            break;
                        }
                        changed |= testing.engine.advance_testing_perceptual_visual_frame();
                    }
                }
            } else if testing.flow_wall_accumulator >= grain_visual_rate {
                // Legacy presentation keeps its historical single-frame clock.
                testing.flow_wall_accumulator = Duration::ZERO;
                changed |= testing.engine.advance_testing_flow_frame();
            }
            if changed {
                testing.visual_dirty = true;
                self.render_needed = true;
            }
            return;
        }

        // A fluidity field with no rolling mass and no queued Oslo site is a
        // truly latent internal order parameter. Drain it with the cooperative
        // CPU budget until it dies or releases visible mass; ordinary falling
        // rain is not misclassified as fluid flow and therefore does not force
        // one invisible field step per wall-clock frame.
        if testing.engine.latent_flow_active() {
            while Instant::now() < deadline && testing.engine.latent_flow_active() {
                changed |= testing.engine.advance_testing_latent_fluid_once();
            }
            if testing.engine.visible_flow_active() {
                // A newly visible front gets a fresh presentation epoch.
                testing.flow_wall_accumulator = Duration::ZERO;
            } else if testing.engine.rolling_visual_motion_active()
                && testing.flow_wall_accumulator >= grain_visual_rate
            {
                if perceptual {
                    testing.flow_wall_accumulator = testing
                        .flow_wall_accumulator
                        .saturating_sub(grain_visual_rate);
                    let substeps = testing.engine.unit_presentation_substeps();
                    if truthful && Instant::now() < deadline {
                        changed |= testing.engine.advance_testing_truthful_visual_frame();
                        for _ in 1..substeps {
                            if Instant::now() >= deadline {
                                break;
                            }
                            changed |= testing.engine.advance_testing_perceptual_visual_frame();
                        }
                    } else {
                        for _ in 0..substeps {
                            if Instant::now() >= deadline {
                                break;
                            }
                            changed |= testing.engine.advance_testing_perceptual_visual_frame();
                        }
                    }
                } else {
                    testing.flow_wall_accumulator = Duration::ZERO;
                    changed |= testing.engine.advance_testing_visual_frame();
                }
            }
            if changed {
                testing.visual_dirty = true;
                self.render_needed = true;
            }
            return;
        }

        // Authoritative physics may already be quiescent while colored grains
        // are still visually travelling toward the rows they physically occupy.
        // Finish all such presentation tracks in parallel at the same grain
        // cadence; do not serialize the entire solver behind one dot.
        if testing.engine.rolling_visual_motion_active() {
            if coherent {
                if testing.flow_wall_accumulator >= grain_visual_rate {
                    testing.flow_wall_accumulator = testing
                        .flow_wall_accumulator
                        .saturating_sub(grain_visual_rate);
                    let substeps = testing.engine.unit_presentation_substeps();
                    if Instant::now() < deadline {
                        changed |= testing.engine.advance_testing_truthful_visual_frame();
                        for _ in 1..substeps {
                            if Instant::now() >= deadline {
                                break;
                            }
                            changed |= testing.engine.advance_testing_perceptual_visual_frame();
                        }
                    }
                }
            } else if perceptual {
                while testing.flow_wall_accumulator >= grain_visual_rate
                    && Instant::now() < deadline
                    && testing.engine.rolling_visual_motion_active()
                {
                    testing.flow_wall_accumulator = testing
                        .flow_wall_accumulator
                        .saturating_sub(grain_visual_rate);
                    let substeps = testing.engine.unit_presentation_substeps();
                    if truthful && Instant::now() < deadline {
                        changed |= testing.engine.advance_testing_truthful_visual_frame();
                        for _ in 1..substeps {
                            if Instant::now() >= deadline {
                                break;
                            }
                            changed |= testing.engine.advance_testing_perceptual_visual_frame();
                        }
                    } else {
                        for _ in 0..substeps {
                            if Instant::now() >= deadline {
                                break;
                            }
                            changed |= testing.engine.advance_testing_perceptual_visual_frame();
                        }
                    }
                }
            } else if testing.flow_wall_accumulator >= grain_visual_rate {
                testing.flow_wall_accumulator = Duration::ZERO;
                changed |= testing.engine.advance_testing_visual_frame();
            }
            if changed {
                testing.visual_dirty = true;
                self.render_needed = true;
            }
            return;
        }

        if testing.total_queued_simulated().is_zero() {
            if changed {
                testing.visual_dirty = true;
                self.render_needed = true;
            }
            return;
        }

        // Quiescent fast-forward remains CPU-cooperative. Stop as soon as a
        // physical or presentation flow begins; preserve the remaining user-
        // requested debt and resume it after the event is visually complete.
        while !testing.total_queued_simulated().is_zero() && Instant::now() < deadline {
            let spawn_left = tick_rate.saturating_sub(testing.spawn_accumulator);
            let physics_left = physics_rate.saturating_sub(testing.physics_accumulator);
            let next_event = spawn_left.min(physics_left);
            let step = testing.total_queued_simulated().min(next_event);
            testing.spawn_accumulator += step;
            testing.physics_accumulator += step;
            testing.consume_queued_simulated(step);

            let spawn_due = testing.spawn_accumulator >= tick_rate;
            let physics_due = testing.physics_accumulator >= physics_rate;
            if spawn_due {
                testing.spawn_accumulator = testing.spawn_accumulator.saturating_sub(tick_rate);
                testing.engine.spawn(category_id);
                changed = true;
            }
            if physics_due {
                testing.physics_accumulator =
                    testing.physics_accumulator.saturating_sub(physics_rate);
                changed |= testing.engine.update_deferred();
                if testing.engine.explicit_flow_active()
                    || testing.engine.visible_flow_active()
                    || testing.engine.rolling_visual_motion_active()
                {
                    testing.flow_wall_accumulator = Duration::ZERO;
                    testing.flow_spawn_wall_accumulator = Duration::ZERO;
                    break;
                }
            }
            if step.is_zero() && !spawn_due && !physics_due {
                break;
            }
        }
        if changed {
            testing.visual_dirty = true;
            self.render_needed = true;
        }
    }

    #[cfg(debug_assertions)]
    fn testing_cheats_cycle_fallspeed(&self) -> u32 {
        match self
            .testing_cheats
            .as_ref()
            .map_or(1, |testing| testing.speed_multiplier)
        {
            1 => 4,
            4 => 16,
            16 => 64,
            64 => 128,
            _ => 1,
        }
    }

    fn catchup_progress_ratio(&mut self) -> Option<f64> {
        #[cfg(debug_assertions)]
        if self.testing_cheats.is_some() {
            // The testing sandbox owns a synthetic clock. Authoritative catch-up
            // may continue in the background, but its gauge must not leak into a
            // preview that is intentionally rendering a different timeline.
            self.simulation.catchup_progress_anchor = None;
            self.simulation.catchup_gauge_hold_until = None;
            return None;
        }

        let target_utc = Utc::now();
        let backlog = self.simulation_backlog_duration_at(target_utc);

        if backlog <= self.catchup_visibility_threshold()
            && let Some(until) = self.simulation.catchup_gauge_hold_until
        {
            if Instant::now() < until {
                return Some(1.0);
            }
            self.simulation.catchup_gauge_hold_until = None;
        }

        if backlog <= self.catchup_visibility_threshold() {
            if self.simulation.catchup_progress_anchor.is_some() {
                self.simulation.catchup_progress_anchor = None;
                return Some(1.0);
            }
            return None;
        }

        self.simulation.catchup_gauge_hold_until = None;

        if backlog <= self.catchup_visibility_threshold() {
            return Some(1.0);
        }

        let effective_backlog = backlog;
        let min_anchor = Duration::from_millis(APP_LAYOUT_SETTINGS.catchup_progress_min_anchor_ms);
        let anchor = self
            .simulation
            .catchup_progress_anchor
            .get_or_insert(effective_backlog.max(min_anchor));
        if effective_backlog > *anchor {
            *anchor = effective_backlog;
        }

        let denom = anchor.as_secs_f64();
        if denom <= f64::EPSILON {
            return Some(1.0);
        }

        let ratio = 1.0 - (effective_backlog.as_secs_f64() / denom);
        Some(ratio.clamp(0.0, 1.0))
    }

    fn prepare_detach_boundary(&mut self) -> Result<(), String> {
        self.settle_transition_boundary(Utc::now())
    }

    fn build_runtime_checkpoint(&self) -> Result<DetachedRuntimeCheckpoint, String> {
        if self.checkpoint_recovery_active {
            return Err("checkpoint recovery is still active".to_string());
        }
        let active_category_id = self.time_tracker.active_category_id();
        let active_description = self.time_tracker.active_description().to_string();
        let spawn_accumulator_nanos =
            u64::try_from(self.simulation.spawn_accumulator.as_nanos())
                .map_err(|_| "spawn accumulator exceeds checkpoint range".to_string())?;
        let physics_accumulator_nanos =
            u64::try_from(self.simulation.physics_accumulator.as_nanos())
                .map_err(|_| "physics accumulator exceeds checkpoint range".to_string())?;

        Ok(DetachedRuntimeCheckpoint {
            schema_version: DetachedRuntimeCheckpoint::VERSION,
            profile_id: Some(crate::profile::profile_id()),
            detached_at_utc: Utc::now(),
            simulation_time_utc: self.simulation.simulation_time_utc,
            spawn_accumulator_nanos,
            physics_accumulator_nanos,
            active_category_id: active_category_id.0,
            active_description,
            active_session_started_at_utc: self.session.active_session_started_at_utc,
            sand_state: self.sand_engine.snapshot_state(),
            pending_mutations: Vec::new(),
            recovery_target_utc: None,
            detached_by_owner: self.detach_requested,
        })
    }

    pub(super) fn try_write_runtime_checkpoint(&self) -> Result<(), String> {
        let checkpoint = self.build_runtime_checkpoint()?;
        let database_path = self
            .sqlite_database_path
            .clone()
            .ok_or_else(|| "SQLite authority is unavailable".to_string())?;
        let expected_stable_id = self
            .session
            .active_session_stable_id
            .as_deref()
            .ok_or_else(|| {
                "SQLite runtime has no active stable identity to checkpoint".to_string()
            })?;
        sqlite::save_tui_checkpoint(
            &database_path,
            expected_stable_id,
            checkpoint.detached_at_utc,
            checkpoint.simulation_time_utc,
            &checkpoint,
        )
    }

    fn try_emergency_runtime_checkpoint(&self) -> Result<(), String> {
        self.try_write_runtime_checkpoint()
    }

    fn persist_runtime_checkpoint(&mut self) {
        if self.checkpoint_recovery_active {
            return;
        }
        let result = self.try_write_runtime_checkpoint();
        self.record_storage_result_for(
            PersistenceOperation::CheckpointSave,
            RecoveryAction::DetachAndExit,
            result,
        );
    }

    fn refresh_active_runtime_checkpoint(&mut self) {
        if self.session.active_session_started_at_utc.is_some() && !self.has_persistence_recovery()
        {
            self.persist_runtime_checkpoint();
        }
    }

    fn clear_detached_checkpoint(&mut self) {
        let Some(database_path) = self.sqlite_database_path.clone() else {
            return;
        };
        let result = sqlite::clear_tui_checkpoint(&database_path);
        self.record_storage_result_for(
            PersistenceOperation::CheckpointClear,
            RecoveryAction::FlushCurrentState,
            result,
        );
    }

    fn restore_from_detached_checkpoint(&mut self) -> bool {
        let Some(database_path) = self.sqlite_database_path.clone() else {
            return false;
        };
        let mut checkpoint: DetachedRuntimeCheckpoint =
            match sqlite::load_tui_checkpoint(&database_path) {
                Ok(Some(claimed)) => {
                    let Some(active_stable_id) = claimed.active_session_stable_id else {
                        let _ = sqlite::quarantine_tui_checkpoint(&database_path);
                        self.record_storage_result::<()>(Err(
                            "SQLite recovery checkpoint has no active stable identity".to_string(),
                        ));
                        return false;
                    };
                    self.session.active_session_stable_id = Some(active_stable_id);
                    claimed.payload
                }
                Ok(None) => return false,
                Err(error) => {
                    self.record_storage_result::<()>(Err(error));
                    return false;
                }
            };

        if let Err(error) = crate::profile::validate_artifact_profile(
            checkpoint.profile_id.as_deref(),
            "detached runtime checkpoint",
        ) {
            if let Some(database_path) = self.sqlite_database_path.clone() {
                let _ = sqlite::quarantine_tui_checkpoint(&database_path);
            }
            self.record_storage_result::<()>(Err(error));
            return false;
        }
        checkpoint.profile_id = Some(crate::profile::profile_id());

        self.checkpoint_recovery_active = true;

        if checkpoint.schema_version != DetachedRuntimeCheckpoint::VERSION {
            if let Some(database_path) = self.sqlite_database_path.clone() {
                let _ = sqlite::quarantine_tui_checkpoint(&database_path);
            }
            self.record_storage_result::<()>(Err(format!(
                "unsupported detached checkpoint schema {}",
                checkpoint.schema_version
            )));
            return false;
        }
        if !checkpoint.pending_mutations.is_empty() {
            self.record_storage_result::<()>(Err(
                "detached checkpoint contains queued mutations that cannot be recovered without a stable receipt identity; evidence retained"
                    .to_string(),
            ));
            return false;
        }

        let target_utc = match order_checkpoint_timestamps(&mut checkpoint, Utc::now()) {
            Ok(target_utc) => target_utc,
            Err(error) => {
                self.record_storage_result::<()>(Err(error));
                return false;
            }
        };

        let Some(database_path) = self.sqlite_database_path.clone() else {
            self.record_storage_result::<()>(Err("SQLite authority is unavailable".to_string()));
            return false;
        };
        let Some(expected_stable_id) = self.session.active_session_stable_id.clone() else {
            self.record_storage_result::<()>(Err(
                "SQLite recovery checkpoint has no stable identity".to_string(),
            ));
            return false;
        };
        let claim_persisted = self
            .record_storage_result_for(
                PersistenceOperation::CheckpointRecovery,
                RecoveryAction::CommitCheckpointRecovery,
                sqlite::replace_tui_recovering_checkpoint(
                    &database_path,
                    &expected_stable_id,
                    &checkpoint,
                ),
            )
            .is_some();
        if !claim_persisted {
            return false;
        }

        let active_category_id = CategoryId::new(checkpoint.active_category_id);
        if self
            .time_tracker
            .category_by_id(active_category_id)
            .is_none()
        {
            self.record_storage_result::<()>(Err(format!(
                "detached checkpoint references unavailable active category {}",
                checkpoint.active_category_id
            )));
            return false;
        }
        let Some(started_at_utc) = checkpoint.active_session_started_at_utc else {
            self.record_storage_result::<()>(Err(
                "detached checkpoint has no active-session start timestamp".to_string(),
            ));
            return false;
        };

        let valid_category_ids = self
            .time_tracker
            .categories_for_storage()
            .into_iter()
            .chain(self.archived_categories.iter().cloned())
            .map(|category| category.id)
            .collect::<HashSet<_>>();

        if let Err(error) = self
            .sand_engine
            .restore_state(&checkpoint.sand_state, &valid_category_ids)
        {
            self.record_storage_result::<()>(Err(error));
            return false;
        }
        if !self
            .time_tracker
            .set_active_category_by_id(active_category_id)
        {
            self.record_storage_result::<()>(Err(
                "detached recovery could not select its active category".to_string(),
            ));
            return false;
        }
        self.time_tracker
            .set_active_description(checkpoint.active_description.clone());
        let observed_seconds = match (checkpoint.simulation_time_utc - started_at_utc).to_std() {
            Ok(elapsed) => usize::try_from(elapsed.as_secs()).unwrap_or(usize::MAX),
            Err(error) => {
                self.record_storage_result::<()>(Err(format!(
                    "invalid detached observed interval: {error}"
                )));
                return false;
            }
        };
        if let Err(error) = self
            .time_tracker
            .start_session_with_elapsed(observed_seconds)
        {
            self.record_storage_result::<()>(Err(format!(
                "detached recovery could not restore elapsed time: {error}"
            )));
            return false;
        }
        self.session.active_session_started_at_utc = Some(started_at_utc);

        self.simulation.simulation_time_utc = checkpoint.simulation_time_utc;
        self.simulation.spawn_accumulator =
            Duration::from_nanos(checkpoint.spawn_accumulator_nanos);
        self.simulation.physics_accumulator =
            Duration::from_nanos(checkpoint.physics_accumulator_nanos);
        self.simulation.catchup_cadence_accumulator = Duration::ZERO;
        self.simulation.catchup_visual_engine = None;
        self.simulation.catchup_progress_anchor = None;
        self.simulation.catchup_was_active = false;
        let detached_by_owner = checkpoint.detached_by_owner;
        self.checkpoint_recovery_payload = Some(checkpoint.clone());
        self.recovery_statement = None;
        self.recovery_gap = Some(RecoveryGapState {
            checkpoint,
            target_utc,
            expected_stable_id,
            active_category_id,
            active_started_at_utc: started_at_utc,
        });
        // After a deliberate detach the running Layer is the expected answer. After a crash
        // or a sleep nobody knows, so the answer that credits no Layer is preselected.
        self.system_dialog_selected_index = if detached_by_owner { 0 } else { 2 };
        self.render_needed = true;
        true
    }

    fn commit_checkpoint_recovery_if_ready(&mut self) {
        if !self.checkpoint_recovery_active || self.recovery_gap.is_some() {
            return;
        }
        let Some(_checkpoint) = self.checkpoint_recovery_payload.clone() else {
            self.record_storage_result::<()>(Err(
                "checkpoint recovery payload is unavailable for commit".to_string(),
            ));
            return;
        };
        let state = self.sand_engine.snapshot_state();
        let operational_day_date = operational_day_key_for_utc(self.simulation.simulation_time_utc);
        let operational_day = operational_day_date.format("%Y-%m-%d").to_string();
        let Some(daily_contribution) = self.daily_contribution_from_time_log(operational_day_date)
        else {
            self.record_storage_result::<()>(Err(
                "checkpoint recovery produced no daily contribution for its active session"
                    .to_string(),
            ));
            return;
        };
        let Some(database_path) = self.sqlite_database_path.clone() else {
            self.record_storage_result::<()>(Err("SQLite authority is unavailable".to_string()));
            return;
        };
        let Some(expected_stable_id) = self.session.active_session_stable_id.clone() else {
            self.record_storage_result::<()>(Err(
                "SQLite recovery has no active stable identity to commit".to_string(),
            ));
            return;
        };
        if self
            .record_storage_result_for(
                PersistenceOperation::CheckpointRecovery,
                RecoveryAction::CommitCheckpointRecovery,
                sqlite::commit_tui_checkpoint_recovery(
                    &database_path,
                    &expected_stable_id,
                    &operational_day,
                    &state,
                    &daily_contribution,
                ),
            )
            .is_none()
        {
            return;
        }
        self.checkpoint_recovery_active = false;
        self.checkpoint_recovery_payload = None;
        self.reconcile_all_daily_contributions();
    }
}

fn run_application_loop(
    app: &mut App,
    terminal: &mut ManagedTerminal,
    command_server: &crate::ipc::CommandServer,
) -> Result<Option<String>, io::Error> {
    let physics_rate = Duration::from_millis(TIME_SETTINGS.physics_ms);
    let tick_rate = Duration::from_millis(TIME_SETTINGS.tick_ms);
    let render_rate = Duration::from_millis(1000 / TIME_SETTINGS.target_fps);
    let save_rate = Duration::from_secs(RUNTIME_LOOP_SETTINGS.autosave_secs);
    let mut last_simulation_update = Instant::now();
    let mut last_render = Instant::now();
    let mut last_save = Instant::now();
    let mut runtime_error = None;

    'runtime: loop {
        loop {
            app.notice_sleep();
            if let Err(error) =
                command_server.process_pending(|command| app.execute_command(command))
            {
                app.present_error("Remote control failed", error.to_string());
            }

            let now = Instant::now();
            let wall_delta = now.saturating_duration_since(last_simulation_update);
            last_simulation_update = now;
            app.advance_runtime(wall_delta, tick_rate, physics_rate);

            app.service_persistence_recovery();
            if !app.has_persistence_recovery()
                && app.recovery_gap.is_none()
                && last_save.elapsed() >= save_rate
                && !app.is_catching_up()
            {
                app.persist_sessions();
                if !app.has_persistence_recovery() {
                    app.persist_sand_state();
                }
                if !app.has_persistence_recovery() {
                    app.persist_daily_sand_snapshot();
                }
                if !app.has_persistence_recovery() {
                    app.persist_runtime_checkpoint();
                }
                last_save = Instant::now();
            }

            app.refresh_keymap_if_changed();

            if last_render.elapsed() >= render_rate && app.render_needed {
                terminal_lifecycle::maybe_inject_runtime_io_fault("draw")?;
                terminal.draw(|frame| {
                    app.draw_frame(frame);
                })?;
                app.render_needed = false;
                last_render = Instant::now();
            }

            terminal_lifecycle::maybe_inject_runtime_io_fault("poll")?;
            if event::poll(Duration::from_millis(RUNTIME_LOOP_SETTINGS.input_poll_ms))? {
                terminal_lifecycle::maybe_inject_runtime_io_fault("read")?;
                if let Event::Key(key) = event::read()? {
                    if app.notice_sleep() {
                        // This key was pressed before the question could be seen.
                        continue;
                    }
                    if app.handle_key(key) {
                        break;
                    }
                    if app.detach_requested {
                        break;
                    }
                }
            }
        }

        if app.recovery_exit_requested {
            runtime_error = app.recovery_exit_error.take();
            break 'runtime;
        }

        if app.has_persistence_recovery() {
            app.reopen_persistence_recovery_dialog();
            continue 'runtime;
        }

        if app.detach_requested {
            if let Err(error) = app.prepare_detach_boundary()
                && !app.has_persistence_recovery()
            {
                app.record_storage_result_for::<()>(
                    PersistenceOperation::CheckpointSave,
                    RecoveryAction::DetachAndExit,
                    Err(error),
                );
            }
            if !app.has_persistence_recovery() {
                app.persist_sessions();
            }
            if !app.has_persistence_recovery() {
                app.persist_sand_state();
            }
            if !app.has_persistence_recovery() {
                app.persist_daily_sand_snapshot();
            }
            if !app.has_persistence_recovery() {
                app.persist_runtime_checkpoint();
            }
            if app.has_persistence_recovery() {
                app.promote_recovery_action(RecoveryAction::DetachAndExit);
                app.detach_requested = false;
                continue 'runtime;
            }
        } else {
            app.prepare_active_finish_for_exit();
            if !app.has_persistence_recovery() {
                app.persist_sessions();
            }
            if !app.has_persistence_recovery() {
                app.persist_categories();
            }
            if !app.has_persistence_recovery() {
                app.persist_sand_state();
            }
            if !app.has_persistence_recovery() {
                app.persist_daily_sand_snapshot();
            }
            if !app.has_persistence_recovery() {
                app.clear_detached_checkpoint();
            }
            if app.has_persistence_recovery() {
                app.promote_recovery_action(RecoveryAction::FinishAndExit);
                continue 'runtime;
            }
        }

        break 'runtime;
    }

    Ok(runtime_error)
}

pub fn run_ui(
    loaded: keybindings::LoadedKeybindings,
    ignore_config: bool,
) -> Result<(), io::Error> {
    let (width, height) = crossterm::terminal::size()?;
    // Owning the control socket is what makes this the profile's only runtime, so it
    // comes before anything that claims or writes runtime state.
    let command_server = crate::ipc::CommandServer::bind().map_err(io::Error::other)?;
    let mut app = App::new(width, height, loaded, ignore_config).map_err(io::Error::other)?;
    let mut terminal_session = TerminalSession::enter()?;
    terminal_lifecycle::maybe_inject_runtime_panic();

    match run_application_loop(&mut app, terminal_session.terminal_mut(), &command_server) {
        Ok(application_error) => {
            let cleanup_result = terminal_session.restore();
            terminal_lifecycle::finish_normal_run(application_error, cleanup_result)
        }
        Err(primary) => {
            let checkpoint_result = app.try_emergency_runtime_checkpoint();
            let cleanup_result = terminal_session.restore();
            Err(terminal_lifecycle::compose_runtime_failure(
                primary,
                checkpoint_result,
                cleanup_result,
            ))
        }
    }
}

#[cfg(test)]
mod recovery_statement_tests {
    use std::time::Duration;

    use chrono::{TimeZone, Utc};

    use super::{
        DetachedRuntimeCheckpoint, PostTargetClass, RecoveredIntervalClass,
        build_recovery_statement, order_checkpoint_timestamps, should_use_bounded_catchup,
    };
    use crate::sand::SandState;

    fn timestamp(second: u32) -> chrono::DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 8, 3, 18, 0, second).unwrap()
    }

    fn checkpoint(simulation_second: u32, capture_second: u32) -> DetachedRuntimeCheckpoint {
        DetachedRuntimeCheckpoint {
            schema_version: DetachedRuntimeCheckpoint::VERSION,
            profile_id: Some(crate::profile::profile_id()),
            detached_at_utc: timestamp(capture_second),
            simulation_time_utc: timestamp(simulation_second),
            spawn_accumulator_nanos: 0,
            physics_accumulator_nanos: 0,
            active_category_id: 1,
            active_description: "Focused".to_string(),
            active_session_started_at_utc: Some(timestamp(0)),
            sand_state: SandState {
                version: SandState::VERSION,
                grid_width: 2,
                grid_height: 2,
                grains: Vec::new(),
                frame_count: 0,
                sweep_left_to_right: true,
                rng_state: 1,
                ingress_focus_x: None,
                pending_grains: Vec::new(),
                pending_runs: Vec::new(),
                active_avalanche_columns: Vec::new(),
                mobilized_grains: Vec::new(),
                classic_runtime: None,
            },
            pending_mutations: Vec::new(),
            recovery_target_utc: None,
            detached_by_owner: false,
        }
    }

    #[test]
    fn exact_and_reconstructed_statements_are_distinct() {
        let exact_checkpoint = checkpoint(2, 2);
        let exact =
            build_recovery_statement(&exact_checkpoint, Some("stable".to_string()), timestamp(2))
                .unwrap();
        assert_eq!(exact.reconstructed_duration_nanos, 0);
        assert_eq!(
            exact.recovered_interval_class,
            RecoveredIntervalClass::Exact
        );
        assert_eq!(
            exact.post_target_class,
            PostTargetClass::ProvisionalLiveTime
        );

        let reconstructed_checkpoint = checkpoint(2, 3);
        let reconstructed = build_recovery_statement(
            &reconstructed_checkpoint,
            Some("stable".to_string()),
            timestamp(7),
        )
        .unwrap();
        assert_eq!(reconstructed.reconstructed_duration_nanos, 5_000_000_000);
        assert_eq!(
            reconstructed.recovered_interval_class,
            RecoveredIntervalClass::Reconstructed
        );
    }

    #[test]
    fn long_live_backlog_uses_bounded_settlement_after_eight_seconds() {
        assert!(!should_use_bounded_catchup(Duration::from_secs(8)));
        assert!(should_use_bounded_catchup(Duration::from_secs(9)));
        assert!(should_use_bounded_catchup(Duration::from_secs(60 * 60)));
    }

    #[test]
    fn persisted_target_is_reused_after_wall_time_advances() {
        let mut claimed = checkpoint(2, 3);
        assert_eq!(
            order_checkpoint_timestamps(&mut claimed, timestamp(5)),
            Ok(timestamp(5))
        );
        assert_eq!(
            order_checkpoint_timestamps(&mut claimed, timestamp(30)),
            Ok(timestamp(5))
        );
        assert_eq!(claimed.simulation_time_utc, timestamp(2));
        assert_eq!(claimed.detached_at_utc, timestamp(3));
    }

    #[test]
    fn out_of_order_checkpoints_become_a_recovery_gap() {
        // (started, simulated, detached, persisted target), then the expected order at 20 s.
        for (started, simulated, detached, target, expected) in [
            (1, 0, 5, None, (1, 5, 20)),       // simulation behind its session
            (0, 40, 10, None, (20, 20, 20)),   // clock stepped back while running
            (0, 40, 45, None, (20, 20, 20)),   // clock stepped back while detached
            (0, 5, 10, Some(59), (5, 10, 20)), // clock stepped back after a claim
            (0, 5, 10, Some(8), (5, 8, 8)),    // target older than the capture
        ] {
            let mut claimed = checkpoint(simulated, detached);
            claimed.active_session_started_at_utc = Some(timestamp(started));
            claimed.recovery_target_utc = target.map(timestamp);
            let target_utc = order_checkpoint_timestamps(&mut claimed, timestamp(20)).unwrap();
            let actual = (
                claimed.simulation_time_utc,
                claimed.detached_at_utc,
                target_utc,
            );
            assert_eq!(
                actual,
                (
                    timestamp(expected.0),
                    timestamp(expected.1),
                    timestamp(expected.2)
                )
            );
            assert!(build_recovery_statement(&claimed, None, target_utc).is_ok());
        }
    }

    #[test]
    fn session_that_starts_in_the_future_waits_for_the_clock() {
        let mut claimed = checkpoint(40, 41);
        claimed.active_session_started_at_utc = Some(timestamp(35));
        assert!(
            order_checkpoint_timestamps(&mut claimed, timestamp(20))
                .unwrap_err()
                .contains("check this computer's clock")
        );
        assert_eq!(claimed.simulation_time_utc, timestamp(40));
        assert!(order_checkpoint_timestamps(&mut claimed, timestamp(42)).is_ok());
    }

    #[test]
    fn non_monotonic_statement_fails_closed() {
        let invalid = checkpoint(4, 3);
        assert!(
            build_recovery_statement(&invalid, None, timestamp(5))
                .unwrap_err()
                .contains("not monotonic")
        );

        let mut invalid_start = checkpoint(2, 3);
        invalid_start.active_session_started_at_utc = Some(timestamp(4));
        assert!(
            build_recovery_statement(&invalid_start, None, timestamp(5))
                .unwrap_err()
                .contains("starts after durable simulation time")
        );
    }
}

#[cfg(test)]
mod transition_edge_tests {
    use std::{collections::HashSet, time::Duration};

    use super::{RecoveryTiming, settle_transition_sediment_segment};
    use crate::{
        domain::CategoryId,
        sand::{SandState, SandStateGrain},
    };

    fn categories() -> HashSet<CategoryId> {
        HashSet::from([CategoryId::new(0), CategoryId::new(1), CategoryId::new(2)])
    }

    fn empty_state() -> SandState {
        SandState {
            version: SandState::VERSION,
            grid_width: 2,
            grid_height: 2,
            grains: Vec::new(),
            frame_count: 7,
            sweep_left_to_right: true,
            rng_state: 11,
            ingress_focus_x: None,
            pending_grains: Vec::new(),
            pending_runs: Vec::new(),
            active_avalanche_columns: Vec::new(),
            mobilized_grains: Vec::new(),
            classic_runtime: None,
        }
    }

    #[test]
    fn exact_boundary_grain_belongs_to_outgoing_category() {
        let outgoing = settle_transition_sediment_segment(
            &empty_state(),
            &categories(),
            CategoryId::new(1),
            RecoveryTiming {
                elapsed: Duration::from_millis(100),
                spawn_accumulator: Duration::from_millis(900),
                physics_accumulator: Duration::ZERO,
                spawn_period: Duration::from_secs(1),
                physics_period: Duration::from_millis(50),
            },
        )
        .unwrap();
        assert_eq!(outgoing.added_grains, 1);
        assert_eq!(outgoing.spawn_remainder, Duration::ZERO);
        assert_eq!(outgoing.state.pending_runs.len(), 1);
        assert_eq!(outgoing.state.pending_runs[0].category_id, 1);
        assert_eq!(outgoing.state.pending_runs[0].count, 1);

        let resulting = settle_transition_sediment_segment(
            &outgoing.state,
            &categories(),
            CategoryId::new(2),
            RecoveryTiming {
                elapsed: Duration::from_secs(1),
                spawn_accumulator: outgoing.spawn_remainder,
                physics_accumulator: outgoing.physics_remainder,
                spawn_period: Duration::from_secs(1),
                physics_period: Duration::from_millis(50),
            },
        )
        .unwrap();
        assert_eq!(resulting.state.pending_runs.len(), 2);
        assert_eq!(resulting.state.pending_runs[0].category_id, 1);
        assert_eq!(resulting.state.pending_runs[0].count, 1);
        assert_eq!(resulting.state.pending_runs[1].category_id, 2);
        assert_eq!(resulting.state.pending_runs[1].count, 1);
    }

    #[test]
    fn cleared_pre_boundary_mass_cannot_reappear_after_clear() {
        let settled = settle_transition_sediment_segment(
            &empty_state(),
            &categories(),
            CategoryId::new(1),
            RecoveryTiming {
                elapsed: Duration::from_millis(100),
                spawn_accumulator: Duration::from_millis(900),
                physics_accumulator: Duration::ZERO,
                spawn_period: Duration::from_secs(1),
                physics_period: Duration::from_millis(50),
            },
        )
        .unwrap();
        assert_eq!(settled.added_grains, 1);

        let mut cleared = settled.state;
        cleared.grains.clear();
        cleared.pending_runs.clear();
        let before_next_tick = settle_transition_sediment_segment(
            &cleared,
            &categories(),
            CategoryId::new(2),
            RecoveryTiming {
                elapsed: Duration::from_millis(999),
                spawn_accumulator: settled.spawn_remainder,
                physics_accumulator: settled.physics_remainder,
                spawn_period: Duration::from_secs(1),
                physics_period: Duration::from_millis(50),
            },
        )
        .unwrap();
        assert_eq!(before_next_tick.added_grains, 0);
        assert!(before_next_tick.state.grains.is_empty());
        assert!(before_next_tick.state.pending_runs.is_empty());
    }

    #[test]
    fn large_transition_gap_is_bounded_and_preserves_topology() {
        let mut state = empty_state();
        state.grains.push(SandStateGrain {
            x: 0,
            y: 1,
            category_id: 1,
        });
        let settled = settle_transition_sediment_segment(
            &state,
            &categories(),
            CategoryId::new(2),
            RecoveryTiming {
                elapsed: Duration::from_secs(1_000_000_000),
                spawn_accumulator: Duration::ZERO,
                physics_accumulator: Duration::ZERO,
                spawn_period: Duration::from_secs(1),
                physics_period: Duration::from_millis(50),
            },
        )
        .unwrap();
        assert_eq!(settled.added_grains, 1_000_000_000);
        assert_eq!(settled.state.grains, state.grains);
        assert_eq!(settled.state.pending_runs.len(), 1);
        assert_eq!(settled.state.pending_runs[0].category_id, 2);
        assert_eq!(settled.state.pending_runs[0].count, 1_000_000_000);
    }
}

#[cfg(test)]
mod category_catalog_tests {
    use super::valid_category_ids_for_catalog;
    use crate::domain::{Category, CategoryId, DRIFT_CATEGORY_ID};
    use ratatui::style::Color;

    fn category(id: u64, name: &str) -> Category {
        Category {
            id: CategoryId::new(id),
            name: name.to_string(),
            color: Color::White,
            description: String::new(),
            balance_effect: 0,
        }
    }

    #[test]
    fn archived_category_ids_remain_valid_for_tag_retention() {
        let active = vec![
            category(DRIFT_CATEGORY_ID.0, "idle"),
            category(1, "Current"),
        ];
        let archived = vec![category(7, "Historical")];
        let ids = valid_category_ids_for_catalog(active, &archived);
        assert!(ids.contains(&DRIFT_CATEGORY_ID.0));
        assert!(ids.contains(&1));
        assert!(ids.contains(&7));
    }
}

#[cfg(test)]
mod clear_all_temporal_tests {
    use super::clear_all_affected_days_for_interval;
    use crate::domain::OperationalDayPolicy;
    use chrono::{Duration as ChronoDuration, TimeZone, Utc};

    #[test]
    fn idle_clear_all_conserves_fractional_cross_boundary_interval() {
        let policy = OperationalDayPolicy {
            utc_offset_seconds: -21600,
            start_minutes: 360,
        };
        let start = Utc
            .with_ymd_and_hms(2026, 8, 21, 7, 14, 55)
            .single()
            .unwrap()
            + ChronoDuration::nanoseconds(773_810_532);
        let elapsed_seconds = 32_937;
        let end = start + ChronoDuration::seconds(elapsed_seconds as i64);
        let operation_day = chrono::NaiveDate::from_ymd_opt(2026, 8, 21).unwrap();

        let days = clear_all_affected_days_for_interval(
            operation_day,
            true,
            start,
            end,
            elapsed_seconds,
            policy,
        )
        .unwrap();

        assert_eq!(days.len(), 2);
        assert!(days.contains(&chrono::NaiveDate::from_ymd_opt(2026, 8, 20).unwrap()));
        assert!(days.contains(&operation_day));
    }
}

#[cfg(test)]
mod day_end_snapshot_tests {
    use chrono::{NaiveDate, TimeZone, Utc};

    use super::{PendingDayEndSnapshot, stage_pending_day_end_snapshot};
    use crate::sand::{PendingGrainRun, SandState, SandStateGrain};

    fn state(x: usize) -> SandState {
        SandState {
            version: SandState::VERSION,
            grid_width: 9,
            grid_height: 6,
            grains: vec![SandStateGrain {
                x,
                y: 5,
                category_id: 1,
            }],
            frame_count: 41,
            sweep_left_to_right: false,
            rng_state: 12345,
            ingress_focus_x: None,
            pending_grains: Vec::new(),
            pending_runs: vec![PendingGrainRun {
                category_id: 0,
                count: 2,
            }],
            active_avalanche_columns: Vec::new(),
            mobilized_grains: Vec::new(),
            classic_runtime: None,
        }
    }

    #[test]
    fn staged_day_end_is_exact_and_first_write_wins_in_memory() {
        let day = NaiveDate::from_ymd_opt(2026, 8, 1).unwrap();
        let boundary = Utc.with_ymd_and_hms(2026, 8, 2, 12, 0, 0).unwrap();
        let original = state(4);
        let mut pending = Vec::<PendingDayEndSnapshot>::new();

        stage_pending_day_end_snapshot(&mut pending, day, boundary, original.clone()).unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].operational_day, day);
        assert_eq!(pending[0].captured_at_utc, boundary);
        assert_eq!(pending[0].snapshot.state, original);
        assert!(
            pending[0]
                .snapshot
                .is_authentic_daily_visual_for("2026-08-01")
        );

        stage_pending_day_end_snapshot(&mut pending, day, boundary, state(4)).unwrap();
        assert_eq!(pending.len(), 1);

        let error =
            stage_pending_day_end_snapshot(&mut pending, day, boundary, state(5)).unwrap_err();
        assert!(error.contains("conflicting in-memory day-end snapshots"));
        assert_eq!(pending[0].snapshot.state, state(4));
    }
}

#[cfg(test)]
mod production_engine_cutover_tests {
    use super::App;
    use crate::{
        domain::CategoryId,
        sand::{CLASSIC_PRODUCTION_AUTHORITY, ClassicProductionEngine},
    };

    #[test]
    fn production_app_field_is_classic_c2r2_engine() {
        fn require_classic(app: &App) {
            let _: &ClassicProductionEngine = &app.sand_engine;
        }
        let _compile_time_wiring_proof: fn(&App) = require_classic;
        let _spawn_path: fn(&mut ClassicProductionEngine, CategoryId) =
            ClassicProductionEngine::spawn;
        let _update_path: fn(&mut ClassicProductionEngine) = ClassicProductionEngine::update;
        assert_eq!(
            CLASSIC_PRODUCTION_AUTHORITY,
            "classic-c2r2-anchor-apex-latent"
        );
    }
}

#[cfg(all(test, debug_assertions))]
mod testing_cheats_clock_tests {
    use super::{
        TESTING_CHEATS_DEFAULT_MODEL, TestingCheatsState, TestingSandEngine,
        testing_cheats_frame_budget,
    };
    use crate::{
        domain::CategoryId,
        sand::{ClassicRainMode, ClassicSandboxEngine, OsloSandboxEngine},
    };
    use std::time::Duration;

    fn state(engine: TestingSandEngine, speed_multiplier: u32) -> TestingCheatsState {
        TestingCheatsState {
            engine,
            spawn_accumulator: Duration::ZERO,
            physics_accumulator: Duration::ZERO,
            speed_multiplier,
            queued_speed_simulated: Duration::from_secs(30),
            queued_explicit_simulated: Duration::ZERO,
            flow_wall_accumulator: Duration::ZERO,
            flow_spawn_wall_accumulator: Duration::ZERO,
            visual_dirty: false,
        }
    }

    #[test]
    fn testing_cheats_default_sandbox_is_classic() {
        assert_eq!(TESTING_CHEATS_DEFAULT_MODEL, "classic");
    }

    #[test]
    fn accelerated_classic_budget_scales_without_changing_low_speed_or_perceptual_budget() {
        assert_eq!(
            testing_cheats_frame_budget(1, false),
            Duration::from_millis(4)
        );
        assert_eq!(
            testing_cheats_frame_budget(4, false),
            Duration::from_millis(4)
        );
        assert_eq!(
            testing_cheats_frame_budget(16, false),
            Duration::from_millis(8)
        );
        assert_eq!(
            testing_cheats_frame_budget(64, false),
            Duration::from_millis(16)
        );
        assert_eq!(
            testing_cheats_frame_budget(128, false),
            Duration::from_millis(32)
        );
        assert_eq!(
            testing_cheats_frame_budget(128, true),
            Duration::from_millis(12)
        );
    }

    #[test]
    fn testing_cheats_classic_wrapper_accepts_rainbow_fill() {
        let mut engine = TestingSandEngine::Classic(ClassicSandboxEngine::new(
            8,
            6,
            17,
            ClassicRainMode::Uniform,
        ));
        let grains = engine
            .fill_rainbow_80(&[CategoryId(1), CategoryId(2), CategoryId(3)])
            .expect("classic testing fill");

        assert!(grains > 0);
        assert_eq!(engine.grain_count(), grains);
    }

    #[test]
    fn testing_cheats_classic_wrapper_accepts_centered_half_rainbow_fill() {
        let mut engine = TestingSandEngine::Classic(ClassicSandboxEngine::new(
            8,
            6,
            17,
            ClassicRainMode::Uniform,
        ));
        let full = engine
            .fill_rainbow_80(&[CategoryId(1), CategoryId(2), CategoryId(3)])
            .expect("classic testing fill");
        let half = engine
            .fill_rainbow_80_centered_half(&[CategoryId(1), CategoryId(2), CategoryId(3)])
            .expect("classic testing half fill");

        assert!(half > 0);
        assert!(half < full);
        assert_eq!(engine.grain_count(), half);
    }

    #[test]
    fn testing_cheats_classic_wrapper_selects_texture_profiles_without_switching_models() {
        let mut engine = TestingSandEngine::Classic(ClassicSandboxEngine::new(
            8,
            6,
            17,
            ClassicRainMode::Uniform,
        ));

        assert_eq!(engine.classic_texture_profile().unwrap(), "rugged");
        engine.set_classic_texture_profile("rugged").unwrap();
        assert_eq!(engine.classic_texture_profile().unwrap(), "rugged");
        assert_eq!(engine.model_name(), "classic");
        assert!(engine.set_classic_texture_profile("custom").is_err());
    }

    #[test]
    fn accelerated_wall_time_grows_drive_debt_only_while_quiescent() {
        let engine =
            TestingSandEngine::Oslo(Box::new(OsloSandboxEngine::new_front_vessel(20, 10, 7)));
        let mut testing = state(engine, 64);

        testing.accumulate_wall_time(Duration::from_secs(1));

        assert_eq!(testing.total_queued_simulated(), Duration::from_secs(94));
        assert_eq!(testing.flow_wall_accumulator, Duration::ZERO);
    }

    #[test]
    fn fallspeed_change_discards_only_multiplier_debt_and_preserves_explicit_advance() {
        let engine = TestingSandEngine::Classic(ClassicSandboxEngine::new(
            20,
            10,
            41,
            ClassicRainMode::Uniform,
        ));
        let mut testing = state(engine, 128);
        testing.queue_explicit_simulated(Duration::from_secs(45));
        testing.accumulate_wall_time(Duration::from_secs(1));
        assert_eq!(testing.queued_speed_simulated, Duration::from_secs(158));
        assert_eq!(testing.queued_explicit_simulated, Duration::from_secs(45));

        testing.set_speed_multiplier(1);

        assert_eq!(testing.speed_multiplier, 1);
        assert_eq!(testing.queued_speed_simulated, Duration::ZERO);
        assert_eq!(testing.queued_explicit_simulated, Duration::from_secs(45));
        assert_eq!(testing.total_queued_simulated(), Duration::from_secs(45));
    }

    #[test]
    fn scheduler_consumes_explicit_advance_before_multiplier_debt() {
        let engine = TestingSandEngine::Classic(ClassicSandboxEngine::new(
            20,
            10,
            43,
            ClassicRainMode::Uniform,
        ));
        let mut testing = state(engine, 64);
        testing.queue_explicit_simulated(Duration::from_secs(20));

        testing.consume_queued_simulated(Duration::from_secs(25));

        assert_eq!(testing.queued_explicit_simulated, Duration::ZERO);
        assert_eq!(testing.queued_speed_simulated, Duration::from_secs(25));
    }

    #[test]
    fn explicit_flow_pauses_drive_debt_instead_of_building_a_64x_backlog() {
        let mut engine = OsloSandboxEngine::new_front_vessel(20, 10, 7);
        engine.test_seed_visible_flow();
        let mut testing = state(TestingSandEngine::Oslo(Box::new(engine)), 64);
        let debt_before = testing.total_queued_simulated();

        testing.accumulate_wall_time(Duration::from_secs(1));

        assert_eq!(testing.total_queued_simulated(), debt_before);
        assert!(testing.flow_wall_accumulator > Duration::ZERO);
        assert_eq!(testing.flow_spawn_wall_accumulator, Duration::from_secs(1));
    }

    #[test]
    fn perceptual_flow_spends_acceleration_on_presentation_without_spawning_waiting_rain() {
        let mut engine = OsloSandboxEngine::new_front_unit_perceptual_flowviz_vessel(20, 10, 7);
        engine.test_seed_visible_flow();
        let mut testing = state(TestingSandEngine::Oslo(Box::new(engine)), 64);
        let debt_before = testing.total_queued_simulated();

        testing.accumulate_wall_time(Duration::from_secs(1));

        assert_eq!(testing.total_queued_simulated(), debt_before);
        assert_eq!(testing.flow_wall_accumulator, Duration::from_millis(4_096));
        assert_eq!(testing.flow_spawn_wall_accumulator, Duration::ZERO);
    }

    #[test]
    fn truthful_flow_keeps_baseline_rain_clock_while_spending_accelerated_visual_debt() {
        let mut engine = OsloSandboxEngine::new_front_unit_truthful_flowviz_vessel(20, 10, 7);
        engine.test_seed_visible_flow();
        let mut testing = state(TestingSandEngine::Oslo(Box::new(engine)), 64);
        let debt_before = testing.total_queued_simulated();

        testing.accumulate_wall_time(Duration::from_secs(1));

        assert_eq!(testing.total_queued_simulated(), debt_before);
        assert_eq!(testing.flow_wall_accumulator, Duration::from_millis(4_096));
        assert_eq!(testing.flow_spawn_wall_accumulator, Duration::from_secs(1));
    }

    #[test]
    fn presentation_transit_also_pauses_accelerated_debt_without_serializing_physics() {
        let mut engine = OsloSandboxEngine::new_front_vessel(20, 10, 7);
        engine.test_seed_visual_transit();
        let mut testing = state(TestingSandEngine::Oslo(Box::new(engine)), 128);
        let debt_before = testing.total_queued_simulated();

        testing.accumulate_wall_time(Duration::from_millis(500));

        assert_eq!(testing.total_queued_simulated(), debt_before);
        assert!(testing.flow_wall_accumulator > Duration::ZERO);
        assert_eq!(
            testing.flow_spawn_wall_accumulator,
            Duration::from_millis(500)
        );
    }
}

use std::{
    collections::HashMap,
    sync::{OnceLock, RwLock},
    time::{Duration, Instant},
};

#[cfg(test)]
use chrono::Local;
use chrono::{DateTime, Datelike, Duration as ChronoDuration, FixedOffset, NaiveDate, Utc};
use ratatui::style::Color;

use crate::{constants::COLORS, temporal};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct CategoryId(pub u64);

impl CategoryId {
    pub fn new(id: u64) -> Self {
        CategoryId(id)
    }
}

pub const DRIFT_CATEGORY_ID: CategoryId = CategoryId(0);
pub const DRIFT_CATEGORY_CONFIG_NAME: &str = "idle";
pub const DRIFT_CATEGORY_DISPLAY_NAME: &str = "idle";

pub fn is_drift_category_id(category_id: CategoryId) -> bool {
    category_id == DRIFT_CATEGORY_ID
}

pub fn is_drift_name(name: &str) -> bool {
    matches!(
        name.trim().to_ascii_lowercase().as_str(),
        "idle" | "none" | "drift"
    )
}

/// Whether two Layer names are the same to a person, in any alphabet.
pub fn same_layer_name(left: &str, right: &str) -> bool {
    left.trim().to_lowercase() == right.trim().to_lowercase()
}

/// Finds a Layer by name. An exact match wins, because profiles written by earlier
/// versions can hold two names that differ only in the case of a non-ASCII letter.
pub fn find_by_layer_name<'a, T>(
    layers: &'a [T],
    requested: &str,
    name: impl Fn(&T) -> &str,
) -> Option<&'a T> {
    layers
        .iter()
        .find(|layer| name(layer) == requested.trim())
        .or_else(|| {
            layers
                .iter()
                .find(|layer| same_layer_name(name(layer), requested))
        })
}

#[derive(Clone, Debug)]
pub struct Category {
    pub id: CategoryId,
    pub name: String,
    pub color: Color,
    pub description: String,
    pub balance_effect: i8,
}

pub fn deleted_layer_tombstone_name(category_id: CategoryId) -> String {
    format!("__strata_deleted_layer_{}__", category_id.0)
}

pub fn is_deleted_layer_tombstone(category: &Category) -> bool {
    category.name == deleted_layer_tombstone_name(category.id)
}

fn is_reserved_deleted_layer_name(name: &str) -> bool {
    name.trim()
        .to_ascii_lowercase()
        .starts_with("__strata_deleted_layer_")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OperationalDayPolicy {
    pub utc_offset_seconds: i32,
    pub start_minutes: u16,
}

impl OperationalDayPolicy {
    pub fn from_config(config: DayBoundaryConfig) -> Self {
        let minutes = config
            .fixed_hour
            .saturating_mul(60)
            .saturating_add(config.fixed_minute);
        Self {
            utc_offset_seconds: config.utc_offset_seconds,
            start_minutes: u16::try_from(minutes).unwrap_or(0),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Session {
    pub id: usize,
    pub date: String,
    pub category_id: CategoryId,
    pub description: String,
    pub start_time: String,
    pub end_time: String,
    pub elapsed_seconds: usize,
    pub started_at_utc: Option<DateTime<Utc>>,
    pub ended_at_utc: Option<DateTime<Utc>>,
    pub operational_day_policy: Option<OperationalDayPolicy>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SessionSlice {
    pub operational_day: NaiveDate,
    pub start_time: String,
    pub end_time: String,
    pub elapsed_seconds: usize,
}

#[derive(Debug, Clone)]
pub struct ReportEntry {
    pub category_name: String,
    pub elapsed_seconds: usize,
}

#[derive(Debug, Clone)]
pub struct ReportSummary {
    pub date: String,
    pub entries: Vec<ReportEntry>,
    pub total_seconds: usize,
}

#[derive(Debug, Clone)]
pub struct BalanceReportEntry {
    pub category_id: CategoryId,
    pub category_name: String,
    pub color: Color,
    pub elapsed_seconds: usize,
    pub balance_effect: i8,
    pub balance_seconds: isize,
}

#[derive(Debug, Clone)]
pub struct BalanceReportSummary {
    #[allow(
        dead_code,
        reason = "The CLI binary prints the report date from this shared summary"
    )]
    pub date: String,
    pub entries: Vec<BalanceReportEntry>,
    pub total_seconds: usize,
    pub total_balance_seconds: isize,
}

#[derive(Debug, Clone)]
pub struct CategoryLogEntry {
    pub session_id: Option<usize>,
    pub active_stable_id: Option<String>,
    pub date: String,
    pub end_date: String,
    pub start_time: String,
    pub end_time: String,
    pub description: String,
    pub elapsed_seconds: usize,
    pub balance_effect: i8,
    pub balance_seconds: isize,
}

#[derive(Debug, Clone)]
pub struct LiveSessionPreview {
    pub active_stable_id: String,
    pub category_id: CategoryId,
    pub description: String,
    pub elapsed_seconds: usize,
    pub started_at_utc: DateTime<Utc>,
    pub ended_at_utc: DateTime<Utc>,
    pub operational_day_policy: OperationalDayPolicy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReportPeriod {
    Today,
    Week,
    Month,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReportWindow {
    pub start: NaiveDate,
    pub end: NaiveDate,
    pub label: String,
}

impl ReportWindow {
    pub fn new(start: NaiveDate, end: NaiveDate) -> Result<Self, String> {
        if start > end {
            return Err(format!(
                "report window start {} is after end {}",
                start.format("%Y-%m-%d"),
                end.format("%Y-%m-%d")
            ));
        }

        let label = if start == end {
            start.format("%Y-%m-%d").to_string()
        } else {
            format!("{}..{}", start.format("%Y-%m-%d"), end.format("%Y-%m-%d"))
        };
        Ok(Self { start, end, label })
    }

    pub fn single_day(day: NaiveDate) -> Self {
        Self {
            start: day,
            end: day,
            label: day.format("%Y-%m-%d").to_string(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DayBoundaryMode {
    FixedHour,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FirstDayOfWeek {
    Monday,
    Tuesday,
    Wednesday,
    Thursday,
    Friday,
    Saturday,
    Sunday,
}

impl FirstDayOfWeek {
    pub fn from_config_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "monday" | "mon" => Some(Self::Monday),
            "tuesday" | "tue" | "tues" => Some(Self::Tuesday),
            "wednesday" | "wed" => Some(Self::Wednesday),
            "thursday" | "thu" | "thurs" => Some(Self::Thursday),
            "friday" | "fri" => Some(Self::Friday),
            "saturday" | "sat" => Some(Self::Saturday),
            "sunday" | "sun" => Some(Self::Sunday),
            _ => None,
        }
    }

    pub const fn as_config_name(self) -> &'static str {
        match self {
            Self::Monday => "monday",
            Self::Tuesday => "tuesday",
            Self::Wednesday => "wednesday",
            Self::Thursday => "thursday",
            Self::Friday => "friday",
            Self::Saturday => "saturday",
            Self::Sunday => "sunday",
        }
    }

    const fn num_days_from_monday(self) -> u32 {
        match self {
            Self::Monday => 0,
            Self::Tuesday => 1,
            Self::Wednesday => 2,
            Self::Thursday => 3,
            Self::Friday => 4,
            Self::Saturday => 5,
            Self::Sunday => 6,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DayBoundaryConfig {
    pub mode: DayBoundaryMode,
    pub fixed_hour: u32,
    pub fixed_minute: u32,
    pub utc_offset_seconds: i32,
}

impl Default for DayBoundaryConfig {
    fn default() -> Self {
        Self {
            mode: DayBoundaryMode::FixedHour,
            fixed_hour: 6,
            fixed_minute: 0,
            utc_offset_seconds: -6 * 60 * 60,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RuntimeSettings {
    pub day_boundary: DayBoundaryConfig,
    pub first_day_of_week: FirstDayOfWeek,
}

impl Default for RuntimeSettings {
    fn default() -> Self {
        Self {
            day_boundary: DayBoundaryConfig::default(),
            first_day_of_week: FirstDayOfWeek::Monday,
        }
    }
}

fn runtime_settings_cell() -> &'static RwLock<RuntimeSettings> {
    static CELL: OnceLock<RwLock<RuntimeSettings>> = OnceLock::new();
    CELL.get_or_init(|| RwLock::new(RuntimeSettings::default()))
}

pub fn runtime_settings() -> RuntimeSettings {
    runtime_settings_cell()
        .read()
        .map(|guard| *guard)
        .unwrap_or_default()
}

pub fn set_runtime_settings(settings: RuntimeSettings) {
    if let Ok(mut guard) = runtime_settings_cell().write() {
        *guard = settings;
    }
}

pub fn day_boundary_config() -> DayBoundaryConfig {
    runtime_settings().day_boundary
}

pub fn operational_day_key_now() -> NaiveDate {
    operational_day_key_from_utc(Utc::now(), &day_boundary_config())
}

pub fn operational_day_key_for_utc(timestamp: DateTime<Utc>) -> NaiveDate {
    operational_day_key_from_utc(timestamp, &day_boundary_config())
}

pub fn civil_time_for_utc(timestamp: DateTime<Utc>) -> DateTime<FixedOffset> {
    temporal::civil_from_utc(timestamp, &day_boundary_config())
        .expect("runtime UTC offset must be validated before time authority is used")
}

pub fn report_period_window_with_offset(period: ReportPeriod, offset: usize) -> ReportWindow {
    let (start, end, label) = period_bounds_with_offset(period, offset);
    ReportWindow { start, end, label }
}

pub(crate) fn operational_day_key_from_utc(
    now_utc: DateTime<Utc>,
    config: &DayBoundaryConfig,
) -> NaiveDate {
    temporal::operational_day_from_utc(now_utc, config)
        .expect("runtime time policy must be validated before operational-day allocation")
}

#[derive(Clone, Debug)]
pub struct CategoryStore {
    by_id: HashMap<CategoryId, Category>,
    order: Vec<CategoryId>,
    next_id: u64,
}

impl CategoryStore {
    pub fn new() -> Self {
        let mut by_id = HashMap::new();
        let none = Category {
            id: DRIFT_CATEGORY_ID,
            name: DRIFT_CATEGORY_CONFIG_NAME.to_string(),
            color: Color::White,
            description: String::new(),
            balance_effect: 0,
        };
        by_id.insert(none.id, none);

        Self {
            by_id,
            order: vec![DRIFT_CATEGORY_ID],
            next_id: 1,
        }
    }

    pub fn from_loaded(categories: Vec<Category>, next_id: u64) -> Self {
        let mut store = Self::new();

        let mut max_id = 0u64;

        for category in categories {
            max_id = max_id.max(category.id.0);

            if is_drift_category_id(category.id) || is_drift_name(&category.name) {
                continue;
            }

            if store.by_id.contains_key(&category.id) {
                continue;
            }

            // Two names that match are still two Layers with their own time. Hiding one
            // would leave a running session without its Layer.
            store.order.push(category.id);
            store.by_id.insert(category.id, category);
        }

        store.next_id = next_id.max(max_id + 1).max(1);
        store
    }

    pub fn len(&self) -> usize {
        self.order.len()
    }

    pub fn id_at_index(&self, index: usize) -> Option<CategoryId> {
        self.order.get(index).copied()
    }

    pub fn index_of_id(&self, id: CategoryId) -> Option<usize> {
        self.order.iter().position(|existing| *existing == id)
    }

    pub fn get_by_id(&self, id: CategoryId) -> Option<&Category> {
        self.by_id.get(&id)
    }

    pub fn get_by_index(&self, index: usize) -> Option<&Category> {
        let id = self.id_at_index(index)?;
        self.by_id.get(&id)
    }

    pub fn category_id_by_name(&self, name: &str) -> Option<CategoryId> {
        self.order
            .iter()
            .copied()
            .find(|id| self.by_id.get(id).is_some_and(|cat| cat.name == name))
    }

    pub fn ordered_categories(&self) -> Vec<Category> {
        self.order
            .iter()
            .filter_map(|id| self.by_id.get(id).cloned())
            .collect()
    }

    pub fn add_category(
        &mut self,
        name: String,
        description: String,
        color_index: Option<usize>,
    ) -> Option<CategoryId> {
        let color_idx = color_index.unwrap_or(self.order.len() % COLORS.len());
        self.add_category_with_color(name, description, COLORS[color_idx % COLORS.len()])
    }

    pub fn add_category_with_color(
        &mut self,
        name: String,
        description: String,
        color: Color,
    ) -> Option<CategoryId> {
        let trimmed = name.trim();
        if trimmed.is_empty() || is_reserved_deleted_layer_name(trimmed) {
            return None;
        }

        if self
            .order
            .iter()
            .filter_map(|id| self.by_id.get(id))
            .any(|cat| same_layer_name(&cat.name, trimmed))
        {
            return None;
        }

        let id = CategoryId::new(self.next_id);
        self.next_id += 1;
        self.by_id.insert(
            id,
            Category {
                id,
                name: trimmed.to_string(),
                color,
                description,
                balance_effect: 1,
            },
        );
        self.order.push(id);
        Some(id)
    }

    pub fn restore_category(&mut self, mut category: Category) -> bool {
        let trimmed = category.name.trim();
        if category.id == DRIFT_CATEGORY_ID
            || trimmed.is_empty()
            || is_reserved_deleted_layer_name(trimmed)
            || is_deleted_layer_tombstone(&category)
        {
            return false;
        }
        if self.by_id.contains_key(&category.id)
            || self
                .order
                .iter()
                .filter_map(|id| self.by_id.get(id))
                .any(|existing| same_layer_name(&existing.name, trimmed))
        {
            return false;
        }

        category.name = trimmed.to_string();
        self.next_id = self.next_id.max(category.id.0.saturating_add(1));
        self.order.push(category.id);
        self.by_id.insert(category.id, category);
        true
    }

    pub fn delete_by_index(&mut self, index: usize) -> Option<CategoryId> {
        if index == 0 || index >= self.order.len() {
            return None;
        }

        let removed_id = self.order.remove(index);
        self.by_id.remove(&removed_id);
        Some(removed_id)
    }

    pub fn rename_by_index(&mut self, index: usize, name: &str) -> Result<(), &'static str> {
        if index == 0 {
            return Err("Idle cannot be renamed");
        }
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err("Layer name cannot be empty");
        }
        if is_drift_name(trimmed) {
            return Err("That name is reserved for Idle");
        }
        if is_reserved_deleted_layer_name(trimmed) {
            return Err("That name is reserved for deleted-layer identity");
        }
        let Some(id) = self.id_at_index(index) else {
            return Err("No layer is selected");
        };
        if self
            .order
            .iter()
            .filter(|existing| **existing != id)
            .filter_map(|existing| self.by_id.get(existing))
            .any(|category| same_layer_name(&category.name, trimmed))
        {
            return Err("A layer with that name already exists");
        }
        let Some(category) = self.by_id.get_mut(&id) else {
            return Err("No layer is selected");
        };
        category.name = trimmed.to_string();
        Ok(())
    }

    pub fn move_up(&mut self, index: usize) -> bool {
        if index <= 1 || index >= self.order.len() {
            return false;
        }
        self.order.swap(index - 1, index);
        true
    }

    pub fn move_down(&mut self, index: usize) -> bool {
        if index == 0 || index + 1 >= self.order.len() {
            return false;
        }
        self.order.swap(index, index + 1);
        true
    }

    pub fn set_color_by_index(&mut self, index: usize, color: Color) -> bool {
        if index == 0 {
            return false;
        }

        let Some(id) = self.id_at_index(index) else {
            return false;
        };

        let Some(category) = self.by_id.get_mut(&id) else {
            return false;
        };

        category.color = color;
        true
    }

    pub fn set_balance_by_index(&mut self, index: usize, balance_effect: i8) -> bool {
        if index == 0 {
            return false;
        }

        let Some(id) = self.id_at_index(index) else {
            return false;
        };

        let Some(category) = self.by_id.get_mut(&id) else {
            return false;
        };

        category.balance_effect = balance_effect;
        true
    }
}

#[derive(Clone)]
pub struct TimeTracker {
    pub sessions: Vec<Session>,
    category_store: CategoryStore,
    pub current_session_start: Option<Instant>,
    pub session_id_counter: usize,
    active_category_id: CategoryId,
    active_description: String,
}

impl TimeTracker {
    pub fn new() -> Self {
        Self {
            sessions: Vec::new(),
            category_store: CategoryStore::new(),
            current_session_start: None,
            session_id_counter: 1,
            active_category_id: DRIFT_CATEGORY_ID,
            active_description: String::new(),
        }
    }

    pub fn apply_loaded_state(
        &mut self,
        categories: Vec<Category>,
        next_category_id: u64,
        sessions: Vec<Session>,
        next_session_id: usize,
    ) {
        self.category_store = CategoryStore::from_loaded(categories, next_category_id);
        self.sessions = sessions;
        self.session_id_counter = next_session_id;

        if self
            .category_store
            .get_by_id(self.active_category_id)
            .is_none()
        {
            self.active_category_id = DRIFT_CATEGORY_ID;
            self.active_description.clear();
        }
    }

    pub fn category_count(&self) -> usize {
        self.category_store.len()
    }

    pub fn categories_for_storage(&self) -> Vec<Category> {
        self.category_store.ordered_categories()
    }

    pub fn categories_ordered(&self) -> Vec<Category> {
        self.category_store.ordered_categories()
    }

    pub fn category_by_index(&self, index: usize) -> Option<&Category> {
        self.category_store.get_by_index(index)
    }

    pub fn category_by_id(&self, id: CategoryId) -> Option<&Category> {
        self.category_store.get_by_id(id)
    }

    pub fn category_id_by_name(&self, name: &str) -> Option<CategoryId> {
        self.category_store.category_id_by_name(name)
    }

    pub fn category_color_by_id(&self, id: CategoryId) -> Option<Color> {
        self.category_by_id(id).map(|category| category.color)
    }

    pub fn active_category_id(&self) -> CategoryId {
        self.active_category_id
    }

    pub fn active_description(&self) -> &str {
        &self.active_description
    }

    pub fn set_active_description(&mut self, description: String) {
        self.active_description = description;
    }

    pub fn active_category_index(&self) -> Option<usize> {
        self.category_store.index_of_id(self.active_category_id)
    }

    pub fn set_active_category_by_id(&mut self, category_id: CategoryId) -> bool {
        if self.category_store.get_by_id(category_id).is_none() {
            return false;
        }

        self.active_category_id = category_id;
        true
    }

    pub fn rename_category_by_index(
        &mut self,
        index: usize,
        name: &str,
    ) -> Result<(), &'static str> {
        self.category_store.rename_by_index(index, name)
    }

    pub fn set_category_color_by_index(&mut self, index: usize, color: Color) -> bool {
        self.category_store.set_color_by_index(index, color)
    }

    pub fn set_category_balance_by_index(&mut self, index: usize, balance_effect: i8) -> bool {
        self.category_store
            .set_balance_by_index(index, balance_effect)
    }

    pub fn move_category_up(&mut self, index: usize) -> bool {
        self.category_store.move_up(index)
    }

    pub fn move_category_down(&mut self, index: usize) -> bool {
        self.category_store.move_down(index)
    }

    pub fn add_category(
        &mut self,
        name: String,
        description: String,
        color_index: Option<usize>,
    ) -> Option<CategoryId> {
        self.category_store
            .add_category(name, description, color_index)
    }

    pub fn add_category_with_color(
        &mut self,
        name: String,
        description: String,
        color: Color,
    ) -> Option<CategoryId> {
        self.category_store
            .add_category_with_color(name, description, color)
    }

    pub fn restore_category(&mut self, category: Category) -> bool {
        self.category_store.restore_category(category)
    }

    pub fn delete_category(&mut self, index: usize) -> bool {
        let removed = self.category_store.delete_by_index(index);
        if let Some(removed_id) = removed {
            if self.active_category_id == removed_id {
                self.active_category_id = DRIFT_CATEGORY_ID;
                self.active_description.clear();
            }
            return true;
        }
        false
    }

    pub fn start_session(&mut self) {
        self.current_session_start = Some(Instant::now());
    }

    pub fn start_session_with_elapsed(&mut self, elapsed_seconds: usize) -> Result<(), String> {
        let offset = Duration::from_secs(elapsed_seconds as u64);
        let start = Instant::now().checked_sub(offset).ok_or_else(|| {
            format!(
                "elapsed interval of {elapsed_seconds} seconds exceeds the monotonic clock range"
            )
        })?;
        self.current_session_start = Some(start);
        Ok(())
    }

    pub fn current_elapsed(&self) -> Option<Duration> {
        self.current_session_start.map(|start| start.elapsed())
    }

    #[cfg(test)]
    pub fn end_session_with_elapsed_at_local<Tz>(
        &mut self,
        elapsed: usize,
        end_local: DateTime<Tz>,
    ) -> Option<usize>
    where
        Tz: chrono::TimeZone,
        Tz::Offset: std::fmt::Display,
    {
        self.current_session_start?;
        let category_id = self.active_category_id;
        let description = self.active_description.clone();
        if elapsed > 0 {
            self.record_session_at(category_id, &description, elapsed, end_local);
        }
        self.active_description.clear();
        self.current_session_start = None;
        Some(elapsed)
    }

    #[cfg(test)]
    pub fn record_session_at<Tz>(
        &mut self,
        category_id: CategoryId,
        description: &str,
        elapsed: usize,
        end_local: DateTime<Tz>,
    ) where
        Tz: chrono::TimeZone,
        Tz::Offset: std::fmt::Display,
    {
        if elapsed == 0 {
            return;
        }
        let end_utc = end_local.with_timezone(&Utc);
        let start_utc = end_utc - ChronoDuration::seconds(elapsed as i64);
        let start_local = end_local.clone() - ChronoDuration::seconds(elapsed as i64);
        let operational_day = operational_day_key_for_utc(end_utc)
            .format("%Y-%m-%d")
            .to_string();
        self.sessions.push(Session {
            id: self.session_id_counter,
            date: operational_day,
            category_id,
            description: description.to_string(),
            start_time: start_local.format("%H:%M:%S").to_string(),
            end_time: end_local.format("%H:%M:%S").to_string(),
            elapsed_seconds: elapsed,
            started_at_utc: Some(start_utc),
            ended_at_utc: Some(end_utc),
            operational_day_policy: Some(OperationalDayPolicy::from_config(day_boundary_config())),
        });
        self.session_id_counter += 1;
    }

    pub fn get_todays_time(&self) -> usize {
        let today = operational_day_key_now();
        self.sessions
            .iter()
            .filter(|session| !is_drift_category_id(session.category_id))
            .flat_map(session_slices)
            .filter(|slice| slice.operational_day == today)
            .map(|slice| slice.elapsed_seconds)
            .sum()
    }

    pub fn get_category_time(&self, category_name: &str) -> usize {
        let cat_id = self
            .category_id_by_name(category_name)
            .unwrap_or(DRIFT_CATEGORY_ID);
        let today = operational_day_key_now();
        self.sessions
            .iter()
            .filter(|session| session.category_id == cat_id)
            .flat_map(session_slices)
            .filter(|slice| slice.operational_day == today)
            .map(|slice| slice.elapsed_seconds)
            .sum()
    }

    pub fn delete_session_by_id(&mut self, session_id: usize) -> bool {
        let Some(index) = self
            .sessions
            .iter()
            .position(|session| session.id == session_id)
        else {
            return false;
        };

        self.sessions.remove(index);
        true
    }

    #[cfg(test)]
    pub fn set_session_description_by_id(
        &mut self,
        session_id: usize,
        description: String,
    ) -> bool {
        let Some(session) = self
            .sessions
            .iter_mut()
            .find(|session| session.id == session_id)
        else {
            return false;
        };

        session.description = description;
        true
    }
}

pub(crate) fn session_slices(session: &Session) -> Vec<SessionSlice> {
    let complete = match (
        session.started_at_utc,
        session.ended_at_utc,
        session.operational_day_policy,
    ) {
        (Some(started_at_utc), Some(ended_at_utc), Some(policy)) => {
            Some((started_at_utc, ended_at_utc, policy))
        }
        _ => None,
    };

    if let Some((started_at_utc, ended_at_utc, policy)) = complete
        && let Ok(slices) = temporal::allocate_operational_day_slices(
            started_at_utc,
            ended_at_utc,
            session.elapsed_seconds,
            policy,
        )
    {
        return slices
            .into_iter()
            .map(|slice| SessionSlice {
                operational_day: slice.operational_day,
                start_time: temporal::civil_from_policy(slice.started_at_utc, policy)
                    .map(|value| value.format("%H:%M:%S").to_string())
                    .unwrap_or_else(|_| session.start_time.clone()),
                end_time: temporal::civil_from_policy(slice.ended_at_utc, policy)
                    .map(|value| value.format("%H:%M:%S").to_string())
                    .unwrap_or_else(|_| session.end_time.clone()),
                elapsed_seconds: slice.elapsed_seconds,
            })
            .collect();
    }

    let Some(day) = NaiveDate::parse_from_str(&session.date, "%Y-%m-%d").ok() else {
        return Vec::new();
    };
    if session.elapsed_seconds == 0 {
        return Vec::new();
    }
    vec![SessionSlice {
        operational_day: day,
        start_time: session.start_time.clone(),
        end_time: session.end_time.clone(),
        elapsed_seconds: session.elapsed_seconds,
    }]
}

fn live_session_slices(live: &LiveSessionPreview) -> Vec<SessionSlice> {
    temporal::allocate_operational_day_slices(
        live.started_at_utc,
        live.ended_at_utc,
        live.elapsed_seconds,
        live.operational_day_policy,
    )
    .unwrap_or_default()
    .into_iter()
    .map(|slice| SessionSlice {
        operational_day: slice.operational_day,
        start_time: temporal::civil_from_policy(slice.started_at_utc, live.operational_day_policy)
            .map(|value| value.format("%H:%M:%S").to_string())
            .unwrap_or_default(),
        end_time: temporal::civil_from_policy(slice.ended_at_utc, live.operational_day_policy)
            .map(|value| value.format("%H:%M:%S").to_string())
            .unwrap_or_default(),
        elapsed_seconds: slice.elapsed_seconds,
    })
    .collect()
}

pub fn build_period_report(
    sessions: &[Session],
    categories: &[Category],
    period: ReportPeriod,
) -> ReportSummary {
    build_period_report_with_offset(sessions, categories, period, 0)
}

pub fn build_period_report_with_offset(
    sessions: &[Session],
    categories: &[Category],
    period: ReportPeriod,
    offset: usize,
) -> ReportSummary {
    let window = report_period_window_with_offset(period, offset);
    build_report_for_window(sessions, categories, &window)
}

pub fn build_report_for_window(
    sessions: &[Session],
    categories: &[Category],
    window: &ReportWindow,
) -> ReportSummary {
    build_report_for_date_range(
        sessions,
        categories,
        window.start,
        window.end,
        window.label.clone(),
    )
}

fn period_bounds_with_offset(
    period: ReportPeriod,
    offset: usize,
) -> (NaiveDate, NaiveDate, String) {
    let today = operational_day_key_now();
    let settings = runtime_settings();

    match period {
        ReportPeriod::Today => {
            let day = today - ChronoDuration::days(offset as i64);
            let label = day.format("%Y-%m-%d").to_string();
            (day, day, label)
        }
        ReportPeriod::Week => {
            let current_start = start_of_week(today, settings.first_day_of_week);
            let start = current_start - ChronoDuration::days((offset as i64) * 7);
            let end = if offset == 0 {
                today
            } else {
                start + ChronoDuration::days(6)
            };
            let label = format!("{}..{}", start.format("%Y-%m-%d"), end.format("%Y-%m-%d"));
            (start, end, label)
        }
        ReportPeriod::Month => {
            let current_month_start = today.with_day(1).unwrap_or(today);

            let (start, end) = if offset == 0 {
                (current_month_start, today)
            } else {
                let start = shift_month_start(current_month_start, -(offset as i32));
                let next_start = shift_month_start(start, 1);
                let end = next_start - ChronoDuration::days(1);
                (start, end)
            };

            let label = format!("{}..{}", start.format("%Y-%m-%d"), end.format("%Y-%m-%d"));
            (start, end, label)
        }
    }
}

fn shift_month_start(base_start: NaiveDate, delta_months: i32) -> NaiveDate {
    let total_months = base_start.year() * 12 + (base_start.month0() as i32) + delta_months;
    let year = total_months.div_euclid(12);
    let month0 = total_months.rem_euclid(12) as u32;
    NaiveDate::from_ymd_opt(year, month0 + 1, 1).unwrap_or(base_start)
}

fn start_of_week(day: NaiveDate, first_day: FirstDayOfWeek) -> NaiveDate {
    let day_index = day.weekday().num_days_from_monday() as i64;
    let first_index = first_day.num_days_from_monday() as i64;
    let distance = (7 + day_index - first_index) % 7;
    day - ChronoDuration::days(distance)
}

pub fn build_balance_report_for_window(
    sessions: &[Session],
    categories: &[Category],
    window: &ReportWindow,
) -> BalanceReportSummary {
    build_balance_report_for_date_range(
        sessions,
        categories,
        window.start,
        window.end,
        window.label.clone(),
    )
}

fn build_balance_report_for_date_range(
    sessions: &[Session],
    categories: &[Category],
    start: NaiveDate,
    end: NaiveDate,
    label: String,
) -> BalanceReportSummary {
    let mut entries: Vec<BalanceReportEntry> = categories
        .iter()
        .map(|category| BalanceReportEntry {
            category_id: category.id,
            category_name: category.name.clone(),
            color: category.color,
            elapsed_seconds: 0,
            balance_effect: if is_drift_category_id(category.id) || is_drift_name(&category.name) {
                0
            } else {
                category.balance_effect
            },
            balance_seconds: 0,
        })
        .collect();

    let mut by_id: HashMap<CategoryId, usize> = HashMap::new();
    for (idx, entry) in entries.iter().enumerate() {
        by_id.insert(entry.category_id, idx);
    }

    for session in sessions {
        if let Some(idx) = by_id.get(&session.category_id).copied() {
            for slice in session_slices(session) {
                if slice.operational_day >= start && slice.operational_day <= end {
                    entries[idx].elapsed_seconds += slice.elapsed_seconds;
                }
            }
        }
    }

    for entry in &mut entries {
        entry.balance_seconds = entry.elapsed_seconds as isize * entry.balance_effect as isize;
    }

    let total_seconds = entries.iter().map(|entry| entry.elapsed_seconds).sum();
    let total_balance_seconds = entries.iter().map(|entry| entry.balance_seconds).sum();

    BalanceReportSummary {
        date: label,
        entries,
        total_seconds,
        total_balance_seconds,
    }
}

pub fn build_report_for_date_range(
    sessions: &[Session],
    categories: &[Category],
    start: NaiveDate,
    end: NaiveDate,
    label: String,
) -> ReportSummary {
    let category_names: HashMap<CategoryId, String> = categories
        .iter()
        .filter(|category| !is_drift_category_id(category.id) && !is_drift_name(&category.name))
        .map(|category| (category.id, category.name.clone()))
        .collect();

    let mut totals: HashMap<CategoryId, usize> = HashMap::new();
    for session in sessions {
        if category_names.contains_key(&session.category_id) {
            for slice in session_slices(session) {
                if slice.operational_day >= start && slice.operational_day <= end {
                    *totals.entry(session.category_id).or_insert(0) += slice.elapsed_seconds;
                }
            }
        }
    }

    let mut ordered: Vec<(CategoryId, ReportEntry)> = totals
        .into_iter()
        .filter_map(|(category_id, elapsed_seconds)| {
            category_names.get(&category_id).map(|name| {
                (
                    category_id,
                    ReportEntry {
                        category_name: name.clone(),
                        elapsed_seconds,
                    },
                )
            })
        })
        .collect();
    ordered.sort_by(|(a_id, a), (b_id, b)| {
        b.elapsed_seconds
            .cmp(&a.elapsed_seconds)
            .then_with(|| {
                a.category_name
                    .to_lowercase()
                    .cmp(&b.category_name.to_lowercase())
            })
            .then_with(|| a_id.0.cmp(&b_id.0))
    });
    let entries = ordered
        .into_iter()
        .map(|(_, entry)| entry)
        .collect::<Vec<_>>();

    let total_seconds = entries.iter().map(|entry| entry.elapsed_seconds).sum();

    ReportSummary {
        date: label,
        entries,
        total_seconds,
    }
}

fn category_balance_effect(categories: &[Category], category_id: CategoryId) -> i8 {
    categories
        .iter()
        .find(|category| category.id == category_id)
        .map(|category| {
            if is_drift_category_id(category.id) || is_drift_name(&category.name) {
                0
            } else {
                category.balance_effect
            }
        })
        .unwrap_or(0)
}

pub fn sort_balance_entries_for_display(entries: &mut [BalanceReportEntry]) {
    entries.sort_by(|a, b| {
        let group = |entry: &BalanceReportEntry| -> u8 {
            if is_drift_category_id(entry.category_id) {
                1
            } else if entry.balance_effect < 0 {
                2
            } else {
                0
            }
        };

        let ga = group(a);
        let gb = group(b);

        ga.cmp(&gb).then_with(|| match ga {
            0 => b
                .balance_seconds
                .cmp(&a.balance_seconds)
                .then(b.elapsed_seconds.cmp(&a.elapsed_seconds))
                .then(a.category_name.cmp(&b.category_name)),
            1 => {
                let a_is_none = is_drift_category_id(a.category_id);
                let b_is_none = is_drift_category_id(b.category_id);
                b_is_none
                    .cmp(&a_is_none)
                    .then(b.elapsed_seconds.cmp(&a.elapsed_seconds))
                    .then(a.category_name.cmp(&b.category_name))
            }
            _ => a
                .balance_seconds
                .cmp(&b.balance_seconds)
                .reverse()
                .then(a.elapsed_seconds.cmp(&b.elapsed_seconds))
                .then(a.category_name.cmp(&b.category_name)),
        })
    });
}

pub fn build_balance_report_with_live_for_window(
    sessions: &[Session],
    categories: &[Category],
    window: &ReportWindow,
    live_session: Option<&LiveSessionPreview>,
) -> BalanceReportSummary {
    let mut summary = build_balance_report_for_window(sessions, categories, window);

    if let Some(live) = live_session
        && let Some(entry) = summary
            .entries
            .iter_mut()
            .find(|entry| entry.category_id == live.category_id)
    {
        let seconds: usize = live_session_slices(live)
            .into_iter()
            .filter(|slice| {
                slice.operational_day >= window.start && slice.operational_day <= window.end
            })
            .map(|slice| slice.elapsed_seconds)
            .sum();
        entry.elapsed_seconds += seconds;
        entry.balance_seconds += seconds as isize * entry.balance_effect as isize;
        summary.total_seconds += seconds;
        summary.total_balance_seconds += seconds as isize * entry.balance_effect as isize;
    }

    sort_balance_entries_for_display(&mut summary.entries);
    summary
}

pub fn build_category_logs_for_window(
    sessions: &[Session],
    categories: &[Category],
    category_id: CategoryId,
    window: &ReportWindow,
    live_session: Option<&LiveSessionPreview>,
) -> Vec<CategoryLogEntry> {
    let start = window.start;
    let end = window.end;
    let balance_effect = category_balance_effect(categories, category_id);

    let mut logs: Vec<CategoryLogEntry> = sessions
        .iter()
        .filter(|session| session.category_id == category_id)
        .filter_map(|session| {
            let slices = session_slices(session)
                .into_iter()
                .filter(|slice| slice.operational_day >= start && slice.operational_day <= end)
                .collect::<Vec<_>>();
            if slices.is_empty() {
                return None;
            }
            let elapsed_seconds = slices
                .iter()
                .map(|slice| slice.elapsed_seconds)
                .sum::<usize>();
            let (date, end_date, start_time, end_time) = match (
                session.started_at_utc,
                session.ended_at_utc,
                session.operational_day_policy,
            ) {
                (Some(started_at_utc), Some(ended_at_utc), Some(policy)) => {
                    let start = crate::temporal::civil_from_policy(started_at_utc, policy).ok()?;
                    let end = crate::temporal::civil_from_policy(ended_at_utc, policy).ok()?;
                    (
                        start.format("%Y-%m-%d").to_string(),
                        end.format("%Y-%m-%d").to_string(),
                        start.format("%H:%M:%S").to_string(),
                        end.format("%H:%M:%S").to_string(),
                    )
                }
                _ => (
                    session.date.clone(),
                    session.date.clone(),
                    session.start_time.clone(),
                    session.end_time.clone(),
                ),
            };
            Some(CategoryLogEntry {
                session_id: Some(session.id),
                active_stable_id: None,
                date,
                end_date,
                start_time,
                end_time,
                description: session.description.clone(),
                elapsed_seconds,
                balance_effect,
                balance_seconds: elapsed_seconds as isize * balance_effect as isize,
            })
        })
        .collect();

    if let Some(live) = live_session
        && live.category_id == category_id
    {
        let slices = live_session_slices(live)
            .into_iter()
            .filter(|slice| slice.operational_day >= start && slice.operational_day <= end)
            .collect::<Vec<_>>();
        if !slices.is_empty() {
            let elapsed_seconds = slices
                .iter()
                .map(|slice| slice.elapsed_seconds)
                .sum::<usize>();
            if let (Ok(start), Ok(end)) = (
                crate::temporal::civil_from_policy(
                    live.started_at_utc,
                    live.operational_day_policy,
                ),
                crate::temporal::civil_from_policy(live.ended_at_utc, live.operational_day_policy),
            ) {
                logs.push(CategoryLogEntry {
                    session_id: None,
                    active_stable_id: Some(live.active_stable_id.clone()),
                    date: start.format("%Y-%m-%d").to_string(),
                    end_date: end.format("%Y-%m-%d").to_string(),
                    start_time: start.format("%H:%M:%S").to_string(),
                    end_time: end.format("%H:%M:%S").to_string(),
                    description: live.description.clone(),
                    elapsed_seconds,
                    balance_effect,
                    balance_seconds: elapsed_seconds as isize * balance_effect as isize,
                });
            }
        }
    }

    logs.sort_by(|a, b| {
        a.date
            .cmp(&b.date)
            .then(a.start_time.cmp(&b.start_time))
            .then(a.end_date.cmp(&b.end_date))
            .then(a.end_time.cmp(&b.end_time))
            .then(a.session_id.cmp(&b.session_id))
            .then(a.active_stable_id.cmp(&b.active_stable_id))
    });
    logs
}

#[cfg(test)]
mod tests {
    use chrono::{Datelike, TimeZone};

    use super::*;

    #[test]
    fn active_draft_is_independent_from_category_metadata() {
        let mut tracker = TimeTracker::new();
        let id = tracker
            .add_category("Work".to_string(), "Stable metadata".to_string(), None)
            .expect("category should be created");
        assert!(tracker.set_active_category_by_id(id));
        tracker.set_active_description("One-shot draft".to_string());
        assert_eq!(tracker.active_description(), "One-shot draft");
        assert_eq!(
            tracker
                .category_by_id(id)
                .map(|category| category.description.as_str()),
            Some("Stable metadata")
        );
        tracker.start_session();
        tracker
            .end_session_with_elapsed_at_local(1, Local::now())
            .expect("active session should finish");
        assert_eq!(
            tracker.sessions.last().unwrap().description,
            "One-shot draft"
        );
        assert_eq!(tracker.active_description(), "");
        assert_eq!(
            tracker
                .category_by_id(id)
                .map(|category| category.description.as_str()),
            Some("Stable metadata")
        );
    }

    #[test]
    fn test_category_id_new() {
        let id1 = CategoryId::new(1);
        let id2 = CategoryId::new(2);
        assert_ne!(id1, id2);
        assert_eq!(id1, CategoryId::new(1));
    }

    #[test]
    fn renaming_layer_preserves_identity_and_rejects_reserved_or_duplicate_names() {
        let mut tracker = TimeTracker::new();
        let work = tracker
            .add_category("Work".to_string(), String::new(), None)
            .unwrap();
        let research = tracker
            .add_category("Research".to_string(), String::new(), None)
            .unwrap();

        tracker
            .rename_category_by_index(1, "  Deep Work  ")
            .unwrap();
        assert_eq!(tracker.category_by_id(work).unwrap().name, "Deep Work");
        assert_eq!(tracker.category_id_by_name("Research"), Some(research));
        assert!(tracker.rename_category_by_index(1, "research").is_err());
        assert!(tracker.rename_category_by_index(0, "Rest").is_err());
        assert!(tracker.rename_category_by_index(1, "idle").is_err());
        assert!(tracker.rename_category_by_index(1, " ").is_err());
        assert!(
            tracker
                .add_category(
                    "__strata_deleted_layer_3__".to_string(),
                    String::new(),
                    None,
                )
                .is_none()
        );
        assert!(!tracker.restore_category(Category {
            id: CategoryId::new(3),
            name: deleted_layer_tombstone_name(CategoryId::new(3)),
            color: Color::White,
            description: String::new(),
            balance_effect: 0,
        }));
    }

    #[test]
    fn test_category_store_invariants() {
        let categories = vec![
            Category {
                id: CategoryId::new(0),
                name: "none".to_string(),
                color: Color::White,
                description: String::new(),
                balance_effect: 1,
            },
            Category {
                id: CategoryId::new(1),
                name: "Work".to_string(),
                color: COLORS[0],
                description: String::new(),
                balance_effect: 1,
            },
            Category {
                id: CategoryId::new(1),
                name: "Work Duplicate Id".to_string(),
                color: COLORS[1],
                description: String::new(),
                balance_effect: 1,
            },
            Category {
                id: CategoryId::new(2),
                name: "work".to_string(),
                color: COLORS[2],
                description: String::new(),
                balance_effect: 1,
            },
        ];

        let store = CategoryStore::from_loaded(categories, 3);
        let ordered = store.ordered_categories();

        assert_eq!(
            ordered.first().map(|category| category.id),
            Some(CategoryId::new(0))
        );
        assert_eq!(
            ordered
                .iter()
                .map(|category| category.name.as_str())
                .collect::<Vec<_>>(),
            ["idle", "Work", "work"],
            "a repeated identity is dropped, a repeated name is not"
        );
    }

    #[test]
    fn test_restore_category_reuses_stable_identity() {
        let mut tracker = TimeTracker::new();
        let id = tracker
            .add_category("Work".to_string(), "focus".to_string(), Some(0))
            .expect("category should be added");
        let archived = tracker
            .category_by_id(id)
            .cloned()
            .expect("category should exist");
        assert!(tracker.delete_category(1));
        assert!(tracker.restore_category(archived));
        assert_eq!(tracker.category_id_by_name("Work"), Some(id));
    }

    #[test]
    fn test_category_id_stability_on_reorder() {
        let mut tracker = TimeTracker::new();
        let _ = tracker.add_category("Work".to_string(), "Work category".to_string(), Some(0));
        let _ = tracker.add_category(
            "Personal".to_string(),
            "Personal category".to_string(),
            Some(1),
        );

        let t1 = Local
            .with_ymd_and_hms(2026, 2, 1, 9, 0, 0)
            .single()
            .expect("valid datetime");
        let t2 = Local
            .with_ymd_and_hms(2026, 2, 1, 10, 0, 0)
            .single()
            .expect("valid datetime");

        tracker.record_session_at(CategoryId::new(1), "work session", 100, t1);
        tracker.record_session_at(CategoryId::new(2), "personal session", 200, t2);

        let work_count_before = tracker
            .sessions
            .iter()
            .filter(|session| session.category_id == CategoryId::new(1))
            .count();
        let personal_count_before = tracker
            .sessions
            .iter()
            .filter(|session| session.category_id == CategoryId::new(2))
            .count();

        let moved_down = tracker.move_category_down(1);
        assert!(moved_down);

        let work_count_after = tracker
            .sessions
            .iter()
            .filter(|session| session.category_id == CategoryId::new(1))
            .count();
        let personal_count_after = tracker
            .sessions
            .iter()
            .filter(|session| session.category_id == CategoryId::new(2))
            .count();

        assert_eq!(work_count_before, work_count_after);
        assert_eq!(personal_count_before, personal_count_after);
    }

    #[test]
    fn test_record_session_creates_distinct_rows_per_session() {
        let mut tracker = TimeTracker::new();
        let t1 = Local
            .with_ymd_and_hms(2026, 2, 1, 11, 0, 0)
            .single()
            .expect("valid datetime");
        let t2 = Local
            .with_ymd_and_hms(2026, 2, 1, 11, 30, 0)
            .single()
            .expect("valid datetime");

        tracker.record_session_at(CategoryId::new(1), "focus", 120, t1);
        tracker.record_session_at(CategoryId::new(1), "review", 180, t2);

        assert_eq!(tracker.sessions.len(), 2);
        assert_eq!(tracker.sessions[0].description, "focus");
        assert_eq!(tracker.sessions[1].description, "review");
        assert_eq!(tracker.sessions[0].id + 1, tracker.sessions[1].id);
    }

    #[test]
    fn test_operational_day_boundary_uses_6am_costa_rica() {
        let config = day_boundary_config();

        let before = Utc
            .with_ymd_and_hms(2026, 2, 10, 11, 59, 0)
            .single()
            .expect("valid datetime");
        let at_cutoff = Utc
            .with_ymd_and_hms(2026, 2, 10, 12, 0, 0)
            .single()
            .expect("valid datetime");

        assert_eq!(
            operational_day_key_from_utc(before, &config),
            NaiveDate::from_ymd_opt(2026, 2, 9).expect("valid date")
        );
        assert_eq!(
            operational_day_key_from_utc(at_cutoff, &config),
            NaiveDate::from_ymd_opt(2026, 2, 10).expect("valid date")
        );
    }

    #[test]
    fn test_start_of_week_respects_selected_first_day() {
        let sunday = NaiveDate::from_ymd_opt(2026, 3, 1).expect("valid date");

        let monday_start = start_of_week(sunday, FirstDayOfWeek::Monday);
        let sunday_start = start_of_week(sunday, FirstDayOfWeek::Sunday);

        assert_eq!(
            monday_start,
            NaiveDate::from_ymd_opt(2026, 2, 23).expect("valid date")
        );
        assert_eq!(sunday_start, sunday);
    }

    #[test]
    fn custom_range_is_inclusive_and_tied_rows_are_deterministic() {
        let categories = vec![
            Category {
                id: CategoryId::new(1),
                name: "beta".to_string(),
                color: COLORS[0],
                description: String::new(),
                balance_effect: 1,
            },
            Category {
                id: CategoryId::new(2),
                name: "Alpha".to_string(),
                color: COLORS[1],
                description: String::new(),
                balance_effect: 1,
            },
        ];
        let make_session = |id, date: &str, category_id, elapsed_seconds| Session {
            id,
            date: date.to_string(),
            category_id: CategoryId::new(category_id),
            description: String::new(),
            start_time: "09:00:00".to_string(),
            end_time: "10:00:00".to_string(),
            elapsed_seconds,
            started_at_utc: None,
            ended_at_utc: None,
            operational_day_policy: None,
        };
        let sessions = vec![
            make_session(1, "2026-07-01", 1, 60),
            make_session(2, "2026-07-15", 2, 60),
            make_session(3, "2026-07-16", 1, 999),
        ];
        let start = NaiveDate::from_ymd_opt(2026, 7, 1).unwrap();
        let end = NaiveDate::from_ymd_opt(2026, 7, 15).unwrap();
        for _ in 0..20 {
            let report = build_report_for_date_range(
                &sessions,
                &categories,
                start,
                end,
                "custom".to_string(),
            );
            assert_eq!(report.total_seconds, 120);
            assert_eq!(
                report
                    .entries
                    .iter()
                    .map(|entry| entry.category_name.as_str())
                    .collect::<Vec<_>>(),
                vec!["Alpha", "beta"]
            );
        }
        let empty = build_report_for_date_range(
            &sessions,
            &categories,
            NaiveDate::from_ymd_opt(2026, 7, 20).unwrap(),
            NaiveDate::from_ymd_opt(2026, 7, 20).unwrap(),
            "empty".to_string(),
        );
        assert_eq!(empty.total_seconds, 0);
        assert!(empty.entries.is_empty());
    }

    #[test]
    fn test_build_report_for_date_excludes_none_and_sorts() {
        let categories = vec![
            Category {
                id: CategoryId::new(0),
                name: "none".to_string(),
                color: Color::White,
                description: String::new(),
                balance_effect: 1,
            },
            Category {
                id: CategoryId::new(1),
                name: "Work".to_string(),
                color: COLORS[0],
                description: String::new(),
                balance_effect: 1,
            },
            Category {
                id: CategoryId::new(2),
                name: "Personal".to_string(),
                color: COLORS[1],
                description: String::new(),
                balance_effect: 1,
            },
        ];

        let sessions = vec![
            Session {
                id: 1,
                date: "2026-02-25".to_string(),
                category_id: CategoryId::new(1),
                description: String::new(),
                start_time: "09:00:00".to_string(),
                end_time: "10:00:00".to_string(),
                elapsed_seconds: 3600,
                started_at_utc: None,
                ended_at_utc: None,
                operational_day_policy: None,
            },
            Session {
                id: 2,
                date: "2026-02-25".to_string(),
                category_id: CategoryId::new(2),
                description: String::new(),
                start_time: "10:00:00".to_string(),
                end_time: "10:30:00".to_string(),
                elapsed_seconds: 1800,
                started_at_utc: None,
                ended_at_utc: None,
                operational_day_policy: None,
            },
            Session {
                id: 3,
                date: "2026-02-25".to_string(),
                category_id: CategoryId::new(0),
                description: String::new(),
                start_time: "11:00:00".to_string(),
                end_time: "12:00:00".to_string(),
                elapsed_seconds: 3600,
                started_at_utc: None,
                ended_at_utc: None,
                operational_day_policy: None,
            },
            Session {
                id: 4,
                date: "2026-02-24".to_string(),
                category_id: CategoryId::new(1),
                description: String::new(),
                start_time: "09:00:00".to_string(),
                end_time: "10:00:00".to_string(),
                elapsed_seconds: 3600,
                started_at_utc: None,
                ended_at_utc: None,
                operational_day_policy: None,
            },
        ];

        let window = ReportWindow::single_day(NaiveDate::from_ymd_opt(2026, 2, 25).unwrap());
        let summary = build_report_for_window(&sessions, &categories, &window);
        assert_eq!(summary.total_seconds, 5400);
        assert_eq!(summary.entries.len(), 2);
        assert_eq!(summary.entries[0].category_name, "Work");
        assert_eq!(summary.entries[0].elapsed_seconds, 3600);
        assert_eq!(summary.entries[1].category_name, "Personal");
        assert_eq!(summary.entries[1].elapsed_seconds, 1800);
    }

    #[test]
    fn test_build_balance_report_for_date_tracks_totals_and_zero_entries() {
        let categories = vec![
            Category {
                id: CategoryId::new(0),
                name: "none".to_string(),
                color: Color::White,
                description: String::new(),
                balance_effect: 1,
            },
            Category {
                id: CategoryId::new(1),
                name: "Work".to_string(),
                color: COLORS[0],
                description: String::new(),
                balance_effect: 1,
            },
            Category {
                id: CategoryId::new(2),
                name: "Gaming".to_string(),
                color: COLORS[5],
                description: String::new(),
                balance_effect: -1,
            },
            Category {
                id: CategoryId::new(3),
                name: "Reading".to_string(),
                color: COLORS[2],
                description: String::new(),
                balance_effect: 1,
            },
        ];

        let sessions = vec![
            Session {
                id: 1,
                date: "2026-02-25".to_string(),
                category_id: CategoryId::new(1),
                description: String::new(),
                start_time: "08:00:00".to_string(),
                end_time: "09:00:00".to_string(),
                elapsed_seconds: 3600,
                started_at_utc: None,
                ended_at_utc: None,
                operational_day_policy: None,
            },
            Session {
                id: 2,
                date: "2026-02-25".to_string(),
                category_id: CategoryId::new(2),
                description: String::new(),
                start_time: "10:00:00".to_string(),
                end_time: "10:30:00".to_string(),
                elapsed_seconds: 1800,
                started_at_utc: None,
                ended_at_utc: None,
                operational_day_policy: None,
            },
        ];

        let window = ReportWindow::single_day(NaiveDate::from_ymd_opt(2026, 2, 25).unwrap());
        let summary = build_balance_report_for_window(&sessions, &categories, &window);
        assert_eq!(summary.entries.len(), 4, "all categories are listed");
        assert_eq!(summary.total_seconds, 5400);

        let work = summary
            .entries
            .iter()
            .find(|entry| entry.category_name == "Work")
            .expect("work entry");
        assert_eq!(work.elapsed_seconds, 3600);
        assert_eq!(work.balance_seconds, 3600);

        let gaming = summary
            .entries
            .iter()
            .find(|entry| entry.category_name == "Gaming")
            .expect("gaming entry");
        assert_eq!(gaming.elapsed_seconds, 1800);
        assert_eq!(gaming.balance_seconds, -1800);

        let reading = summary
            .entries
            .iter()
            .find(|entry| entry.category_name == "Reading")
            .expect("reading entry");
        assert_eq!(
            reading.elapsed_seconds, 0,
            "zero-time categories are included"
        );

        let none = summary
            .entries
            .iter()
            .find(|entry| entry.category_name == "none")
            .expect("none entry");
        assert_eq!(none.elapsed_seconds, 0);
        assert_eq!(none.balance_seconds, 0);
        assert_eq!(none.balance_effect, 0);

        assert_eq!(summary.total_balance_seconds, 1800);
    }

    #[test]
    fn test_build_balance_report_includes_none_as_neutral_counter() {
        let categories = vec![
            Category {
                id: CategoryId::new(0),
                name: "none".to_string(),
                color: Color::White,
                description: String::new(),
                balance_effect: 1,
            },
            Category {
                id: CategoryId::new(1),
                name: "Work".to_string(),
                color: COLORS[0],
                description: String::new(),
                balance_effect: 1,
            },
        ];

        let sessions = vec![
            Session {
                id: 1,
                date: "2026-02-25".to_string(),
                category_id: CategoryId::new(0),
                description: String::new(),
                start_time: "08:00:00".to_string(),
                end_time: "08:20:00".to_string(),
                elapsed_seconds: 1200,
                started_at_utc: None,
                ended_at_utc: None,
                operational_day_policy: None,
            },
            Session {
                id: 2,
                date: "2026-02-25".to_string(),
                category_id: CategoryId::new(1),
                description: String::new(),
                start_time: "09:00:00".to_string(),
                end_time: "09:30:00".to_string(),
                elapsed_seconds: 1800,
                started_at_utc: None,
                ended_at_utc: None,
                operational_day_policy: None,
            },
        ];

        let window = ReportWindow::single_day(NaiveDate::from_ymd_opt(2026, 2, 25).unwrap());
        let summary = build_balance_report_for_window(&sessions, &categories, &window);

        assert_eq!(summary.total_seconds, 3000);
        assert_eq!(summary.total_balance_seconds, 1800);

        let none = summary
            .entries
            .iter()
            .find(|entry| entry.category_name == "none")
            .expect("none entry");
        assert_eq!(none.elapsed_seconds, 1200);
        assert_eq!(none.balance_effect, 0);
        assert_eq!(none.balance_seconds, 0);
    }

    #[test]
    fn test_build_period_report_week_uses_configured_week_start() {
        let categories = vec![
            Category {
                id: CategoryId::new(0),
                name: "none".to_string(),
                color: Color::White,
                description: String::new(),
                balance_effect: 1,
            },
            Category {
                id: CategoryId::new(1),
                name: "Work".to_string(),
                color: COLORS[0],
                description: String::new(),
                balance_effect: 1,
            },
        ];

        let today = operational_day_key_now();
        let week_start = start_of_week(today, runtime_settings().first_day_of_week);
        let in_window = week_start.format("%Y-%m-%d").to_string();
        let out_window = (week_start - ChronoDuration::days(1))
            .format("%Y-%m-%d")
            .to_string();

        let sessions = vec![
            Session {
                id: 1,
                date: today.format("%Y-%m-%d").to_string(),
                category_id: CategoryId::new(1),
                description: String::new(),
                start_time: "09:00:00".to_string(),
                end_time: "10:00:00".to_string(),
                elapsed_seconds: 3600,
                started_at_utc: None,
                ended_at_utc: None,
                operational_day_policy: None,
            },
            Session {
                id: 2,
                date: in_window,
                category_id: CategoryId::new(1),
                description: String::new(),
                start_time: "09:00:00".to_string(),
                end_time: "09:30:00".to_string(),
                elapsed_seconds: 1800,
                started_at_utc: None,
                ended_at_utc: None,
                operational_day_policy: None,
            },
            Session {
                id: 3,
                date: out_window,
                category_id: CategoryId::new(1),
                description: String::new(),
                start_time: "09:00:00".to_string(),
                end_time: "11:00:00".to_string(),
                elapsed_seconds: 7200,
                started_at_utc: None,
                ended_at_utc: None,
                operational_day_policy: None,
            },
        ];

        let summary = build_period_report(&sessions, &categories, ReportPeriod::Week);
        assert_eq!(summary.total_seconds, 5400);
        assert_eq!(summary.entries.len(), 1);
        assert_eq!(summary.entries[0].category_name, "Work");
        assert_eq!(summary.entries[0].elapsed_seconds, 5400);
    }

    #[test]
    fn test_build_period_balance_report_month_aggregates_range() {
        let categories = vec![
            Category {
                id: CategoryId::new(0),
                name: "none".to_string(),
                color: Color::White,
                description: String::new(),
                balance_effect: 1,
            },
            Category {
                id: CategoryId::new(1),
                name: "Work".to_string(),
                color: COLORS[0],
                description: String::new(),
                balance_effect: 1,
            },
            Category {
                id: CategoryId::new(2),
                name: "Gaming".to_string(),
                color: COLORS[5],
                description: String::new(),
                balance_effect: -1,
            },
        ];

        let today = operational_day_key_now();
        let month_start = today.with_day(1).unwrap_or(today);
        let previous_month_end = month_start - ChronoDuration::days(1);

        let sessions = vec![
            Session {
                id: 1,
                date: month_start.format("%Y-%m-%d").to_string(),
                category_id: CategoryId::new(1),
                description: String::new(),
                start_time: "08:00:00".to_string(),
                end_time: "09:00:00".to_string(),
                elapsed_seconds: 3600,
                started_at_utc: None,
                ended_at_utc: None,
                operational_day_policy: None,
            },
            Session {
                id: 2,
                date: today.format("%Y-%m-%d").to_string(),
                category_id: CategoryId::new(2),
                description: String::new(),
                start_time: "10:00:00".to_string(),
                end_time: "10:30:00".to_string(),
                elapsed_seconds: 1800,
                started_at_utc: None,
                ended_at_utc: None,
                operational_day_policy: None,
            },
            Session {
                id: 3,
                date: previous_month_end.format("%Y-%m-%d").to_string(),
                category_id: CategoryId::new(1),
                description: String::new(),
                start_time: "12:00:00".to_string(),
                end_time: "13:00:00".to_string(),
                elapsed_seconds: 3600,
                started_at_utc: None,
                ended_at_utc: None,
                operational_day_policy: None,
            },
        ];

        let window = report_period_window_with_offset(ReportPeriod::Month, 0);
        let summary = build_balance_report_for_window(&sessions, &categories, &window);
        assert_eq!(summary.total_seconds, 5400);
        assert_eq!(summary.total_balance_seconds, 1800);

        let work = summary
            .entries
            .iter()
            .find(|entry| entry.category_name == "Work")
            .expect("work entry");
        assert_eq!(work.elapsed_seconds, 3600);
        assert_eq!(work.balance_seconds, 3600);

        let gaming = summary
            .entries
            .iter()
            .find(|entry| entry.category_name == "Gaming")
            .expect("gaming entry");
        assert_eq!(gaming.elapsed_seconds, 1800);
        assert_eq!(gaming.balance_seconds, -1800);
    }

    #[test]
    fn test_report_period_month_offset_uses_previous_calendar_month() {
        let current = report_period_window_with_offset(ReportPeriod::Month, 0);
        let previous = report_period_window_with_offset(ReportPeriod::Month, 1);
        let (current_start, current_end) = (current.start, current.end);
        let (previous_start, previous_end) = (previous.start, previous.end);

        assert_eq!(current_start.day(), 1);
        assert_eq!(current_end, operational_day_key_now());
        assert_eq!(previous_start.day(), 1);
        assert_eq!(previous_end, current_start - ChronoDuration::days(1));
    }

    #[test]
    fn test_build_period_balance_report_month_offset_aggregates_previous_month_only() {
        let categories = vec![
            Category {
                id: CategoryId::new(0),
                name: "none".to_string(),
                color: Color::White,
                description: String::new(),
                balance_effect: 0,
            },
            Category {
                id: CategoryId::new(1),
                name: "Work".to_string(),
                color: COLORS[0],
                description: String::new(),
                balance_effect: 1,
            },
            Category {
                id: CategoryId::new(2),
                name: "Gaming".to_string(),
                color: COLORS[5],
                description: String::new(),
                balance_effect: -1,
            },
        ];

        let current = report_period_window_with_offset(ReportPeriod::Month, 0);
        let previous = report_period_window_with_offset(ReportPeriod::Month, 1);
        let current_start = current.start;
        let (previous_start, previous_end) = (previous.start, previous.end);

        let sessions = vec![
            Session {
                id: 1,
                date: previous_start.format("%Y-%m-%d").to_string(),
                category_id: CategoryId::new(1),
                description: String::new(),
                start_time: "08:00:00".to_string(),
                end_time: "08:20:00".to_string(),
                elapsed_seconds: 1200,
                started_at_utc: None,
                ended_at_utc: None,
                operational_day_policy: None,
            },
            Session {
                id: 2,
                date: previous_end.format("%Y-%m-%d").to_string(),
                category_id: CategoryId::new(2),
                description: String::new(),
                start_time: "21:00:00".to_string(),
                end_time: "21:10:00".to_string(),
                elapsed_seconds: 600,
                started_at_utc: None,
                ended_at_utc: None,
                operational_day_policy: None,
            },
            Session {
                id: 3,
                date: current_start.format("%Y-%m-%d").to_string(),
                category_id: CategoryId::new(1),
                description: String::new(),
                start_time: "10:00:00".to_string(),
                end_time: "10:40:00".to_string(),
                elapsed_seconds: 2400,
                started_at_utc: None,
                ended_at_utc: None,
                operational_day_policy: None,
            },
        ];

        let window = report_period_window_with_offset(ReportPeriod::Month, 1);
        let summary = build_balance_report_for_window(&sessions, &categories, &window);

        assert_eq!(
            summary.date,
            format!("{}..{}", previous_start, previous_end)
        );
        assert_eq!(summary.total_seconds, 1800);
        assert_eq!(summary.total_balance_seconds, 600);
    }

    #[test]
    fn report_window_rejects_reverse_bounds_and_labels_valid_ranges() {
        let start = NaiveDate::from_ymd_opt(2026, 8, 1).unwrap();
        let end = NaiveDate::from_ymd_opt(2026, 8, 7).unwrap();

        let window = ReportWindow::new(start, end).expect("chronological range should be valid");
        assert_eq!(window.start, start);
        assert_eq!(window.end, end);
        assert_eq!(window.label, "2026-08-01..2026-08-07");
        assert!(ReportWindow::new(end, start).is_err());
        assert_eq!(ReportWindow::single_day(start).label, "2026-08-01");
    }

    #[test]
    fn test_report_period_day_offset_moves_back_by_days() {
        let today = operational_day_key_now();
        let current = report_period_window_with_offset(ReportPeriod::Today, 0);
        let older = report_period_window_with_offset(ReportPeriod::Today, 2);
        let (start0, end0) = (current.start, current.end);
        let (start2, end2) = (older.start, older.end);

        assert_eq!(start0, today);
        assert_eq!(end0, today);
        assert_eq!(start2, today - ChronoDuration::days(2));
        assert_eq!(end2, start2);
    }

    #[test]
    fn test_report_period_week_offset_previous_is_full_week() {
        let current = report_period_window_with_offset(ReportPeriod::Week, 0);
        let previous = report_period_window_with_offset(ReportPeriod::Week, 1);
        let (current_start, current_end) = (current.start, current.end);
        let (previous_start, previous_end) = (previous.start, previous.end);

        assert_eq!(current_end, operational_day_key_now());
        assert_eq!(previous_start, current_start - ChronoDuration::days(7));
        assert_eq!(previous_end, previous_start + ChronoDuration::days(6));
    }

    #[test]
    fn test_build_period_balance_report_today_path_is_non_recursive() {
        let categories = vec![
            Category {
                id: CategoryId::new(0),
                name: "none".to_string(),
                color: Color::White,
                description: String::new(),
                balance_effect: 1,
            },
            Category {
                id: CategoryId::new(1),
                name: "Work".to_string(),
                color: COLORS[0],
                description: String::new(),
                balance_effect: 1,
            },
        ];

        let today = operational_day_key_now().format("%Y-%m-%d").to_string();
        let sessions = vec![Session {
            id: 1,
            date: today.clone(),
            category_id: CategoryId::new(1),
            description: String::new(),
            start_time: "09:00:00".to_string(),
            end_time: "09:10:00".to_string(),
            elapsed_seconds: 600,
            started_at_utc: None,
            ended_at_utc: None,
            operational_day_policy: None,
        }];

        let window = report_period_window_with_offset(ReportPeriod::Today, 0);
        let summary = build_balance_report_for_window(&sessions, &categories, &window);
        assert_eq!(summary.date, today);
        assert_eq!(summary.total_seconds, 600);
        assert_eq!(summary.total_balance_seconds, 600);
    }

    #[test]
    fn test_build_category_logs_for_period_keeps_per_session_rows() {
        let today = operational_day_key_now().format("%Y-%m-%d").to_string();
        let categories = vec![
            Category {
                id: CategoryId::new(0),
                name: "none".to_string(),
                color: Color::White,
                description: String::new(),
                balance_effect: 0,
            },
            Category {
                id: CategoryId::new(1),
                name: "Work".to_string(),
                color: COLORS[0],
                description: String::new(),
                balance_effect: 1,
            },
        ];

        let sessions = vec![
            Session {
                id: 1,
                date: today.clone(),
                category_id: CategoryId::new(1),
                description: "focus".to_string(),
                start_time: "09:00:00".to_string(),
                end_time: "09:10:00".to_string(),
                elapsed_seconds: 600,
                started_at_utc: None,
                ended_at_utc: None,
                operational_day_policy: None,
            },
            Session {
                id: 2,
                date: today,
                category_id: CategoryId::new(1),
                description: "review".to_string(),
                start_time: "10:00:00".to_string(),
                end_time: "10:05:00".to_string(),
                elapsed_seconds: 300,
                started_at_utc: None,
                ended_at_utc: None,
                operational_day_policy: None,
            },
        ];

        let window = report_period_window_with_offset(ReportPeriod::Today, 0);
        let logs = build_category_logs_for_window(
            &sessions,
            &categories,
            CategoryId::new(1),
            &window,
            None,
        );

        assert_eq!(logs.len(), 2);
        assert_eq!(logs[0].description, "focus");
        assert_eq!(logs[1].description, "review");
        assert_eq!(logs[0].session_id, Some(1));
        assert_eq!(logs[1].session_id, Some(2));
    }

    #[test]
    fn category_ledger_aggregates_cross_day_session_into_one_row() {
        let categories = vec![Category {
            id: CategoryId::new(1),
            name: "Work".to_string(),
            color: COLORS[0],
            description: String::new(),
            balance_effect: 1,
        }];
        let policy = OperationalDayPolicy {
            utc_offset_seconds: 0,
            start_minutes: 0,
        };
        let start = Utc.with_ymd_and_hms(2026, 9, 27, 23, 30, 0).unwrap();
        let end = Utc.with_ymd_and_hms(2026, 9, 28, 0, 30, 0).unwrap();
        let sessions = vec![Session {
            id: 7,
            date: "2026-09-28".to_string(),
            category_id: CategoryId::new(1),
            description: "overnight".to_string(),
            start_time: "23:30:00".to_string(),
            end_time: "00:30:00".to_string(),
            elapsed_seconds: 3600,
            started_at_utc: Some(start),
            ended_at_utc: Some(end),
            operational_day_policy: Some(policy),
        }];
        let window = ReportWindow::new(
            NaiveDate::from_ymd_opt(2026, 9, 27).unwrap(),
            NaiveDate::from_ymd_opt(2026, 9, 28).unwrap(),
        )
        .unwrap();
        let logs = build_category_logs_for_window(
            &sessions,
            &categories,
            CategoryId::new(1),
            &window,
            None,
        );
        assert_eq!(logs.len(), 1);
        assert_eq!(logs[0].session_id, Some(7));
        assert_eq!(logs[0].date, "2026-09-27");
        assert_eq!(logs[0].end_date, "2026-09-28");
        assert_eq!(logs[0].elapsed_seconds, 3600);
    }

    #[test]
    fn test_delete_session_by_id_removes_exact_session() {
        let mut tracker = TimeTracker::new();
        tracker.sessions = vec![
            Session {
                id: 1,
                date: "2026-03-01".to_string(),
                category_id: CategoryId::new(1),
                description: "focus".to_string(),
                start_time: "09:00:00".to_string(),
                end_time: "09:30:00".to_string(),
                elapsed_seconds: 1800,
                started_at_utc: None,
                ended_at_utc: None,
                operational_day_policy: None,
            },
            Session {
                id: 2,
                date: "2026-03-01".to_string(),
                category_id: CategoryId::new(1),
                description: "review".to_string(),
                start_time: "10:00:00".to_string(),
                end_time: "10:20:00".to_string(),
                elapsed_seconds: 1200,
                started_at_utc: None,
                ended_at_utc: None,
                operational_day_policy: None,
            },
        ];

        assert!(tracker.delete_session_by_id(1));
        assert_eq!(tracker.sessions.len(), 1);
        assert_eq!(tracker.sessions[0].id, 2);
        assert!(!tracker.delete_session_by_id(999));
    }

    #[test]
    fn test_set_session_description_by_id_updates_target_only() {
        let mut tracker = TimeTracker::new();
        tracker.sessions = vec![
            Session {
                id: 1,
                date: "2026-03-01".to_string(),
                category_id: CategoryId::new(1),
                description: "focus".to_string(),
                start_time: "09:00:00".to_string(),
                end_time: "09:30:00".to_string(),
                elapsed_seconds: 1800,
                started_at_utc: None,
                ended_at_utc: None,
                operational_day_policy: None,
            },
            Session {
                id: 2,
                date: "2026-03-01".to_string(),
                category_id: CategoryId::new(1),
                description: "review".to_string(),
                start_time: "10:00:00".to_string(),
                end_time: "10:20:00".to_string(),
                elapsed_seconds: 1200,
                started_at_utc: None,
                ended_at_utc: None,
                operational_day_policy: None,
            },
        ];

        assert!(tracker.set_session_description_by_id(2, "retro".to_string()));
        assert_eq!(tracker.sessions[0].description, "focus");
        assert_eq!(tracker.sessions[1].description, "retro");
        assert!(!tracker.set_session_description_by_id(999, "none".to_string()));
    }

    #[test]
    fn report_allocates_one_canonical_session_across_operational_days() {
        let category = Category {
            id: CategoryId::new(1),
            name: "Work".to_string(),
            color: COLORS[0],
            description: String::new(),
            balance_effect: 1,
        };
        let session = Session {
            id: 1,
            date: "2026-08-02".to_string(),
            category_id: category.id,
            description: "boundary work".to_string(),
            start_time: "05:30:00".to_string(),
            end_time: "06:30:00".to_string(),
            elapsed_seconds: 3600,
            started_at_utc: Some(
                Utc.with_ymd_and_hms(2026, 8, 2, 11, 30, 0)
                    .single()
                    .unwrap(),
            ),
            ended_at_utc: Some(
                Utc.with_ymd_and_hms(2026, 8, 2, 12, 30, 0)
                    .single()
                    .unwrap(),
            ),
            operational_day_policy: Some(OperationalDayPolicy {
                utc_offset_seconds: -6 * 60 * 60,
                start_minutes: 6 * 60,
            }),
        };

        let first_window = ReportWindow::single_day(NaiveDate::from_ymd_opt(2026, 8, 1).unwrap());
        let second_window = ReportWindow::single_day(NaiveDate::from_ymd_opt(2026, 8, 2).unwrap());
        let first = build_report_for_window(
            std::slice::from_ref(&session),
            std::slice::from_ref(&category),
            &first_window,
        );
        let second = build_report_for_window(&[session], &[category], &second_window);

        assert_eq!(first.total_seconds, 1800);
        assert_eq!(second.total_seconds, 1800);
    }

    #[test]
    fn exact_boundary_end_creates_no_empty_next_day_slice() {
        let session = Session {
            id: 1,
            date: "2026-08-01".to_string(),
            category_id: CategoryId::new(1),
            description: String::new(),
            start_time: "05:30:00".to_string(),
            end_time: "06:00:00".to_string(),
            elapsed_seconds: 1800,
            started_at_utc: Some(
                Utc.with_ymd_and_hms(2026, 8, 2, 11, 30, 0)
                    .single()
                    .unwrap(),
            ),
            ended_at_utc: Some(Utc.with_ymd_and_hms(2026, 8, 2, 12, 0, 0).single().unwrap()),
            operational_day_policy: Some(OperationalDayPolicy {
                utc_offset_seconds: -6 * 60 * 60,
                start_minutes: 6 * 60,
            }),
        };

        let slices = session_slices(&session);
        assert_eq!(slices.len(), 1);
        assert_eq!(slices[0].operational_day.to_string(), "2026-08-01");
        assert_eq!(slices[0].elapsed_seconds, 1800);
    }
}

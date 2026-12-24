//! Headless listing and correction of completed ledger entries.
//!
//! Every mutation goes through the same transactional correction engine as the
//! TUI ledger. This module only adds what a caller without a screen needs:
//! resolving input and refusing overlaps instead of asking for confirmation.

use std::path::Path;

use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};

use crate::domain::{CategoryId, DRIFT_CATEGORY_ID, OperationalDayPolicy, day_boundary_config};

use super::{
    cli_runtime::{canonicalize_and_remember_tag, read_snapshot, stable_id},
    runtime::open_cli_repository,
    tui_runtime::{
        HistoricalActivePreview, HistoricalCorrectionOutcome, HistoricalCorrectionRequest,
        apply_historical_correction,
    },
};

/// Overlaps shorter than this are boundary noise ("until two" against a session
/// stopped at 14:00:23) and are trimmed instead of refused.
const EDGE_TOLERANCE_SECONDS: i64 = 60;

/// A fully resolved ledger correction. Reclassifying `source_session_id` to
/// Idle is how an entry is deleted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct EntryCorrection {
    pub source_session_id: Option<usize>,
    pub category_id: u64,
    pub started_at_utc: DateTime<Utc>,
    pub ended_at_utc: DateTime<Utc>,
    pub description: String,
}

/// Values the caller wants; `None` keeps the source entry's current value.
#[derive(Debug, Clone, Default)]
pub(crate) struct EntryDraft {
    pub source_session_id: Option<usize>,
    pub layer: Option<String>,
    pub started_at_utc: Option<DateTime<Utc>>,
    pub ended_at_utc: Option<DateTime<Utc>>,
    pub description: Option<String>,
}

pub(crate) struct LayerListing {
    pub id: i64,
    pub name: String,
    pub tags: Vec<String>,
}

pub(crate) fn list_layers(database_path: &Path) -> Result<Vec<LayerListing>, String> {
    let repository = open_cli_repository(database_path)?;
    let mut tags = repository
        .category_tags()
        .map_err(|error| error.to_string())?;
    Ok(repository
        .list_categories(false)
        .map_err(|error| error.to_string())?
        .into_iter()
        .filter(|category| category.id != 0)
        .map(|category| LayerListing {
            tags: tags.remove(&category.id).unwrap_or_default(),
            id: category.id,
            name: category.name,
        })
        .collect())
}

/// Resolves a draft against the ledger without writing anything.
pub(crate) fn plan_entry(
    database_path: &Path,
    draft: EntryDraft,
    now: DateTime<Utc>,
) -> Result<EntryCorrection, String> {
    let snapshot = read_snapshot(database_path)?;
    let source = draft
        .source_session_id
        .map(|id| {
            snapshot
                .sessions
                .iter()
                .find(|session| session.id == id && session.category_id != DRIFT_CATEGORY_ID.0)
                .ok_or_else(|| format!("Entry #{id} not found"))
        })
        .transpose()?;

    let category_id = match draft.layer.as_deref().map(str::trim) {
        Some(requested) => {
            let layers = list_layers(database_path)?;
            let layer = layers
                .iter()
                .find(|layer| {
                    layer.name.eq_ignore_ascii_case(requested) || layer.id.to_string() == requested
                })
                .ok_or_else(|| {
                    let names = layers
                        .iter()
                        .map(|layer| layer.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ");
                    format!("Layer '{requested}' not found. Layers: {names}")
                })?;
            u64::try_from(layer.id).map_err(|error| error.to_string())?
        }
        None => source.ok_or("Layer is required")?.category_id,
    };
    let mut start = draft
        .started_at_utc
        .or(source.map(|session| session.started_at_utc))
        .ok_or("Start is required")?;
    let mut end = draft
        .ended_at_utc
        .or(source.map(|session| session.ended_at_utc))
        .ok_or("End is required")?;
    if start >= end {
        return Err("Start must be before end".to_string());
    }
    if end > now {
        return Err("Entry cannot end in the future".to_string());
    }

    let (requested_start, requested_end) = (start, end);
    let mut occupied = snapshot
        .sessions
        .iter()
        .filter(|session| session.category_id != DRIFT_CATEGORY_ID.0)
        .filter(|session| Some(session.id) != draft.source_session_id)
        .map(|session| {
            let elapsed = i64::try_from(session.elapsed_seconds).unwrap_or(i64::MAX);
            (
                session.started_at_utc,
                session.started_at_utc + ChronoDuration::seconds(elapsed),
                format!("#{} {}", session.id, session.category_name),
            )
        })
        .collect::<Vec<_>>();
    if let Some(active) = snapshot
        .active_session
        .filter(|active| active.category_id != DRIFT_CATEGORY_ID.0)
    {
        // One second of separation: the engine merges an entry touching the
        // running session of the same layer into it, losing its own tag.
        occupied.push((
            active.started_at_utc - ChronoDuration::seconds(1),
            DateTime::<Utc>::MAX_UTC,
            format!("running {}", active.category_name),
        ));
    }
    for (other_start, other_end, label) in occupied {
        if other_start >= requested_end || other_end <= requested_start {
            continue;
        }
        let overlap = other_end.min(requested_end) - other_start.max(requested_start);
        let at_start = other_start <= requested_start && other_end < requested_end;
        let at_end = other_start > requested_start && other_end >= requested_end;
        if overlap >= ChronoDuration::seconds(EDGE_TOLERANCE_SECONDS) || !(at_start || at_end) {
            let until = if other_end == DateTime::<Utc>::MAX_UTC {
                "now".to_string()
            } else {
                civil(other_end)
            };
            return Err(format!(
                "Overlaps {label} {} -> {until}; nothing was recorded",
                civil(other_start)
            ));
        }
        if at_start {
            start = start.max(other_end);
        } else {
            end = end.min(other_start);
        }
    }
    if (end - start).num_seconds() < 1 {
        return Err("Nothing is left after trimming to neighbouring entries".to_string());
    }

    Ok(EntryCorrection {
        source_session_id: draft.source_session_id,
        category_id,
        started_at_utc: start,
        ended_at_utc: end,
        description: match draft.description {
            Some(description) => description.trim().to_string(),
            None => source.map_or_else(String::new, |session| session.description.clone()),
        },
    })
}

/// Applies a planned correction when no TUI owns the profile runtime.
pub(crate) fn apply_entry(database_path: &Path, entry: EntryCorrection) -> Result<(), String> {
    let mut repository = open_cli_repository(database_path)?;
    let now = Utc::now();
    let active = match repository
        .active_session()
        .map_err(|error| error.to_string())?
    {
        Some(active) => active,
        None => {
            // The ledger is continuous; an untouched profile is simply idle.
            super::runtime_coordination::start_active_session(
                &mut repository,
                &super::NewActiveSession {
                    stable_id: &stable_id("cli-idle", now),
                    category_id: 0,
                    description: "",
                    started_at_utc: &now.to_rfc3339_opts(SecondsFormat::Millis, true),
                    recovery_kind: "live",
                },
            )
            .map_err(|error| error.to_string())?;
            repository
                .active_session()
                .map_err(|error| error.to_string())?
                .ok_or("Idle session could not be started")?
        }
    };
    let description = if entry.category_id == DRIFT_CATEGORY_ID.0 {
        String::new()
    } else {
        let category_id = i64::try_from(entry.category_id).map_err(|error| error.to_string())?;
        canonicalize_and_remember_tag(&mut repository, category_id, &entry.description)?
    };
    drop(repository);

    let active_start = DateTime::parse_from_rfc3339(&active.started_at_utc)
        .map_err(|error| error.to_string())?
        .with_timezone(&Utc);
    let elapsed = (now - active_start).num_seconds().max(0);
    let outcome = apply_historical_correction(
        database_path,
        HistoricalCorrectionRequest {
            source_session_id: entry.source_session_id,
            target_category_id: CategoryId::new(entry.category_id),
            started_at_utc: entry.started_at_utc,
            ended_at_utc: entry.ended_at_utc,
            description,
            active_preview: HistoricalActivePreview {
                stable_id: active.stable_id,
                category_id: CategoryId::new(
                    u64::try_from(active.category_id).map_err(|error| error.to_string())?,
                ),
                started_at_utc: active_start,
                ended_at_utc: active_start + ChronoDuration::seconds(elapsed),
                elapsed_seconds: usize::try_from(elapsed).map_err(|error| error.to_string())?,
                operational_day_policy: OperationalDayPolicy::from_config(day_boundary_config()),
            },
            confirmed_plan_token: None,
            checkpoint_json: None,
            checkpoint_detached_at_utc: now,
            checkpoint_simulation_time_utc: now,
        },
    )?;
    match outcome {
        HistoricalCorrectionOutcome::Applied(_) => Ok(()),
        HistoricalCorrectionOutcome::NeedsConfirmation { .. } => {
            Err("Overlaps another entry; nothing was recorded".to_string())
        }
    }
}

fn civil(at: DateTime<Utc>) -> String {
    crate::domain::civil_time_for_utc(at)
        .format("%Y-%m-%d %H:%M:%S")
        .to_string()
}

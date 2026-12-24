//! `strata entry` and `strata layer list`: ledger listing and correction.

use chrono::{DateTime, Duration as ChronoDuration, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use clap::Subcommand;

use crate::{
    command::CommandIntent,
    domain::{DRIFT_CATEGORY_ID, civil_time_for_utc, day_boundary_config},
    sqlite::{self, EntryCorrection, EntryDraft},
};

#[derive(Subcommand, Debug)]
pub enum EntryCommand {
    #[command(about = "List recorded entries by civil date (default: yesterday and today)")]
    List {
        #[arg(long, value_name = "YYYY-MM-DD", help = "First civil date")]
        from: Option<NaiveDate>,

        #[arg(long, value_name = "YYYY-MM-DD", help = "Last civil date, inclusive")]
        to: Option<NaiveDate>,
    },

    #[command(about = "Record past time; refuses to overlap other entries")]
    Add {
        #[arg(help = "Layer name or ID")]
        layer: String,

        #[arg(long, value_name = "YYYY-MM-DDTHH:MM", value_parser = parse_civil)]
        from: NaiveDateTime,

        #[arg(long, value_name = "YYYY-MM-DDTHH:MM", value_parser = parse_civil)]
        to: NaiveDateTime,

        #[arg(long, help = "Entry description/tag")]
        desc: Option<String>,

        #[arg(long, help = "Validate and show the result without recording it")]
        dry_run: bool,
    },

    #[command(about = "Correct a recorded entry; omitted values are kept")]
    Edit {
        #[arg(help = "Entry ID from 'strata entry list'")]
        id: usize,

        #[arg(long, help = "New layer name or ID")]
        layer: Option<String>,

        #[arg(long, value_name = "YYYY-MM-DDTHH:MM", value_parser = parse_civil)]
        from: Option<NaiveDateTime>,

        #[arg(long, value_name = "YYYY-MM-DDTHH:MM", value_parser = parse_civil)]
        to: Option<NaiveDateTime>,

        #[arg(long, help = "New description/tag; an empty value clears it")]
        desc: Option<String>,

        #[arg(long, help = "Validate and show the result without recording it")]
        dry_run: bool,
    },

    #[command(about = "Delete a recorded entry; its time becomes idle")]
    Delete {
        #[arg(help = "Entry ID from 'strata entry list'")]
        id: usize,
    },
}

// Kept civil until dispatch: the configured UTC offset loads after argument parsing.
fn parse_civil(value: &str) -> Result<NaiveDateTime, String> {
    let value = value.trim().replace(' ', "T");
    ["%Y-%m-%dT%H:%M", "%Y-%m-%dT%H:%M:%S"]
        .iter()
        .find_map(|format| NaiveDateTime::parse_from_str(&value, format).ok())
        .ok_or_else(|| "expected YYYY-MM-DDTHH:MM or YYYY-MM-DDTHH:MM:SS".to_string())
}

fn civil_to_utc(naive: NaiveDateTime) -> DateTime<Utc> {
    let offset = i64::from(day_boundary_config().utc_offset_seconds);
    (naive - ChronoDuration::seconds(offset)).and_utc()
}

pub fn list_layers() -> Result<(), String> {
    for layer in sqlite::list_cli_layers(&sqlite::resolve_runtime_database()?)? {
        if layer.tags.is_empty() {
            println!("{}  {}", layer.id, layer.name);
        } else {
            println!(
                "{}  {}  [tags: {}]",
                layer.id,
                layer.name,
                layer.tags.join(" | ")
            );
        }
    }
    Ok(())
}

pub fn run(command: EntryCommand) -> Result<(), String> {
    match command {
        EntryCommand::List { from, to } => list(from, to),
        EntryCommand::Add {
            layer,
            from,
            to,
            desc,
            dry_run,
        } => correct(
            EntryDraft {
                source_session_id: None,
                layer: Some(layer),
                started_at_utc: Some(civil_to_utc(from)),
                ended_at_utc: Some(civil_to_utc(to)),
                description: desc,
            },
            dry_run,
        ),
        EntryCommand::Edit {
            id,
            layer,
            from,
            to,
            desc,
            dry_run,
        } => correct(
            EntryDraft {
                source_session_id: Some(id),
                layer,
                started_at_utc: from.map(civil_to_utc),
                ended_at_utc: to.map(civil_to_utc),
                description: desc,
            },
            dry_run,
        ),
        EntryCommand::Delete { id } => delete(id),
    }
}

fn list(from: Option<NaiveDate>, to: Option<NaiveDate>) -> Result<(), String> {
    let snapshot = sqlite::read_cli_snapshot(&sqlite::resolve_runtime_database()?)?;
    let now = Utc::now();
    let today = civil_time_for_utc(now).date_naive();
    let to = to.unwrap_or(today);
    let from = from.unwrap_or_else(|| to - ChronoDuration::days(1));
    if from > to {
        return Err("--from is later than --to".to_string());
    }
    let window_start = civil_to_utc(from.and_time(NaiveTime::MIN));
    let window_end = civil_to_utc((to + ChronoDuration::days(1)).and_time(NaiveTime::MIN));

    println!(
        "Now: {}",
        civil_time_for_utc(now).format("%Y-%m-%d %H:%M:%S (UTC%:z)")
    );
    match snapshot.active_session {
        Some(active) if active.category_id != DRIFT_CATEGORY_ID.0 => println!(
            "Running: {} since {} ({})",
            label(&active.category_name, &active.description),
            clock(active.started_at_utc),
            hms((now - active.started_at_utc).num_seconds().max(0))
        ),
        _ => println!("Running: nothing (idle)"),
    }
    println!("Entries {from} to {to}:");
    let mut sessions = snapshot
        .sessions
        .iter()
        .filter(|session| session.category_id != DRIFT_CATEGORY_ID.0)
        .filter(|session| {
            session.started_at_utc < window_end && session.ended_at_utc > window_start
        })
        .collect::<Vec<_>>();
    sessions.sort_by_key(|session| session.started_at_utc);
    for session in &sessions {
        println!("{}", describe(session));
    }
    if sessions.is_empty() {
        println!("(none)");
    }
    Ok(())
}

fn correct(draft: EntryDraft, dry_run: bool) -> Result<(), String> {
    let database_path = sqlite::resolve_runtime_database()?;
    let verb = if draft.source_session_id.is_some() {
        "Updated"
    } else {
        "Added"
    };
    let plan = sqlite::plan_cli_entry(&database_path, draft, Utc::now())?;
    if dry_run {
        let layer = sqlite::list_cli_layers(&database_path)?
            .into_iter()
            .find(|layer| u64::try_from(layer.id).ok() == Some(plan.category_id))
            .map_or_else(|| format!("layer {}", plan.category_id), |layer| layer.name);
        println!(
            "Dry run: {} -> {} ({}) {}",
            clock(plan.started_at_utc),
            clock(plan.ended_at_utc),
            hms((plan.ended_at_utc - plan.started_at_utc).num_seconds()),
            label(&layer, &plan.description)
        );
        return Ok(());
    }
    apply(&database_path, plan.clone())?;
    let snapshot = sqlite::read_cli_snapshot(&database_path)?;
    let recorded = snapshot
        .sessions
        .iter()
        .find(|session| {
            session.category_id == plan.category_id
                && (session.started_at_utc - plan.started_at_utc)
                    .num_seconds()
                    .abs()
                    < 1
        })
        .ok_or("Entry was applied but could not be read back; run 'strata entry list'")?;
    println!("{verb} {}", describe(recorded));
    Ok(())
}

fn delete(id: usize) -> Result<(), String> {
    let database_path = sqlite::resolve_runtime_database()?;
    let snapshot = sqlite::read_cli_snapshot(&database_path)?;
    let session = snapshot
        .sessions
        .iter()
        .find(|session| session.id == id && session.category_id != DRIFT_CATEGORY_ID.0)
        .ok_or_else(|| format!("Entry #{id} not found"))?;
    apply(
        &database_path,
        EntryCorrection {
            source_session_id: Some(id),
            category_id: DRIFT_CATEGORY_ID.0,
            started_at_utc: session.started_at_utc,
            ended_at_utc: session.ended_at_utc,
            description: String::new(),
        },
    )?;
    println!("Deleted {}", describe(session));
    Ok(())
}

fn apply(database_path: &std::path::Path, entry: EntryCorrection) -> Result<(), String> {
    if crate::ipc::send(&CommandIntent::CorrectEntry(entry.clone()))?.is_some() {
        return Ok(());
    }
    sqlite::apply_cli_entry(database_path, entry)
}

fn describe(session: &sqlite::SqliteCliSession) -> String {
    format!(
        "#{} {} -> {} ({}) {}",
        session.id,
        clock(session.started_at_utc),
        clock(session.ended_at_utc),
        hms(i64::try_from(session.elapsed_seconds).unwrap_or(i64::MAX)),
        label(&session.category_name, &session.description)
    )
}

fn label(layer: &str, description: &str) -> String {
    if description.is_empty() {
        layer.to_string()
    } else {
        format!("{layer} \"{description}\"")
    }
}

fn clock(at: DateTime<Utc>) -> String {
    civil_time_for_utc(at)
        .format("%Y-%m-%d %H:%M:%S")
        .to_string()
}

fn hms(seconds: i64) -> String {
    crate::command::format_hms(usize::try_from(seconds).unwrap_or_default())
}

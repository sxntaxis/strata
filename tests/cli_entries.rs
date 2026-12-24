#![cfg(target_os = "linux")]

#[path = "support/pty.rs"]
mod pty;

use chrono::{DateTime, Duration as ChronoDuration, NaiveDateTime, Utc};
use rusqlite::Connection;
use std::{
    fs,
    path::PathBuf,
    process::Command,
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

struct Ledger {
    root: PathBuf,
}

impl Ledger {
    fn new(name: &str) -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "strata-entry-{name}-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir_all(&root).unwrap();
        let ledger = Self { root };
        ledger.ok(&["layer", "add", "Lab"]);
        ledger.ok(&["layer", "add", "Studio"]);
        ledger
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_strata"));
        command
            .arg("--profile")
            .arg(&self.root)
            .env_remove("STRATA_PROFILE")
            .env_remove("STRATA_DATA_DIR");
        command
    }

    fn run(&self, args: &[&str]) -> (bool, String) {
        let output = self.command().args(args).output().unwrap();
        (
            output.status.success(),
            format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            ),
        )
    }

    fn ok(&self, args: &[&str]) -> String {
        let (success, output) = self.run(args);
        assert!(success, "{args:?} failed: {output}");
        output
    }

    fn refused(&self, args: &[&str], expected: &str) {
        let before = self.rows();
        let (success, output) = self.run(args);
        assert!(!success, "{args:?} should be refused: {output}");
        assert!(output.contains(expected), "{output}");
        assert_eq!(self.rows(), before, "a refusal must not write");
    }

    fn connection(&self) -> Connection {
        Connection::open(self.root.join("data/strata.sqlite3")).unwrap()
    }

    /// Non-idle rows as (layer, description, seconds), oldest first.
    fn rows(&self) -> Vec<(String, String, i64)> {
        self.connection()
            .prepare(
                "SELECT c.name, s.description, s.elapsed_seconds
                 FROM sessions s JOIN categories c ON c.id = s.category_id
                 WHERE s.category_id != 0 ORDER BY s.started_at_utc",
            )
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    fn backdate_active(&self, seconds: i64) {
        self.connection()
            .execute(
                "UPDATE active_session SET started_at_utc = ?1",
                [(Utc::now() - ChronoDuration::seconds(seconds)).to_rfc3339()],
            )
            .unwrap();
    }

    fn assert_no_overlap(&self) {
        let overlaps: i64 = self
            .connection()
            .query_row(
                "SELECT count(*) FROM sessions a JOIN sessions b ON a.id < b.id
                 WHERE julianday(a.started_at_utc) + a.elapsed_seconds / 86400.0
                         > julianday(b.started_at_utc) + 0.00001
                   AND julianday(b.started_at_utc) + b.elapsed_seconds / 86400.0
                         > julianday(a.started_at_utc) + 0.00001",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(overlaps, 0);
    }
}

impl Drop for Ledger {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.root).ok();
    }
}

fn entry_id(output: &str) -> String {
    let rest = &output[output.find('#').expect("output names an entry") + 1..];
    rest.split_whitespace().next().unwrap().to_string()
}

/// Civil time `minutes` before now in the default UTC-6 offset.
fn ago(minutes: i64) -> String {
    (Utc::now() - ChronoDuration::hours(6) - ChronoDuration::minutes(minutes))
        .format("%Y-%m-%dT%H:%M")
        .to_string()
}

fn lab(seconds: i64, description: &str) -> (String, String, i64) {
    ("Lab".to_string(), description.to_string(), seconds)
}

#[test]
fn add_edit_and_delete_round_trip_with_overnight_entry() {
    let ledger = Ledger::new("round-trip");
    let add = [
        "entry",
        "add",
        "lab",
        "--from",
        "2026-08-02T22:00",
        "--to",
        "2026-08-03T01:30",
        "--desc",
        "reporte",
    ];
    let mut preview = add.to_vec();
    preview.push("--dry-run");
    assert!(ledger.ok(&preview).contains("(03:30:00) Lab \"reporte\""));
    assert!(ledger.rows().is_empty(), "dry run must not write");

    let added = ledger.ok(&add);
    assert!(
        added.contains("2026-08-02 22:00:00 -> 2026-08-03 01:30:00"),
        "{added}"
    );
    let started: String = ledger
        .connection()
        .query_row(
            "SELECT started_at_utc FROM sessions WHERE category_id != 0",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(started, "2026-08-03T04:00:00.000Z");
    for day in ["2026-08-02", "2026-08-03"] {
        let listed = ledger.ok(&["entry", "list", "--from", day, "--to", day]);
        assert!(listed.contains("Lab \"reporte\""), "{listed}");
    }

    let edited = ledger.ok(&[
        "entry",
        "edit",
        &entry_id(&added),
        "--layer",
        "Studio",
        "--to",
        "2026-08-03T00:00",
    ]);
    assert_eq!(
        ledger.rows(),
        [("Studio".to_string(), "reporte".to_string(), 7200)]
    );
    ledger.ok(&["entry", "delete", &entry_id(&edited)]);
    assert!(ledger.rows().is_empty());
    ledger.refused(&["entry", "delete", &entry_id(&edited)], "not found");
    ledger.ok(&add);
    assert_eq!(ledger.rows(), [lab(12_600, "reporte")]);
    ledger.assert_no_overlap();
}

#[test]
fn duplicates_overlaps_and_invalid_input_are_refused() {
    let ledger = Ledger::new("refusals");
    let range =
        |from: &'static str, to: &'static str| ["entry", "add", "Lab", "--from", from, "--to", to];
    ledger.ok(&range("2026-08-02T09:00", "2026-08-02T11:00"));
    ledger.refused(&range("2026-08-02T09:00", "2026-08-02T11:00"), "Overlaps #");
    ledger.refused(&range("2026-08-02T08:00", "2026-08-02T12:00"), "Overlaps #");
    ledger.refused(&range("2026-08-02T10:00", "2026-08-02T10:01"), "Overlaps #");
    ledger.refused(&range("2026-08-02T15:00", "2026-08-02T14:00"), "before end");
    ledger.refused(&range("2099-01-01T08:00", "2099-01-01T09:00"), "future");
    ledger.refused(
        &[
            "entry",
            "add",
            "Cocina",
            "--from",
            "2026-08-02T15:00",
            "--to",
            "2026-08-02T16:00",
        ],
        "Layers: Lab, Studio",
    );
    ledger.ok(&range("2026-08-02T11:00", "2026-08-02T12:00"));
    assert_eq!(ledger.rows(), [lab(7200, ""), lab(3600, "")]);
}

#[test]
fn sub_minute_edges_are_trimmed_to_the_neighbour() {
    let ledger = Ledger::new("trim");
    ledger.ok(&[
        "entry",
        "add",
        "Lab",
        "--from",
        "2026-08-02T09:00",
        "--to",
        "2026-08-02T10:00:23",
    ]);
    let added = ledger.ok(&[
        "entry",
        "add",
        "Studio",
        "--from",
        "2026-08-02T10:00",
        "--to",
        "2026-08-02T11:00",
    ]);
    assert!(added.contains("10:00:23 -> 2026-08-02 11:00:00"), "{added}");
    ledger.assert_no_overlap();
}

#[test]
fn moved_entry_does_not_block_its_old_start() {
    let ledger = Ledger::new("identity");
    let add = [
        "entry",
        "add",
        "Lab",
        "--from",
        "2026-08-02T08:00",
        "--to",
        "2026-08-02T09:00",
    ];
    let id = entry_id(&ledger.ok(&add));
    ledger.ok(&[
        "entry",
        "edit",
        &id,
        "--from",
        "2026-08-02T10:00",
        "--to",
        "2026-08-02T11:00",
    ]);
    ledger.ok(&add);
    assert_eq!(ledger.rows().len(), 2);
}

#[test]
fn running_session_is_protected_and_survives_a_past_entry() {
    let ledger = Ledger::new("running");
    ledger.ok(&["start", "Studio", "--desc", "logo"]);
    ledger.backdate_active(30 * 60);
    ledger.refused(
        &["entry", "add", "Lab", "--from", &ago(60), "--to", &ago(10)],
        "Overlaps running Studio",
    );
    // Same layer, ending where the running session starts: stays its own entry.
    ledger.ok(&[
        "entry",
        "add",
        "Studio",
        "--from",
        &ago(90),
        "--to",
        &ago(30),
        "--desc",
        "afiche",
    ]);
    assert_eq!(ledger.rows()[0].1, "afiche");
    let listed = ledger.ok(&["entry", "list"]);
    assert!(listed.contains("Running: Studio \"logo\""), "{listed}");

    // Forgot to stop: stop, then shorten.
    ledger.ok(&["stop"]);
    let listed = ledger.ok(&["entry", "list"]);
    let id = entry_id(listed.lines().find(|line| line.contains("logo")).unwrap());
    ledger.ok(&["entry", "edit", &id, "--to", &ago(20)]);
    let seconds = ledger.rows()[1].2;
    assert!((500..=661).contains(&seconds), "{seconds}");
    ledger.assert_no_overlap();
}

#[test]
fn repeated_idle_corrections_keep_identity_bounded() {
    let ledger = Ledger::new("bounded");
    ledger.ok(&["start", "idle"]);
    ledger.backdate_active(40 * 60);
    for minutes in (4..=30).rev().step_by(2) {
        ledger.ok(&[
            "entry",
            "add",
            "Lab",
            "--from",
            &ago(minutes),
            "--to",
            &ago(minutes - 1),
        ]);
    }
    assert_eq!(ledger.rows().len(), 14);
    let longest: i64 = ledger
        .connection()
        .query_row(
            "SELECT max(length(stable_id)) FROM (
                SELECT stable_id FROM sessions UNION ALL SELECT stable_id FROM active_session)",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(longest < 100, "{longest}");
    ledger.assert_no_overlap();
}

#[test]
fn start_works_after_weeks_of_idle() {
    let ledger = Ledger::new("vacation");
    ledger.ok(&["start", "idle"]);
    ledger.backdate_active(20 * 24 * 60 * 60);
    ledger.ok(&["start", "Lab"]);
    ledger.backdate_active(8 * 24 * 60 * 60);
    ledger.refused(&["stop"], "--accept-clock-jump");
}

#[test]
fn configured_offset_applies_to_entry_input() {
    let ledger = Ledger::new("offset");
    fs::create_dir_all(ledger.root.join("config")).unwrap();
    fs::write(
        ledger.root.join("config/keymap.json"),
        r#"{"utc_offset_seconds": 7200}"#,
    )
    .unwrap();
    let listed = ledger.ok(&["entry", "list"]);
    assert!(listed.contains("UTC+02:00"), "{listed}");
    ledger.ok(&[
        "entry",
        "add",
        "Lab",
        "--from",
        "2026-08-02T09:00",
        "--to",
        "2026-08-02T10:00",
    ]);
    let started: DateTime<Utc> = ledger
        .connection()
        .query_row(
            "SELECT started_at_utc FROM sessions WHERE category_id != 0",
            [],
            |row| row.get::<_, String>(0),
        )
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(
        started.naive_utc(),
        NaiveDateTime::parse_from_str("2026-08-02T07:00", "%Y-%m-%dT%H:%M").unwrap()
    );
}

#[test]
fn entries_can_be_corrected_while_the_tui_is_open_and_it_reopens_cleanly() {
    let ledger = Ledger::new("live");
    // Headless correction inside the running idle span, then a first TUI open.
    ledger.ok(&["start", "idle"]);
    ledger.backdate_active(3 * 60 * 60);
    ledger.ok(&[
        "entry",
        "add",
        "Lab",
        "--from",
        &ago(170),
        "--to",
        &ago(150),
    ]);

    for round in 0..3 {
        let mut tui = pty::spawn(ledger.command()).unwrap();
        let socket = ledger.root.join("state/runtime.sock");
        for _ in 0..100 {
            if ledger.run(&["status"]).1.contains(" for ") && socket.exists() {
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
        let (from, to) = (ago(100 - round * 30), ago(90 - round * 30));
        let added = ledger.ok(&[
            "entry", "add", "Studio", "--from", &from, "--to", &to, "--desc", "vivo",
        ]);
        ledger.refused(
            &["entry", "add", "Lab", "--from", &from, "--to", &to],
            "Overlaps #",
        );
        let edited = ledger.ok(&["entry", "edit", &entry_id(&added), "--desc", "corregido"]);
        if round == 1 {
            ledger.ok(&["entry", "delete", &entry_id(&edited)]);
        }
        ledger.ok(&["start", "Lab"]);
        ledger.ok(&["stop"]);
        // Round 1 detaches, leaving a checkpoint the next headless entry retires.
        tui.write_all(if round == 1 { b"d" } else { b"q" }).unwrap();
        let output = tui.wait(Duration::from_secs(12)).unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.bytes)
        );
        assert_eq!(output.before, output.after, "terminal must be restored");
        if round == 1 {
            // Let the idle span grow so the entry splits it behind the checkpoint.
            ledger.backdate_active(20 * 60);
            ledger
                .connection()
                .execute(
                    "DELETE FROM sessions WHERE category_id = 0 OR started_at_utc > ?1",
                    [(Utc::now() - ChronoDuration::minutes(21)).to_rfc3339()],
                )
                .unwrap();
            ledger.ok(&["entry", "add", "Lab", "--from", &ago(15), "--to", &ago(10)]);
        }
    }
    // `start`/`stop` above may leave a one-second Lab row on a slow machine.
    let rows = ledger
        .rows()
        .into_iter()
        .filter(|row| row.2 >= 60)
        .collect::<Vec<_>>();
    let studio = || ("Studio".to_string(), "corregido".to_string(), 600);
    assert_eq!(rows, [lab(1200, ""), studio(), studio(), lab(300, "")]);
    ledger.assert_no_overlap();
    ledger.ok(&["sqlite-doctor"]);
}

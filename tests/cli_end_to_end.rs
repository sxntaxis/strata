//! Black-box CLI coverage for the paths that own a user's recorded time.
//!
//! Every test runs the real binary against a private `--profile` root. Reports over
//! completed history use fixed dates, so results do not depend on the current time,
//! the host timezone, or the platform.

use chrono::{DateTime, Duration as ChronoDuration, NaiveDateTime, SecondsFormat, Utc};
use rusqlite::{Connection, params};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::{Arc, Barrier},
    thread,
    time::{SystemTime, UNIX_EPOCH},
};

const LEGACY_PROFILE_ID: &str = "6f0c5a52-3f0e-4a38-9f63-0d7c3c1b9a10";

struct TestProfile {
    root: PathBuf,
}

impl TestProfile {
    fn new(name: &str) -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock should follow the Unix epoch")
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("strata-e2e-{name}-{}-{nonce}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        Self { root }
    }

    fn with_layers(name: &str, layers: &[&str]) -> Self {
        let profile = Self::new(name);
        for layer in layers {
            profile.ok(&["layer", "add", layer]);
        }
        profile
    }

    fn run_in_timezone(&self, timezone: Option<&str>, args: &[&str]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_strata"));
        command
            .arg("--profile")
            .arg(&self.root)
            .args(args)
            .env_remove("STRATA_PROFILE")
            .env_remove("STRATA_DATA_DIR");
        if let Some(timezone) = timezone {
            command.env("TZ", timezone);
        }
        command.output().expect("Strata should run")
    }

    fn run(&self, args: &[&str]) -> Output {
        self.run_in_timezone(None, args)
    }

    /// Runs a command that must succeed and returns its stdout.
    fn ok(&self, args: &[&str]) -> String {
        let output = self.run(args);
        assert!(
            output.status.success(),
            "{args:?} failed: {}",
            stderr(&output)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    /// Runs a command that must fail as an application error and returns its stderr.
    fn fails(&self, args: &[&str]) -> String {
        let output = self.run(args);
        let stderr = stderr(&output);
        assert_eq!(output.status.code(), Some(1), "{args:?}: {stderr}");
        assert!(stderr.starts_with("Error: "), "{args:?}: {stderr}");
        stderr
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    fn database_path(&self) -> PathBuf {
        self.path("data/strata.sqlite3")
    }

    fn database(&self) -> Connection {
        Connection::open(self.database_path()).unwrap()
    }

    fn count(&self, table: &str) -> i64 {
        self.database()
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap()
    }

    fn backdate_active(&self, seconds: i64) {
        let started = Utc::now() - ChronoDuration::seconds(seconds);
        let changed = self
            .database()
            .execute(
                "UPDATE active_session SET started_at_utc = ?1",
                [started.to_rfc3339_opts(SecondsFormat::Millis, true)],
            )
            .unwrap();
        assert_eq!(changed, 1);
    }

    fn insert_session(&self, session: &Recorded) {
        insert_session(&self.database(), session);
    }

    fn report(&self, from: &str, to: &str) -> String {
        self.ok(&["report", "--from", from, "--to", to, "--completed-only"])
    }

    fn export_json(&self) -> serde_json::Value {
        serde_json::from_str(&self.ok(&["export", "--format", "json", "--completed-only"])).unwrap()
    }
}

impl Drop for TestProfile {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.root).ok();
    }
}

struct Recorded {
    id: i64,
    layer: &'static str,
    description: &'static str,
    started: &'static str,
    ended: &'static str,
    operational_day: &'static str,
    utc_offset_seconds: i32,
    day_starts_at_minute: i32,
}

fn insert_session(connection: &Connection, session: &Recorded) {
    let elapsed = (session.ended.parse::<DateTime<Utc>>().unwrap()
        - session.started.parse::<DateTime<Utc>>().unwrap())
    .num_seconds();
    let inserted = connection
        .execute(
            "INSERT INTO sessions(
                 id, stable_id, category_id, description, started_at_utc, ended_at_utc,
                 operational_day, elapsed_seconds, source,
                 boundary_utc_offset_seconds, boundary_start_minutes)
             SELECT ?1, 'recorded-' || ?1, id, ?3, ?4, ?5, ?6, ?7, 'cli-runtime', ?8, ?9
             FROM categories WHERE name = ?2",
            params![
                session.id,
                session.layer,
                session.description,
                session.started,
                session.ended,
                session.operational_day,
                elapsed,
                session.utc_offset_seconds,
                session.day_starts_at_minute,
            ],
        )
        .unwrap();
    assert_eq!(inserted, 1, "layer {} should exist", session.layer);
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn text(path: &Path) -> &str {
    path.to_str().unwrap()
}

/// Reads the `HH:MM:SS` column of one report row as seconds.
fn report_seconds(report: &str, label: &str) -> Option<i64> {
    let row = report
        .lines()
        .find(|line| line.split_whitespace().next() == Some(label))?;
    Some(
        row.split_whitespace()
            .last()?
            .split(':')
            .fold(0, |total, part| total * 60 + part.parse::<i64>().unwrap()),
    )
}

fn ics_seconds(ics: &str) -> i64 {
    let total = |prefix: &str| -> i64 {
        ics.lines()
            .filter_map(|line| line.strip_prefix(prefix))
            .map(|value| {
                NaiveDateTime::parse_from_str(value, "%Y%m%dT%H%M%SZ")
                    .unwrap()
                    .and_utc()
                    .timestamp()
            })
            .sum()
    };
    total("DTEND:") - total("DTSTART:")
}

fn seed_history(profile: &TestProfile) {
    for session in [
        Recorded {
            id: 1,
            layer: "Work",
            description: "chapter; one, two",
            started: "2026-01-10T15:00:00.000Z",
            ended: "2026-01-10T17:30:00.000Z",
            operational_day: "2026-01-10",
            utc_offset_seconds: -21_600,
            day_starts_at_minute: 360,
        },
        Recorded {
            id: 2,
            layer: "Rest",
            description: "",
            started: "2026-01-11T18:00:00.000Z",
            ended: "2026-01-11T18:00:59.000Z",
            operational_day: "2026-01-11",
            utc_offset_seconds: -21_600,
            day_starts_at_minute: 360,
        },
        Recorded {
            id: 3,
            layer: "idle",
            description: "",
            started: "2026-01-11T18:00:59.000Z",
            ended: "2026-01-11T20:00:00.000Z",
            operational_day: "2026-01-11",
            utc_offset_seconds: -21_600,
            day_starts_at_minute: 360,
        },
    ] {
        profile.insert_session(&session);
    }
}

#[test]
fn starting_another_layer_records_the_running_one_without_a_gap() {
    let profile = TestProfile::with_layers("switch", &["Work", "Rest"]);
    profile.ok(&["start", "Work", "--desc", "draft"]);
    profile.backdate_active(5_400);

    profile.ok(&["start", "Rest"]);

    let (layer, description, ended, elapsed): (String, String, String, i64) = profile
        .database()
        .query_row(
            "SELECT c.name, s.description, s.ended_at_utc, s.elapsed_seconds
             FROM sessions s JOIN categories c ON c.id = s.category_id",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    assert_eq!((layer.as_str(), description.as_str()), ("Work", "draft"));
    assert!((5_400..6_000).contains(&elapsed), "elapsed {elapsed}");
    let next_start: String = profile
        .database()
        .query_row("SELECT started_at_utc FROM active_session", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(next_start, ended, "switching must not lose or invent time");
    assert!(
        profile
            .ok(&["status"])
            .starts_with("Status: active layer 'Rest' since ")
    );
}

#[test]
fn status_names_the_active_layer_and_tag_then_idle() {
    let profile = TestProfile::with_layers("status", &["Work"]);
    assert_eq!(profile.ok(&["status"]).trim(), "Status: no active session");

    profile.ok(&["start", "work", "--desc", "draft"]);
    assert!(
        profile
            .ok(&["status"])
            .starts_with("Status: active layer 'Work' tag 'draft' since ")
    );

    profile.backdate_active(3_661);
    let stopped = profile.ok(&["stop"]);
    assert!(
        stopped.starts_with("Stopped session. Elapsed time: 01:01:"),
        "{stopped}"
    );
    assert!(profile.ok(&["status"]).starts_with("Status: idle since "));
}

#[test]
fn rejected_commands_exit_nonzero_explain_and_change_nothing() {
    let profile = TestProfile::with_layers("rejected", &["Work"]);
    profile.ok(&["start", "Work", "--desc", "keep"]);
    let before = profile.ok(&["status"]);
    let missing = profile.path("missing/strata.sqlite3");
    let unwritable = profile.path("missing/export.json");
    let backup = profile.path("backup.sqlite3");

    for (args, expected) in [
        (vec!["start", "Nope"], "strata layer add \"Nope\""),
        (vec!["start", "  "], "Layer name cannot be empty"),
        (vec!["layer", "add", " "], "Layer name cannot be empty"),
        (vec!["layer", "add", "WORK"], "already exists"),
        (
            vec!["report", "--from", "2026-02-02", "--to", "2026-02-01"],
            "is later than",
        ),
        (
            vec!["export", "--format", "json", "--out", text(&unwritable)],
            "",
        ),
        (
            vec!["sqlite-doctor", "--database", text(&missing)],
            "missing",
        ),
        (
            vec![
                "sqlite-backup",
                "--database",
                text(&missing),
                "--out",
                text(&backup),
            ],
            "missing",
        ),
    ] {
        let message = profile.fails(&args);
        assert!(message.contains(expected), "{args:?}: {message}");
    }
    for args in [
        vec!["report", "--from", "2026-02-02"],
        vec!["report", "--from", "2026-02-30", "--to", "2026-03-01"],
        vec!["export"],
        vec!["start"],
    ] {
        assert_eq!(profile.run(&args).status.code(), Some(2), "{args:?}");
    }

    assert_eq!(profile.ok(&["status"]), before);
    assert_eq!(profile.count("sessions"), 0);
    assert_eq!(profile.count("categories"), 2);
    assert!(!missing.exists() && !unwritable.exists() && !backup.exists());

    profile.backdate_active(2);
    profile.ok(&["stop"]);
    assert!(profile.fails(&["stop"]).contains("already idle"));
    assert_eq!(profile.count("sessions"), 1);
}

#[test]
fn json_and_ics_exports_account_for_exactly_the_reported_time() {
    let profile = TestProfile::with_layers("totals", &["Work", "Rest"]);
    seed_history(&profile);

    let report = profile.report("2026-01-01", "2026-01-31");
    assert_eq!(report_seconds(&report, "Work"), Some(9_000));
    assert_eq!(report_seconds(&report, "Rest"), Some(59));
    assert_eq!(report_seconds(&report, "TOTAL"), Some(9_059));
    assert_eq!(report_seconds(&report, "idle"), None);

    let export = profile.export_json();
    let sessions = export["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 3);
    let tracked: i64 = sessions
        .iter()
        .filter(|session| session["category_id"] != 0)
        .map(|session| session["elapsed_seconds"].as_i64().unwrap())
        .sum();
    assert_eq!(tracked, 9_059);
    assert_eq!(sessions[0]["category_name"], "Work");
    assert_eq!(sessions[0]["description"], "chapter; one, two");
    assert_eq!(sessions[0]["started_at_utc"], "2026-01-10T15:00:00Z");
    assert_eq!(sessions[0]["ended_at_utc"], "2026-01-10T17:30:00Z");

    let ics = profile.ok(&["export", "--format", "ics", "--completed-only"]);
    assert_eq!(
        ics.matches("BEGIN:VEVENT").count(),
        2,
        "idle is not an event"
    );
    assert_eq!(ics_seconds(&ics), 9_059);
    assert!(ics.contains("DESCRIPTION:chapter\\; one\\, two\r\n"));
}

#[test]
fn unfinished_time_is_provisional_and_can_be_excluded() {
    let profile = TestProfile::with_layers("provisional", &["Work"]);
    profile.ok(&["start", "Work"]);
    profile.backdate_active(3_600);
    let window = ["report", "--from", "2000-01-01", "--to", "2999-12-31"];

    let live = profile.ok(&window);
    let live_seconds = report_seconds(&live, "Work").unwrap();
    assert!((3_600..4_200).contains(&live_seconds), "{live}");
    let completed = profile.report("2000-01-01", "2999-12-31");
    assert_eq!(report_seconds(&completed, "TOTAL"), Some(0));

    let export: serde_json::Value =
        serde_json::from_str(&profile.ok(&["export", "--format", "json"])).unwrap();
    assert_eq!(export["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(export["sessions"][0]["provisional"], true);
    assert!(
        profile
            .ok(&["export", "--format", "ics"])
            .contains("X-STRATA-PROVISIONAL:TRUE\r\n")
    );
    assert_eq!(profile.export_json()["sessions"], serde_json::json!([]));
    assert_eq!(profile.count("sessions"), 0, "reading must not finish time");
}

#[test]
fn sessions_crossing_a_day_boundary_are_split_without_losing_time_in_any_timezone() {
    let profile = TestProfile::with_layers("boundary", &["Work", "Night"]);
    // 05:00-07:00 at UTC-6 with the default 06:00 day start.
    profile.insert_session(&Recorded {
        id: 1,
        layer: "Work",
        description: "",
        started: "2026-01-10T11:00:00.000Z",
        ended: "2026-01-10T13:00:00.000Z",
        operational_day: "2026-01-10",
        utc_offset_seconds: -21_600,
        day_starts_at_minute: 360,
    });
    // Three real hours over midnight and the 2026-03-08 New York DST jump.
    profile.insert_session(&Recorded {
        id: 2,
        layer: "Night",
        description: "",
        started: "2026-03-08T04:30:00.000Z",
        ended: "2026-03-08T07:30:00.000Z",
        operational_day: "2026-03-08",
        utc_offset_seconds: -18_000,
        day_starts_at_minute: 0,
    });

    for timezone in [
        "UTC",
        "America/New_York",
        "America/Costa_Rica",
        "Asia/Kolkata",
        "Pacific/Apia",
    ] {
        for (from, to, layer, expected) in [
            ("2026-01-09", "2026-01-09", "Work", Some(3_600)),
            ("2026-01-10", "2026-01-10", "Work", Some(3_600)),
            ("2026-01-09", "2026-01-10", "Work", Some(7_200)),
            ("2026-01-11", "2026-01-11", "Work", None),
            ("2026-03-07", "2026-03-07", "Night", Some(1_800)),
            ("2026-03-08", "2026-03-08", "Night", Some(9_000)),
            ("2026-03-07", "2026-03-08", "Night", Some(10_800)),
        ] {
            let output = profile.run_in_timezone(
                Some(timezone),
                &["report", "--from", from, "--to", to, "--completed-only"],
            );
            assert!(output.status.success(), "{}", stderr(&output));
            let report = String::from_utf8(output.stdout).unwrap();
            assert_eq!(
                report_seconds(&report, layer),
                expected,
                "{timezone} {from}..{to}: {report}"
            );
        }
    }
}

#[test]
fn export_to_an_existing_file_keeps_the_previous_contents() {
    let profile = TestProfile::with_layers("export-file", &["Work"]);
    seed_history_for_work_only(&profile);
    let directory = profile.path("out");
    fs::create_dir_all(&directory).unwrap();
    let target = directory.join("hours.json");
    fs::write(&target, "previous contents").unwrap();

    profile.ok(&[
        "export",
        "--format",
        "json",
        "--completed-only",
        "--out",
        text(&target),
    ]);

    let written: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&target).unwrap()).unwrap();
    assert_eq!(written["sessions"], profile.export_json()["sessions"]);
    let preserved = fs::read_dir(directory.join("backups"))
        .unwrap()
        .map(|entry| fs::read_to_string(entry.unwrap().path()).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(preserved, ["previous contents"]);
}

fn seed_history_for_work_only(profile: &TestProfile) {
    profile.insert_session(&Recorded {
        id: 1,
        layer: "Work",
        description: "",
        started: "2026-01-10T15:00:00.000Z",
        ended: "2026-01-10T16:00:00.000Z",
        operational_day: "2026-01-10",
        utc_offset_seconds: -21_600,
        day_starts_at_minute: 360,
    });
}

#[test]
fn backup_brings_back_every_record_after_the_live_database_is_damaged() {
    let profile = TestProfile::with_layers("backup", &["Work", "Rest"]);
    seed_history(&profile);
    profile.ok(&["start", "Work", "--desc", "running"]);
    let status = profile.ok(&["status"]);
    let report = profile.report("2026-01-01", "2026-01-31");
    let sessions = profile.export_json()["sessions"].clone();
    let backup = profile.path("copy.sqlite3");
    profile.ok(&["sqlite-backup", "--out", text(&backup)]);
    let backup_bytes = fs::read(&backup).unwrap();

    let refused = profile.fails(&["sqlite-backup", "--out", text(&backup)]);
    assert!(refused.contains("already exists"), "{refused}");
    assert_eq!(fs::read(&backup).unwrap(), backup_bytes);

    profile
        .database()
        .execute_batch("DELETE FROM active_session; DELETE FROM sessions;")
        .unwrap();
    let refused = profile.fails(&["sqlite-restore", "--backup", text(&backup)]);
    assert!(refused.contains("already exists"), "{refused}");
    assert_eq!(profile.count("sessions"), 0, "refusal must not restore");

    profile.ok(&["sqlite-restore", "--backup", text(&backup), "--replace"]);

    assert_eq!(profile.ok(&["status"]), status);
    assert_eq!(profile.report("2026-01-01", "2026-01-31"), report);
    assert_eq!(profile.export_json()["sessions"], sessions);
    let replaced = Connection::open(profile.path("data/strata.sqlite3.restore-previous")).unwrap();
    let replaced_sessions: i64 = replaced
        .query_row("SELECT count(*) FROM sessions", [], |row| row.get(0))
        .unwrap();
    assert_eq!(replaced_sessions, 0, "the replaced database is kept aside");
    profile.backdate_active(2);
    profile.ok(&["stop"]);
    assert_eq!(profile.count("sessions"), 4);
}

#[test]
fn portable_bundle_moves_all_history_into_a_new_profile() {
    let source = TestProfile::with_layers("bundle-source", &["Work", "Rest"]);
    seed_history(&source);
    let bundle = source.path("bundle");
    source.ok(&["sqlite-export", "--out", text(&bundle)]);
    let manifest = fs::read(bundle.join("manifest.json")).unwrap();
    let refused = source.fails(&["sqlite-export", "--out", text(&bundle)]);
    assert!(refused.contains("already exists"), "{refused}");
    assert_eq!(fs::read(bundle.join("manifest.json")).unwrap(), manifest);

    let target = TestProfile::new("bundle-target");
    target.ok(&["sqlite-import", "--bundle", text(&bundle), "--dry-run"]);
    assert!(!target.database_path().exists(), "dry run must not publish");
    target.ok(&["sqlite-import", "--bundle", text(&bundle)]);

    assert_eq!(
        target.export_json()["sessions"],
        source.export_json()["sessions"]
    );
    assert_eq!(
        target.report("2026-01-01", "2026-01-31"),
        source.report("2026-01-01", "2026-01-31")
    );
    target.ok(&["start", "Work"]);

    let refused = target.fails(&["sqlite-import", "--bundle", text(&bundle)]);
    assert!(refused.contains("already exists"), "{refused}");
    assert_eq!(target.count("active_session"), 1);
}

#[test]
fn doctor_exits_nonzero_for_a_database_with_orphaned_time() {
    let profile = TestProfile::with_layers("doctor", &["Work"]);
    seed_history_for_work_only(&profile);
    assert!(profile.ok(&["sqlite-doctor"]).contains("Status: healthy"));

    profile
        .database()
        .execute_batch("PRAGMA foreign_keys = OFF; DELETE FROM categories WHERE name = 'Work';")
        .unwrap();

    let output = profile.run(&["sqlite-doctor"]);
    assert_eq!(output.status.code(), Some(1));
    let findings = String::from_utf8(output.stdout.clone()).unwrap();
    assert!(findings.contains("Status: unhealthy"), "{findings}");
    assert!(findings.contains("[FAIL] foreign-key-check"), "{findings}");
    assert!(stderr(&output).contains("unhealthy database"));

    let backup = profile.path("copy.sqlite3");
    profile.fails(&["sqlite-backup", "--out", text(&backup)]);
    assert!(!backup.exists(), "an unhealthy database is not a backup");
}

#[test]
fn unreadable_database_is_reported_and_never_replaced() {
    let profile = TestProfile::new("garbage");
    profile.ok(&["profile"]);
    let garbage = b"this is not a database ".repeat(400);
    fs::write(profile.database_path(), &garbage).unwrap();

    for args in [
        vec!["status"],
        vec!["start", "idle"],
        vec!["stop"],
        vec!["report"],
        vec!["export", "--format", "json"],
        vec!["sqlite-doctor"],
    ] {
        let message = profile.fails(&args);
        assert!(message.contains("not a database"), "{args:?}: {message}");
        assert_eq!(fs::read(profile.database_path()).unwrap(), garbage);
    }
}

#[test]
fn v0_8_0_profile_keeps_its_history_and_running_session_after_upgrade() {
    let profile = TestProfile::new("upgrade");
    fs::create_dir_all(profile.path("data")).unwrap();
    fs::write(
        profile.path("profile.json"),
        format!(r#"{{"schema_version":1,"profile_id":"{LEGACY_PROFILE_ID}"}}"#),
    )
    .unwrap();
    {
        let legacy = profile.database();
        legacy
            .execute_batch(include_str!("fixtures/schema_v1.sql"))
            .unwrap();
        legacy
            .execute(
                "INSERT INTO database_metadata(key, value) VALUES ('profile_id', ?1)",
                [LEGACY_PROFILE_ID],
            )
            .unwrap();
        legacy
            .execute_batch(
                "INSERT INTO categories(id, name, color_index, balance_effect, archived_at_utc, sort_order)
                 VALUES (1, 'Work', 6, 1, NULL, 1),
                        (2, 'Retired', 3, -1, '2026-01-12T00:00:00Z', 2);
                 INSERT INTO category_tags(category_id, ordinal, tag) VALUES (1, 0, 'deep');
                 INSERT INTO active_session(singleton, stable_id, category_id, description, started_at_utc)
                 VALUES (1, 'legacy-active', 1, 'deep', '2026-01-12T15:00:00.000Z');",
            )
            .unwrap();
        for (id, layer) in [(1, "Work"), (2, "Retired")] {
            insert_session(
                &legacy,
                &Recorded {
                    id,
                    layer,
                    description: "legacy",
                    started: "2026-01-10T15:00:00.000Z",
                    ended: "2026-01-10T16:00:00.000Z",
                    operational_day: "2026-01-10",
                    utc_offset_seconds: -21_600,
                    day_starts_at_minute: 360,
                },
            );
        }
    }

    assert_eq!(
        profile.ok(&["status"]).trim(),
        "Status: active layer 'Work' tag 'deep' since 2026-01-12 15:00:00 UTC"
    );
    let report = profile.report("2026-01-10", "2026-01-10");
    assert_eq!(report_seconds(&report, "Work"), Some(3_600));
    assert_eq!(report_seconds(&report, "Retired"), Some(3_600));
    assert!(
        profile
            .ok(&["sqlite-doctor"])
            .contains("Sessions: 2\nElapsed seconds: 7200\n")
    );

    profile.backdate_active(60);
    profile.ok(&["stop"]);
    assert_eq!(profile.count("sessions"), 3);
    assert_eq!(profile.report("2026-01-10", "2026-01-10"), report);
}

fn race(profile: &TestProfile, commands: Vec<Vec<String>>) -> Vec<Output> {
    let barrier = Arc::new(Barrier::new(commands.len()));
    thread::scope(|scope| {
        commands
            .into_iter()
            .map(|args| {
                let barrier = Arc::clone(&barrier);
                scope.spawn(move || {
                    barrier.wait();
                    profile.run(&args.iter().map(String::as_str).collect::<Vec<_>>())
                })
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|worker| worker.join().unwrap())
            .collect()
    })
}

#[test]
fn racing_stops_record_the_session_exactly_once() {
    let profile = TestProfile::with_layers("race-stop", &["Work"]);
    profile.ok(&["start", "Work"]);
    profile.backdate_active(3_600);

    let outputs = race(&profile, vec![vec!["stop".to_string()]; 8]);

    let winners = outputs
        .iter()
        .filter(|output| output.status.success())
        .count();
    let errors = outputs.iter().map(stderr).collect::<Vec<_>>();
    assert_eq!(winners, 1, "{errors:?}");
    let (rows, elapsed): (i64, i64) = profile
        .database()
        .query_row(
            "SELECT count(*), sum(elapsed_seconds) FROM sessions",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(rows, 1);
    assert!((3_600..4_200).contains(&elapsed), "elapsed {elapsed}");
    assert!(profile.ok(&["status"]).starts_with("Status: idle since "));
}

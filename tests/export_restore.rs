//! Exports and backups must never cost the owner a file or a ledger.

use rusqlite::Connection;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

struct Computer {
    root: PathBuf,
}

impl Computer {
    fn new(name: &str) -> Self {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("strata-{name}-{}-{nonce}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        Self { root }
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_strata"))
            .arg("--profile")
            .arg(&self.root)
            .args(args)
            .env_remove("STRATA_PROFILE")
            .env_remove("STRATA_DATA_DIR")
            .output()
            .expect("Strata should run")
    }

    fn ok(&self, args: &[&str]) -> String {
        let output = self.run(args);
        assert!(output.status.success(), "{args:?}: {}", text(&output));
        text(&output)
    }

    fn database(&self) -> PathBuf {
        self.root.join("data/strata.sqlite3")
    }
}

impl Drop for Computer {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn arg(path: &Path) -> &str {
    path.to_str().unwrap()
}

#[test]
fn exporting_again_keeps_every_other_file() {
    let computer = Computer::new("export-keeps");
    let folder = computer.root.join("reports");
    let backups = folder.join("backups");
    fs::create_dir_all(&backups).unwrap();
    let mine = |index: usize| backups.join(format!("hours-2025-{index}.csv"));
    for index in 0..12 {
        fs::write(mine(index), "mine").unwrap();
    }
    let out = folder.join("hours.json");
    for _ in 0..12 {
        computer.ok(&["export", "--format", "json", "--out", arg(&out)]);
    }
    for index in 0..12 {
        assert!(
            mine(index).exists(),
            "export deleted hours-2025-{index}.csv"
        );
    }
    let copies = fs::read_dir(&backups).unwrap().count() - 12;
    assert_eq!(copies, 10, "Strata's own copies stay bounded");
}

#[test]
fn exporting_never_replaces_a_database() {
    let computer = Computer::new("export-refuses");
    computer.ok(&["layer", "add", "Work"]);
    let database = computer.database();
    let backup = computer.root.join("copy.db");
    computer.ok(&["sqlite-backup", "--out", arg(&backup)]);
    for target in [&database, &backup] {
        let before = fs::read(target).unwrap();
        let output = computer.run(&["export", "--format", "json", "--out", arg(target)]);
        assert!(!output.status.success(), "{}", text(&output));
        assert!(text(&output).contains("database"), "{}", text(&output));
        assert_eq!(fs::read(target).unwrap(), before);
    }
}

#[test]
fn a_backup_restored_on_another_computer_is_usable() {
    let old = Computer::new("restore-old");
    old.ok(&["layer", "add", "Work"]);
    old.ok(&["start", "Work"]);
    // A backup taken while the TUI is open carries its checkpoint, which names the profile too.
    Connection::open(old.database())
        .unwrap()
        .execute(
            "INSERT INTO runtime_checkpoint (
                singleton, status, detached_at_utc, simulation_time_utc,
                active_session_stable_id, payload_json
             ) SELECT 1, 'pending', started_at_utc, started_at_utc, stable_id,
                json_object('profile_id',
                    (SELECT value FROM database_metadata WHERE key = 'profile_id'))
             FROM active_session",
            [],
        )
        .unwrap();
    let backup = old.root.join("backup.db");
    old.ok(&["sqlite-backup", "--out", arg(&backup)]);

    let fresh = Computer::new("restore-fresh");
    fresh.ok(&["sqlite-restore", "--backup", arg(&backup)]);
    assert!(fresh.ok(&["status"]).contains("Work"));
    let (owner, checkpoint_owner): (String, String) = Connection::open(fresh.database())
        .unwrap()
        .query_row(
            "SELECT value, (SELECT json_extract(payload_json, '$.profile_id')
                            FROM runtime_checkpoint)
             FROM database_metadata WHERE key = 'profile_id'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(owner, checkpoint_owner);
    fresh.ok(&["stop"]);

    let used = Computer::new("restore-used");
    used.ok(&["layer", "add", "Other"]);
    used.ok(&["sqlite-restore", "--backup", arg(&backup), "--replace"]);
    assert!(used.ok(&["status"]).contains("Work"));
}

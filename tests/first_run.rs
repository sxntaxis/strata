//! What someone meets on a new computer, in any language and time zone.
#![cfg(unix)]

use rusqlite::Connection;
use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
};

struct Profile {
    root: PathBuf,
}

impl Profile {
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

    /// Runs Strata where the clock is 3 h 30 min behind UTC (POSIX counts west as positive).
    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_strata"))
            .arg("--profile")
            .arg(&self.root)
            .args(args)
            .env("TZ", "NST3:30")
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

    fn database(&self) -> Connection {
        Connection::open(self.root.join("data/strata.sqlite3")).unwrap()
    }

    fn configured_offset(&self) -> Option<i64> {
        let content = fs::read_to_string(self.root.join("config/keymap.json")).ok()?;
        serde_json::from_str::<serde_json::Value>(&content).unwrap()["utc_offset_seconds"].as_i64()
    }
}

impl Drop for Profile {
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

#[test]
fn layer_names_ignore_case_in_every_alphabet() {
    let profile = Profile::new("unicode-names");
    profile.ok(&["layer", "add", "Diseño"]);
    let duplicate = profile.run(&["layer", "add", "DISEÑO"]);
    assert!(!duplicate.status.success(), "{}", text(&duplicate));
    assert!(text(&duplicate).contains("already exists"));
    assert!(profile.ok(&["start", "DISEÑO"]).contains("Diseño"));
}

#[test]
fn an_exact_name_wins_over_one_that_differs_in_case() {
    let profile = Profile::new("exact-name");
    profile.ok(&["layer", "add", "Diseño"]);
    // Earlier versions allowed the second name.
    profile
        .database()
        .execute(
            "INSERT INTO categories(name, description, color_index, balance_effect, sort_order)
             VALUES ('DISEÑO', '', 0, 1, 2)",
            [],
        )
        .unwrap();
    assert!(profile.ok(&["start", "DISEÑO"]).contains("DISEÑO"));
}

#[test]
fn a_new_profile_uses_the_time_zone_of_the_computer() {
    let profile = Profile::new("new-offset");
    profile.ok(&["layer", "add", "Work"]);
    assert_eq!(profile.configured_offset(), Some(-(3 * 3_600 + 30 * 60)));
}

#[test]
fn an_existing_profile_keeps_the_time_zone_it_has_been_using() {
    let profile = Profile::new("old-offset");
    profile.ok(&["layer", "add", "Work"]);
    fs::remove_file(profile.root.join("config/keymap.json")).ok();
    profile.ok(&["status"]);
    assert_eq!(profile.configured_offset(), None);
}

#[test]
fn a_configured_time_zone_is_never_replaced() {
    let profile = Profile::new("chosen-offset");
    fs::create_dir_all(profile.root.join("config")).unwrap();
    let chosen = r#"{"utc_offset_seconds":7200}"#;
    fs::write(profile.root.join("config/keymap.json"), chosen).unwrap();
    profile.ok(&["layer", "add", "Work"]);
    assert_eq!(profile.configured_offset(), Some(7_200));
}

#[test]
fn time_in_a_layer_added_from_the_cli_counts_in_the_balance() {
    let profile = Profile::new("cli-balance");
    profile.ok(&["layer", "add", "Work"]);
    let effect: i64 = profile
        .database()
        .query_row(
            "SELECT balance_effect FROM categories WHERE name = 'Work'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(effect, 1);
}

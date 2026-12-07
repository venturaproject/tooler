mod common;

use common::{tooler, tooler_in};

#[test]
fn records_operational_invocations_and_filters_failures_without_storing_arguments() {
    let (mut cmd, dir) = tooler();
    std::fs::write(
        dir.path().join("monitor.yml"),
        "name: Test\nchecks:\n  - id: api\n    url: https://example.test/health\n",
    )
    .unwrap();

    cmd.args(["monitor", "run", "monitor.yml", "--dry"])
        .assert()
        .success();
    std::fs::write(
        dir.path().join("playbook.yml"),
        "name: Example\ntasks:\n  - name: notice\n    debug: hello\n",
    )
    .unwrap();
    tooler_in(dir.path())
        .args(["play", "playbook.yml", "--dry"])
        .assert()
        .success();
    tooler_in(dir.path())
        .args(["check", "port", "127.0.0.1", "1"])
        .assert()
        .failure();

    let out = tooler_in(dir.path())
        .args(["--output", "json", "history", "--limit", "10"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let value: serde_json::Value = serde_json::from_slice(&out).unwrap();
    let runs = value["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 3);
    assert_eq!(runs[0]["command"], "check");
    assert_eq!(runs[0]["outcome"], "failed");
    assert_eq!(runs[1]["command"], "play");
    assert_eq!(runs[1]["playbook"], "playbook.yml");
    assert_eq!(runs[2]["command"], "monitor");
    assert_eq!(runs[2]["outcome"], "success");
    assert!(runs.iter().all(|run| run.get("args").is_none()));
    assert!(runs.iter().all(|run| run.get("project_path").is_none()));

    let failed = tooler_in(dir.path())
        .args(["--output", "json", "history", "--failed"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let failed: serde_json::Value = serde_json::from_slice(&failed).unwrap();
    assert_eq!(failed["runs"].as_array().unwrap().len(), 1);

    let scoped = tooler_in(dir.path())
        .args(["--output", "json", "history", "--playbook", "playbook.yml"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let scoped: serde_json::Value = serde_json::from_slice(&scoped).unwrap();
    assert_eq!(scoped["runs"].as_array().unwrap().len(), 1);
}

#[test]
fn reads_legacy_history_read_only_and_migrates_when_recording_next_run() {
    let (_cmd, dir) = tooler();
    let tooler_home = dir.path().join(".tooler");
    std::fs::create_dir_all(&tooler_home).unwrap();
    let db = rusqlite::Connection::open(tooler_home.join("history.sqlite3")).unwrap();
    db.execute_batch(
        "CREATE TABLE runs (
            id INTEGER PRIMARY KEY,
            started_at TEXT NOT NULL,
            command TEXT NOT NULL,
            outcome TEXT NOT NULL CHECK (outcome IN ('success', 'failed')),
            duration_ms INTEGER NOT NULL
         );
         INSERT INTO runs (started_at, command, outcome, duration_ms)
         VALUES ('2026-01-01T00:00:00Z', 'play', 'success', 12);
         PRAGMA user_version = 1;",
    )
    .unwrap();
    drop(db);

    let legacy = tooler_in(dir.path())
        .args(["--output", "json", "history"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let legacy: serde_json::Value = serde_json::from_slice(&legacy).unwrap();
    assert_eq!(legacy["runs"][0]["command"], "play");
    assert!(legacy["runs"][0].get("playbook").is_none());

    tooler_in(dir.path())
        .args(["check", "port", "127.0.0.1", "1"])
        .assert()
        .failure();
    let db = rusqlite::Connection::open(tooler_home.join("history.sqlite3")).unwrap();
    let version: i64 = db
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(version, 2);
}

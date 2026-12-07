use anyhow::{Context, Result};
use rusqlite::{Connection, OpenFlags, params};
use serde::Serialize;
use std::{fs, path::PathBuf, sync::Arc, time::Duration};

fn database_path() -> PathBuf {
    crate::config::tooler_dir().join("history.sqlite3")
}

fn open() -> Result<Connection> {
    let path = database_path();
    fs::create_dir_all(path.parent().expect("history database parent"))?;
    let connection = Connection::open(&path)
        .with_context(|| format!("opening history database {}", path.display()))?;
    connection.busy_timeout(Duration::from_secs(5))?;
    let schema_version: i64 = connection.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if schema_version > 2 {
        anyhow::bail!(
            "history database schema version {schema_version} is newer than this tooler supports"
        );
    }
    connection.execute_batch(
        "PRAGMA journal_mode = WAL;
         CREATE TABLE IF NOT EXISTS runs (
             id INTEGER PRIMARY KEY,
             started_at TEXT NOT NULL,
             command TEXT NOT NULL,
             outcome TEXT NOT NULL CHECK (outcome IN ('success', 'failed')),
              duration_ms INTEGER NOT NULL,
              playbook TEXT
         );
         CREATE INDEX IF NOT EXISTS runs_started_at_idx ON runs(started_at DESC);",
    )?;
    match schema_version {
        0 => connection.pragma_update(None, "user_version", 2)?,
        1 => {
            connection.execute("ALTER TABLE runs ADD COLUMN playbook TEXT", [])?;
            connection.pragma_update(None, "user_version", 2)?;
        }
        _ => {}
    }
    set_private_permissions(&path)?;
    Ok(connection)
}

#[cfg(unix)]
fn set_private_permissions(path: &std::path::Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(())
}

#[cfg(not(unix))]
fn set_private_permissions(_path: &std::path::Path) -> Result<()> {
    Ok(())
}

pub fn record(
    command: &str,
    success: bool,
    duration: Duration,
    playbook: Option<&str>,
) -> Result<()> {
    let connection = open()?;
    connection.execute(
        "INSERT INTO runs (started_at, command, outcome, duration_ms, playbook)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            chrono::Utc::now().to_rfc3339(),
            command,
            if success { "success" } else { "failed" },
            duration.as_millis().min(i64::MAX as u128) as i64,
            playbook,
        ],
    )?;
    connection.execute(
        "DELETE FROM runs WHERE id NOT IN (SELECT id FROM runs ORDER BY id DESC LIMIT 10000)",
        [],
    )?;
    Ok(())
}

pub struct HistoryArgs {
    pub limit: u32,
    pub command: Option<String>,
    pub failed: bool,
    pub playbook: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct RunRecord {
    pub id: i64,
    pub started_at: String,
    pub command: String,
    pub outcome: String,
    pub duration_ms: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub playbook: Option<String>,
}

#[derive(Clone, Debug)]
pub struct ListHistoryQuery {
    pub limit: u32,
    pub command: Option<String>,
    pub failed: bool,
    pub playbook: Option<String>,
}

pub trait HistoryReadRepository: Send + Sync {
    fn list_runs(&self, query: &ListHistoryQuery) -> Result<Vec<RunRecord>>;
}

#[derive(Default)]
pub struct SqliteHistoryReadRepository;

impl HistoryReadRepository for SqliteHistoryReadRepository {
    fn list_runs(&self, query: &ListHistoryQuery) -> Result<Vec<RunRecord>> {
        let path = database_path();
        if !path.exists() {
            return Ok(Vec::new());
        }
        let connection = Connection::open_with_flags(
            &path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .with_context(|| format!("opening history database {} read-only", path.display()))?;
        let schema_version: i64 =
            connection.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if schema_version > 2 {
            anyhow::bail!(
                "history database schema version {schema_version} is newer than this tooler supports"
            );
        }
        let sql = if schema_version < 2 {
            "SELECT id, started_at, command, outcome, duration_ms, NULL FROM runs
             WHERE (?1 IS NULL OR command = ?1)
               AND (?2 = 0 OR outcome = 'failed')
             ORDER BY id DESC LIMIT ?3"
        } else {
            "SELECT id, started_at, command, outcome, duration_ms, playbook FROM runs
             WHERE (?1 IS NULL OR command = ?1)
               AND (?2 = 0 OR outcome = 'failed')
               AND (?3 IS NULL OR playbook = ?3)
             ORDER BY id DESC LIMIT ?4"
        };
        let mut statement = connection.prepare(sql)?;
        let runs = if schema_version < 2 {
            statement
                .query_map(params![query.command, query.failed, query.limit], |row| {
                    Ok(RunRecord {
                        id: row.get(0)?,
                        started_at: row.get(1)?,
                        command: row.get(2)?,
                        outcome: row.get(3)?,
                        duration_ms: row.get(4)?,
                        playbook: row.get(5)?,
                    })
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?
        } else {
            statement
                .query_map(
                    params![query.command, query.failed, query.playbook, query.limit],
                    |row| {
                        Ok(RunRecord {
                            id: row.get(0)?,
                            started_at: row.get(1)?,
                            command: row.get(2)?,
                            outcome: row.get(3)?,
                            duration_ms: row.get(4)?,
                            playbook: row.get(5)?,
                        })
                    },
                )?
                .collect::<std::result::Result<Vec<_>, _>>()?
        };
        Ok(runs)
    }
}

pub struct ListHistoryHandler {
    repository: Arc<dyn HistoryReadRepository>,
}

impl ListHistoryHandler {
    pub fn new(repository: Arc<dyn HistoryReadRepository>) -> Self {
        Self { repository }
    }

    pub fn handle(&self, query: ListHistoryQuery) -> Result<Vec<RunRecord>> {
        self.repository.list_runs(&query)
    }
}

pub fn list(args: HistoryArgs, ctx: &crate::context::Context) -> Result<()> {
    let handler = ListHistoryHandler::new(Arc::new(SqliteHistoryReadRepository));
    let runs = handler.handle(ListHistoryQuery {
        limit: args.limit,
        command: args.command,
        failed: args.failed,
        playbook: args.playbook,
    })?;
    if ctx.output == crate::output::OutputFormat::Json {
        println!("{}", serde_json::json!({"runs": runs}));
    } else if runs.is_empty() {
        println!("No command history yet.");
    } else {
        println!(
            "{:>5}  {:25} {:10} {:24} {:9} {:>10}",
            "ID", "STARTED", "COMMAND", "PLAYBOOK", "OUTCOME", "DURATION"
        );
        for run in runs {
            println!(
                "{:>5}  {:25} {:10} {:24} {:9} {:>7}ms",
                run.id,
                run.started_at,
                run.command,
                run.playbook.as_deref().unwrap_or("-"),
                run.outcome,
                run.duration_ms,
            );
        }
    }
    Ok(())
}

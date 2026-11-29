use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, OnceLock};

use duckdb::Connection;
use modular_agent_core::{Error, Module, Result};

use crate::io_err;

static MEMORY: &str = ":memory:";

static DB_MAP: OnceLock<Mutex<BTreeMap<String, Connection>>> = OnceLock::new();

fn databases() -> Result<MutexGuard<'static, BTreeMap<String, Connection>>> {
    DB_MAP
        .get_or_init(|| Mutex::new(BTreeMap::new()))
        .lock()
        .map_err(|_| Error::IoError("DuckDB connection cache lock poisoned".to_string()))
}

/// The cache key for a `db` config: `:memory:` for an empty one, otherwise the
/// absolute path, so that two spellings of one file share a database. DuckDB
/// refuses to open a file that the process already has open.
fn database_key(db: &str) -> String {
    let db = db.trim();
    if db.is_empty() || db == MEMORY {
        return MEMORY.to_string();
    }
    std::path::absolute(db)
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|_| db.to_string())
}

/// Returns a new connection to the database named by `db`, opening the
/// database on first use. The cache keeps one connection per database alive so
/// that the database (the in-memory one above all) outlives each call; callers
/// get a connection of their own and so never wait on each other's queries.
fn connect(db: &str) -> Result<Connection> {
    let key = database_key(db);
    let mut databases = databases()?;
    if let Some(conn) = databases.get(&key) {
        return conn.try_clone().map_err(|e| io_err("connection", e));
    }

    let conn = if key == MEMORY {
        Connection::open_in_memory()
    } else {
        Connection::open(&key)
    }
    .map_err(|e| io_err("open", e))?;
    let clone = conn.try_clone().map_err(|e| io_err("connection", e))?;
    databases.insert(key, conn);
    Ok(clone)
}

/// Runs `work` against the database named by `db` on the blocking thread pool:
/// every DuckDB call, opening a file included, blocks its thread.
pub(crate) async fn with_connection<M, T, F>(module: &M, db: String, work: F) -> Result<T>
where
    M: Module,
    T: Send + 'static,
    F: FnOnce(&Connection) -> Result<T> + Send + 'static,
{
    module
        .runtime()?
        .spawn_blocking(move || work(&connect(&db)?))
        .await
        .map_err(|e| io_err("task", e))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_db_is_the_in_memory_database() {
        assert_eq!(database_key(""), MEMORY);
        assert_eq!(database_key("  "), MEMORY);
        assert_eq!(database_key(":memory:"), MEMORY);
    }

    #[test]
    fn two_spellings_of_a_file_share_a_key() {
        assert_eq!(database_key("data.duckdb"), database_key("./data.duckdb"));
        assert!(std::path::Path::new(&database_key("data.duckdb")).is_absolute());
    }

    #[test]
    fn connections_to_the_in_memory_database_share_its_tables() {
        connect("")
            .unwrap()
            .execute_batch("CREATE TABLE shared_between_connections (a INTEGER)")
            .unwrap();
        let count: i64 = connect(":memory:")
            .unwrap()
            .query_row(
                "SELECT count(*) FROM shared_between_connections",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 0);
    }
}

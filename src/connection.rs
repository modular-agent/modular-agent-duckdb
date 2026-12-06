use std::sync::Mutex;
use std::time::Duration;

use duckdb::Connection;
use modular_agent_core::{Error, ModularAgent, Module, Resource, ResourceOptions, Result};
use tokio::runtime::Handle;

use crate::io_err;

static MEMORY: &str = ":memory:";

/// How long a database file stays open after its last user: a module takes
/// it for one run.
const DATABASE_IDLE: Duration = Duration::from_secs(60);

/// The key for a `db` config: `:memory:` for an empty one, otherwise the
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

/// The database named by `db`, shared by the modules that name it and opened
/// on first use. A file is closed once no module has used it for a while,
/// which lets another process open it; the in-memory database is kept until
/// shutdown, since closing it would lose what it holds.
///
/// The connection held here only keeps the database open. Callers clone it
/// for a connection of their own and so never wait on each other's queries.
async fn database(
    ma: &ModularAgent,
    blocking: &Handle,
    db: &str,
) -> Result<Resource<Mutex<Connection>>> {
    let key = database_key(db);
    let idle = if key == MEMORY {
        Duration::MAX
    } else {
        DATABASE_IDLE
    };
    ma.resource_with(
        key.clone(),
        ResourceOptions::new().idle(idle),
        || async move {
            blocking
                .spawn_blocking(move || {
                    if key == MEMORY {
                        Connection::open_in_memory()
                    } else {
                        Connection::open(&key)
                    }
                    .map(Mutex::new)
                    .map_err(|e| io_err("open", e))
                })
                .await
                .map_err(|e| io_err("task", e))?
        },
    )
    .await
}

/// A connection of the caller's own to `database`.
fn connect(database: &Mutex<Connection>) -> Result<Connection> {
    database
        .lock()
        .map_err(|_| Error::IoError("DuckDB connection lock poisoned".to_string()))?
        .try_clone()
        .map_err(|e| io_err("connection", e))
}

/// Runs `work` against the database named by `db` on the blocking thread pool:
/// every DuckDB call, opening a file included, blocks its thread.
pub(crate) async fn with_connection<M, T, F>(module: &M, db: String, work: F) -> Result<T>
where
    M: Module,
    T: Send + 'static,
    F: FnOnce(&Connection) -> Result<T> + Send + 'static,
{
    let blocking = module.runtime()?.handle();
    let database = database(module.ma(), blocking, &db).await?;
    blocking
        .spawn_blocking(move || work(&connect(&database)?))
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

    #[tokio::test]
    async fn connections_to_the_in_memory_database_share_its_tables() {
        let ma = ModularAgent::new();
        let blocking = Handle::current();

        // Let go between the two, as two runs of a module do.
        let first = database(&ma, &blocking, "").await.unwrap();
        connect(&first)
            .unwrap()
            .execute_batch("CREATE TABLE shared_between_connections (a INTEGER)")
            .unwrap();
        drop(first);

        let second = database(&ma, &blocking, ":memory:").await.unwrap();
        let count: i64 = connect(&second)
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

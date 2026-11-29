use duckdb::arrow::datatypes::DataType;
use duckdb::types::Value as DuckValue;
use duckdb::{Connection, params_from_iter};
use modular_agent_core::{Result, Value};

use crate::io_err;
use crate::value::{from_duckdb, from_duckdb_instant};

/// A query result. As a `Value` it is `{headers: [...], rows: [[...], ...]}`,
/// the table shape the SQLx modules use, so their Rows / Row / Select /
/// Display Table modules accept it.
#[derive(Debug, PartialEq)]
pub(crate) struct Table {
    pub(crate) headers: Vec<String>,
    pub(crate) rows: Vec<Vec<Value>>,
}

impl Table {
    pub(crate) fn into_value(self) -> Value {
        let headers = self.headers.into_iter().map(Value::string).collect();
        let rows = self
            .rows
            .into_iter()
            .map(|row| Value::array(row.into_iter().collect()))
            .collect();
        Value::object(
            [
                ("headers".to_string(), Value::array(headers)),
                ("rows".to_string(), Value::array(rows)),
            ]
            .into_iter()
            .collect(),
        )
    }
}

/// Runs `sql` and collects its result. A script of several statements runs
/// them all and yields the result of the last one; `params` bind to that last
/// statement.
pub(crate) fn query(conn: &Connection, sql: &str, params: &[DuckValue]) -> Result<Table> {
    let mut stmt = conn.prepare(sql).map_err(|e| io_err("query", e))?;
    let mut rows = stmt
        .query(params_from_iter(params))
        .map_err(|e| io_err("query", e))?;

    // The result's column names and types exist only once the statement has run.
    let (headers, instants): (Vec<String>, Vec<bool>) = rows
        .as_ref()
        .map(|stmt| {
            stmt.schema()
                .fields()
                .iter()
                .map(|field| {
                    let instant = matches!(field.data_type(), DataType::Timestamp(_, Some(_)));
                    (field.name().clone(), instant)
                })
                .unzip()
        })
        .unwrap_or_default();

    let mut table = Table {
        headers,
        rows: Vec::new(),
    };
    while let Some(row) = rows.next().map_err(|e| io_err("query", e))? {
        let mut cells = Vec::with_capacity(instants.len());
        for (index, &instant) in instants.iter().enumerate() {
            let cell = row
                .get_ref(index)
                .map_err(|e| io_err("query", e))?
                .to_owned();
            cells.push(if instant {
                from_duckdb_instant(cell)
            } else {
                from_duckdb(cell)
            });
        }
        table.rows.push(cells);
    }
    Ok(table)
}

#[cfg(test)]
mod tests {
    use modular_agent_core::im::vector;

    use super::*;

    fn memory() -> Connection {
        Connection::open_in_memory().unwrap()
    }

    #[test]
    fn rows_come_with_their_headers() {
        let table = query(
            &memory(),
            "SELECT * FROM (VALUES (1, 'a'), (2, NULL)) t(id, name) ORDER BY id",
            &[],
        )
        .unwrap();
        assert_eq!(table.headers, ["id", "name"]);
        assert_eq!(
            table.rows,
            [
                vec![Value::integer(1), Value::string("a")],
                vec![Value::integer(2), Value::unit()],
            ]
        );
    }

    #[test]
    fn an_empty_result_keeps_its_headers() {
        let table = query(&memory(), "SELECT 1 AS id, 'a' AS name WHERE false", &[]).unwrap();
        assert_eq!(table.headers, ["id", "name"]);
        assert!(table.rows.is_empty());
    }

    #[test]
    fn params_bind_by_position() {
        let table = query(
            &memory(),
            "SELECT ?::INTEGER + 1 AS n, upper(?) AS s",
            &[DuckValue::BigInt(41), DuckValue::Text("a".to_string())],
        )
        .unwrap();
        assert_eq!(table.rows, [vec![Value::integer(42), Value::string("A")]]);
    }

    #[test]
    fn a_wrong_number_of_params_is_an_error() {
        assert!(query(&memory(), "SELECT ?::INTEGER", &[]).is_err());
    }

    #[test]
    fn a_script_yields_its_last_result() {
        let table = query(
            &memory(),
            "CREATE TABLE t (a INTEGER);
             INSERT INTO t VALUES (1), (2), (3);
             SELECT sum(a) AS total FROM t WHERE a >= ?",
            &[DuckValue::BigInt(2)],
        )
        .unwrap();
        assert_eq!(table.headers, ["total"]);
        assert_eq!(table.rows, [vec![Value::integer(5)]]);
    }

    #[test]
    fn a_write_reports_the_number_of_rows() {
        let conn = memory();
        conn.execute_batch("CREATE TABLE t (a INTEGER)").unwrap();
        let table = query(&conn, "INSERT INTO t VALUES (1), (2)", &[]).unwrap();
        assert_eq!(table.headers, ["Count"]);
        assert_eq!(table.rows, [vec![Value::integer(2)]]);
    }

    #[test]
    fn a_time_zone_aware_timestamp_is_marked_as_utc() {
        let table = query(
            &memory(),
            "SELECT TIMESTAMPTZ '2026-11-30 12:00:00+00' AS instant,
                    TIMESTAMP '2026-11-30 12:00:00' AS local",
            &[],
        )
        .unwrap();
        assert_eq!(
            table.rows,
            [vec![
                Value::string("2026-11-30T12:00:00Z"),
                Value::string("2026-11-30T12:00:00"),
            ]]
        );
    }

    #[test]
    fn a_table_value_has_headers_and_rows() {
        let table = Table {
            headers: vec!["a".to_string()],
            rows: vec![vec![Value::integer(1)], vec![Value::integer(2)]],
        };
        let value = table.into_value();
        assert_eq!(
            value.get_array("headers"),
            Some(&vector![Value::string("a")])
        );
        assert_eq!(
            value.get_array("rows"),
            Some(&vector![
                Value::array(vector![Value::integer(1)]),
                Value::array(vector![Value::integer(2)]),
            ])
        );
    }

    /// Guards the build configuration as much as the code: the prebuilt
    /// library reads all three formats, and a `bundled` build only reads JSON
    /// and Parquet because the feature turns those extensions on.
    #[test]
    fn data_files_are_queried_in_place() {
        let dir = std::env::temp_dir().join(format!("ma_duckdb_files_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = |name: &str| dir.join(name).to_string_lossy().replace('\'', "''");

        let conn = memory();
        conn.execute_batch(&format!(
            "CREATE TABLE t AS SELECT * FROM (VALUES (1, 'a'), (2, 'b')) t(id, name);
             COPY t TO '{}' (FORMAT csv, HEADER);
             COPY t TO '{}' (FORMAT json);
             COPY t TO '{}' (FORMAT parquet);",
            path("t.csv"),
            path("t.json"),
            path("t.parquet"),
        ))
        .unwrap();

        let tables: Vec<Table> = ["t.csv", "t.json", "t.parquet"]
            .into_iter()
            .map(|file| {
                let sql = format!("SELECT * FROM '{}' ORDER BY id", path(file));
                query(&conn, &sql, &[]).unwrap()
            })
            .collect();
        std::fs::remove_dir_all(&dir).unwrap();

        for table in tables {
            assert_eq!(table.headers, ["id", "name"]);
            assert_eq!(
                table.rows,
                [
                    vec![Value::integer(1), Value::string("a")],
                    vec![Value::integer(2), Value::string("b")],
                ]
            );
        }
    }

    #[test]
    fn a_sql_error_names_the_problem() {
        let error = query(&memory(), "SELECT * FROM missing_table", &[]).unwrap_err();
        assert!(error.to_string().contains("missing_table"), "{error}");
    }
}

use std::fmt::Write;

use duckdb::Connection;
use modular_agent_core::{
    AsModule, ModularAgent, Module, ModuleContext, ModuleData, ModuleOutput, ModuleSpec, Result,
    Value, async_trait, modular_agent,
};

use crate::connection::with_connection;
use crate::table::{Table, query};
use crate::{CATEGORY, CONFIG_DB, PORT_VALUE};

static PORT_SCHEMA: &str = "schema";
static PORT_TEXT: &str = "text";

// Names both the config and the request key that fills it in when the config
// is left empty.
static KEY_TARGET: &str = "target";
static CONFIG_SAMPLE_ROWS: &str = "sample_rows";

/// Describes tables and data files: their columns, column types and a few
/// sample rows.
///
/// Meant for showing a language model what it can query. The `text` output is
/// ready to paste into a prompt, and names each table the way a query has to
/// write it after `FROM`.
///
/// `target` names one table or view, or the path of a CSV, JSON or Parquet
/// file. A name that matches no table is read as a file path. Without a
/// target, every table and view of the database is described.
///
/// When `target` is empty, the input can supply it: either the name itself, or
/// a request object `{"target": "..."}`. A configured `target` always wins, so
/// an input cannot replace it. Any other input, a table from DuckDB Script
/// included, simply triggers the module.
///
/// # Ports
/// - Input `value`: Trigger; or, when `target` is empty, the table name or
///   file path, or a request object with `target`
/// - Output `schema`: One object per table:
///   `{"name": "...", "columns": [{"name": "...", "type": "..."}], "sample": {"headers": [...], "rows": [...]}}`.
///   `sample` is left out when `sample_rows` is 0
/// - Output `text`: The same description as text
///
/// # Configuration
/// - `db`: Path of the database file (default: the in-memory database shared
///   by every DuckDB module that leaves this empty)
/// - `target`: Table or view name, or file path (default: every table and
///   view)
/// - `sample_rows`: Number of sample rows per table (default: 3; 0: none)
///
/// # Example
/// With `target` set to `sales.csv`, the `text` output is:
///
/// ```text
/// Table: 'sales.csv'
/// Columns:
/// - region VARCHAR
/// - amount BIGINT
/// Sample rows:
/// | region | amount |
/// | --- | --- |
/// | east | 120 |
/// ```
#[modular_agent(
    title = "DuckDB Schema",
    category = CATEGORY,
    inputs = [PORT_VALUE],
    outputs = [PORT_SCHEMA, PORT_TEXT],
    string_config(name = CONFIG_DB),
    string_config(name = KEY_TARGET),
    integer_config(name = CONFIG_SAMPLE_ROWS, default = 3, description = "0: none"),
)]
struct DuckDbSchemaModule {
    data: ModuleData,
}

#[async_trait]
impl AsModule for DuckDbSchemaModule {
    fn new(ma: ModularAgent, id: String, spec: ModuleSpec) -> Result<Self> {
        Ok(Self {
            data: ModuleData::new(ma, id, spec),
        })
    }

    async fn process(&mut self, ctx: ModuleContext, _port: String, value: Value) -> Result<()> {
        let config = self.configs()?;
        let db = config.get_string_or_default(CONFIG_DB);
        let target = resolve_target(config.get_string_or_default(KEY_TARGET), &value);
        let sample_rows = config.get_integer_or(CONFIG_SAMPLE_ROWS, 3).max(0);

        let relations = with_connection(self, db, move |conn| {
            do_schema(conn, target.as_deref(), sample_rows)
        })
        .await?;

        let text = Value::string(schema_text(&relations));
        let schema = Value::array(relations.into_iter().map(Relation::into_value).collect());
        self.output(ctx.clone(), PORT_SCHEMA, schema).await?;
        self.output(ctx, PORT_TEXT, text).await
    }
}

/// The target to describe, or `None` for every table: the config when set, and
/// otherwise whatever the input names.
fn resolve_target(configured: String, input: &Value) -> Option<String> {
    let named = |target: &str| Some(target.trim().to_string()).filter(|target| !target.is_empty());
    if let Some(target) = named(&configured) {
        return Some(target);
    }
    match input {
        Value::String(target) => named(target),
        Value::Object(request) => request
            .get(KEY_TARGET)
            .and_then(Value::as_str)
            .and_then(named),
        _ => None,
    }
}

#[derive(Debug)]
struct Relation {
    /// How a query writes this relation after `FROM`.
    name: String,
    columns: Vec<(String, String)>,
    sample: Option<Table>,
}

impl Relation {
    fn into_value(self) -> Value {
        let columns = self
            .columns
            .into_iter()
            .map(|(name, type_)| {
                Value::object(
                    [
                        ("name".to_string(), Value::string(name)),
                        ("type".to_string(), Value::string(type_)),
                    ]
                    .into_iter()
                    .collect(),
                )
            })
            .collect();
        let mut fields = vec![
            ("name".to_string(), Value::string(self.name)),
            ("columns".to_string(), Value::array(columns)),
        ];
        if let Some(sample) = self.sample {
            fields.push(("sample".to_string(), sample.into_value()));
        }
        Value::object(fields.into_iter().collect())
    }
}

fn do_schema(conn: &Connection, target: Option<&str>, sample_rows: i64) -> Result<Vec<Relation>> {
    let tables = list_tables(conn)?;
    let names: Vec<String> = match target {
        // An unqualified name is looked up in every schema; DuckDB folds
        // identifier case, so the comparison does too.
        Some(target) => vec![
            tables
                .iter()
                .find(|(schema, table)| {
                    target.eq_ignore_ascii_case(table)
                        || target.eq_ignore_ascii_case(&format!("{schema}.{table}"))
                })
                .map_or_else(|| quote_literal(target), table_name),
        ],
        None => tables.iter().map(table_name).collect(),
    };

    names
        .into_iter()
        .map(|name| {
            let description = query(conn, &format!("DESCRIBE SELECT * FROM {name}"), &[])?;
            let columns = description
                .rows
                .into_iter()
                .map(|row| {
                    let mut cells = row.into_iter().map(|cell| cell.to_string());
                    let name = cells.next().flatten().unwrap_or_default();
                    let type_ = cells.next().flatten().unwrap_or_default();
                    (name, type_)
                })
                .collect();
            let sample = (sample_rows > 0)
                .then(|| {
                    query(
                        conn,
                        &format!("SELECT * FROM {name} LIMIT {sample_rows}"),
                        &[],
                    )
                })
                .transpose()?;
            Ok(Relation {
                name,
                columns,
                sample,
            })
        })
        .collect()
}

/// The `(schema, name)` of every user table and view in the current database.
fn list_tables(conn: &Connection) -> Result<Vec<(String, String)>> {
    let tables = query(
        conn,
        "SELECT schema_name, table_name FROM duckdb_tables()
         WHERE NOT internal AND database_name = current_database()
         UNION ALL
         SELECT schema_name, view_name FROM duckdb_views()
         WHERE NOT internal AND database_name = current_database()
         ORDER BY 1, 2",
        &[],
    )?;
    Ok(tables
        .rows
        .into_iter()
        .map(|row| {
            let mut cells = row.into_iter().map(|cell| cell.to_string());
            let schema = cells.next().flatten().unwrap_or_default();
            let table = cells.next().flatten().unwrap_or_default();
            (schema, table)
        })
        .collect())
}

fn table_name((schema, table): &(String, String)) -> String {
    if schema == "main" {
        quote_identifier(table)
    } else {
        format!("{}.{}", quote_identifier(schema), quote_identifier(table))
    }
}

/// Leaves a plain lowercase identifier bare so that the common case reads
/// naturally in a prompt, and quotes everything else, keywords included.
fn quote_identifier(identifier: &str) -> String {
    let mut chars = identifier.chars();
    let plain = chars
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c == '_')
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    if plain && !is_keyword(identifier) {
        identifier.to_string()
    } else {
        format!("\"{}\"", identifier.replace('"', "\"\""))
    }
}

/// The reserved words a table could plausibly be named after. A name missed
/// here only fails loudly, as a syntax error in the DESCRIBE.
fn is_keyword(identifier: &str) -> bool {
    matches!(
        identifier,
        "all"
            | "and"
            | "as"
            | "case"
            | "column"
            | "create"
            | "default"
            | "desc"
            | "distinct"
            | "end"
            | "from"
            | "group"
            | "in"
            | "limit"
            | "not"
            | "null"
            | "on"
            | "or"
            | "order"
            | "select"
            | "table"
            | "then"
            | "to"
            | "union"
            | "unique"
            | "user"
            | "using"
            | "when"
            | "where"
            | "with"
    )
}

fn quote_literal(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

fn schema_text(relations: &[Relation]) -> String {
    if relations.is_empty() {
        return "No tables.".to_string();
    }

    let mut text = String::new();
    for (index, relation) in relations.iter().enumerate() {
        if index > 0 {
            text.push('\n');
        }
        // Writing to a String cannot fail.
        let _ = writeln!(text, "Table: {}", relation.name);
        let _ = writeln!(text, "Columns:");
        for (name, type_) in &relation.columns {
            let _ = writeln!(text, "- {name} {type_}");
        }
        if let Some(sample) = relation.sample.as_ref().filter(|s| !s.rows.is_empty()) {
            let _ = writeln!(text, "Sample rows:");
            let _ = writeln!(text, "| {} |", sample.headers.join(" | "));
            let _ = writeln!(text, "|{}", " --- |".repeat(sample.headers.len()));
            for row in &sample.rows {
                let cells: Vec<String> = row.iter().map(cell_text).collect();
                let _ = writeln!(text, "| {} |", cells.join(" | "));
            }
        }
    }
    text
}

fn cell_text(cell: &Value) -> String {
    let text = match cell {
        Value::Unit => "NULL".to_string(),
        Value::String(s) => s.to_string(),
        other => other.to_json().to_string(),
    };
    text.replace('|', "\\|").replace(['\r', '\n'], " ")
}

#[cfg(test)]
mod tests {
    use modular_agent_core::im::hashmap;

    use super::*;

    fn sales() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE sales (region VARCHAR, amount DECIMAL(10,2), sold_on DATE);
             INSERT INTO sales VALUES
                 ('east', 120.50, '2026-11-01'),
                 ('west', 80, '2026-11-02'),
                 ('east', NULL, '2026-11-03');
             CREATE VIEW totals AS
                 SELECT region, sum(amount) AS total FROM sales GROUP BY region;",
        )
        .unwrap();
        conn
    }

    fn names(relations: &[Relation]) -> Vec<&str> {
        relations.iter().map(|r| r.name.as_str()).collect()
    }

    #[test]
    fn every_table_and_view_is_described_by_default() {
        let relations = do_schema(&sales(), None, 0).unwrap();
        assert_eq!(names(&relations), ["sales", "totals"]);
        assert_eq!(
            relations[0].columns,
            [
                ("region".to_string(), "VARCHAR".to_string()),
                ("amount".to_string(), "DECIMAL(10,2)".to_string()),
                ("sold_on".to_string(), "DATE".to_string()),
            ]
        );
        assert!(relations[0].sample.is_none());
    }

    #[test]
    fn a_target_narrows_it_to_one_table() {
        let relations = do_schema(&sales(), Some("SALES"), 2).unwrap();
        assert_eq!(names(&relations), ["sales"]);
        let sample = relations[0].sample.as_ref().unwrap();
        assert_eq!(sample.headers, ["region", "amount", "sold_on"]);
        assert_eq!(sample.rows.len(), 2);
    }

    #[test]
    fn a_table_in_another_schema_is_qualified() {
        let conn = sales();
        conn.execute_batch("CREATE SCHEMA staging; CREATE TABLE staging.\"Raw Data\" (a INTEGER)")
            .unwrap();
        let relations = do_schema(&conn, None, 0).unwrap();
        assert_eq!(
            names(&relations),
            ["sales", "totals", "staging.\"Raw Data\""]
        );
        let relations = do_schema(&conn, Some("staging.raw data"), 1).unwrap();
        assert_eq!(names(&relations), ["staging.\"Raw Data\""]);
    }

    #[test]
    fn a_target_that_is_no_table_is_a_file() {
        let dir = std::env::temp_dir().join(format!("ma_duckdb_schema_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // A quote in the name checks that the path is escaped, not spliced.
        let path = dir.join("it's sales.csv");
        std::fs::write(&path, "region,amount\neast,120\nwest,80\n").unwrap();
        let path = path.to_string_lossy().into_owned();

        let relations = do_schema(&sales(), Some(&path), 1).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();

        assert_eq!(relations.len(), 1);
        assert_eq!(relations[0].name, format!("'{}'", path.replace('\'', "''")));
        assert_eq!(
            relations[0].columns,
            [
                ("region".to_string(), "VARCHAR".to_string()),
                ("amount".to_string(), "BIGINT".to_string()),
            ]
        );
        assert_eq!(
            relations[0].sample.as_ref().unwrap().rows,
            [vec![Value::string("east"), Value::integer(120)]]
        );
    }

    #[test]
    fn a_missing_file_is_an_error() {
        assert!(do_schema(&sales(), Some("no_such_file.csv"), 0).is_err());
    }

    #[test]
    fn the_text_reads_as_a_prompt() {
        let relations = do_schema(&sales(), Some("sales"), 3).unwrap();
        assert_eq!(
            schema_text(&relations),
            "Table: sales\n\
             Columns:\n\
             - region VARCHAR\n\
             - amount DECIMAL(10,2)\n\
             - sold_on DATE\n\
             Sample rows:\n\
             | region | amount | sold_on |\n\
             | --- | --- | --- |\n\
             | east | 120.5 | 2026-11-01 |\n\
             | west | 80.0 | 2026-11-02 |\n\
             | east | NULL | 2026-11-03 |\n"
        );
    }

    #[test]
    fn tables_are_separated_and_empty_samples_left_out() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE a (x INTEGER); CREATE TABLE b (y VARCHAR)")
            .unwrap();
        let relations = do_schema(&conn, None, 3).unwrap();
        assert_eq!(
            schema_text(&relations),
            "Table: a\nColumns:\n- x INTEGER\n\nTable: b\nColumns:\n- y VARCHAR\n"
        );
        assert_eq!(schema_text(&[]), "No tables.");
    }

    #[test]
    fn cells_cannot_break_the_text_table() {
        assert_eq!(cell_text(&Value::string("a|b\nc")), "a\\|b c");
        assert_eq!(cell_text(&Value::unit()), "NULL");
        assert_eq!(cell_text(&Value::integer(3)), "3");
    }

    #[test]
    fn identifiers_are_quoted_only_when_needed() {
        assert_eq!(quote_identifier("sales_2026"), "sales_2026");
        assert_eq!(quote_identifier("Sales"), "\"Sales\"");
        assert_eq!(quote_identifier("order"), "\"order\"");
        assert_eq!(quote_identifier("2026"), "\"2026\"");
        assert_eq!(quote_identifier("a\"b"), "\"a\"\"b\"");
    }

    #[test]
    fn a_relation_value_lists_columns_and_sample() {
        let relation = do_schema(&sales(), Some("totals"), 0).unwrap().remove(0);
        assert_eq!(
            relation.into_value().to_json().to_string(),
            r#"{"columns":[{"name":"region","type":"VARCHAR"},{"name":"total","type":"DECIMAL(38,2)"}],"name":"totals"}"#
        );
        let relation = do_schema(&sales(), Some("totals"), 1).unwrap().remove(0);
        assert!(relation.into_value().get("sample").is_some());
    }

    #[test]
    fn the_configured_target_wins_over_the_input() {
        let target =
            |configured: &str, input: Value| resolve_target(configured.to_string(), &input);
        assert_eq!(
            target("sales", Value::string("other")),
            Some("sales".to_string())
        );
        assert_eq!(
            target("", Value::string(" other ")),
            Some("other".to_string())
        );
        assert_eq!(
            target(
                "",
                Value::object(hashmap! { "target".to_string() => Value::string("t") })
            ),
            Some("t".to_string())
        );
        assert_eq!(target("", Value::unit()), None);
        assert_eq!(target("", Value::integer(1)), None);
        assert_eq!(target("  ", Value::string("")), None);
    }

    #[test]
    fn an_object_without_a_target_is_only_a_trigger() {
        let table = Value::object(hashmap! { "headers".to_string() => Value::array_default() });
        assert_eq!(resolve_target(String::new(), &table), None);
    }
}

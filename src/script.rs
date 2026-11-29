use duckdb::types::Value as DuckValue;
use modular_agent_core::{
    AsModule, ModularAgent, Module, ModuleContext, ModuleData, ModuleOutput, ModuleSpec, Result,
    Value, async_trait, modular_agent,
};

use crate::connection::with_connection;
use crate::table::query;
use crate::value::to_params;
use crate::{CATEGORY, CONFIG_DB, PORT_VALUE, invalid};

static PORT_TABLE: &str = "table";

// Names both the config and the request key that fills it in when the config
// is left empty.
static KEY_SCRIPT: &str = "script";
static KEY_PARAMS: &str = "params";

/// Runs SQL on a DuckDB database and emits the result as a table.
///
/// DuckDB reads data files in place, so a query can name a file instead of a
/// table: `SELECT region, sum(amount) FROM 'sales.csv' GROUP BY region`. CSV,
/// JSON and Parquet files are recognized by their extension.
///
/// When `script` is set, the input supplies its parameters: an array binds one
/// value per `?` in order, any other value binds a single `?`, and an empty
/// (unit) input binds nothing. Arrays and objects among the parameters are
/// bound as JSON text, which the SQL can cast (`?::JSON`, `?::INTEGER[]`).
///
/// When `script` is empty, the input supplies the SQL instead: either the SQL
/// text itself, or a request object `{"script": "...", "params": [...]}`. A
/// configured `script` always wins, so an input cannot replace it.
///
/// A script may hold several statements separated by `;`. All of them run, the
/// table is the result of the last one, and the parameters bind to that last
/// statement. A statement that writes reports the number of rows it changed in
/// a `Count` column.
///
/// Values arrive as their closest counterpart: integers and decimals as
/// numbers (an integer too large for 64 bits as text), dates and timestamps as
/// ISO 8601 text (`2026-11-30`, `2026-11-30T12:34:56`, with a trailing `Z` for
/// a time zone aware timestamp), lists as arrays, structs and maps as objects,
/// and NULL as unit.
///
/// # Ports
/// - Input `value`: Parameters for the configured `script`; or, when `script`
///   is empty, the SQL text or a request object with `script` and `params`
/// - Output `table`: `{"headers": [...], "rows": [[...], ...]}`, the same
///   shape the SQLx modules use, so Rows, Row, Select and Display Table accept
///   it
///
/// # Configuration
/// - `db`: Path of the database file, created when it does not exist (default:
///   an in-memory database shared by every DuckDB module that leaves this
///   empty, and gone when the application exits)
/// - `script`: SQL to run
///
/// # Example
/// With `script` set to `SELECT name FROM 'people.csv' WHERE age >= ?`, the
/// input `30` emits `{"headers": ["name"], "rows": [["Ada"], ["Lin"]]}`.
#[modular_agent(
    title = "DuckDB Script",
    category = CATEGORY,
    inputs = [PORT_VALUE],
    outputs = [PORT_TABLE],
    string_config(name = CONFIG_DB),
    text_config(name = KEY_SCRIPT),
)]
struct DuckDbScriptModule {
    data: ModuleData,
}

#[async_trait]
impl AsModule for DuckDbScriptModule {
    fn new(ma: ModularAgent, id: String, spec: ModuleSpec) -> Result<Self> {
        Ok(Self {
            data: ModuleData::new(ma, id, spec),
        })
    }

    async fn process(&mut self, ctx: ModuleContext, _port: String, value: Value) -> Result<()> {
        let config = self.configs()?;
        let db = config.get_string_or_default(CONFIG_DB);
        let (script, params) = resolve(config.get_string_or_default(KEY_SCRIPT), &value)?;

        let table = with_connection(self, db, move |conn| query(conn, &script, &params)).await?;
        self.output(ctx, PORT_TABLE, table.into_value()).await
    }
}

/// The SQL to run and the parameters to bind: the input is the parameters of a
/// configured script, and otherwise carries the script itself.
fn resolve(configured: String, input: &Value) -> Result<(String, Vec<DuckValue>)> {
    if !configured.trim().is_empty() {
        return Ok((configured, to_params(input)));
    }

    let missing = || {
        invalid(
            KEY_SCRIPT,
            "required: set the config, or pass the SQL as the input",
        )
    };
    match input {
        Value::String(script) if !script.trim().is_empty() => Ok((script.to_string(), Vec::new())),
        Value::Object(request) => {
            // A request with a misspelled key would otherwise run without it.
            if let Some(key) = request
                .keys()
                .find(|key| *key != KEY_SCRIPT && *key != KEY_PARAMS)
            {
                return Err(invalid(
                    key,
                    "unknown request key: expected `script` and `params`",
                ));
            }
            let script = request
                .get(KEY_SCRIPT)
                .and_then(Value::as_str)
                .filter(|script| !script.trim().is_empty())
                .ok_or_else(missing)?;
            let params = request.get(KEY_PARAMS).map(to_params).unwrap_or_default();
            Ok((script.to_string(), params))
        }
        _ => Err(missing()),
    }
}

#[cfg(test)]
mod tests {
    use modular_agent_core::im::{hashmap, vector};

    use super::*;

    #[test]
    fn a_configured_script_takes_the_input_as_params() {
        let (script, params) = resolve(
            "SELECT ?".to_string(),
            &Value::array(vector![Value::integer(1), Value::string("a")]),
        )
        .unwrap();
        assert_eq!(script, "SELECT ?");
        assert_eq!(
            params,
            [DuckValue::BigInt(1), DuckValue::Text("a".to_string())]
        );
    }

    #[test]
    fn a_configured_script_cannot_be_replaced_by_the_input() {
        let (script, params) =
            resolve("SELECT ?".to_string(), &Value::string("DROP TABLE t")).unwrap();
        assert_eq!(script, "SELECT ?");
        assert_eq!(params, [DuckValue::Text("DROP TABLE t".to_string())]);
    }

    #[test]
    fn the_input_supplies_a_missing_script() {
        let (script, params) = resolve(String::new(), &Value::string("SELECT 1")).unwrap();
        assert_eq!(script, "SELECT 1");
        assert!(params.is_empty());

        let request = Value::object(hashmap! {
            "script".to_string() => Value::string("SELECT ?"),
            "params".to_string() => Value::array(vector![Value::integer(7)]),
        });
        let (script, params) = resolve("  ".to_string(), &request).unwrap();
        assert_eq!(script, "SELECT ?");
        assert_eq!(params, [DuckValue::BigInt(7)]);
    }

    #[test]
    fn no_script_anywhere_is_an_error() {
        assert!(resolve(String::new(), &Value::unit()).is_err());
        assert!(resolve(String::new(), &Value::string(" ")).is_err());
        assert!(
            resolve(
                String::new(),
                &Value::object(hashmap! { "params".to_string() => Value::integer(1) })
            )
            .is_err()
        );
    }

    #[test]
    fn an_unknown_request_key_is_an_error() {
        let request = Value::object(hashmap! {
            "script".to_string() => Value::string("SELECT 1"),
            "param".to_string() => Value::integer(1),
        });
        let error = resolve(String::new(), &request).unwrap_err();
        assert!(error.to_string().contains("'param'"), "{error}");
    }
}

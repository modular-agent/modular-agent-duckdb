# DuckDB Modules for Modular Agent

Modules for [DuckDB](https://duckdb.org/), the in-process analytics database: run SQL over tables and over CSV, JSON and Parquet files, and describe what there is to query so that a language model can write the SQL.

## Features

- **DuckDB Script** — Runs SQL and emits the result as a table.
- **DuckDB Schema** — Describes tables and data files: columns, column types and a few sample rows, as structured data and as text ready for a prompt.

The table is the `{headers, rows}` value that the [SQLx modules](https://github.com/modular-agent/modular-agent-sqlx) use, so their **Rows**, **Row**, **Select** and **Display Table** modules work on it.

## Installation

Clone this repository into the modular-agent monorepo's `custom_modules/` directory:

```sh
cd modular-agent/custom_modules
git clone https://github.com/modular-agent/modular-agent-duckdb.git
```

Then select it in ma-config, which wires it into the desktop and/or CLI app:

```sh
cargo run --manifest-path tools/ma-config/Cargo.toml -- desktop
cargo run --manifest-path tools/ma-config/Cargo.toml -- cli
```

### How DuckDB is linked

By default the build downloads the official prebuilt DuckDB library and links it dynamically. Nothing is compiled from C++, so the build stays fast; the first build needs network access, and the download is cached under `target/duckdb-download/`.

The application needs that library at run time — `duckdb.dll` on Windows, `libduckdb.so` on Linux, `libduckdb.dylib` on macOS — and the build puts it in place, so there is nothing to copy by hand:

- The build copies it next to the executables in `target/<profile>/`, so `cargo run`, `cargo test`, a binary started directly and `npm run tauri dev` all find it.
- ma-config adds it to the desktop app's installers, and the CLI's container image installs it.

To get a self-contained binary instead, enable the `bundled` feature in ma-config. It compiles DuckDB from source and links it statically, at the cost of a much longer clean build.

| Feature   | Default | Description |
| --------- | ------- | ----------- |
| `bundled` | off     | Compile DuckDB from source and link it statically |

## Requests

Both modules follow one rule for the setting that says what to work on (`script`, `target`):

- A setting that is filled in always wins — the input cannot replace it.
- A setting left empty is read from the input.

This makes a module usable two ways. Pin the SQL and feed it parameters:

```yaml
# DuckDB Script
script: SELECT region, sum(amount) AS total FROM 'sales.csv' WHERE sold_on >= ? GROUP BY region
```

```json
["2026-11-01"]
```

Or leave `script` empty and let the input carry the SQL — for instance wired to the `tool_in` output of a Custom Tool, so a language model writes the query:

```json
{"script": "SELECT region, sum(amount) AS total FROM sales GROUP BY region"}
```

`db` is configuration-only: an input can never choose the database.

When a module fails — a syntax error, a missing table, a file that does not exist — the error is emitted on its `err` port. Routing that back to the tool result lets the model read DuckDB's message and correct its query.

## Database Connection

| `db`           | Meaning |
| -------------- | ------- |
| (empty)        | The in-memory database. Every DuckDB module that leaves `db` empty shares it, and it is gone when the application exits |
| `path/to/file` | A database file, created when it does not exist |

Queries can read data files without any database of their own — `SELECT * FROM 'sales.csv'` — so the in-memory database is enough for analysing files. Use a database file to keep tables between runs.

A database file can be open in only one process at a time.

These modules give SQL the full reach of DuckDB, which includes reading and writing files. To let a language model write the SQL, give it data you are prepared to have changed, or load a copy into the in-memory database first.

## Values

| DuckDB | Value |
| ------ | ----- |
| `BOOLEAN` | boolean |
| `TINYINT` … `BIGINT`, unsigned integers | integer |
| `HUGEINT`, `UBIGINT`, `UHUGEINT` | integer; text when it does not fit in 64 bits |
| `FLOAT`, `DOUBLE`, `DECIMAL` | number |
| `VARCHAR`, `ENUM` | string |
| `DATE` | string `2026-11-30` |
| `TIME` | string `12:34:56` |
| `TIMESTAMP` | string `2026-11-30T12:34:56` |
| `TIMESTAMP WITH TIME ZONE` | string in UTC, `2026-11-30T12:34:56Z` |
| `INTERVAL` | object `{"months", "days", "nanos"}` |
| `LIST`, `ARRAY` | array |
| `STRUCT`, `MAP` | object |
| `BLOB` | array of byte values |
| `NULL` | unit |

A `DECIMAL` becomes a floating-point number; cast it to `VARCHAR` in the SQL where exact digits matter. A time zone aware timestamp nested inside a list or struct has no `Z`.

## Modules

### DuckDB Script

| Config   | Type   | Default | Description |
| -------- | ------ | ------- | ----------- |
| `db`     | string | ""      | -           |
| `script` | text   | ""      | -           |

- **Input**: `value` — parameters for the configured `script`; or, when `script` is empty, the SQL text or a request object `{"script": "...", "params": [...]}`
- **Output**: `table` — `{"headers": [...], "rows": [[...], ...]}`

Parameters bind to `?` in order: an array binds one value per `?`, any other value binds a single `?`, and a unit input binds nothing. Arrays and objects among the parameters are bound as JSON text, which the SQL can cast (`?::JSON`, `?::INTEGER[]`).

A script may hold several statements separated by `;`. All of them run, the table is the result of the last one, and the parameters bind to that last statement. A statement that writes reports the number of rows it changed in a `Count` column.

```yaml
# DuckDB Script
script: |
  CREATE OR REPLACE TABLE sales AS SELECT * FROM 'sales.csv';
  SELECT region, sum(amount) AS total FROM sales GROUP BY region ORDER BY region
```

```json
{"headers": ["region", "total"], "rows": [["east", 160.75], ["west", 80.0]]}
```

### DuckDB Schema

| Config        | Type    | Default | Description |
| ------------- | ------- | ------- | ----------- |
| `db`          | string  | ""      | -           |
| `target`      | string  | ""      | -           |
| `sample_rows` | integer | 3       | 0: none     |

- **Input**: `value` — trigger; or, when `target` is empty, the table name or file path, or a request object `{"target": "..."}`
- **Output**: `schema` — one object per table: `{"name": "...", "columns": [{"name": "...", "type": "..."}], "sample": {"headers": [...], "rows": [...]}}`
- **Output**: `text` — the same description as text

`target` names one table or view, or the path of a CSV, JSON or Parquet file; a name that matches no table is read as a file path. Without a target, every table and view of the database is described. Any input that names no target — a table coming from DuckDB Script included — simply triggers the module.

Each table is named the way a query has to write it after `FROM`, so the text can go into a prompt as it is:

```text
Table: 'sales.csv'
Columns:
- region VARCHAR
- amount DOUBLE
- sold_on DATE
Sample rows:
| region | amount | sold_on |
| --- | --- | --- |
| east | 120.5 | 2026-11-01 |
| west | 80.0 | 2026-11-02 |
```

## Architecture

Databases are shared, keyed by the absolute path of the file, so every module pointing at the same database uses one. A file is closed a minute after its last use, and the in-memory database lives as long as the application. Each run takes a connection of its own and executes on the blocking thread pool, so a long query does not hold up the others.

## Testing

```sh
cargo test -p modular-agent-duckdb
```

The tests run against in-memory databases and need no setup.

## Key Dependencies

- [duckdb](https://crates.io/crates/duckdb) — DuckDB bindings for Rust
- [chrono](https://crates.io/crates/chrono) — formatting dates and timestamps

## License

Apache-2.0 OR MIT

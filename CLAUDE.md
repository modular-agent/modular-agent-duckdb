# CLAUDE.md

See root CLAUDE.md for common module development patterns.

## Overview

DuckDB modules for Modular Agent: SQL over tables and data files, and schema description.
The design target is the "Data Analysis Agent" use case — an LLM is shown what there is to
query, writes SQL, and the result goes on to a table or chart.

## Modules

Category: `DB/DuckDB`. Both modules have one input port `value`.

| Module | Input | Outputs |
| ------ | ----- | ------- |
| DuckDbScriptModule (`script.rs`) | params; or SQL / `{script, params}` when `script` is empty | `table` |
| DuckDbSchemaModule (`schema.rs`) | trigger; or target / `{target}` when `target` is empty | `schema`, `text` |

Table processing and display are not duplicated here. The `table` value is `{headers, rows}`,
the shape `modular-agent-sqlx` uses, so its Rows / Row / Select / Display Table take it.

## Input Resolution

Same rule as `modular-agent-mongodb`: **a set config pins the value**, an empty one is read
from the input. Do not add "input overrides config" paths — pinning is what lets a patch
hand an LLM a fixed query with free parameters, or a free query on a fixed database.

- `db` is config-only.
- Script, `script` empty: the input must supply the SQL. An object is a request and an
  unknown key in it is an error (a misspelled `params` would otherwise run without them).
- Schema, `target` empty: an input without a target is only a trigger, objects included.
  Being lenient is safe here (worst case: every table is described) and lets a Script
  `table` output trigger it directly.

## Linking DuckDB (`Cargo.toml`)

- Default: no `bundled`. `libduckdb-sys` downloads the pinned prebuilt shared library at
  build time (`target/duckdb-download/`) and links it dynamically. No C++ build. The
  binary needs `duckdb.dll` / `libduckdb.so` / `libduckdb.dylib` at run time; cargo puts
  it on the path for `cargo run` / `cargo test` only.
- Shipping that library (`build.rs`): it is copied next to the executables
  (`target/<profile>/`) and to `target/native-libs/`. `ma-registry.yaml` declares it as a
  `native_libs` entry, so ma-config adds it to the desktop installers, and the CLI's
  Dockerfile installs whatever `target/native-libs/` holds. The direct `libduckdb-sys`
  dependency only exists to receive `DEP_DUCKDB_INCLUDE` (the download directory), and
  `links` makes cargo run this build script before the apps' — tauri-build fails on a
  resource that is not there yet.
- `bundled` feature: compiles DuckDB from source, static. It also turns on `duckdb/json`
  and `duckdb/parquet`, which the prebuilt library already includes — without them a
  bundled build cannot read those files.
- The `duckdb` requirement is a tilde one (`~1.20001.0`): the crate's minor version
  encodes the DuckDB version (`1.MMmmpp.x` → DuckDB `MM.mm.pp`), so a caret requirement
  would move to a new DuckDB on `cargo update`.

## Connections (`connection.rs`)

- A database is a core resource (`ModularAgent::resource_with`) keyed by `:memory:` or the
  absolute path. The connection held there only keeps the database open; every call gets
  `try_clone()` of it, so calls do not serialize on one connection. A file is closed 60 s
  after its last use; the in-memory database is kept until shutdown.
- All DuckDB work, opening included, runs in `with_connection` on
  `runtime().spawn_blocking`.
- The key is the absolute path because DuckDB refuses to open a file the process already
  has open under another spelling.

## Results (`table.rs`, `value.rs`)

- `table::query` is the only place SQL runs. It always reads a result set — DuckDB returns
  a `Count` column for writes, so there is no "does this return rows" guess.
- Column names and types are read **after** execution; `Statement::column_names` and
  `schema` panic before it.
- `Connection::prepare` on a multi-statement script executes all but the last statement
  and prepares the last, which is where the "last result, params bind to the last
  statement" behaviour comes from.
- Values are converted from the owned `duckdb::types::Value`, which already unpacks nested
  lists / structs / maps. A value does not say whether a timestamp has a time zone, the
  column type does; `query` picks `from_duckdb_instant` for those columns, top level only.
- Numbers stay numbers (HUGEINT → integer when it fits, DECIMAL → f64): `sum()` and `avg()`
  produce those types, and the results feed charts and JSON.

## Schema (`schema.rs`)

- A relation's `name` is what a query writes after `FROM`: a bare or quoted identifier for
  a table, a quoted string literal for a file. The target is never spliced in as SQL — it
  is matched against the catalog or quoted as a literal.
- Columns come from `DESCRIBE SELECT * FROM <name>`, which works for tables, views and
  files alike.
- Temporary tables are not listed: they belong to one connection, and every call has its
  own.

## Errors

- Input or config problems → `Error::InvalidValue` via `invalid(subject, reason)`.
- Everything DuckDB reports → `Error::IoError("DuckDB <op> error: …")` via `io_err`.

Core emits a failed `process` on the module's `err` port as `Value::Error`; in a tool flow
that is what lets the LLM see DuckDB's message and retry.

## Testing

```bash
cargo test -p modular-agent-duckdb
cargo test -p modular-agent-duckdb --features bundled   # compiles DuckDB; slow
```

Everything runs against in-memory databases. The operations are plain functions taking a
`&Connection` (`table::query`, `schema::do_schema`), so tests do not need a module runtime.

## Not Implemented

Left out of the first version; candidates if the need shows up:

- **Read-only access** — a `read_only` switch (DuckDB `access_mode`) and
  `enable_external_access = false`, for handing free SQL to an LLM safely
- **Row limit** — a cap on the rows a result may carry into a `Value`
- **Cancellation** — interrupting a running query when the patch stops

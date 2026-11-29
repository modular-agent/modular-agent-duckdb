// The auto-trait checks on a module walk the deeply nested `im` vector types
// inside `Value`, which overflows the default limit.
#![recursion_limit = "256"]

mod connection;
mod schema;
mod script;
mod table;
mod value;

use std::fmt::Display;

use modular_agent_core::Error;

pub(crate) static CATEGORY: &str = "DB/DuckDB";

pub(crate) static PORT_VALUE: &str = "value";

pub(crate) static CONFIG_DB: &str = "db";

/// A request or config problem. `Error::InvalidValue` renders as
/// "Invalid {0} value", so the subject comes first and the reason goes in
/// parentheses to keep the sentence readable.
pub(crate) fn invalid(subject: &str, reason: impl Display) -> Error {
    Error::InvalidValue(format!("'{subject}' ({reason})"))
}

pub(crate) fn io_err(op: &str, e: impl Display) -> Error {
    Error::IoError(format!("DuckDB {op} error: {e}"))
}

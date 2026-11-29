use chrono::{DateTime, NaiveDate, NaiveTime, TimeDelta};
use duckdb::types::{TimeUnit, Value as DuckValue};
use modular_agent_core::Value;

/// Converts a DuckDB value into the closest `Value`.
///
/// Numbers stay numbers wherever an `i64` or `f64` can hold them, because the
/// results feed arithmetic, charts and JSON: `sum()` over integers is a
/// HUGEINT and `avg()` over a DECIMAL column is a DECIMAL, and neither is
/// useful downstream as text.
pub(crate) fn from_duckdb(value: DuckValue) -> Value {
    match value {
        DuckValue::Null => Value::unit(),
        DuckValue::Boolean(b) => Value::boolean(b),
        DuckValue::TinyInt(i) => Value::integer(i.into()),
        DuckValue::SmallInt(i) => Value::integer(i.into()),
        DuckValue::Int(i) => Value::integer(i.into()),
        DuckValue::BigInt(i) => Value::integer(i),
        DuckValue::UTinyInt(i) => Value::integer(i.into()),
        DuckValue::USmallInt(i) => Value::integer(i.into()),
        DuckValue::UInt(i) => Value::integer(i.into()),
        DuckValue::UBigInt(i) => integer_or_text(i),
        DuckValue::HugeInt(i) => integer_or_text(i),
        DuckValue::UHugeInt(i) => integer_or_text(i),
        // Through text rather than `f64::from`, which would turn the FLOAT 0.1
        // into 0.10000000149011612.
        DuckValue::Float(f) => number_or_text(f.to_string()),
        DuckValue::Double(f) => Value::number(f),
        DuckValue::Decimal(d) => number_or_text(d.to_string()),
        DuckValue::Timestamp(unit, t) => Value::string(timestamp_text(unit, t, false)),
        DuckValue::Date32(days) => Value::string(date_text(days)),
        DuckValue::Time64(unit, t) => Value::string(time_text(unit, t)),
        DuckValue::Interval {
            months,
            days,
            nanos,
        } => Value::object(
            [
                ("months".to_string(), Value::integer(months.into())),
                ("days".to_string(), Value::integer(days.into())),
                ("nanos".to_string(), Value::integer(nanos)),
            ]
            .into_iter()
            .collect(),
        ),
        DuckValue::Text(s) | DuckValue::Enum(s) => Value::string(s),
        DuckValue::Blob(bytes) | DuckValue::Geometry(bytes) => Value::array(
            bytes
                .into_iter()
                .map(|byte| Value::integer(byte.into()))
                .collect(),
        ),
        DuckValue::List(items) | DuckValue::Array(items) => {
            Value::array(items.into_iter().map(from_duckdb).collect())
        }
        DuckValue::Struct(fields) => Value::object(
            fields
                .iter()
                .map(|(name, value)| (name.clone(), from_duckdb(value.clone())))
                .collect(),
        ),
        DuckValue::Map(entries) => Value::object(
            entries
                .iter()
                .map(|(key, value)| (map_key(key), from_duckdb(value.clone())))
                .collect(),
        ),
        DuckValue::Union(member) => from_duckdb(*member),
        other => Value::string(format!("{other:?}")),
    }
}

/// A TIMESTAMP WITH TIME ZONE value: an instant, written in UTC with a `Z`.
/// The value itself does not say which kind of timestamp it is; the column
/// type does, so the caller picks this over `from_duckdb`.
pub(crate) fn from_duckdb_instant(value: DuckValue) -> Value {
    match value {
        DuckValue::Timestamp(unit, t) => Value::string(timestamp_text(unit, t, true)),
        other => from_duckdb(other),
    }
}

/// The parameters an input value binds: none for unit, one per element for an
/// array, and the value itself otherwise.
pub(crate) fn to_params(value: &Value) -> Vec<DuckValue> {
    match value {
        Value::Unit => Vec::new(),
        Value::Array(items) => items.iter().map(to_param).collect(),
        other => vec![to_param(other)],
    }
}

fn to_param(value: &Value) -> DuckValue {
    match value {
        Value::Unit => DuckValue::Null,
        Value::Boolean(b) => DuckValue::Boolean(*b),
        Value::Integer(i) => DuckValue::BigInt(*i),
        Value::Number(n) => DuckValue::Double(*n),
        Value::String(s) => DuckValue::Text(s.to_string()),
        // Anything structured is bound as JSON text, which SQL can cast:
        // `?::JSON`, `?::INTEGER[]`.
        other => DuckValue::Text(other.to_json().to_string()),
    }
}

fn integer_or_text<T: Copy + TryInto<i64> + ToString>(i: T) -> Value {
    i.try_into()
        .map_or_else(|_| Value::string(i.to_string()), Value::integer)
}

fn number_or_text(text: String) -> Value {
    match text.parse::<f64>() {
        Ok(number) => Value::number(number),
        Err(_) => Value::string(text),
    }
}

/// Object keys are strings, so a map keyed by anything else uses the key's
/// text form.
fn map_key(key: &DuckValue) -> String {
    match from_duckdb(key.clone()) {
        Value::String(s) => s.to_string(),
        other => other.to_json().to_string(),
    }
}

// The three functions below fall back to the raw number for a value chrono
// cannot represent, such as DuckDB's `infinity` timestamps.

fn timestamp_text(unit: TimeUnit, t: i64, utc: bool) -> String {
    let nanos = match unit {
        TimeUnit::Nanosecond => Some(t),
        _ => unit.to_micros(t).checked_mul(1000),
    };
    match nanos.map(DateTime::from_timestamp_nanos) {
        Some(instant) => {
            let text = instant.naive_utc().format("%Y-%m-%dT%H:%M:%S%.f");
            if utc {
                format!("{text}Z")
            } else {
                text.to_string()
            }
        }
        None => t.to_string(),
    }
}

fn date_text(days: i32) -> String {
    NaiveDate::default()
        .checked_add_signed(TimeDelta::days(days.into()))
        .map_or_else(|| days.to_string(), |date| date.to_string())
}

fn time_text(unit: TimeUnit, t: i64) -> String {
    let micros = unit.to_micros(t);
    let time = u32::try_from(micros.div_euclid(1_000_000))
        .ok()
        .zip(u32::try_from(micros.rem_euclid(1_000_000) * 1000).ok())
        .and_then(|(secs, nanos)| NaiveTime::from_num_seconds_from_midnight_opt(secs, nanos));
    time.map_or_else(|| t.to_string(), |time| time.to_string())
}

#[cfg(test)]
mod tests {
    use duckdb::Connection;
    use modular_agent_core::im::vector;

    use super::*;

    /// The JSON text of a result. `Value::to_json` sorts object keys, so the
    /// text is stable.
    fn json(expr: &str) -> String {
        eval(expr).to_json().to_string()
    }

    fn eval(expr: &str) -> Value {
        let conn = Connection::open_in_memory().unwrap();
        let value = conn
            .query_row(&format!("SELECT {expr}"), [], |row| {
                row.get_ref(0).map(|value| value.to_owned())
            })
            .unwrap();
        from_duckdb(value)
    }

    #[test]
    fn scalars() {
        assert_eq!(eval("NULL"), Value::unit());
        assert_eq!(eval("true"), Value::boolean(true));
        assert_eq!(eval("42"), Value::integer(42));
        assert_eq!(eval("42::UTINYINT"), Value::integer(42));
        assert_eq!(eval("1.5::DOUBLE"), Value::number(1.5));
        assert_eq!(eval("0.1::FLOAT"), Value::number(0.1));
        assert_eq!(eval("'abc'"), Value::string("abc"));
    }

    #[test]
    fn aggregates_stay_numbers() {
        // sum() of integers is a HUGEINT, avg() of a DECIMAL is a DOUBLE and
        // sum() of a DECIMAL is a DECIMAL.
        assert_eq!(eval("sum(x) FROM range(4) t(x)"), Value::integer(6));
        assert_eq!(eval("1.50::DECIMAL(10,2)"), Value::number(1.5));
        assert_eq!(
            eval("sum(x::DECIMAL(10,2)) FROM (VALUES (1.25), (2.5)) t(x)"),
            Value::number(3.75)
        );
    }

    #[test]
    fn integers_beyond_i64_become_text() {
        assert_eq!(
            eval("170141183460469231731687303715884105727::HUGEINT"),
            Value::string("170141183460469231731687303715884105727")
        );
        assert_eq!(
            eval("18446744073709551615::UBIGINT"),
            Value::string("18446744073709551615")
        );
        assert_eq!(
            eval("9223372036854775807::UBIGINT"),
            Value::integer(i64::MAX)
        );
    }

    #[test]
    fn dates_and_times_are_iso_8601() {
        assert_eq!(
            eval("TIMESTAMP '2026-11-30 12:34:56'"),
            Value::string("2026-11-30T12:34:56")
        );
        assert_eq!(
            eval("TIMESTAMP '2026-11-30 12:34:56.25'"),
            Value::string("2026-11-30T12:34:56.250")
        );
        assert_eq!(
            eval("TIMESTAMP '1969-12-31 23:59:59'"),
            Value::string("1969-12-31T23:59:59")
        );
        assert_eq!(eval("DATE '2026-11-30'"), Value::string("2026-11-30"));
        assert_eq!(eval("DATE '1969-12-31'"), Value::string("1969-12-31"));
        assert_eq!(eval("TIME '12:34:56'"), Value::string("12:34:56"));
        assert_eq!(eval("TIME '00:00:01.5'"), Value::string("00:00:01.500"));
    }

    #[test]
    fn timestamps_out_of_range_keep_the_raw_number() {
        assert_eq!(
            eval("'infinity'::TIMESTAMP"),
            Value::string(i64::MAX.to_string())
        );
    }

    #[test]
    fn instants_are_marked_as_utc() {
        let instant = DuckValue::Timestamp(TimeUnit::Microsecond, 1_000_000);
        assert_eq!(
            from_duckdb_instant(instant),
            Value::string("1970-01-01T00:00:01Z")
        );
        assert_eq!(
            from_duckdb_instant(DuckValue::Int(1)),
            Value::integer(1),
            "anything else converts as usual"
        );
    }

    #[test]
    fn nested_values() {
        assert_eq!(
            eval("[1, 2, NULL]"),
            Value::array(vector![Value::integer(1), Value::integer(2), Value::unit()])
        );
        assert_eq!(
            json("{'name': 'a', 'tags': ['x', 'y']}"),
            r#"{"name":"a","tags":["x","y"]}"#
        );
        assert_eq!(json("MAP {'k': 1, 'l': 2}"), r#"{"k":1,"l":2}"#);
        assert_eq!(json("MAP {1: 'one'}"), r#"{"1":"one"}"#);
        assert_eq!(
            eval("'b'::ENUM('a', 'b')"),
            Value::string("b"),
            "an enum is its label"
        );
        assert_eq!(
            eval("'ab'::BLOB"),
            Value::array(vector![Value::integer(97), Value::integer(98)])
        );
    }

    #[test]
    fn intervals_keep_their_three_parts() {
        assert_eq!(
            json("INTERVAL '1 month 2 days 3 seconds'"),
            r#"{"days":2,"months":1,"nanos":3000000000}"#
        );
    }

    #[test]
    fn params_from_an_input() {
        assert_eq!(to_params(&Value::unit()), vec![]);
        assert_eq!(
            to_params(&Value::string("a")),
            vec![DuckValue::Text("a".to_string())]
        );
        assert_eq!(
            to_params(&Value::array(vector![
                Value::integer(1),
                Value::number(2.5),
                Value::boolean(true),
                Value::unit(),
                Value::array(vector![Value::integer(1), Value::integer(2)]),
            ])),
            vec![
                DuckValue::BigInt(1),
                DuckValue::Double(2.5),
                DuckValue::Boolean(true),
                DuckValue::Null,
                DuckValue::Text("[1,2]".to_string()),
            ]
        );
    }
}

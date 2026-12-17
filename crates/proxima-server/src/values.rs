//! JSON for both packed and edited properties. Keep Arrow's ISO formatting for dates and timestamps.

use arrow_array::{Array, Date32Array, TimestampMicrosecondArray};
use arrow_cast::display::{ArrayFormatter, FormatOptions};
use proxima_core::value::Value;
use serde_json::Value as Json;


pub fn json(value: Value) -> Json {
    match value {
        Value::Null => Json::Null,
        Value::Str(text) => text.into(),
        Value::Integer(n) => n.into(),
        Value::Long(n) => n.into(),
        Value::Num(n) => n.into(),
        Value::Bool(b) => b.into(),
        Value::Date(days) => formatted(&Date32Array::from(vec![days])),
        Value::Timestamp(micros) => formatted(&TimestampMicrosecondArray::from(vec![micros])),
    }
}


fn formatted(array: &dyn Array) -> Json {
    match ArrayFormatter::try_new(array, &FormatOptions::default()) {
        Ok(formatter) => formatter.value(0).to_string().into(),
        Err(_) => Json::Null,
    }
}

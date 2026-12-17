//! One property value, with the same precision and time units as its Arrow column.

use arrow_array::cast::AsArray;
use arrow_array::types::{
    Date32Type, Float64Type, Int32Type, Int64Type, TimestampMicrosecondType, UInt8Type, UInt16Type,
};
use arrow_schema::DataType;

use crate::node::{Id, NodeLocalId};
use crate::property::{PropertyColumn, PropertyKind};


#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Str(String),
    Integer(i32),
    Long(i64),
    Num(f64),
    Bool(bool),
    /// Days since the Unix epoch.
    Date(i32),
    /// Microseconds since the Unix epoch.
    Timestamp(i64),
}


impl Value {
    /// Null is valid in every property column.
    pub fn kind(&self) -> Option<PropertyKind> {
        Some(match self {
            Self::Null => return None,
            Self::Str(_) => PropertyKind::String,
            Self::Integer(_) => PropertyKind::Integer,
            Self::Long(_) => PropertyKind::Long,
            Self::Num(_) => PropertyKind::Double,
            Self::Bool(_) => PropertyKind::Boolean,
            Self::Date(_) => PropertyKind::Date,
            Self::Timestamp(_) => PropertyKind::Timestamp,
        })
    }
}


impl PropertyColumn {
    /// Reads one cell, decoding string dictionaries only for the requested row.
    pub fn value_at(&self, node: NodeLocalId) -> Value {
        if !self.has_value(node) {
            return Value::Null;
        }

        let row = node.index();
        let values = &self.values;

        match self.kind {
            PropertyKind::Integer => Value::Integer(values.as_primitive::<Int32Type>().value(row)),
            PropertyKind::Long => Value::Long(values.as_primitive::<Int64Type>().value(row)),
            PropertyKind::Double => Value::Num(values.as_primitive::<Float64Type>().value(row)),
            PropertyKind::Boolean => Value::Bool(values.as_boolean().value(row)),
            PropertyKind::Date => Value::Date(values.as_primitive::<Date32Type>().value(row)),
            PropertyKind::Timestamp => {
                Value::Timestamp(values.as_primitive::<TimestampMicrosecondType>().value(row))
            }
            PropertyKind::String => {
                let text = match values.data_type() {
                    DataType::Dictionary(key, _) if **key == DataType::UInt8 => {
                        let dict = values.as_dictionary::<UInt8Type>();
                        dict.values()
                            .as_string::<i32>()
                            .value(dict.keys().value(row) as usize)
                    }
                    DataType::Dictionary(_, _) => {
                        let dict = values.as_dictionary::<UInt16Type>();
                        dict.values()
                            .as_string::<i32>()
                            .value(dict.keys().value(row) as usize)
                    }
                    _ => values.as_string::<i32>().value(row),
                };

                Value::Str(text.to_owned())
            }
        }
    }
}

//! Graph bindings become one Arrow batch. A variable column holds identity, while a property column
//! holds its typed values. Missing properties in a union of node types are typed nulls.

use std::collections::HashMap;
use std::sync::Arc;

use datafusion::arrow::array::{ArrayRef, RecordBatch, UInt64Array};
use datafusion::common::ScalarValue as Scalar;
use proxima_core::keys::Key;
use proxima_core::node::{Id, NodeGlobalId, NodeTypeId};
use proxima_kinetic::{Value, View};

use super::Rows;
use super::walk::Binding;
use crate::QueryError;
use crate::logical::Input;


/// A label scan shares untouched Arrow arrays with the packed graph, including dictionary columns.
pub(super) fn scan(
    view: &View,
    t: NodeTypeId,
    inputs: &[Input],
) -> Result<RecordBatch, QueryError> {
    let ids: ArrayRef = Arc::new(UInt64Array::from_iter_values(
        view.nodes(t).map(|g| g.index() as u64),
    ));
    let mut columns = vec![("witness".to_string(), ids.clone())];
    let node_type = &view.base().node_types[t];

    for (i, input) in inputs.iter().enumerate() {
        let values = match input {
            Input::Variable(_) => ids.clone(),
            Input::Property(_, name, _) if *name == node_type.primary_key_column => {
                view.key_column(t).values
            }
            Input::Property(_, name, _) => {
                view.property_column(t, name)?
                    .expect("checked column")
                    .values
            }
        };
        columns.push((format!("v{i}"), values));
    }

    Ok(RecordBatch::try_from_iter(columns)?)
}


pub(super) fn batch(view: &View, inputs: &[Input], rows: &Rows) -> Result<RecordBatch, QueryError> {
    let ids = UInt64Array::from_iter_values(0..rows.len() as u64);
    let mut columns: Vec<(String, ArrayRef)> = vec![("witness".into(), Arc::new(ids))];
    let mut link_ids = HashMap::new();

    for (i, input) in inputs.iter().enumerate() {
        let values: ArrayRef = match input {
            Input::Variable(v) => {
                Arc::new(UInt64Array::from_iter_values((0..rows.len()).map(|row| {
                    match rows.binding(row, *v) {
                        Binding::Node(n) => n.index() as u64,
                        Binding::Link(edge) => {
                            let id = link_ids.len() as u64;
                            *link_ids.entry(edge).or_insert(id)
                        }
                    }
                })))
            }
            Input::Property(v, name, kind) => {
                let null = Scalar::try_new_null(&kind.data_type())?;
                if rows.len() == 0 {
                    null.to_array_of_size(0)?
                } else {
                    let cells = (0..rows.len()).map(|row| {
                        let Binding::Node(node) = rows.binding(row, *v) else {
                            unreachable!("property belongs to a node")
                        };
                        let value = property(view, node, name);
                        scalar(value).unwrap_or_else(|| null.clone())
                    });
                    Scalar::iter_to_array(cells)?
                }
            }
        };
        columns.push((format!("v{i}"), values));
    }

    Ok(RecordBatch::try_from_iter(columns)?)
}


fn property(view: &View, node: NodeGlobalId, name: &str) -> Value {
    let t = view.node_type(node).expect("bound node is visible");
    if view.base().node_types[t].primary_key_column == name {
        return match view.key(node).expect("visible node has a key") {
            Key::Int(n) => Value::Long(n),
            Key::Text(s) => Value::Str(s.to_owned()),
        };
    }

    view.property(node, name).unwrap_or(Value::Null)
}


fn scalar(value: Value) -> Option<Scalar> {
    Some(match value {
        Value::Null => return None,
        Value::Str(s) => Scalar::Utf8(Some(s)),
        Value::Integer(n) => Scalar::Int32(Some(n)),
        Value::Long(n) => Scalar::Int64(Some(n)),
        Value::Num(n) => Scalar::Float64(Some(n)),
        Value::Bool(b) => Scalar::Boolean(Some(b)),
        Value::Date(n) => Scalar::Date32(Some(n)),
        Value::Timestamp(n) => Scalar::TimestampMicrosecond(Some(n), None),
    })
}


pub(super) fn value(column: &ArrayRef, row: usize) -> Result<Value, QueryError> {
    let scalar = Scalar::try_from_array(column, row)?;
    if scalar.is_null() {
        return Ok(Value::Null);
    }

    let scalar = match scalar {
        Scalar::Dictionary(_, value) => *value,
        value => value,
    };

    Ok(match scalar {
        Scalar::Int32(Some(n)) => Value::Integer(n),
        Scalar::Int64(Some(n)) => Value::Long(n),
        Scalar::Float64(Some(n)) => Value::Num(n),
        Scalar::Boolean(Some(b)) => Value::Bool(b),
        Scalar::Utf8(Some(s)) | Scalar::Utf8View(Some(s)) | Scalar::LargeUtf8(Some(s)) => {
            Value::Str(s)
        }
        Scalar::Date32(Some(n)) => Value::Date(n),
        Scalar::TimestampMicrosecond(Some(n), _) => Value::Timestamp(n),
        other => {
            return Err(QueryError::Invalid(format!(
                "unsupported result type {}",
                other.data_type()
            )));
        }
    })
}

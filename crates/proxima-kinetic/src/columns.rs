//! Arrow scans and rebuilds use the same visible rows, in the order returned by View::nodes.

use std::sync::Arc;

use arrow_array::{
    ArrayRef, BooleanArray, Date32Array, Float64Array, Int32Array, Int64Array, StringArray,
    TimestampMicrosecondArray, UInt32Array,
};
use arrow_schema::{ArrowError, DataType};
use arrow_select::interleave::interleave;
use arrow_select::take::take;
use proxima_core::node::{Id, NodeGlobalId, NodeTypeId};
use proxima_core::property::{PropertyColumn, PropertyKind};

use crate::{Value, View};


impl View {
    /// Project one property onto the visible rows. An unchanged column shares its original Arrow buffers.
    pub fn property_column(
        &self,
        t: NodeTypeId,
        name: &str,
    ) -> Result<Option<PropertyColumn>, ArrowError> {
        if t.index() >= self.graph.node_types.len() {
            return Ok(None);
        }

        let columns = &self.graph.node_types[t].properties;
        let Some(index) = columns.iter().position(|p| p.name == name) else {
            return Ok(None);
        };

        if self.added.is_empty()
            && self.deleted.is_empty()
            && !self.changes.contains_key(&(t, index))
        {
            return Ok(Some(columns[index].clone()));
        }

        let nodes: Vec<_> = self.nodes(t).collect();
        self.column(t, &nodes, index, &columns[index]).map(Some)
    }


    // New nodes always follow the packed rows, even when a deletion left the total count unchanged.
    fn has_additions(&self, nodes: &[NodeGlobalId]) -> bool {
        nodes.last().is_some_and(|&g| self.addition(g).is_some())
    }


    pub(crate) fn same_rows(&self, t: NodeTypeId, nodes: &[NodeGlobalId]) -> bool {
        self.graph.node_type_mappings.count(t) == nodes.len() && !self.has_additions(nodes)
    }


    pub(crate) fn column(
        &self,
        t: NodeTypeId,
        nodes: &[NodeGlobalId],
        index: usize,
        column: &PropertyColumn,
    ) -> Result<PropertyColumn, ArrowError> {
        let changes = self.changes.get(&(t, index));
        let map = &self.graph.node_type_mappings;

        if changes.is_none() && self.same_rows(t, nodes) {
            return Ok(column.clone());
        }

        if changes.is_none() && !self.has_additions(nodes) {
            let rows = UInt32Array::from_iter_values(
                nodes.iter().map(|&g| map.position(t, g).index() as u32),
            );
            return Ok(PropertyColumn {
                values: take(&column.values, &rows, None)?,
                ..column.clone()
            });
        }

        let mut edits = Vec::new();
        let indices: Vec<_> = nodes
            .iter()
            .map(|&g| {
                let value = changes.and_then(|values| values.get(&g));
                if value.is_none() && self.addition(g).is_none() {
                    return (0, map.position(t, g).index());
                }

                edits.push(value.unwrap_or(&Value::Null));
                (1, edits.len() - 1)
            })
            .collect();

        // Old dictionary codes cannot represent new strings. Merge text, then let the column choose its encoding.
        let packed = match column.values.data_type() {
            DataType::Dictionary(_, _) => arrow_cast::cast(&column.values, &DataType::Utf8)?,
            _ => column.values.clone(),
        };
        let edits = edit_array(column.kind, &edits);
        let merged = interleave(&[packed.as_ref(), edits.as_ref()], &indices)?;

        PropertyColumn::new(&column.name, column.kind, &merged)
    }
}


/// Only the changed cells need converting from Rust values. Each was checked when its action was applied.
fn edit_array(kind: PropertyKind, edits: &[&Value]) -> ArrayRef {
    macro_rules! typed {
        ($array:ty, $variant:ident) => {
            Arc::new(<$array>::from_iter(edits.iter().map(|v| match v {
                Value::$variant(x) => Some(*x),
                Value::Null => None,
                _ => unreachable!("checked property kind"),
            })))
        };
    }

    match kind {
        PropertyKind::Integer => typed!(Int32Array, Integer),
        PropertyKind::Long => typed!(Int64Array, Long),
        PropertyKind::Double => typed!(Float64Array, Num),
        PropertyKind::Boolean => typed!(BooleanArray, Bool),
        PropertyKind::Date => typed!(Date32Array, Date),
        PropertyKind::Timestamp => typed!(TimestampMicrosecondArray, Timestamp),
        PropertyKind::String => Arc::new(StringArray::from_iter(edits.iter().map(|v| match v {
            Value::Str(s) => Some(s.as_str()),
            Value::Null => None,
            _ => unreachable!("checked string property"),
        }))),
    }
}

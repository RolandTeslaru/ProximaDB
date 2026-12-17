//! Compact one view into a new Graph. Keep the existing layout within each type, append new nodes,
//! and remap both ends of each surviving link. Keys and properties use the same row order.

use std::sync::Arc;

use arrow_array::{ArrayRef, Int64Array, StringArray};
use arrow_schema::ArrowError;
use proxima_collections::{Id, IndexVec};
use proxima_core::graph::Graph;
use proxima_core::keys::{Key, PrimaryKeyMap};
use proxima_core::link::{Direction, LinkOffset, LinkType};
use proxima_core::node::{NodeGlobalId, NodeLocalId, NodeType, NodeTypeId, NodeTypeMap};
use proxima_core::property::{PropertyColumn, PropertyKind};

use crate::View;


impl View {
    /// Materialize exactly this view, for a rebuild or for proxima_load::snapshot::write.
    pub fn pack(&self) -> Result<Graph, ArrowError> {
        let mut node_types = IndexVec::new();
        let mut positions = vec![NodeLocalId::ZERO; self.graph.node_count() + self.added.len()];
        let mut counts = Vec::new();

        for (t, base) in self.graph.node_types.iter_ids() {
            let nodes: Vec<_> = self.nodes(t).collect();
            for (i, node) in nodes.iter().enumerate() {
                positions[node.index()] = NodeLocalId::try_new(i).ok_or_else(|| {
                    ArrowError::InvalidArgumentError(format!(
                        "too many nodes of type {}",
                        base.name
                    ))
                })?;
            }

            let key = self.keys_for(t, &nodes);
            let properties = base
                .properties
                .iter()
                .enumerate()
                .map(|(index, column)| self.column(t, &nodes, index, column))
                .collect::<Result<_, _>>()?;

            counts.push(nodes.len());
            node_types.push(NodeType {
                name: base.name.clone(),
                primary_key_column: base.primary_key_column.clone(),
                key,
                properties,
            });
        }

        let node_type_mappings = NodeTypeMap::from_counts(&counts);
        let pk_map = PrimaryKeyMap::build(&node_types, &node_type_mappings);
        let mut link_types = IndexVec::new();

        for (r, link) in self.graph.link_types.iter_ids() {
            let mut pairs = Vec::with_capacity(link.forward.len());
            for from in self.nodes(link.from_type) {
                for to in self.neighbors(from, r, Direction::Forward) {
                    pairs.push((positions[from.index()], positions[to.index()]));
                }
            }

            if pairs.len() > LinkOffset::MAX {
                return Err(ArrowError::InvalidArgumentError(format!(
                    "too many links of type {}",
                    link.name
                )));
            }

            link_types.push(LinkType::build(
                &link.name,
                link.from_type,
                link.to_type,
                node_type_mappings.count(link.from_type),
                node_type_mappings.count(link.to_type),
                &pairs,
            ));
        }

        Ok(Graph {
            node_types,
            node_type_mappings,
            link_types,
            pk_map,
        })
    }


    /// Primary keys in the same visible row order as property_column.
    pub fn key_column(&self, t: NodeTypeId) -> PropertyColumn {
        if self.added.is_empty() && self.deleted.is_empty() {
            return self.graph.node_types[t].key.clone();
        }

        self.keys_for(t, &self.nodes(t).collect::<Vec<_>>())
    }


    fn keys_for(&self, t: NodeTypeId, nodes: &[NodeGlobalId]) -> PropertyColumn {
        let base = &self.graph.node_types[t].key;
        if self.same_rows(t, nodes) {
            return base.clone();
        }

        let keys = nodes.iter().map(|&g| self.key(g).expect("visible node"));
        let values: ArrayRef = match base.kind {
            PropertyKind::Long => {
                Arc::new(Int64Array::from_iter_values(keys.map(|key| match key {
                    Key::Int(n) => n,
                    _ => unreachable!("checked integer key"),
                })))
            }
            PropertyKind::String => {
                Arc::new(StringArray::from_iter_values(keys.map(|key| match key {
                    Key::Text(s) => s,
                    _ => unreachable!("checked text key"),
                })))
            }
            _ => unreachable!("keys are integers or text"),
        };

        PropertyColumn {
            name: base.name.clone(),
            kind: base.kind,
            values,
        }
    }
}

//! One atomic view across the node types and their independent sequences. Node numbers belong to this view and may change at the next rebuild.

use std::sync::Arc;

use imbl::{HashMap, HashSet, Vector};
use proxima_core::graph::Graph;
use proxima_core::keys::Key;
use proxima_core::node::{Id, IndexVec, NodeGlobalId, NodeLocalId, NodeTypeId};

use crate::links::Links;
use crate::{NodeKey, Value};


#[derive(Clone)]
pub struct View {
    pub(crate) graph: Arc<Graph>,
    pub(crate) sequences: IndexVec<NodeTypeId, u64>,
    pub(crate) added: Vector<NodeKey>,
    pub(crate) keys: HashMap<NodeKey, NodeGlobalId>,
    pub(crate) deleted: HashSet<NodeGlobalId>,
    /// Changes grouped by column so untouched Arrow arrays can stay shared on a scan or rebuild.
    pub(crate) changes: HashMap<(NodeTypeId, usize), HashMap<NodeGlobalId, Value>>,
    pub(crate) links: Links,
    pub(crate) link_count: usize,
}


impl View {
    pub(crate) fn new(graph: Arc<Graph>, sequences: IndexVec<NodeTypeId, u64>) -> Self {
        let link_count = graph.link_types.iter().map(|l| l.forward.len()).sum();

        Self {
            graph,
            sequences,
            added: Vector::new(),
            keys: HashMap::new(),
            deleted: HashSet::new(),
            changes: HashMap::new(),
            links: Links::default(),
            link_count,
        }
    }


    /// Last published action for this node type, including links originating from it.
    pub fn sequence(&self, node_type: NodeTypeId) -> u64 {
        self.sequences[node_type]
    }


    /// Checkpoint these positions alongside the graph from this same view.
    pub fn sequences(&self) -> &IndexVec<NodeTypeId, u64> {
        &self.sequences
    }


    /// The packed base for schema inspection. Use the view for data reads, including pending edits.
    pub fn base(&self) -> &Graph {
        &self.graph
    }


    /// Size a node-indexed array for this view. Deleted nodes leave holes until compaction.
    pub fn node_slots(&self) -> usize {
        self.graph.node_count() + self.added.len()
    }


    /// A traversal can read packed tables directly while only property values have changed.
    pub fn packed_topology(&self) -> Option<&Graph> {
        (self.added.is_empty() && self.deleted.is_empty() && self.links.is_empty())
            .then_some(&self.graph)
    }


    pub fn node_count(&self) -> usize {
        self.node_slots() - self.deleted.len()
    }


    pub fn link_count(&self) -> usize {
        self.link_count
    }


    pub fn find(&self, t: NodeTypeId, key: Key<'_>) -> Option<NodeGlobalId> {
        if t.index() >= self.graph.node_types.len() {
            return None;
        }

        if self.keys.is_empty() {
            return self
                .graph
                .find(t, key)
                .filter(|g| !self.deleted.contains(g));
        }

        self.lookup(&NodeKey::new(t, key))
    }


    pub(crate) fn lookup(&self, node: &NodeKey) -> Option<NodeGlobalId> {
        self.keys
            .get(node)
            .copied()
            .or_else(|| self.graph.find(node.node_type, node.key()))
            .filter(|g| !self.deleted.contains(g))
    }


    pub fn node_type(&self, node: NodeGlobalId) -> Option<NodeTypeId> {
        if self.deleted.contains(&node) {
            return None;
        }

        match self.addition(node) {
            Some(index) => self.added.get(index).map(|key| key.node_type),
            None => Some(self.graph.node_type_mappings.type_of(node)),
        }
    }


    pub fn key(&self, node: NodeGlobalId) -> Option<Key<'_>> {
        let t = self.node_type(node)?;

        Some(match self.addition(node) {
            Some(index) => self.added[index].key(),
            None => {
                let local = self.graph.node_type_mappings.position(t, node);
                self.graph.node_types[t].key_at(local)
            }
        })
    }


    /// Visible nodes of one type in column order. Deleted positions never get reused within a generation.
    pub fn nodes(&self, t: NodeTypeId) -> impl Iterator<Item = NodeGlobalId> + '_ {
        let map = &self.graph.node_type_mappings;
        let first = map.first(t);
        let packed = (0..map.count(t)).map(move |i| NodeLocalId::new(i).to_global(first));
        let added = self
            .added
            .iter()
            .enumerate()
            .filter(move |(_, key)| key.node_type == t)
            .map(|(i, _)| NodeGlobalId::new(self.graph.node_count() + i));

        packed.chain(added).filter(|g| !self.deleted.contains(g))
    }


    /// A missing node or column returns None. A present column without a value returns Some(Value::Null).
    pub fn property(&self, node: NodeGlobalId, name: &str) -> Option<Value> {
        let t = self.node_type(node)?;
        let columns = &self.graph.node_types[t].properties;
        let index = columns.iter().position(|p| p.name == name)?;

        Some(self.cell(t, node, index))
    }


    /// All properties in schema order, including nulls.
    pub fn properties(&self, node: NodeGlobalId) -> Option<impl Iterator<Item = (&str, Value)>> {
        let t = self.node_type(node)?;
        let columns = &self.graph.node_types[t].properties;

        Some(
            columns
                .iter()
                .enumerate()
                .map(move |(i, p)| (p.name.as_str(), self.cell(t, node, i))),
        )
    }


    fn cell(&self, t: NodeTypeId, node: NodeGlobalId, index: usize) -> Value {
        if let Some(value) = self
            .changes
            .get(&(t, index))
            .and_then(|values| values.get(&node))
        {
            return value.clone();
        }

        if self.addition(node).is_some() {
            return Value::Null;
        }

        let local = self.graph.node_type_mappings.position(t, node);
        self.graph.node_types[t].properties[index].value_at(local)
    }


    pub(crate) fn addition(&self, node: NodeGlobalId) -> Option<usize> {
        node.index().checked_sub(self.graph.node_count())
    }
}

//! Actions name nodes by their primary keys. A rebuild may change every node number while the action is waiting.

use std::sync::Arc;

use proxima_core::keys::Key;
use proxima_core::link::LinkTypeId;
use proxima_core::node::{Id, NodeGlobalId, NodeTypeId};
use proxima_core::property::PropertyKind;

use crate::{Value, View};


#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum OwnedKey {
    Int(i64),
    Text(Arc<str>),
}


/// A node's identity across generations. Integer and text keys are distinct.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct NodeKey {
    pub node_type: NodeTypeId,
    key: OwnedKey,
}


impl NodeKey {
    pub fn new(node_type: NodeTypeId, key: Key<'_>) -> Self {
        let key = match key {
            Key::Int(n) => OwnedKey::Int(n),
            Key::Text(s) => OwnedKey::Text(s.into()),
        };

        Self { node_type, key }
    }


    pub fn key(&self) -> Key<'_> {
        match &self.key {
            OwnedKey::Int(n) => Key::Int(*n),
            OwnedKey::Text(s) => Key::Text(s),
        }
    }
}


/// Edits run in order, so an action can add a node, set its properties and link it to another node.
#[derive(Clone, Debug)]
pub enum Edit {
    AddNode(NodeKey),
    DeleteNode(NodeKey),
    SetProperty {
        node: NodeKey,
        property: String,
        value: Value,
    },
    AddLink {
        link_type: LinkTypeId,
        from: NodeKey,
        to: NodeKey,
    },
    /// Removes one copy when there are parallel links. A missing link is a no-op.
    RemoveLink {
        link_type: LinkTypeId,
        from: NodeKey,
        to: NodeKey,
    },
}


impl Edit {
    /// A link has a single owner even though its two adjacency tables change together.
    pub fn source_type(&self) -> NodeTypeId {
        match self {
            Self::AddNode(node) | Self::DeleteNode(node) | Self::SetProperty { node, .. } => {
                node.node_type
            }
            Self::AddLink { from, .. } | Self::RemoveLink { from, .. } => from.node_type,
        }
    }
}


#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum EditError {
    #[error("sequence {sequence} for {node_type:?} is not newer than {published}")]
    Stale {
        node_type: NodeTypeId,
        sequence: u64,
        published: u64,
    },
    #[error("no sequence for node type {0:?}")]
    MissingSequence(NodeTypeId),
    #[error("more than one sequence for node type {0:?}")]
    DuplicateSequence(NodeTypeId),
    #[error("no edits belong to node type {0:?}")]
    UnusedSequence(NodeTypeId),
    #[error("an action needs at least one node type sequence")]
    EmptySequences,
    #[error("expected {expected} node type sequences in the snapshot, got {actual}")]
    SequenceCount { expected: usize, actual: usize },
    #[error("unknown node type {0:?}")]
    UnknownNodeType(NodeTypeId),
    #[error("invalid key for node type {0:?}")]
    InvalidKey(NodeTypeId),
    #[error("node already exists: {0:?}")]
    Duplicate(NodeKey),
    #[error("no such node: {0:?}")]
    Missing(NodeKey),
    #[error("no property {name} on node type {node_type:?}")]
    UnknownProperty { node_type: NodeTypeId, name: String },
    #[error("property {name} requires {expected:?}")]
    WrongKind {
        name: String,
        expected: PropertyKind,
    },
    #[error("unknown link type {0:?}")]
    UnknownLinkType(LinkTypeId),
    #[error("the endpoints do not fit link type {0:?}")]
    WrongEndpoints(LinkTypeId),
}


impl View {
    pub(crate) fn edit(&mut self, edit: &Edit) -> Result<(), EditError> {
        match edit {
            Edit::AddNode(node) => {
                if self.resolve(node)?.is_some() {
                    return Err(EditError::Duplicate(node.clone()));
                }

                let id = NodeGlobalId::new(self.graph.node_count() + self.added.len());
                self.added.push_back(node.clone());
                self.keys.insert(node.clone(), id);
            }
            Edit::DeleteNode(node) => {
                let id = self.require(node)?;
                self.link_count -= self.incident_links(id);
                self.deleted.insert(id);
            }
            Edit::SetProperty {
                node,
                property,
                value,
            } => {
                let id = self.require(node)?;
                let columns = &self.graph.node_types[node.node_type].properties;
                let Some(index) = columns.iter().position(|p| p.name == *property) else {
                    return Err(EditError::UnknownProperty {
                        node_type: node.node_type,
                        name: property.clone(),
                    });
                };

                let expected = columns[index].kind;
                if value.kind().is_some_and(|kind| kind != expected) {
                    return Err(EditError::WrongKind {
                        name: property.clone(),
                        expected,
                    });
                }

                self.changes
                    .entry((node.node_type, index))
                    .or_default()
                    .insert(id, value.clone());
            }
            Edit::AddLink {
                link_type,
                from,
                to,
            }
            | Edit::RemoveLink {
                link_type,
                from,
                to,
            } => {
                if link_type.index() >= self.graph.link_types.len() {
                    return Err(EditError::UnknownLinkType(*link_type));
                }

                let link = &self.graph.link_types[*link_type];
                if link.from_type != from.node_type || link.to_type != to.node_type {
                    return Err(EditError::WrongEndpoints(*link_type));
                }

                let from = self.require(from)?;
                let to = self.require(to)?;
                self.edit_link(*link_type, from, to, matches!(edit, Edit::AddLink { .. }));
            }
        }

        Ok(())
    }


    fn resolve(&self, node: &NodeKey) -> Result<Option<NodeGlobalId>, EditError> {
        let t = node.node_type;
        if t.index() >= self.graph.node_types.len() {
            return Err(EditError::UnknownNodeType(t));
        }

        match (self.graph.node_types[t].key.kind, node.key()) {
            (PropertyKind::Long, Key::Int(_)) => {}
            (PropertyKind::String, Key::Text(s)) if !s.is_empty() => {}
            _ => return Err(EditError::InvalidKey(t)),
        }

        Ok(self.lookup(node))
    }


    fn require(&self, node: &NodeKey) -> Result<NodeGlobalId, EditError> {
        self.resolve(node)?
            .ok_or_else(|| EditError::Missing(node.clone()))
    }
}

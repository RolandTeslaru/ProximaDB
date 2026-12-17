//! Single-writer publication and rebuild catch-up. Readers only lock long enough to clone the current Arc.
//! A writer holds the writer lock through validation and publication, never through packing the graph.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, RwLock};

use arrow_schema::ArrowError;
use proxima_core::graph::Graph;
use proxima_core::node::{Id, IndexVec, NodeTypeId};

use crate::{Edit, EditError, View};


struct Action {
    sequences: BTreeMap<NodeTypeId, u64>,
    edits: Vec<Edit>,
}


impl Action {
    fn new(
        positions: impl IntoIterator<Item = (NodeTypeId, u64)>,
        edits: Vec<Edit>,
    ) -> Result<Self, EditError> {
        let mut owners = BTreeSet::new();
        for edit in &edits {
            owners.insert(edit.source_type());
        }

        let mut sequences = BTreeMap::new();
        for (t, sequence) in positions {
            if sequences.insert(t, sequence).is_some() {
                return Err(EditError::DuplicateSequence(t));
            }

            // Only empty batches may advance a stream with no graph changes.
            if !edits.is_empty() && !owners.remove(&t) {
                return Err(EditError::UnusedSequence(t));
            }
        }

        if let Some(&t) = owners.first() {
            return Err(EditError::MissingSequence(t));
        }

        if sequences.is_empty() {
            return Err(EditError::EmptySequences);
        }

        Ok(Self { sequences, edits })
    }
}


pub struct Store {
    current: RwLock<Arc<View>>,
    /// While a rebuild runs, collect whole actions committed after its starting view.
    writer: Mutex<Option<Vec<Action>>>,
}


#[derive(Debug, thiserror::Error)]
pub enum RebuildError {
    #[error("another rebuild is in progress")]
    InProgress,
    #[error("packing the graph failed: {0}")]
    Pack(#[from] ArrowError),
    #[error("replaying an action against the rebuilt graph failed: {0}")]
    Replay(#[from] EditError),
}


impl Store {
    pub fn new(graph: impl Into<Arc<Graph>>) -> Self {
        let graph = graph.into();
        let sequences = IndexVec::filled(graph.node_types.len(), 0);

        Self::from_view(View::new(graph, sequences))
    }


    /// Restore the sequences captured with this snapshot, in its node type order.
    pub fn starting_at(
        graph: impl Into<Arc<Graph>>,
        sequences: IndexVec<NodeTypeId, u64>,
    ) -> Result<Self, EditError> {
        let graph = graph.into();
        if sequences.len() != graph.node_types.len() {
            return Err(EditError::SequenceCount {
                expected: graph.node_types.len(),
                actual: sequences.len(),
            });
        }

        Ok(Self::from_view(View::new(graph, sequences)))
    }


    fn from_view(view: View) -> Self {
        Self {
            current: RwLock::new(Arc::new(view)),
            writer: Mutex::new(None),
        }
    }


    /// Pin a consistent view for the entire query, even across a rebuild.
    pub fn view(&self) -> Arc<View> {
        self.current.read().expect("publication lock").clone()
    }


    /// Supply one sequence per edited node type. Links belong to the source type only.
    /// All sequences and edits publish together. An empty edit list advances the named streams.
    pub fn apply(
        &self,
        sequences: impl IntoIterator<Item = (NodeTypeId, u64)>,
        edits: Vec<Edit>,
    ) -> Result<Arc<View>, EditError> {
        let action = Action::new(sequences, edits)?;
        let mut writer = self.writer.lock().expect("single writer");
        let mut next = (*self.view()).clone();

        next.apply(&action)?;

        if let Some(backlog) = writer.as_mut() {
            backlog.push(action);
        }

        Ok(self.publish(next))
    }


    fn publish(&self, view: View) -> Arc<View> {
        let next = Arc::new(view);
        let old = std::mem::replace(
            &mut *self.current.write().expect("publication lock"),
            next.clone(),
        );

        // Releasing the last reference can free an entire graph. Do that outside the publication lock.
        drop(old);
        next
    }


    /// Capture the current view before handing compaction to a worker. Only one rebuild can be active.
    pub fn begin_rebuild(&self) -> Result<Rebuild<'_>, RebuildError> {
        let mut writer = self.writer.lock().expect("single writer");
        if writer.is_some() {
            return Err(RebuildError::InProgress);
        }

        *writer = Some(Vec::new());
        Ok(Rebuild {
            store: self,
            start: self.view(),
        })
    }


    /// Compact on the calling thread. Readers and writers can continue during the build.
    pub fn rebuild(&self) -> Result<Arc<View>, RebuildError> {
        self.begin_rebuild()?.finish()
    }
}


/// A pending rebuild. Dropping it cancels the build without losing any concurrent writes.
#[must_use]
pub struct Rebuild<'a> {
    store: &'a Store,
    start: Arc<View>,
}


impl Rebuild<'_> {
    /// Pack the starting view, replay whole actions in commit order, then swap views under the writer lock.
    pub fn finish(self) -> Result<Arc<View>, RebuildError> {
        let graph = self.start.pack()?;
        let mut next = View::new(Arc::new(graph), self.start.sequences.clone());

        // Bound the rounds so a continuous stream of writes cannot starve the swap.
        const MAX_ROUNDS: usize = 50;
        for _ in 0..MAX_ROUNDS {
            let mut writer = self.store.writer.lock().expect("single writer");
            let actions = std::mem::take(writer.as_mut().expect("active rebuild"));

            if actions.is_empty() {
                return Ok(self.store.publish(next));
            }

            drop(writer);
            for action in &actions {
                next.apply(action)?;
            }
        }

        let writer = self.store.writer.lock().expect("single writer");
        for action in writer.as_ref().expect("active rebuild") {
            next.apply(action)?;
        }

        Ok(self.store.publish(next))
    }
}


impl Drop for Rebuild<'_> {
    fn drop(&mut self) {
        let backlog = self.store.writer.lock().expect("single writer").take();
        drop(backlog);
    }
}


impl View {
    fn apply(&mut self, action: &Action) -> Result<(), EditError> {
        for (&node_type, &sequence) in &action.sequences {
            if node_type.index() >= self.sequences.len() {
                return Err(EditError::UnknownNodeType(node_type));
            }

            let published = self.sequence(node_type);
            if sequence <= published {
                return Err(EditError::Stale {
                    node_type,
                    sequence,
                    published,
                });
            }
        }

        for edit in &action.edits {
            self.edit(edit)?;
        }

        for (&node_type, &sequence) in &action.sequences {
            self.sequences[node_type] = sequence;
        }

        Ok(())
    }
}

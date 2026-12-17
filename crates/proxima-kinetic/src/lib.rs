//! Live edits over a packed ProximaDB graph.
//!
//! Each action edits a private copy of the current view. Persistent collections share unchanged branches,
//! including across deletes. Publishing swaps one Arc, so readers never hold a lock while walking the graph.
//! A rebuild packs a captured view and replays concurrent actions by key before publishing the new layout.
//!
//! ```no_run
//! # use proxima_core::graph::Graph;
//! # fn example(graph: Graph) -> Result<(), Box<dyn std::error::Error>> {
//! use proxima_core::keys::Key;
//! use proxima_kinetic::{Edit, NodeKey, Store, Value};
//!
//! let store = Store::new(graph);
//! let before = store.view();
//! let user = before.base().node_type_id("User").unwrap();
//! let ana = NodeKey::new(user, Key::Text("ana"));
//!
//! let after = store.apply([(user, 1)], vec![
//!     Edit::AddNode(ana.clone()),
//!     Edit::SetProperty { node: ana, property: "active".into(), value: Value::Bool(true) },
//! ])?;
//!
//! assert_eq!(after.sequence(user), 1);
//! assert!(before.find(user, Key::Text("ana")).is_none());
//! let id = after.find(user, Key::Text("ana")).unwrap();
//! assert_eq!(after.property(id, "active"), Some(Value::Bool(true)));
//! # Ok(())
//! # }
//! ```
//!
//! Edits live in memory. Call [Store::rebuild] to compact them, or [View::pack] to capture a graph for
//! snapshot storage. Keep [View::sequences] with the snapshot and pass them to [Store::starting_at] on restore.

mod columns;
mod edit;
mod links;
mod rebuild;
mod store;
mod view;

pub use edit::{Edit, EditError, NodeKey};
pub use proxima_core::value::Value;
pub use store::{Rebuild, RebuildError, Store};
pub use view::View;

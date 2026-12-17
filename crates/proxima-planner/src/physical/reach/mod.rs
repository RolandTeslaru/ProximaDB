//! A single-source BFS keeps one discovery per node. Count-only queries need just two frontiers
//! and bitsets. For graph results we save a predecessor on discovery and reconstruct only the page
//! that survives DataFusion's filters, grouping, ordering and pagination.

mod expand;

use std::sync::OnceLock;

use proxima_collections::{AtomicBitset, Id};
use proxima_core::link::LinkTypeId;
use proxima_core::node::NodeGlobalId;
use proxima_gql::semantic_analyzer::{CheckedQuery, ValueType, VariableId};
use proxima_kinetic::View;

use super::walk::Binding;
use crate::Link;
use crate::logical::{Access, Reach};
use expand::Expansion;


#[derive(Debug)]
struct Parent {
    previous: NodeGlobalId,
    link_type: LinkTypeId,
    backward: bool,
}


type Parents = Option<Vec<OnceLock<Parent>>>;


pub(super) struct Reached {
    pub count: usize,
    start: Option<NodeGlobalId>,
    end: VariableId,
    endpoints: Vec<NodeGlobalId>,
    parents: Parents,
}


impl Reached {
    pub fn binding(&self, row: usize, variable: VariableId) -> Binding {
        if variable == self.end {
            Binding::Node(self.endpoints[row])
        } else {
            Binding::Node(self.start.expect("row has a start"))
        }
    }


    pub fn path(&self, row: usize) -> Vec<Link> {
        let tree = self
            .parents
            .as_ref()
            .expect("graph projection requested parents");
        let start = self.start.expect("row has a start");
        let mut node = self.endpoints[row];
        let mut links = Vec::new();

        // For + the start can itself be reached by a nonempty cycle. For * its parent is unset.
        while let Some(parent) = tree[node.index()].get() {
            let (from, to) = if parent.backward {
                (node, parent.previous)
            } else {
                (parent.previous, node)
            };
            links.push(Link {
                link_type: parent.link_type,
                from,
                to,
                occurrence: 0,
            });
            node = parent.previous;
            if node == start {
                break;
            }
        }

        links.reverse();
        links
    }
}


pub(super) fn search(view: &View, query: &CheckedQuery, plan: &Reach) -> Reached {
    let (_, hop) = query.reachability().expect("reachability plan");
    let mut result = Reached {
        count: 0,
        start: plan.start,
        end: hop.to,
        endpoints: Vec::new(),
        parents: None,
    };
    let Some(start) = plan.start else {
        return result;
    };
    let target = match plan.target {
        Access::Lookup(None) => return result,
        Access::Lookup(Some(node)) => Some(node),
        Access::Scan => None,
    };

    let slots = view.node_slots();
    if query
        .returns
        .iter()
        .any(|item| item.expr.ty == ValueType::Node)
    {
        result.parents = Some((0..slots).map(|_| OnceLock::new()).collect());
    }

    let types = query.variables[hop.to]
        .bound
        .node_types()
        .expect("node endpoint");
    let all_types = types.len() == view.base().node_types.len();
    let visited = AtomicBitset::new(slots);
    // When the minimum is one, leave the start open for a cycle unless it is excluded anyway.
    if hop.min == 0 || plan.exclude_start {
        visited.test_and_set(start.index());
    }

    let mut expansion = Expansion::new(view, hop);
    let mut frontier = vec![start];
    let mut depth = 0usize;

    while !frontier.is_empty() {
        if depth >= hop.min as usize {
            if plan.count_only && all_types && target.is_none() {
                result.count += frontier.len();
                if depth == 0 && plan.exclude_start {
                    result.count -= 1;
                }
            } else {
                for &node in &frontier {
                    if node == start && plan.exclude_start {
                        continue;
                    }
                    if target.is_some_and(|t| t != node) {
                        continue;
                    }
                    if !all_types && !view.node_type(node).is_some_and(|t| types.contains(&t)) {
                        continue;
                    }

                    result.count += 1;
                    if !plan.count_only {
                        result.endpoints.push(node);
                    }
                    if target.is_some() {
                        return result;
                    }
                }
            }
        }

        if hop.max.is_some_and(|max| depth == max as usize) {
            break;
        }
        frontier = expansion.step(&frontier, &visited, &result.parents);
        depth += 1;
    }

    result
}

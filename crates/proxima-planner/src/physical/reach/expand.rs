//! Direction-optimizing breadth-first expansion. Push from a sparse frontier. For a dense frontier,
//! pull from the unvisited nodes and stop at the first incoming edge from the current level.
//! Switching directions changes the work, never the meaning of the requested arrows.

use proxima_collections::{AtomicBitset, Bitset, Id, IndexVec};
use proxima_core::link::{Direction, LinkTable, LinkTypeId};
use proxima_core::node::{NodeGlobalId, NodeTypeId};
use proxima_gql::semantic_analyzer::Hop;
use proxima_kinetic::View;
use rayon::prelude::*;

use super::{Parent, Parents};


// Same switching thresholds as the prototype (Beamer et al., direction-optimizing BFS).
const ALPHA: usize = 14;
const BETA: usize = 24;
const PARALLEL_MIN: usize = 1024;
const CHUNK: usize = 256;


struct Table<'a> {
    id: LinkTypeId,
    backward: bool,
    base: &'a LinkTable,
    first: NodeGlobalId,
    other: NodeGlobalId,
}


type Tables<'a> = IndexVec<NodeTypeId, Vec<Table<'a>>>;


fn tables<'a>(view: &'a View, hop: &Hop, reverse: bool) -> Tables<'a> {
    let graph = view.base();
    let map = &graph.node_type_mappings;
    let mut tables = IndexVec::from_fn(graph.node_types.len(), |_| Vec::new());

    let sides: &[bool] = match hop.direction {
        Direction::Forward => &[reverse],
        Direction::Backward => &[!reverse],
        Direction::Both => &[false, true],
    };

    for &id in &hop.link_types {
        let link = &graph.link_types[id];
        for &backward in sides {
            let (from, to, base) = if backward {
                (link.to_type, link.from_type, &link.backward)
            } else {
                (link.from_type, link.to_type, &link.forward)
            };

            tables[from].push(Table {
                id,
                backward,
                base,
                first: map.first(from),
                other: map.first(to),
            });
        }
    }

    tables
}


pub(super) struct Expansion<'a> {
    view: &'a View,
    packed: bool,
    outgoing: Tables<'a>,
    incoming: Tables<'a>,
    remaining: usize,
    pulling: bool,
}


impl<'a> Expansion<'a> {
    pub fn new(view: &'a View, hop: &Hop) -> Self {
        let outgoing = tables(view, hop, false);
        let incoming = tables(view, hop, true);
        let remaining = outgoing.iter().flatten().map(|t| t.base.len()).sum();

        Self {
            view,
            packed: view.packed_topology().is_some(),
            outgoing,
            incoming,
            remaining,
            pulling: false,
        }
    }


    #[inline]
    fn node_type(&self, node: NodeGlobalId) -> Option<NodeTypeId> {
        if self.packed {
            Some(self.view.base().node_type_mappings.type_of(node))
        } else {
            self.view.node_type(node)
        }
    }


    /// Once the topology has edits, use Kinetic's merged rows in both directions.
    #[inline]
    fn visit(
        &self,
        table: &Table,
        node: NodeGlobalId,
        mut stop: impl FnMut(NodeGlobalId) -> bool,
    ) -> bool {
        if self.packed {
            let neighbors = table.base.neighbors(node.to_local(table.first));
            neighbors.iter().any(|&v| stop(v.to_global(table.other)))
        } else {
            let side = if table.backward {
                Direction::Backward
            } else {
                Direction::Forward
            };
            self.view.neighbors(node, table.id, side).any(stop)
        }
    }


    pub fn step(
        &mut self,
        frontier: &[NodeGlobalId],
        visited: &AtomicBitset,
        parents: &Parents,
    ) -> Vec<NodeGlobalId> {
        // Packed degrees are only an estimate for the switching decision. Added nodes have no packed row.
        let degree = |&node: &NodeGlobalId| -> usize {
            let map = &self.view.base().node_type_mappings;
            if node.index() >= map.len() {
                return 0;
            }
            let (t, local) = map.get(node);
            self.outgoing[t]
                .iter()
                .map(|table| table.base.degree(local))
                .sum()
        };
        let parallel = frontier.len() >= PARALLEL_MIN && rayon::current_num_threads() > 1;
        let volume: usize = if parallel {
            frontier.par_iter().with_min_len(CHUNK).map(degree).sum()
        } else {
            frontier.iter().map(degree).sum()
        };
        self.remaining = self.remaining.saturating_sub(volume);
        self.pulling = if self.pulling {
            frontier.len() >= (visited.len() / BETA).max(1)
        } else {
            volume > self.remaining / ALPHA
        };

        if self.pulling {
            self.pull(frontier, visited, parents)
        } else {
            self.push(frontier, visited, parents, parallel)
        }
    }


    fn push(
        &self,
        frontier: &[NodeGlobalId],
        visited: &AtomicBitset,
        parents: &Parents,
        parallel: bool,
    ) -> Vec<NodeGlobalId> {
        let expand = |out: &mut Vec<NodeGlobalId>, &u: &NodeGlobalId| {
            let t = self
                .node_type(u)
                .expect("only visible nodes enter the frontier");
            for table in &self.outgoing[t] {
                self.visit(table, u, |v| {
                    if visited.test_and_set(v.index()) {
                        if let Some(tree) = parents {
                            tree[v.index()]
                                .set(Parent {
                                    previous: u,
                                    link_type: table.id,
                                    backward: table.backward,
                                })
                                .expect("first discovery");
                        }
                        out.push(v);
                    }
                    false
                });
            }
        };
        if !parallel {
            let mut out = Vec::new();
            for node in frontier {
                expand(&mut out, node);
            }
            return out;
        }

        frontier
            .par_iter()
            .with_min_len(CHUNK)
            .fold(Vec::new, |mut out, node| {
                expand(&mut out, node);
                out
            })
            .reduce(Vec::new, append)
    }


    fn pull(
        &self,
        frontier: &[NodeGlobalId],
        visited: &AtomicBitset,
        parents: &Parents,
    ) -> Vec<NodeGlobalId> {
        let mut current = Bitset::new(visited.len());
        for &u in frontier {
            current.set(u.index());
        }

        let scan = |mut out: Vec<NodeGlobalId>, word: usize| {
            let mut free = !visited.word(word);
            while free != 0 {
                let i = word * 64 + free.trailing_zeros() as usize;
                if i >= visited.len() {
                    break;
                }
                free &= free - 1;

                let v = NodeGlobalId::new(i);
                let Some(t) = self.node_type(v) else { continue };
                for table in &self.incoming[t] {
                    let found = self.visit(table, v, |u| {
                        if !current.get(u.index()) {
                            return false;
                        }
                        // One worker owns this word. Pull looks up the reverse of the traversed edge.
                        if let Some(tree) = parents {
                            tree[i]
                                .set(Parent {
                                    previous: u,
                                    link_type: table.id,
                                    backward: !table.backward,
                                })
                                .expect("first discovery");
                        }
                        true
                    });
                    if found {
                        visited.test_and_set(i);
                        out.push(v);
                        break;
                    }
                }
            }
            out
        };

        let words = 0..visited.word_count();
        if words.len() < 128 || rayon::current_num_threads() == 1 {
            words.fold(Vec::new(), scan)
        } else {
            words
                .into_par_iter()
                .with_min_len(64)
                .fold(Vec::new, scan)
                .reduce(Vec::new, append)
        }
    }
}


fn append(mut left: Vec<NodeGlobalId>, mut right: Vec<NodeGlobalId>) -> Vec<NodeGlobalId> {
    left.append(&mut right);
    left
}

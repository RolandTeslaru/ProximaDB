//! Each changed row tracks removed positions in the packed slice and newly appended neighbors.
//! Parallel links occupy separate positions. The two directions are always edited together.

use imbl::{HashMap, HashSet, Vector};
use proxima_core::link::{Direction, LinkTypeId};
use proxima_core::node::{Id, NodeGlobalId};

use crate::View;


#[derive(Clone, Default)]
pub(crate) struct Links {
    forward: Rows,
    backward: Rows,
}


impl Links {
    pub(crate) fn is_empty(&self) -> bool {
        self.forward.is_empty() && self.backward.is_empty()
    }
}


type Rows = HashMap<(LinkTypeId, NodeGlobalId), Row>;


#[derive(Clone, Default)]
struct Row {
    removed: HashSet<usize>,
    added: Vector<NodeGlobalId>,
}


impl View {
    /// Walks one link type, preserving multiplicity. Both visits a self-loop once per direction.
    pub fn neighbors(
        &self,
        node: NodeGlobalId,
        link_type: LinkTypeId,
        direction: Direction,
    ) -> impl Iterator<Item = NodeGlobalId> + '_ {
        let forward = (direction != Direction::Backward).then(|| self.side(node, link_type, true));
        let backward = (direction != Direction::Forward).then(|| self.side(node, link_type, false));

        forward
            .into_iter()
            .chain(backward)
            .flatten()
            .filter(|other| !self.deleted.contains(other))
    }


    fn side(
        &self,
        node: NodeGlobalId,
        r: LinkTypeId,
        forward: bool,
    ) -> impl Iterator<Item = NodeGlobalId> + '_ {
        let link = &self.graph.link_types[r];
        let (source, target, table, rows) = if forward {
            (
                link.from_type,
                link.to_type,
                &link.forward,
                &self.links.forward,
            )
        } else {
            (
                link.to_type,
                link.from_type,
                &link.backward,
                &self.links.backward,
            )
        };

        let matches = self.node_type(node) == Some(source);
        let map = &self.graph.node_type_mappings;
        let first = map.first(target);
        let packed = if matches && self.addition(node).is_none() {
            table.neighbors(map.position(source, node))
        } else {
            &[]
        };

        let row = rows.get(&(r, node)).filter(|_| matches);
        let kept = packed
            .iter()
            .enumerate()
            .filter(move |(i, _)| row.is_none_or(|row| !row.removed.contains(i)))
            .map(move |(_, local)| local.to_global(first));
        let added = row.into_iter().flat_map(|row| row.added.iter().copied());

        kept.chain(added)
    }


    /// Count a self-loop only on the way out.
    pub(crate) fn incident_links(&self, node: NodeGlobalId) -> usize {
        self.graph
            .link_types
            .ids()
            .map(|r| {
                let outgoing = self.neighbors(node, r, Direction::Forward).count();
                let incoming = self
                    .neighbors(node, r, Direction::Backward)
                    .filter(|&g| g != node)
                    .count();

                outgoing + incoming
            })
            .sum()
    }


    pub(crate) fn edit_link(
        &mut self,
        r: LinkTypeId,
        from: NodeGlobalId,
        to: NodeGlobalId,
        add: bool,
    ) {
        let link = &self.graph.link_types[r];
        let map = &self.graph.node_type_mappings;

        for (rows, table, node, other) in [
            (&mut self.links.forward, &link.forward, from, to),
            (&mut self.links.backward, &link.backward, to, from),
        ] {
            let row = rows.entry((r, node)).or_default();

            if add {
                row.added.push_back(other);
                continue;
            }

            if node.index() < map.len() && other.index() < map.len() {
                let packed = table.neighbors(map.get(node).1);
                let target = map.get(other).1;
                if let Some((i, _)) = packed
                    .iter()
                    .enumerate()
                    .find(|(i, v)| **v == target && !row.removed.contains(i))
                {
                    row.removed.insert(i);
                    continue;
                }
            }

            let Some(i) = row.added.iter().position(|&g| g == other) else {
                return;
            };
            row.added.remove(i);
        }

        if add {
            self.link_count += 1;
        } else {
            self.link_count -= 1;
        }
    }
}

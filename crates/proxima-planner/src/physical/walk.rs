//! Extend partial bindings in pattern order. A bound variable is an equality constraint, including
//! when a later MATCH starts from an earlier result. Walk a quantified link in breadth-first order.

use std::collections::HashMap;

use proxima_core::link::Direction;
use proxima_core::node::{IndexVec, NodeGlobalId};
use proxima_gql::lexical_parser::ast::Search;
use proxima_gql::semantic_analyzer::{CheckedQuery, Hop, VariableId};
use proxima_kinetic::View;

use crate::logical::Access;
use crate::{Link, QueryError};


#[derive(Clone, Copy)]
pub(super) enum Binding {
    Node(NodeGlobalId),
    Link(Link),
}


#[derive(Clone)]
pub(super) struct Match {
    pub vars: IndexVec<VariableId, Option<Binding>>,
    pub links: Vec<Link>,
}


impl Match {
    pub fn node(&self, variable: VariableId) -> Option<NodeGlobalId> {
        match self.vars[variable] {
            Some(Binding::Node(g)) => Some(g),
            _ => None,
        }
    }
}


/// Bound the materialized rows and partial walks, including wide joins and long paths.
const WORK_LIMIT: usize = 4_000_000;


struct Walk<'a> {
    view: &'a View,
    query: &'a CheckedQuery,
    access: &'a IndexVec<VariableId, Access>,
    remaining: usize,
}


pub(super) fn matches(
    view: &View,
    query: &CheckedQuery,
    access: &IndexVec<VariableId, Access>,
) -> Result<Vec<Match>, QueryError> {
    let mut walk = Walk {
        view,
        query,
        access,
        remaining: WORK_LIMIT,
    };
    let mut rows = vec![Match {
        vars: IndexVec::filled(query.variables.len(), None),
        links: Vec::new(),
    }];

    for path in &query.paths {
        let search = path.search.unwrap_or(Search::All);
        if path.hops.len() > 1 && search != Search::All {
            return Err(QueryError::Invalid(
                "path selectors currently require a single, optionally repeated, link pattern"
                    .into(),
            ));
        }
        let mut starts = Vec::new();
        for row in rows {
            if row.node(path.start).is_some() {
                starts.push(row);
                continue;
            }

            let mut bind = |g| -> Result<(), QueryError> {
                walk.charge(row.links.len())?;
                let mut next = row.clone();
                next.vars[path.start] = Some(Binding::Node(g));
                starts.push(next);
                Ok(())
            };

            match access[path.start] {
                Access::Lookup(Some(g)) => bind(g)?,
                Access::Lookup(None) => {}
                Access::Scan => {
                    let types = query.variables[path.start]
                        .bound
                        .node_types()
                        .expect("path starts at a node");
                    for &t in types {
                        for g in view.nodes(t) {
                            bind(g)?;
                        }
                    }
                }
            }
        }

        rows = starts;
        let mut from = path.start;
        for hop in &path.hops {
            let mut expanded = Vec::new();
            for row in rows {
                let start = row.node(from).expect("previous node bound");
                walk.expand(&row, start, hop, search, &mut expanded)?;
            }

            rows = expanded;
            from = hop.to;
        }
    }

    Ok(rows)
}


impl Walk<'_> {
    fn charge(&mut self, length: usize) -> Result<(), QueryError> {
        self.remaining = self
            .remaining
            .checked_sub(1 + self.query.variables.len() + length)
            .ok_or(QueryError::Limit("graph expansion"))?;
        Ok(())
    }


    fn expand(
        &mut self,
        row: &Match,
        start: NodeGlobalId,
        hop: &Hop,
        search: Search,
        out: &mut Vec<Match>,
    ) -> Result<(), QueryError> {
        let target = match self.access[hop.to] {
            Access::Lookup(None) => return Ok(()),
            Access::Lookup(Some(g)) => Some(g),
            Access::Scan => row.node(hop.to),
        };
        let types = self.query.variables[hop.to]
            .bound
            .node_types()
            .expect("hop ends at a node");
        let mut frontier = vec![(start, Vec::<Link>::new())];
        let mut visits = HashMap::new();

        let max = hop.max.expect("only bounded walks are enumerated");
        for depth in 0..=max {
            let mut next = Vec::new();
            for (node, path) in frontier {
                // Before the lower bound, reaching a node at two depths permits different continuations.
                if search != Search::All {
                    let (first, count) = visits
                        .entry((node, depth.min(hop.min)))
                        .or_insert((depth, 0u64));
                    let keep = match search {
                        Search::Any | Search::AnyShortest => *count == 0,
                        Search::AllShortest => depth == *first,
                        Search::Shortest(k) => *count < k,
                        Search::All => unreachable!(),
                    };
                    if !keep {
                        continue;
                    }
                    *count += 1;
                }

                if depth >= hop.min
                    && target.is_none_or(|g| g == node)
                    && self
                        .view
                        .node_type(node)
                        .is_some_and(|t| types.contains(&t))
                {
                    self.charge(row.links.len() + path.len())?;
                    let mut matched = row.clone();
                    matched.vars[hop.to] = Some(Binding::Node(node));
                    if let Some(link) = hop.link {
                        matched.vars[link] = Some(Binding::Link(path[0]));
                    }
                    matched.links.extend_from_slice(&path);
                    out.push(matched);

                    if target.is_some() && matches!(search, Search::Any | Search::AnyShortest) {
                        return Ok(());
                    }
                }

                if depth < max {
                    self.step(node, &path, hop, &mut next)?;
                }
            }

            if next.is_empty() {
                break;
            }
            frontier = next;
        }
        Ok(())
    }


    /// Keep edges in their stored direction even when following the reverse table.
    fn step(
        &mut self,
        node: NodeGlobalId,
        path: &[Link],
        hop: &Hop,
        next: &mut Vec<(NodeGlobalId, Vec<Link>)>,
    ) -> Result<(), QueryError> {
        for &link_type in &hop.link_types {
            for side in [Direction::Forward, Direction::Backward] {
                if hop.direction != Direction::Both && hop.direction != side {
                    continue;
                }
                let mut occurrences = HashMap::new();
                for other in self.view.neighbors(node, link_type, side) {
                    if hop.direction == Direction::Both
                        && side == Direction::Backward
                        && other == node
                    {
                        continue;
                    }

                    self.charge(path.len() + 1)?;
                    let (from, to) = if side == Direction::Forward {
                        (node, other)
                    } else {
                        (other, node)
                    };
                    let occurrence = occurrences.entry(other).or_insert(0);
                    let mut edges = Vec::with_capacity(path.len() + 1);
                    edges.extend_from_slice(path);
                    edges.push(Link {
                        link_type,
                        from,
                        to,
                        occurrence: *occurrence,
                    });
                    *occurrence += 1;
                    next.push((other, edges));
                }
            }
        }
        Ok(())
    }
}

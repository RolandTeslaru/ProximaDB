//! Narrowing: each node variable's possible types and each hop's possible link types, until they agree.
//!
//! A node's labels give its first set of types (every type when it has none). Each hop then keeps only what can be
//! part of a match, given the sets at its two ends. With User, Device, and USES from User to Device:
//!
//! | Pattern | Before | After |
//! |---|---|---|
//! | `(a:User)-[:USES]->(d)` | d: User, Device | d: Device |
//! | `(d:Device)<-[:USES]-(a)` | a: User, Device | a: User |
//! | `(a:User)-[]->(d:Device)` | link: every link type | link: USES |
//! | `(d:Device)-[:USES]->(a)` | | nothing fits: an error |
//!
//! Narrowing one hop can narrow a node that another hop touches, so every hop is narrowed again until a whole round
//! changes nothing. Sets only shrink, so this ends.
//!
//! A repeat (`{1,3}`) walks several links in a row, so a hop works in layers: `forward[k]` is the types a walk of
//! `k` links can reach from the left end, `backward[k]` the types from which `k` links reach the right end. The
//! right end keeps the types in `forward[min..=max]`, the left end the types in `backward[min..=max]`, and a link
//! type stays when it can be the `i`-th link of a walk whose length is in `min..=max`.

use std::ops::Range;

use proxima_core::graph::Graph;
use proxima_core::link::{Direction, LinkTypeId};
use proxima_core::node::{Id, IndexVec, NodeTypeId};

use super::checked::{BoundVariable, CheckedPath, Hop, Variable, VariableId};
use super::error::{Code, TypeError};


/// Narrows until nothing changes. `link_at[p][h]` is where hop `h` of path `p` is written, for its error.
pub(crate) fn narrow(
    graph: &Graph,
    variables: &mut IndexVec<VariableId, Variable>,
    paths: &mut [CheckedPath],
    link_at: &[Vec<Range<usize>>],
) -> Result<(), TypeError> {
    loop {
        let mut changed = false;

        for (path, link_at) in paths.iter_mut().zip(link_at) {
            let mut from = path.start;

            for (hop, at) in path.hops.iter_mut().zip(link_at) {
                let left = node_types(variables, from).to_vec();
                let right = node_types(variables, hop.to).to_vec();
                let fit = fit(graph, hop, &left, &right);

                if fit.links.is_empty() && hop.min > 0 {
                    return Err(no_link_type(graph, hop, &left, &right, at.clone()));
                }

                changed |= keep(&mut hop.link_types, &fit.links);
                changed |= keep(node_types_mut(variables, from), &fit.left);
                changed |= keep(node_types_mut(variables, hop.to), &fit.right);

                if let Some(r) = hop.link {
                    variables[r].bound = BoundVariable::Link {
                        types: hop.link_types.clone(),
                    };
                }

                from = hop.to;
            }
        }

        if !changed {
            break;
        }
    }

    // A hop that can take zero links can empty a node without emptying its link types.
    match variables
        .iter()
        .find(|v| node_types_or_none(v).is_some_and(<[_]>::is_empty))
    {
        Some(v) => Err(TypeError::new(
            Code::NoNodeType,
            format!("{} can't be any node type here", described(v)),
            Some(v.at.clone()),
        )),
        None => Ok(()),
    }
}


/// What a hop leaves of its link types and its two ends.
struct Fit {
    links: Vec<LinkTypeId>,
    left: Vec<NodeTypeId>,
    right: Vec<NodeTypeId>,
}


fn fit(graph: &Graph, hop: &Hop, left: &[NodeTypeId], right: &[NodeTypeId]) -> Fit {
    let type_count = graph.node_types.len();
    let steps: Vec<(LinkTypeId, NodeTypeId, NodeTypeId)> = hop
        .link_types
        .iter()
        .flat_map(|&l| steps(graph, l, hop.direction))
        .collect();

    let Some(max) = hop.max else {
        return unbounded(type_count, &steps, hop, left, right);
    };
    let (min, max) = (hop.min as usize, max as usize);

    // forward[k]: reachable from `left` in k links. backward[k]: reaching `right` in k links.
    let mut forward = vec![set_of(type_count, left)];
    let mut backward = vec![set_of(type_count, right)];

    for k in 1..=max {
        let mut next = vec![false; type_count];
        let mut previous = vec![false; type_count];

        for &(_, start, end) in &steps {
            next[end.index()] |= forward[k - 1][start.index()];
            previous[start.index()] |= backward[k - 1][end.index()];
        }

        forward.push(next);
        backward.push(previous);
    }

    let in_lengths =
        |layers: &[Vec<bool>], t: NodeTypeId| (min..=max).any(|k| layers[k][t.index()]);

    let links = hop
        .link_types
        .iter()
        .copied()
        .filter(|&l| {
            steps
                .iter()
                .filter(|&&(of, _, _)| of == l)
                .any(|&(_, start, end)| {
                    // The i-th link of a walk of i + j links.
                    (1..=max).any(|i| {
                        forward[i - 1][start.index()]
                            && (min.saturating_sub(i)..=max - i).any(|j| backward[j][end.index()])
                    })
                })
        })
        .collect();

    Fit {
        links,
        left: left
            .iter()
            .copied()
            .filter(|&t| in_lengths(&backward, t))
            .collect(),
        right: right
            .iter()
            .copied()
            .filter(|&t| in_lengths(&forward, t))
            .collect(),
    }
}


/// For * and + a type is reachable if it belongs to the transitive closure. Propagate
/// from both ends, then keep the steps that join a possible prefix to a possible suffix.
fn unbounded(
    count: usize,
    steps: &[(LinkTypeId, NodeTypeId, NodeTypeId)],
    hop: &Hop,
    left: &[NodeTypeId],
    right: &[NodeTypeId],
) -> Fit {
    let mut forward = set_of(count, left);
    let mut backward = set_of(count, right);

    loop {
        let mut changed = false;
        for &(_, from, to) in steps {
            if forward[from.index()] && !forward[to.index()] {
                forward[to.index()] = true;
                changed = true;
            }
            if backward[to.index()] && !backward[from.index()] {
                backward[from.index()] = true;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    // Only * accepts a match without taking a step.
    let mut starts = set_of(count, if hop.min == 0 { right } else { &[] });
    let mut ends = set_of(count, if hop.min == 0 { left } else { &[] });
    let mut links = Vec::new();
    for &(link, from, to) in steps {
        if forward[from.index()] && backward[to.index()] {
            starts[from.index()] = true;
            ends[to.index()] = true;
            if links.last() != Some(&link) {
                links.push(link);
            }
        }
    }

    Fit {
        links,
        left: left.iter().copied().filter(|t| starts[t.index()]).collect(),
        right: right.iter().copied().filter(|t| ends[t.index()]).collect(),
    }
}


/// Type transitions in traversal order, including both orientations for an undirected hop.
fn steps(
    graph: &Graph,
    l: LinkTypeId,
    direction: Direction,
) -> Vec<(LinkTypeId, NodeTypeId, NodeTypeId)> {
    let (from, to) = (graph.link_types[l].from_type, graph.link_types[l].to_type);

    match direction {
        Direction::Forward => vec![(l, from, to)],
        Direction::Backward => vec![(l, to, from)],
        Direction::Both => vec![(l, from, to), (l, to, from)],
    }
}


fn set_of(type_count: usize, types: &[NodeTypeId]) -> Vec<bool> {
    let mut set = vec![false; type_count];

    for t in types {
        set[t.index()] = true;
    }

    set
}


/// Keeps the items of `items` that are in `allowed`; whether any went.
fn keep<T: PartialEq>(items: &mut Vec<T>, allowed: &[T]) -> bool {
    let before = items.len();

    items.retain(|x| allowed.contains(x));

    items.len() != before
}


fn node_types(variables: &IndexVec<VariableId, Variable>, v: VariableId) -> &[NodeTypeId] {
    node_types_or_none(&variables[v]).expect("hops join node variables")
}


fn node_types_or_none(v: &Variable) -> Option<&[NodeTypeId]> {
    v.bound.node_types()
}


fn node_types_mut(
    variables: &mut IndexVec<VariableId, Variable>,
    v: VariableId,
) -> &mut Vec<NodeTypeId> {
    match &mut variables[v].bound {
        BoundVariable::Node { types } => types,
        BoundVariable::Link { .. } => unreachable!("hops join node variables"),
    }
}


fn described(v: &Variable) -> String {
    match &v.name {
        Some(name) => format!("`{name}`"),
        None => "this node".to_string(),
    }
}


fn no_link_type(
    graph: &Graph,
    hop: &Hop,
    left: &[NodeTypeId],
    right: &[NodeTypeId],
    at: Range<usize>,
) -> TypeError {
    let names = |types: &[NodeTypeId]| {
        if types.len() == graph.node_types.len() {
            "any node type".to_string()
        } else {
            types
                .iter()
                .map(|&t| graph.node_types[t].name.as_str())
                .collect::<Vec<_>>()
                .join(" or ")
        }
    };

    // Name the link types when the pattern named them; an unnamed link means every link type.
    let named = hop.link_types.len() < graph.link_types.len();
    let tried = if named {
        hop.link_types
            .iter()
            .map(|&l| {
                let link = &graph.link_types[l];

                format!(
                    "{} goes from {} to {}",
                    link.name,
                    graph.node_types[link.from_type].name,
                    graph.node_types[link.to_type].name
                )
            })
            .collect::<Vec<_>>()
            .join("; ")
    } else {
        "no link type does".to_string()
    };

    let (start, end) = match hop.direction {
        Direction::Backward => (right, left),
        Direction::Forward | Direction::Both => (left, right),
    };

    TypeError::new(
        Code::NoLinkType,
        format!(
            "this link would go from {} to {}, but {tried}",
            names(start),
            names(end)
        ),
        Some(at),
    )
}

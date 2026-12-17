//! The type checker: the syntax tree and the graph in, a `CheckedQuery` or the first rule broken out.
//!
//! It walks the query in four steps, so each step sees everything the earlier ones learned:
//!
//! 1. **Patterns.** Every node and link pattern of every `MATCH`, in the order written. Each node pattern declares a
//!    variable (or narrows the one its name already has) with the types its labels allow; each link pattern resolves
//!    its link types, direction and repeat. Conditions (`WHERE`, `{property: value}`) are only collected here, since
//!    a `WHERE` can name a variable a later pattern declares.
//! 2. **Narrowing** (`narrow`): node types and link types, until every hop agrees with its ends.
//! 3. **Conditions**, typed against the finished variables: each must be a boolean.
//! 4. **`RETURN` and `ORDER BY`**: each column typed and named, `count` allowed here only. With `DISTINCT` or
//!    `count`, each row stands for many matches, so a column can't mix `count` with one match's value, and `ORDER BY`
//!    can only sort on columns.
//!
//! Along the way it writes down each `$parameter` with the type its value must have, and warnings (`lint`).

use std::ops::Range;

use proxima_core::graph::Graph;
use proxima_core::link::{Direction, LinkTypeId};
use proxima_core::node::NodeTypeId;

use super::checked::{
    CheckedExpr, CheckedOrder, CheckedPath, CheckedQuery, CheckedReturn, Hop, OrderKey, TypedExpr,
    VariableId,
};
use super::error::{Code, TypeError};
use super::expr::{self, Cx, Notes, Place};
use super::lint;
use super::narrow::narrow;
use super::scope::Scope;
use crate::lexical_parser::ast::{
    self, Comparison, Element, Expr, LabelExpr, LinkPattern, Name, NodePattern, PathPattern,
    Quantifier, Query,
};


/// Maximum explicit bound for a repeated link. Unbounded reachability ends at a fixed point.
pub const MAX_HOPS: u64 = 1_100;


/// Checks `query` against `graph`'s node types, link types and properties.
pub fn typecheck(graph: &Graph, query: &Query) -> Result<CheckedQuery, TypeError> {
    let mut scope = Scope::default();
    let mut paths = Vec::new();
    let mut link_at = Vec::new();
    let mut conditions = Vec::new();

    // 1. Patterns.
    for m in &query.matches {
        for pattern in &m.patterns {
            let (path, at) = declare_path(graph, &mut scope, pattern, &mut conditions)?;

            paths.push(path);
            link_at.push(at);
        }

        if let Some(filter) = &m.filter {
            conditions.push(Condition::Where(filter));
        }
    }

    // 2. Narrowing.
    narrow(graph, &mut scope.variables, &mut paths, &link_at)?;

    let cx = Cx {
        graph,
        scope: &scope,
        notes: Default::default(),
    };

    // 3. Conditions.
    let filters = conditions
        .iter()
        .map(|c| condition(&cx, c))
        .collect::<Result<Vec<_>, _>>()?;

    // 4. RETURN and ORDER BY.
    let returns = returns(&cx, &query.returns)?;
    let order = order(&cx, &query.returns, &returns)?;

    let Notes {
        parameters,
        mut warnings,
    } = cx.notes.into_inner();

    warnings.extend(lint::unlinked(&scope.variables, &paths, &filters));
    warnings.extend(lint::limit_without_order(
        query.returns.limit,
        query.returns.offset,
        &order,
    ));

    let checked = CheckedQuery {
        variables: scope.variables,
        paths,
        filters,
        returns,
        distinct: query.returns.distinct,
        order,
        offset: query.returns.offset,
        limit: query.returns.limit,
        parameters,
        warnings,
    };

    if checked.reachability().is_none() {
        for (path, spans) in checked.paths.iter().zip(link_at) {
            for (hop, at) in path.hops.iter().zip(spans) {
                if hop.max.is_none() {
                    return Err(TypeError::new(
                        Code::BadRepeat,
                        "unbounded walks need one link pattern and ANY SHORTEST, DISTINCT results or distinct counts",
                        Some(at),
                    ));
                }
            }
        }
    }

    Ok(checked)
}


/// A condition found while declaring the patterns, typed once every variable is known.
enum Condition<'q> {
    /// A `WHERE`: after a `MATCH`, or inside a node or link pattern.
    Where(&'q Expr),
    /// `{name: value}` in the node pattern of `variable`: `variable.name = value`.
    Equal {
        variable: VariableId,
        written: &'q Name,
        name: &'q Name,
        value: &'q Expr,
    },
}


fn condition(cx: &Cx, c: &Condition) -> Result<TypedExpr, TypeError> {
    match c {
        Condition::Where(e) => expr::boolean(
            cx,
            expr::typed(cx, e, Place::Filter)?,
            "WHERE takes a boolean",
            expr::span(e),
        ),

        Condition::Equal {
            variable,
            written,
            name,
            value,
        } => {
            let property = expr::property(cx, *variable, written, name)?;
            let value = expr::typed(cx, value, Place::Filter)?;

            expr::compare(
                cx,
                property,
                Comparison::Equal,
                value,
                Some(name.start..name.end),
            )
        }
    }
}


// ---------------------------------------------------------------- 1. patterns


/// A link pattern seen, waiting for the node after it.
struct OpenHop {
    link: Option<VariableId>,
    link_types: Vec<LinkTypeId>,
    direction: Direction,
    min: u32,
    max: Option<u32>,
    at: Range<usize>,
}


/// Declares a path pattern's variables. Returns the path and where each of its link patterns is written.
fn declare_path<'q>(
    graph: &Graph,
    scope: &mut Scope,
    pattern: &'q PathPattern,
    conditions: &mut Vec<Condition<'q>>,
) -> Result<(CheckedPath, Vec<Range<usize>>), TypeError> {
    if let Some(name) = &pattern.variable {
        return Err(TypeError::new(
            Code::NotSupported,
            "path variables (`p = …`) aren't supported yet",
            Some(name.start..name.end),
        ));
    }

    let mut start = None;
    let mut hops = Vec::new();
    let mut link_at = Vec::new();
    let mut open: Option<OpenHop> = None;

    for element in &pattern.path.elements {
        match element {
            Element::Node(node) => {
                let v = declare_node(graph, scope, node, conditions)?;

                match (start, open.take()) {
                    (None, _) => start = Some(v),
                    (Some(_), Some(hop)) => {
                        link_at.push(hop.at);
                        hops.push(Hop {
                            link: hop.link,
                            link_types: hop.link_types,
                            direction: hop.direction,
                            min: hop.min,
                            max: hop.max,
                            to: v,
                        });
                    }
                    (Some(_), None) => {
                        return Err(TypeError::new(
                            Code::NotSupported,
                            "two node patterns in a row need a link pattern between them",
                            Some(node.start..node.end),
                        ));
                    }
                }
            }

            Element::Link(link) => {
                if start.is_none() || open.is_some() {
                    return Err(TypeError::new(
                        Code::NotSupported,
                        "a link pattern goes between two node patterns",
                        Some(link.start..link.end),
                    ));
                }

                open = Some(declare_link(graph, scope, link, conditions)?);
            }

            Element::Group(group) => {
                return Err(TypeError::new(
                    Code::NotSupported,
                    "repeated groups aren't supported yet; repeat one link pattern instead, like -[:FOLLOWS]->{1,3}",
                    Some(group.start..group.end),
                ));
            }
        }
    }

    if let Some(hop) = open {
        return Err(TypeError::new(
            Code::NotSupported,
            "a path ends with a node pattern",
            Some(hop.at),
        ));
    }

    let path = CheckedPath {
        search: pattern.search,
        start: start
            .expect("the parser gives a path at least one element, and a link can't come first"),
        hops,
    };

    Ok((path, link_at))
}


fn declare_node<'q>(
    graph: &Graph,
    scope: &mut Scope,
    node: &'q NodePattern,
    conditions: &mut Vec<Condition<'q>>,
) -> Result<VariableId, TypeError> {
    let all: Vec<NodeTypeId> = graph.node_types.ids().collect();
    let types = match &node.labels {
        None => all,
        Some(labels) => resolve(labels, &all, &|name| {
            graph.node_type_id(&name.text).ok_or_else(|| {
                TypeError::new(
                    Code::UnknownNodeType,
                    format!("there's no node type `{}`", name.text),
                    Some(name.start..name.end),
                )
            })
        })?,
    };

    let v = scope.node(node.variable.as_ref(), types, node.start..node.end)?;

    // `{status: 'active'}` on an unnamed node still needs a name for its errors: the property's own.
    for (name, value) in &node.properties {
        conditions.push(Condition::Equal {
            variable: v,
            written: node.variable.as_ref().unwrap_or(name),
            name,
            value,
        });
    }

    if let Some(filter) = &node.filter {
        conditions.push(Condition::Where(filter));
    }

    Ok(v)
}


fn declare_link<'q>(
    graph: &Graph,
    scope: &mut Scope,
    link: &'q LinkPattern,
    conditions: &mut Vec<Condition<'q>>,
) -> Result<OpenHop, TypeError> {
    let at = link.start..link.end;

    if let Some((name, _)) = link.properties.first() {
        return Err(TypeError::new(
            Code::LinkProperty,
            "links have no properties, so a link pattern can't match on them",
            Some(name.start..name.end),
        ));
    }

    let all: Vec<LinkTypeId> = graph.link_types.ids().collect();
    let link_types = match &link.labels {
        None => all,
        Some(labels) => resolve(labels, &all, &|name| {
            graph.link_type_id(&name.text).ok_or_else(|| {
                TypeError::new(
                    Code::UnknownLinkType,
                    format!("there's no link type `{}`", name.text),
                    Some(name.start..name.end),
                )
            })
        })?,
    };

    let (min, max) = bounds(link.quantifier, at.clone())?;

    let variable = match &link.variable {
        Some(name) if (min, max) != (1, Some(1)) => {
            return Err(TypeError::new(
                Code::NotSupported,
                format!(
                    "`{}` names a repeated link pattern, which matches several links; name only single links",
                    name.text
                ),
                Some(name.start..name.end),
            ));
        }
        Some(name) => Some(scope.link(name, link_types.clone())?),
        None => None,
    };

    if let Some(filter) = &link.filter {
        conditions.push(Condition::Where(filter));
    }

    let direction = match link.direction {
        ast::Direction::Right => Direction::Forward,
        ast::Direction::Left => Direction::Backward,
        ast::Direction::Either => Direction::Both,
    };

    Ok(OpenHop {
        link: variable,
        link_types,
        direction,
        min,
        max,
        at,
    })
}


/// A link pattern's repeat as (min, max): (1, 1) without one. (The parser already refuses min above max.)
fn bounds(
    quantifier: Option<Quantifier>,
    at: Range<usize>,
) -> Result<(u32, Option<u32>), TypeError> {
    let Some(Quantifier { min, max }) = quantifier else {
        return Ok((1, Some(1)));
    };

    let bad = |message: String| Err(TypeError::new(Code::BadRepeat, message, Some(at.clone())));

    let Some(max) = max else {
        if min > 1 {
            return bad("an unbounded repeat must start at zero or one".into());
        }

        return Ok((min as u32, None));
    };

    if max > MAX_HOPS {
        return bad(format!(
            "a repeat walks at most {MAX_HOPS} links, not {max}"
        ));
    }

    if max == 0 {
        return bad("{0} walks no links; leave the link pattern out".to_string());
    }

    Ok((min as u32, Some(max as u32)))
}


/// The types a label expression allows, out of `all`: `:A` one, `:A|B` either, `:A&B` both (so none, for two
/// different types), `:!A` all but A, `:%` all.
fn resolve<T: Copy + Ord>(
    labels: &LabelExpr,
    all: &[T],
    find: &impl Fn(&Name) -> Result<T, TypeError>,
) -> Result<Vec<T>, TypeError> {
    let mut types = match labels {
        LabelExpr::Label(name) => vec![find(name)?],
        LabelExpr::Any => all.to_vec(),

        LabelExpr::Or(alternatives) => {
            let mut types = Vec::new();

            for alternative in alternatives {
                types.extend(resolve(alternative, all, find)?);
            }

            types
        }

        LabelExpr::And(parts) => {
            let mut types = all.to_vec();

            for part in parts {
                let allowed = resolve(part, all, find)?;

                types.retain(|t| allowed.contains(t));
            }

            types
        }

        LabelExpr::Not(inner) => {
            let excluded = resolve(inner, all, find)?;

            all.iter()
                .copied()
                .filter(|t| !excluded.contains(t))
                .collect()
        }
    };

    types.sort();
    types.dedup();

    Ok(types)
}


// ---------------------------------------------------------------- 4. RETURN and ORDER BY


fn returns(cx: &Cx, returns: &ast::Return) -> Result<Vec<CheckedReturn>, TypeError> {
    let mut checked: Vec<CheckedReturn> = Vec::with_capacity(returns.items.len());

    for (i, item) in returns.items.iter().enumerate() {
        let expr = expr::typed(cx, &item.expr, Place::Return)?;
        let column = match &item.alias {
            Some(alias) => alias.text.clone(),
            None => written(&item.expr).unwrap_or_else(|| format!("column {}", i + 1)),
        };

        if checked.iter().any(|c| c.column == column) {
            let at = match &item.alias {
                Some(alias) => Some(alias.start..alias.end),
                None => expr::span(&item.expr),
            };

            return Err(TypeError::new(
                Code::DuplicateColumn,
                format!("two columns are named `{column}`; give one an alias with AS"),
                at,
            ));
        }

        if expr.has_aggregate() && reads_a_row_outside_count(&expr) {
            return Err(TypeError::new(
                Code::MixedAggregate,
                format!(
                    "`{column}` mixes count with one match's value; a count stands for many matches, so put the \
                     value in a column of its own"
                ),
                expr::span(&item.expr),
            ));
        }

        checked.push(CheckedReturn { expr, column });
    }

    Ok(checked)
}


/// `ORDER BY`. A RETURN alias sorts on its column. With `DISTINCT` or `count`, each row stands for many matches, so
/// only a column can be sorted on: either by its alias or written the same way.
fn order(
    cx: &Cx,
    returns: &ast::Return,
    columns: &[CheckedReturn],
) -> Result<Vec<CheckedOrder>, TypeError> {
    let grouped = returns.distinct || columns.iter().any(|c| c.expr.has_aggregate());

    returns
        .order
        .iter()
        .map(|item| {
            let alias = match &item.expr {
                Expr::Variable(name) => returns
                    .items
                    .iter()
                    .position(|r| r.alias.as_ref().is_some_and(|a| a.text == name.text)),
                _ => None,
            };

            let key = match alias {
                Some(column) => OrderKey::Column(column),
                None => {
                    let typed = expr::typed(cx, &item.expr, Place::Return)?;

                    match columns.iter().position(|c| c.expr == typed) {
                        Some(column) if grouped => OrderKey::Column(column),
                        None if grouped => {
                            return Err(TypeError::new(
                                Code::OrderNotReturned,
                                "with DISTINCT or count, each row stands for many matches, so ORDER BY can only sort \
                                 on a column: return it, or sort by a column's alias",
                                expr::span(&item.expr),
                            ));
                        }
                        _ if typed.has_aggregate() => {
                            return Err(TypeError::new(
                                Code::AggregateOutOfPlace,
                                "ORDER BY count needs count in RETURN too",
                                expr::span(&item.expr),
                            ));
                        }
                        _ => OrderKey::Expr(typed),
                    }
                }
            };

            Ok(CheckedOrder {
                key,
                descending: item.descending,
            })
        })
        .collect()
}


/// Whether `e` reads a variable or property outside every `count` in it: `count(*) > a.age` does, `count(*) > 3`
/// doesn't.
fn reads_a_row_outside_count(e: &TypedExpr) -> bool {
    match &e.expr {
        CheckedExpr::Count { .. } | CheckedExpr::Literal(_) | CheckedExpr::Parameter(_) => false,
        CheckedExpr::Variable(_) | CheckedExpr::Property { .. } => true,
        CheckedExpr::Compare(a, _, b) | CheckedExpr::And(a, b) | CheckedExpr::Or(a, b) => {
            reads_a_row_outside_count(a) || reads_a_row_outside_count(b)
        }
        CheckedExpr::Not(a) | CheckedExpr::Negate(a) | CheckedExpr::IsNull { expr: a, .. } => {
            reads_a_row_outside_count(a)
        }
    }
}


/// A column's name from how its expression is written: `a`, `a.age`, `count(*)`, `count(DISTINCT a)`.
fn written(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Variable(name) => Some(name.text.clone()),
        Expr::Property(base, name) => Some(format!("{}.{}", written(base)?, name.text)),
        Expr::Call {
            name,
            distinct,
            star,
            args,
        } => {
            let inside = match (star, args.as_slice()) {
                (true, _) => "*".to_string(),
                (false, [arg]) => written(arg)?,
                _ => return None,
            };
            let distinct = if *distinct { "DISTINCT " } else { "" };

            Some(format!("{}({distinct}{inside})", name.text))
        }
        _ => None,
    }
}

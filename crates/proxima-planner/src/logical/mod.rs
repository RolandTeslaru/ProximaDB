//! Bind primary-key equalities to point lookups, then choose a column scan, a reachability
//! search, or general pattern enumeration. Only reachability can consume the endpoint predicates
//! directly. Other sources leave those comparisons for DataFusion.

mod expr;

use std::collections::BTreeMap;

use datafusion::common::ScalarValue;
use datafusion::logical_expr::SortExpr;
use datafusion::prelude::{Expr, col};
use proxima_core::keys::Key;
use proxima_core::node::{IndexVec, NodeGlobalId, NodeTypeId};
use proxima_core::property::PropertyKind;
use proxima_gql::lexical_parser::ast::{Comparison, Literal};
use proxima_gql::semantic_analyzer::{
    CheckedExpr, CheckedQuery, OrderKey, ParamValue, TypedExpr, VariableId,
};
use proxima_kinetic::View;

use crate::QueryError;
use expr::Compiler;


#[derive(Clone, Copy)]
pub(crate) enum Access {
    Scan,
    Lookup(Option<NodeGlobalId>),
}


#[derive(PartialEq)]
pub(crate) enum Input {
    Variable(VariableId),
    Property(VariableId, String, PropertyKind),
}


pub(crate) enum Source {
    Scan(NodeTypeId),
    Reach(Reach),
    Patterns(IndexVec<VariableId, Access>),
}


pub(crate) struct Reach {
    pub start: Option<NodeGlobalId>,
    pub target: Access,
    pub exclude_start: bool,
    pub count_only: bool,
}


pub(crate) struct Plan {
    pub source: Source,
    pub inputs: Vec<Input>,
    pub filters: Vec<Expr>,
    pub groups: Vec<Expr>,
    pub aggregates: Vec<Expr>,
    pub projection: Vec<Expr>,
    pub order: Vec<SortExpr>,
}


pub(crate) fn plan(
    view: &View,
    query: &CheckedQuery,
    params: &BTreeMap<String, ParamValue>,
) -> Result<Plan, QueryError> {
    let mut access = IndexVec::filled(query.variables.len(), Access::Scan);
    let mut compiler = Compiler::new(query, params)?;
    let mut residual = Vec::new();
    let mut exclude_start = false;

    // Only top-level conjunctions can supply independent lookup constraints.
    let mut pending: Vec<_> = query.filters.iter().rev().collect();
    while let Some(filter) = pending.pop() {
        if let CheckedExpr::And(left, right) = &filter.expr {
            pending.push(right);
            pending.push(left);
            continue;
        }

        if let Some((v, found)) = lookup(view, query, &compiler.params, filter) {
            access[v] = match access[v] {
                Access::Lookup(first) if found != first => Access::Lookup(None),
                _ => Access::Lookup(found),
            };
        } else if different_nodes(filter) {
            exclude_start = true;
        } else {
            residual.push(filter);
        }
    }

    let source = if let [path] = query.paths.as_slice()
        && path.hops.is_empty()
        && matches!(access[path.start], Access::Scan)
        && let Some(&[t]) = query.variables[path.start].bound.node_types()
    {
        Source::Scan(t)
    } else if let Some((path, hop)) = query.reachability()
        && let Access::Lookup(start) = access[path.start]
    {
        Source::Reach(Reach {
            start,
            target: access[hop.to],
            exclude_start,
            count_only: residual.is_empty() && counts_endpoints(query, hop.to),
        })
    } else {
        if query
            .paths
            .iter()
            .flat_map(|p| &p.hops)
            .any(|h| h.max.is_none())
        {
            return Err(QueryError::Invalid(
                "unbounded reachability needs a start node selected by primary key".into(),
            ));
        }
        Source::Patterns(access)
    };

    let conditions = if matches!(source, Source::Reach(_)) {
        residual
    } else {
        query.filters.iter().collect()
    };
    let filters = conditions
        .into_iter()
        .map(|f| compiler.expr(f))
        .collect::<Result<_, _>>()?;

    let grouped = query.returns.iter().any(|r| r.expr.has_aggregate());
    let mut groups = Vec::new();
    let mut projection = Vec::new();

    for (i, item) in query.returns.iter().enumerate() {
        let expr = compiler.expr(&item.expr)?;
        let name = format!("r{i}");

        if grouped && !item.expr.has_aggregate() {
            groups.push(expr.alias(&name));
            projection.push(col(&name));
        } else {
            projection.push(expr.alias(&name));
        }
    }

    let mut order = Vec::new();
    for item in &query.order {
        let expr = match &item.key {
            OrderKey::Column(i) => col(format!("r{i}")),
            OrderKey::Expr(e) => {
                let name = format!("s{}", order.len());
                projection.push(compiler.expr(e)?.alias(&name));
                col(name)
            }
        };
        order.push(expr.sort(!item.descending, item.descending));
    }

    Ok(Plan {
        source,
        inputs: compiler.inputs,
        filters,
        groups,
        aggregates: compiler.aggregates,
        projection,
        order,
    })
}


fn different_nodes(filter: &TypedExpr) -> bool {
    let CheckedExpr::Compare(a, Comparison::NotEqual, b) = &filter.expr else {
        return false;
    };
    matches!((&a.expr, &b.expr), (CheckedExpr::Variable(x), CheckedExpr::Variable(y)) if x != y)
}


/// The reachability source already emits one row per endpoint. With no residual predicates,
/// the frontier sizes alone answer count(*), count(b) and count(DISTINCT b).
fn counts_endpoints(query: &CheckedQuery, end: VariableId) -> bool {
    let [item] = query.returns.as_slice() else {
        return false;
    };
    match &item.expr.expr {
        CheckedExpr::Count { arg: None, .. } => true,
        CheckedExpr::Count { arg: Some(e), .. } => {
            matches!(e.expr, CheckedExpr::Variable(v) if v == end)
        }
        _ => false,
    }
}


fn lookup(
    view: &View,
    query: &CheckedQuery,
    params: &BTreeMap<String, ScalarValue>,
    filter: &TypedExpr,
) -> Option<(VariableId, Option<NodeGlobalId>)> {
    let CheckedExpr::Compare(a, Comparison::Equal, b) = &filter.expr else {
        return None;
    };

    for (left, right) in [(a, b), (b, a)] {
        let CheckedExpr::Property { variable, name } = &left.expr else {
            continue;
        };
        let Some(&[t]) = query.variables[*variable].bound.node_types() else {
            continue;
        };
        if view.base().node_types[t].primary_key_column != *name {
            continue;
        }

        let key = match &right.expr {
            CheckedExpr::Literal(Literal::Integer(n)) => Key::Int(*n),
            CheckedExpr::Literal(Literal::Text(s)) => Key::Text(s),
            CheckedExpr::Literal(Literal::Null) => return Some((*variable, None)),
            CheckedExpr::Parameter(p) => match &params[p] {
                ScalarValue::Null => return Some((*variable, None)),
                ScalarValue::Int64(Some(n)) => Key::Int(*n),
                ScalarValue::Utf8(Some(s)) => Key::Text(s),
                _ => continue,
            },
            _ => continue,
        };
        return Some((*variable, view.find(t, key)));
    }
    None
}

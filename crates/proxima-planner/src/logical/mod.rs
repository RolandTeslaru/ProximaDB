//! Bind primary-key equalities to point lookups. Keep the equalities in the filter as well,
//! so conflicting conditions on a variable cannot change the meaning of the query.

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
    Patterns(IndexVec<VariableId, Access>),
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
    let mut filters = Vec::new();

    for filter in &query.filters {
        lookup(view, query, &compiler.params, &mut access, filter);
        filters.push(compiler.expr(filter)?);
    }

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

    // A flat scan needs no per-row graph bindings. Its Arrow columns are already in view order.
    let source = if let [path] = query.paths.as_slice()
        && path.hops.is_empty()
        && matches!(access[path.start], Access::Scan)
        && let Some(&[t]) = query.variables[path.start].bound.node_types()
    {
        Source::Scan(t)
    } else {
        Source::Patterns(access)
    };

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


fn lookup(
    view: &View,
    query: &CheckedQuery,
    params: &BTreeMap<String, ScalarValue>,
    access: &mut IndexVec<VariableId, Access>,
    filter: &TypedExpr,
) {
    if let CheckedExpr::And(a, b) = &filter.expr {
        lookup(view, query, params, access, a);
        lookup(view, query, params, access, b);
    }

    let CheckedExpr::Compare(a, Comparison::Equal, b) = &filter.expr else {
        return;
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
            CheckedExpr::Parameter(p) => match &params[p] {
                ScalarValue::Int64(Some(n)) => Key::Int(*n),
                ScalarValue::Utf8(Some(s)) => Key::Text(s),
                _ => continue,
            },
            _ => continue,
        };
        access[*variable] = Access::Lookup(view.find(t, key));
    }
}

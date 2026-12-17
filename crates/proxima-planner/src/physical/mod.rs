//! Walk once, then let DataFusion filter, aggregate, project and sort the bindings. Keep the first
//! matching row per group as a witness for graph-valued results. Page only after the final sort.

mod batch;
mod walk;

use std::collections::HashSet;

use datafusion::arrow::array::{Array, RecordBatch, UInt64Array};
use datafusion::functions_aggregate::expr_fn::min;
use datafusion::prelude::{SessionConfig, SessionContext, col};
use proxima_core::node::{Id, NodeGlobalId};
use proxima_gql::semantic_analyzer::{CheckedExpr, CheckedQuery, ValueType};
use proxima_kinetic::View;

use crate::logical::{Plan, Source};
use crate::{Answer, Cell, MatchedGraph, QueryError};
use walk::{Binding, Match};


const MAX_ROWS: usize = 10_000;


pub(crate) async fn run(
    view: &View,
    query: &CheckedQuery,
    mut plan: Plan,
) -> Result<Answer, QueryError> {
    let (batch, matches) = match &plan.source {
        Source::Scan(t) => (batch::scan(view, *t, &plan.inputs)?, None),
        Source::Patterns(access) => {
            let rows = walk::matches(view, query, access)?;
            (batch::batch(view, &plan.inputs, &rows)?, Some(rows))
        }
    };
    let session = SessionContext::new_with_config(SessionConfig::new().with_target_partitions(1));
    let mut frame = session.read_batch(batch)?;

    for filter in plan.filters {
        frame = frame.filter(filter)?;
    }

    let grouped = !plan.aggregates.is_empty();
    if grouped {
        plan.aggregates.push(min(col("witness")).alias("witness"));
        frame = frame.aggregate(plan.groups, plan.aggregates)?;
    }

    plan.projection.push(col("witness"));
    frame = frame.select(plan.projection)?;

    if query.distinct {
        let keys = (0..query.returns.len())
            .map(|i| col(format!("r{i}")))
            .collect::<Vec<_>>();
        frame = frame.aggregate(keys, vec![min(col("witness")).alias("witness")])?;
    }

    // Break ties by discovery order, including for unordered hash groups.
    if grouped || query.distinct || !plan.order.is_empty() {
        plan.order.push(col("witness").sort(true, false));
        frame = frame.sort(plan.order)?;
    }

    let batches = frame.collect().await?;
    answer(query, matches.as_deref(), &batches)
}


fn answer(
    query: &CheckedQuery,
    matches: Option<&[Match]>,
    batches: &[RecordBatch],
) -> Result<Answer, QueryError> {
    let total = batches.iter().map(RecordBatch::num_rows).sum::<usize>();
    let offset = query.offset.unwrap_or(0).min(total as u64) as usize;
    let limit = query.limit.unwrap_or(MAX_ROWS as u64).min(MAX_ROWS as u64) as usize;
    let mut rows = Vec::new();
    let mut graph = MatchedGraph::default();
    let mut seen = HashSet::new();
    let mut skip = offset;
    let draw = query
        .returns
        .iter()
        .any(|r| matches!(r.expr.ty, ValueType::Node | ValueType::Link));

    for batch in batches {
        let witnesses = batch
            .column_by_name("witness")
            .expect("projected witness")
            .as_any()
            .downcast_ref::<UInt64Array>()
            .expect("row number");
        for i in skip..batch.num_rows() {
            if rows.len() == limit {
                break;
            }
            // On a direct scan the witness is the node itself. For a graph pattern it indexes the match.
            let index = witnesses.is_valid(i).then(|| witnesses.value(i) as usize);
            let witness = matches.and_then(|rows| index.map(|i| &rows[i]));
            let mut cells = Vec::new();

            for (j, item) in query.returns.iter().enumerate() {
                let cell = match &item.expr.expr {
                    CheckedExpr::Variable(v) => match witness {
                        None => Cell::Node(NodeGlobalId::new(index.expect("visible node"))),
                        Some(row) => match row.vars[*v].expect("bound variable") {
                            Binding::Node(g) => Cell::Node(g),
                            Binding::Link(link) => Cell::Link(link),
                        },
                    },
                    _ => Cell::Scalar(batch::value(batch.column(j), i)?),
                };
                cells.push(cell);
            }
            rows.push(cells);

            if draw {
                let Some(row) = witness else {
                    graph
                        .starts
                        .push(NodeGlobalId::new(index.expect("visible node")));
                    continue;
                };
                for path in &query.paths {
                    let start = row.node(path.start).expect("bound start");
                    graph.starts.push(start);
                    if let Some(hop) = path.hops.last() {
                        graph.ends.push(row.node(hop.to).expect("bound end"));
                    }
                }
                for &edge in &row.links {
                    if seen.insert(edge) {
                        graph.links.push(edge);
                    }
                }
                if query.paths.len() == 1 && query.paths[0].search.is_some() && total == 1 {
                    graph.path_length = Some(row.links.len());
                }
            }
        }
        skip = skip.saturating_sub(batch.num_rows());
    }

    Ok(Answer {
        columns: query.returns.iter().map(|r| r.column.clone()).collect(),
        truncated: total > offset + rows.len(),
        total,
        rows,
        graph,
    })
}

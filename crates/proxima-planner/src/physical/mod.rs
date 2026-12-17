//! Walk once, then let DataFusion filter, aggregate, project and sort the bindings. Keep the first
//! matching row per group as a witness for graph-valued results. Page only after the final sort.

mod batch;
mod reach;
mod walk;

use std::collections::HashSet;

use datafusion::arrow::array::{Array, RecordBatch, UInt64Array};
use datafusion::functions_aggregate::expr_fn::min;
use datafusion::prelude::{SessionConfig, SessionContext, col};
use proxima_core::node::{Id, NodeGlobalId};
use proxima_gql::semantic_analyzer::{CheckedExpr, CheckedQuery, ValueType, VariableId};
use proxima_kinetic::{Value, View};

use crate::logical::{Plan, Source};
use crate::{Answer, Cell, MatchedGraph, QueryError};
use walk::{Binding, Match};


const MAX_ROWS: usize = 10_000;


/// The hidden witness is a node number on a scan, otherwise an index into these bindings.
enum Rows {
    Scan,
    Patterns(Vec<Match>),
    Reach(reach::Reached),
}


impl Rows {
    fn len(&self) -> usize {
        match self {
            Self::Scan => unreachable!("a label scan supplies its own batch"),
            Self::Patterns(rows) => rows.len(),
            Self::Reach(found) => found.count,
        }
    }


    fn binding(&self, index: usize, variable: VariableId) -> Binding {
        match self {
            Self::Scan => Binding::Node(NodeGlobalId::new(index)),
            Self::Patterns(rows) => rows[index].vars[variable].expect("bound variable"),
            Self::Reach(found) => found.binding(index, variable),
        }
    }
}


fn count_answer(query: &CheckedQuery, count: usize) -> Answer {
    let show = query.offset.unwrap_or(0) == 0 && query.limit != Some(0);
    Answer {
        columns: vec![query.returns[0].column.clone()],
        rows: if show {
            vec![vec![Cell::Scalar(Value::Long(count as i64))]]
        } else {
            Vec::new()
        },
        total: 1,
        truncated: query.offset.unwrap_or(0) == 0 && !show,
        graph: MatchedGraph::default(),
    }
}


pub(crate) async fn run(
    view: &View,
    query: &CheckedQuery,
    mut plan: Plan,
) -> Result<Answer, QueryError> {
    let matches = match &plan.source {
        Source::Scan(_) => Rows::Scan,
        Source::Patterns(access) => Rows::Patterns(walk::matches(view, query, access)?),
        Source::Reach(search) => {
            let reached = reach::search(view, query, search);
            if search.count_only {
                return Ok(count_answer(query, reached.count));
            }
            Rows::Reach(reached)
        }
    };
    let batch = match &plan.source {
        Source::Scan(t) => batch::scan(view, *t, &plan.inputs)?,
        _ => batch::batch(view, &plan.inputs, &matches)?,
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

    // A single-source BFS emits a unique row per endpoint already.
    let unique = matches!(matches, Rows::Reach(_))
        && query.returns.iter().any(
            |r| matches!(r.expr.expr, CheckedExpr::Variable(v) if v == query.paths[0].hops[0].to),
        );
    let distinct = query.distinct && !unique;
    if distinct {
        let keys = (0..query.returns.len())
            .map(|i| col(format!("r{i}")))
            .collect::<Vec<_>>();
        frame = frame.aggregate(keys, vec![min(col("witness")).alias("witness")])?;
    }

    // Break ties by discovery order, including for unordered hash groups.
    if grouped || distinct || !plan.order.is_empty() {
        plan.order.push(col("witness").sort(true, false));
        frame = frame.sort(plan.order)?;
    }

    let batches = frame.collect().await?;
    answer(query, &matches, &batches)
}


fn answer(
    query: &CheckedQuery,
    matches: &Rows,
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
            // The one row for an empty ungrouped count has no witness.
            let index = witnesses.is_valid(i).then(|| witnesses.value(i) as usize);
            let mut cells = Vec::new();

            for (j, item) in query.returns.iter().enumerate() {
                let cell = match &item.expr.expr {
                    CheckedExpr::Variable(v) => {
                        match matches.binding(index.expect("bound entity"), *v) {
                            Binding::Node(g) => Cell::Node(g),
                            Binding::Link(link) => Cell::Link(link),
                        }
                    }
                    _ => Cell::Scalar(batch::value(batch.column(j), i)?),
                };
                cells.push(cell);
            }
            rows.push(cells);

            if draw {
                let index = index.expect("graph row has a binding");
                let node = |v| match matches.binding(index, v) {
                    Binding::Node(g) => g,
                    _ => unreachable!("node pattern"),
                };
                for path in &query.paths {
                    graph.starts.push(node(path.start));
                    if let Some(hop) = path.hops.last() {
                        graph.ends.push(node(hop.to));
                    }
                }
                let reconstructed;
                let links = match matches {
                    Rows::Scan => continue,
                    Rows::Patterns(rows) => &rows[index].links,
                    Rows::Reach(found) => {
                        reconstructed = found.path(index);
                        &reconstructed
                    }
                };
                for &edge in links {
                    if seen.insert(edge) {
                        graph.links.push(edge);
                    }
                }
                if query.paths.len() == 1 && query.paths[0].search.is_some() && total == 1 {
                    graph.path_length = Some(links.len());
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

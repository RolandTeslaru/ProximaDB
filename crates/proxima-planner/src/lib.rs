//! Execute a checked GQL query on one immutable Kinetic view.
//!
//! The logical plan binds graph patterns and lowers scalar expressions to DataFusion.
//! The physical plan walks the graph, then runs the relational operators over Arrow batches.
//! A hidden row number connects a returned row to its matching graph, even after sorting.

mod logical;
mod physical;

use std::collections::BTreeMap;

use proxima_core::link::LinkTypeId;
use proxima_core::node::NodeGlobalId;
use proxima_gql::semantic_analyzer::{CheckedQuery, ParamValue};
use proxima_kinetic::{Value, View};


#[derive(Debug, thiserror::Error)]
pub enum QueryError {
    #[error("{0}")]
    Invalid(String),
    #[error("query exceeded the {0} limit; narrow the pattern or reduce its hop bounds")]
    Limit(&'static str),
    #[error(transparent)]
    Engine(#[from] datafusion::error::DataFusionError),
    #[error(transparent)]
    Arrow(#[from] datafusion::arrow::error::ArrowError),
}


#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Link {
    pub link_type: LinkTypeId,
    pub from: NodeGlobalId,
    pub to: NodeGlobalId,
    /// Parallel edges have distinct occurrences within this view.
    pub occurrence: usize,
}


#[derive(Debug)]
pub enum Cell {
    Node(NodeGlobalId),
    Link(Link),
    Scalar(Value),
}


#[derive(Debug)]
pub struct Answer {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Cell>>,
    /// Number of result rows after grouping and DISTINCT, before pagination.
    pub total: usize,
    pub truncated: bool,
    pub graph: MatchedGraph,
}


#[derive(Default, Debug)]
pub struct MatchedGraph {
    pub starts: Vec<NodeGlobalId>,
    pub ends: Vec<NodeGlobalId>,
    pub links: Vec<Link>,
    pub path_length: Option<usize>,
}


/// Bind the parameters and execute on the same view that supplied the type checker's schema.
pub async fn execute(
    view: &View,
    query: &CheckedQuery,
    params: &BTreeMap<String, ParamValue>,
) -> Result<Answer, QueryError> {
    let plan = logical::plan(view, query, params)?;
    physical::run(view, query, plan).await
}

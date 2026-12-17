//! What the type checker gives the planner: the query with every name resolved and every expression typed.
//!
//! Only `typecheck` builds a `CheckedQuery`, so the planner can trust it: every type and link type exists, every
//! variable is bound, every link fits its ends, every comparison compares comparable values.

use std::collections::BTreeMap;
use std::ops::Range;

use proxima_core::link::{Direction, LinkTypeId};
use proxima_core::node::{IndexVec, NodeTypeId, id};
use proxima_core::property::PropertyKind;

use super::warning::Warning;
use crate::lexical_parser::ast::{Comparison, Literal, Search};


id!(
    /// A variable's number in `CheckedQuery::variables`.
    VariableId(u32)
);


/// `MATCH … [WHERE …] RETURN …`, checked.
#[derive(Clone, Debug)]
pub struct CheckedQuery {
    /// Every node and link the patterns name, once each, in the order first written. A node written without a name
    /// (`()`) is a variable too, with no name.
    pub variables: IndexVec<VariableId, Variable>,
    /// The path patterns of every `MATCH`, in the order written.
    pub paths: Vec<CheckedPath>,
    /// Every condition a match has to meet, each a boolean: the `WHERE` clauses, `WHERE` inside node patterns, and
    /// `{property: value}` maps as equalities.
    pub filters: Vec<TypedExpr>,
    pub returns: Vec<CheckedReturn>,
    pub distinct: bool,
    pub order: Vec<CheckedOrder>,
    pub offset: Option<u64>,
    pub limit: Option<u64>,
    /// Every `$parameter` the query uses, with the type its value must have. Values arrive with each request and are
    /// checked by `check_parameters`.
    pub parameters: BTreeMap<String, Parameter>,
    /// What's valid but probably not meant.
    pub warnings: Vec<Warning>,
}


impl CheckedQuery {
    /// Can each endpoint be represented by its first shortest walk? Other queries can observe
    /// multiplicity, individual links, intermediate bindings, or a longer minimum path length.
    pub fn reachability(&self) -> Option<(&CheckedPath, &Hop)> {
        let [path] = self.paths.as_slice() else {
            return None;
        };
        let [hop] = path.hops.as_slice() else {
            return None;
        };
        if hop.min > 1 || hop.link.is_some() {
            return None;
        }

        let one_per_pair = matches!(
            path.search,
            Some(Search::Any | Search::AnyShortest | Search::Shortest(1))
        );
        let distinct_rows = self.distinct && self.returns.iter().all(|r| !r.expr.has_aggregate());
        let distinct_counts = self.returns.iter().all(|r| {
            matches!(
                r.expr.expr,
                CheckedExpr::Count {
                    distinct: true,
                    arg: Some(_)
                }
            )
        });

        (one_per_pair || distinct_rows || distinct_counts).then_some((path, hop))
    }
}


/// A `$parameter`: where it's first written, and the type its value must have (`None` when anything goes, as in
/// `$x IS NULL`). A number kind accepts any number, as comparisons between numbers do.
#[derive(Clone, Debug, PartialEq)]
pub struct Parameter {
    pub at: Range<usize>,
    pub expected: Option<PropertyKind>,
}


/// A variable: its name as written (`None` for `()`), where it's first written, and what it is.
#[derive(Clone, Debug)]
pub struct Variable {
    pub name: Option<String>,
    pub at: Range<usize>,
    pub bound: BoundVariable,
}


/// What a variable stands for. Its possible types start from its labels (every type when it has none) and are
/// narrowed by the links that touch it, so `(a:User)-[:USES]->(d)` leaves `d` with only Device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BoundVariable {
    /// A node, of one of these node types (sorted, never empty).
    Node { types: Vec<NodeTypeId> },
    /// A link, of one of these link types (sorted, never empty).
    Link { types: Vec<LinkTypeId> },
}


impl BoundVariable {
    /// The node types, or `None` for a link.
    pub fn node_types(&self) -> Option<&[NodeTypeId]> {
        match self {
            Self::Node { types } => Some(types),
            Self::Link { .. } => None,
        }
    }
}


/// A path pattern: a start node, then hops, each to the next node.
#[derive(Clone, Debug)]
pub struct CheckedPath {
    /// `ANY SHORTEST`, `ALL SHORTEST`, …, as written.
    pub search: Option<Search>,
    pub start: VariableId,
    pub hops: Vec<Hop>,
}


/// One link pattern, from the node before it to the node after it, as written left to right.
#[derive(Clone, Debug)]
pub struct Hop {
    /// The link variable, for `-[r:FOLLOWS]->`.
    pub link: Option<VariableId>,
    /// The link types it can walk (sorted). Never empty unless `min` is 0 and no link type fits, so only the
    /// zero-step match is left.
    pub link_types: Vec<LinkTypeId>,
    /// Forward for `->` (each link's forward table, from the node on the left), Backward for `<-`, Both for `-`.
    pub direction: Direction,
    /// How many links in a row: 1 and 1 without a repeat, `{1,3}` as 1 and 3.
    pub min: u32,
    /// None means walk until the frontier is empty.
    pub max: Option<u32>,
    pub to: VariableId,
}


/// The type of a value an expression produces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValueType {
    /// One plain value: a number, text, a boolean, a date.
    Scalar(PropertyKind),
    /// A whole node.
    Node,
    /// A whole link.
    Link,
    /// The literal `NULL`: compares with anything.
    Null,
    /// A `$parameter`: its value, so its type, only arrives with the request; checked when the query runs.
    Parameter,
}


/// An expression with its type.
#[derive(Clone, Debug, PartialEq)]
pub struct TypedExpr {
    pub expr: CheckedExpr,
    pub ty: ValueType,
}


#[derive(Clone, Debug, PartialEq)]
pub enum CheckedExpr {
    Literal(Literal),
    Parameter(String),
    Variable(VariableId),
    /// `a.status`: a property (or the primary key column) of a node variable.
    Property {
        variable: VariableId,
        name: String,
    },
    Compare(Box<TypedExpr>, Comparison, Box<TypedExpr>),
    And(Box<TypedExpr>, Box<TypedExpr>),
    Or(Box<TypedExpr>, Box<TypedExpr>),
    Not(Box<TypedExpr>),
    IsNull {
        expr: Box<TypedExpr>,
        negated: bool,
    },
    Negate(Box<TypedExpr>),
    /// `count(*)` (`arg` is `None`), `count(x)`, `count(DISTINCT x)`.
    Count {
        arg: Option<Box<TypedExpr>>,
        distinct: bool,
    },
}


impl TypedExpr {
    /// Whether a `count` is in it.
    pub fn has_aggregate(&self) -> bool {
        match &self.expr {
            CheckedExpr::Count { .. } => true,
            CheckedExpr::Literal(_)
            | CheckedExpr::Parameter(_)
            | CheckedExpr::Variable(_)
            | CheckedExpr::Property { .. } => false,
            CheckedExpr::Compare(a, _, b) | CheckedExpr::And(a, b) | CheckedExpr::Or(a, b) => {
                a.has_aggregate() || b.has_aggregate()
            }
            CheckedExpr::Not(e) | CheckedExpr::Negate(e) | CheckedExpr::IsNull { expr: e, .. } => {
                e.has_aggregate()
            }
        }
    }
}


/// A `RETURN` column: its expression and its name (the alias, else as written: `a`, `a.age`, `count(*)`).
#[derive(Clone, Debug)]
pub struct CheckedReturn {
    pub expr: TypedExpr,
    pub column: String,
}


#[derive(Clone, Debug)]
pub struct CheckedOrder {
    pub key: OrderKey,
    pub descending: bool,
}


/// What `ORDER BY` sorts on.
#[derive(Clone, Debug)]
pub enum OrderKey {
    /// A `RETURN` column by its alias: `RETURN count(*) AS n ORDER BY n`.
    Column(usize),
    Expr(TypedExpr),
}

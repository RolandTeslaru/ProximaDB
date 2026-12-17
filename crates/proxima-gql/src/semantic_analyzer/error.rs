//! A query that doesn't fit the graph: which rule it breaks, why, and where.

use std::ops::Range;


/// One code per rule the type checker enforces. Each has its own test in `tests/typecheck.rs`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Code {
    /// `(a:Usr)`: no node type has that name.
    UnknownNodeType,
    /// `-[:FOLLOW]->`: no link type has that name.
    UnknownLinkType,
    /// `RETURN c` when no pattern binds `c`.
    UnknownVariable,
    /// `a.agee`: none of the types `a` can be has that property.
    UnknownProperty,
    /// `lower(a.name)`: functions other than `count` aren't known yet.
    UnknownFunction,
    /// A node variable left with no possible type: `(a:User), (a:Device)`.
    NoNodeType,
    /// A link pattern no link type fits: `(d:Device)-[:USES]->(a)`, when USES starts at User.
    NoLinkType,
    /// One name used for a node and for a link: `(a)-[a]->(b)`.
    NodeAndLink,
    /// A link variable written twice: `-[r]->(b)-[r]->`.
    LinkVariableReused,
    /// An unsafe unbounded walk, a bound above `MAX_HOPS`, or `{0}`.
    BadRepeat,
    /// A value of the wrong type: `a.age = 'old'`, `WHERE a.age`, `NOT a.name`, `-a.name`.
    WrongType,
    /// `count` where it can't be: in `WHERE`, or inside another `count`.
    AggregateOutOfPlace,
    /// Two `RETURN` columns with one name.
    DuplicateColumn,
    /// Links have no properties: `-[r:FOLLOWS {since: 2020}]->`, `r.since`.
    LinkProperty,
    /// Valid GQL the engine doesn't answer yet: repeated groups, path variables.
    NotSupported,
    /// A `$parameter` the query uses but the request gives no value for.
    MissingParameter,
    /// A `RETURN` column that mixes `count` with a value of one row: `count(*) > a.age`.
    MixedAggregate,
    /// With `DISTINCT` or `count`, `ORDER BY` on something that isn't a column: `RETURN DISTINCT a.status ORDER BY
    /// a.age`, where each row stands for many ages.
    OrderNotReturned,
}


/// A rule the query breaks, with the bytes of the query it's about when the syntax tree kept them. Expressions made
/// only of literals (`WHERE 3`) don't keep their position, so `at` is `None` for those.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
#[error("{message}")]
pub struct TypeError {
    pub code: Code,
    pub message: String,
    pub at: Option<Range<usize>>,
}


impl TypeError {
    pub(crate) fn new(code: Code, message: impl Into<String>, at: Option<Range<usize>>) -> Self {
        Self {
            code,
            message: message.into(),
            at,
        }
    }
}

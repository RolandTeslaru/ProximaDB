//! Only referenced variables and properties need Arrow columns. Internal names are independent of
//! user aliases and property names (which may contain dots or spaces).

use std::collections::BTreeMap;

use datafusion::arrow::datatypes::{DataType, TimeUnit};
use datafusion::common::ScalarValue;
use datafusion::functions_aggregate::expr_fn::{count, count_distinct};
use datafusion::prelude::{Expr, col, lit};
use proxima_core::property::PropertyKind;
use proxima_gql::lexical_parser::ast::{Comparison, Literal};
use proxima_gql::semantic_analyzer::{
    CheckedExpr, CheckedQuery, ParamValue, TypedExpr, ValueType, check_parameters,
};

use super::Input;
use crate::QueryError;


#[derive(Default)]
pub(super) struct Compiler {
    pub inputs: Vec<Input>,
    pub aggregates: Vec<Expr>,
    pub params: BTreeMap<String, ScalarValue>,
}


impl Compiler {
    pub fn new(
        query: &CheckedQuery,
        params: &BTreeMap<String, ParamValue>,
    ) -> Result<Self, QueryError> {
        check_parameters(query, params).map_err(|error| QueryError::Invalid(error.message))?;
        let mut compiler = Self::default();

        for (name, parameter) in &query.parameters {
            let value = match &params[name] {
                ParamValue::Integer(n) => ScalarValue::Int64(Some(*n)),
                ParamValue::Float(n) => ScalarValue::Float64(Some(*n)),
                ParamValue::Boolean(b) => ScalarValue::Boolean(Some(*b)),
                ParamValue::Text(s) => text(s, parameter.expected)?,
                ParamValue::Null => ScalarValue::Null,
            };
            compiler.params.insert(name.clone(), value);
        }

        Ok(compiler)
    }


    fn input(&mut self, field: Input) -> Expr {
        let index = self
            .inputs
            .iter()
            .position(|f| f == &field)
            .unwrap_or_else(|| {
                self.inputs.push(field);
                self.inputs.len() - 1
            });
        col(format!("v{index}"))
    }


    pub fn expr(&mut self, typed: &TypedExpr) -> Result<Expr, QueryError> {
        use CheckedExpr as E;
        Ok(match &typed.expr {
            E::Literal(value) => match value {
                Literal::Integer(n) => lit(*n),
                Literal::Float(n) => lit(*n),
                Literal::Boolean(b) => lit(*b),
                Literal::Text(s) => lit(s.clone()),
                Literal::Null => lit(ScalarValue::Null),
                Literal::Date(s) => lit(text(s, Some(PropertyKind::Date))?),
                Literal::Timestamp(s) => lit(text(s, Some(PropertyKind::Timestamp))?),
            },
            E::Parameter(name) => lit(self.params[name].clone()),
            E::Variable(v) => self.input(Input::Variable(*v)),
            E::Property { variable, name } => {
                let ValueType::Scalar(kind) = typed.ty else {
                    unreachable!("typed property")
                };
                self.input(Input::Property(*variable, name.clone(), kind))
            }
            E::And(a, b) => self.expr(a)?.and(self.expr(b)?),
            E::Or(a, b) => self.expr(a)?.or(self.expr(b)?),
            E::Not(e) => !self.expr(e)?,
            E::Negate(e) => -self.expr(e)?,
            E::IsNull { expr, negated } => {
                let e = self.expr(expr)?;
                if *negated {
                    e.is_not_null()
                } else {
                    e.is_null()
                }
            }
            E::Compare(a, op, b) => {
                let a = self.expr(a)?;
                let b = self.expr(b)?;
                match op {
                    Comparison::Equal => a.eq(b),
                    Comparison::NotEqual => a.not_eq(b),
                    Comparison::Less => a.lt(b),
                    Comparison::LessOrEqual => a.lt_eq(b),
                    Comparison::Greater => a.gt(b),
                    Comparison::GreaterOrEqual => a.gt_eq(b),
                }
            }
            E::Count { arg, distinct } => {
                let arg = match arg {
                    Some(e) => self.expr(e)?,
                    None => col("witness"),
                };
                let aggregate = if *distinct {
                    count_distinct(arg)
                } else {
                    count(arg)
                };
                let name = format!("a{}", self.aggregates.len());
                self.aggregates.push(aggregate.alias(&name));
                col(name)
            }
        })
    }
}


fn text(value: &str, kind: Option<PropertyKind>) -> Result<ScalarValue, QueryError> {
    let data_type = match kind {
        Some(PropertyKind::Date) => DataType::Date32,
        Some(PropertyKind::Timestamp) => DataType::Timestamp(TimeUnit::Microsecond, None),
        _ => return Ok(ScalarValue::Utf8(Some(value.to_owned()))),
    };

    let parsed = ScalarValue::try_from_string(value.to_owned(), &data_type)?;
    if parsed.is_null() {
        return Err(QueryError::Invalid(format!(
            "invalid {data_type} value {value:?}"
        )));
    }
    Ok(parsed)
}

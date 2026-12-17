//! Property columns: one Arrow array per property, per node type, indexed by `NodeLocalId`.
//!
//! A column is whatever array the dataset reader produced, cast to the property's kind:
//!
//! 1. numbers, booleans, dates and timestamps are stored as their Arrow type (`Int32`, `Date32`, …);
//! 2. strings with few distinct values are dictionary-coded, a 1- or 2-byte code per node, so a filter compares
//!    codes instead of text;
//! 3. mostly unique strings stay plain text (`Utf8`).
//!
//! A node without a value is null in its column (the array's null bitmap). A value that can't be read as the kind,
//! such as `"soon"` in a date column, becomes null too.

use arrow_array::cast::AsArray;
use arrow_array::types::{UInt8Type, UInt16Type};
use arrow_array::{Array, ArrayRef, StringArray};
use arrow_schema::{ArrowError, DataType, TimeUnit};
use proxima_collections::Id;
use rustc_hash::FxHashSet;

use crate::node::NodeLocalId;

/// The most distinct strings a 1-byte code can number.
const CODED8_MAX: usize = 1 << 8;

/// The most distinct strings a 2-byte code can number.
const CODED16_MAX: usize = 1 << 16;


/// Quarry's property types.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PropertyKind {
    String,
    Integer,
    Long,
    Double,
    Boolean,
    Date,
    Timestamp,
}


impl PropertyKind {
    /// Every kind, so a kind's name can be looked up.
    pub const ALL: [PropertyKind; 7] = [
        PropertyKind::String,
        PropertyKind::Integer,
        PropertyKind::Long,
        PropertyKind::Double,
        PropertyKind::Boolean,
        PropertyKind::Date,
        PropertyKind::Timestamp,
    ];


    /// The kind's name, as Quarry's schema writes it.
    pub fn name(self) -> &'static str {
        match self {
            PropertyKind::String => "string",
            PropertyKind::Integer => "integer",
            PropertyKind::Long => "long",
            PropertyKind::Double => "double",
            PropertyKind::Boolean => "boolean",
            PropertyKind::Date => "date",
            PropertyKind::Timestamp => "timestamp",
        }
    }


    /// The kind called `name`.
    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }


    /// The Arrow type a column of this kind is stored as, before strings are coded.
    pub fn data_type(self) -> DataType {
        match self {
            PropertyKind::String => DataType::Utf8,
            PropertyKind::Integer => DataType::Int32,
            PropertyKind::Long => DataType::Int64,
            PropertyKind::Double => DataType::Float64,
            PropertyKind::Boolean => DataType::Boolean,
            PropertyKind::Date => DataType::Date32,
            PropertyKind::Timestamp => DataType::Timestamp(TimeUnit::Microsecond, None),
        }
    }
}


/// One property of one node type: its values for every node of the type, in `NodeLocalId` order.
#[derive(Clone)]
pub struct PropertyColumn {
    pub name: String,
    pub kind: PropertyKind,
    /// One value per node, null where the node has none. Strings are `Dictionary(UInt8 | UInt16, Utf8)` or `Utf8`.
    pub values: ArrayRef,
}


impl PropertyColumn {
    /// From the array a dataset reader produced: cast to `kind`, and strings coded when that saves memory.
    pub fn new(name: &str, kind: PropertyKind, values: &dyn Array) -> Result<Self, ArrowError> {
        let typed = arrow_cast::cast(values, &kind.data_type())?;

        let values = match kind {
            PropertyKind::String => code_strings(typed)?,
            _ => typed,
        };

        Ok(Self {
            name: name.to_string(),
            kind,
            values,
        })
    }


    /// Whether `node` has a value for this property.
    #[inline]
    pub fn has_value(&self, node: NodeLocalId) -> bool {
        self.values.is_valid(node.index())
    }


    /// The code of `value` in a dictionary-coded column: `None` if no node has it, or if the column isn't coded.
    pub fn code_of(&self, value: &str) -> Option<usize> {
        let words = self.dictionary()?;

        words.iter().position(|word| word == Some(value))
    }


    /// A coded column's distinct strings, in code order.
    fn dictionary(&self) -> Option<&StringArray> {
        let DataType::Dictionary(key, _) = self.values.data_type() else {
            return None;
        };

        let words = match key.as_ref() {
            DataType::UInt8 => self.values.as_dictionary::<UInt8Type>().values(),
            DataType::UInt16 => self.values.as_dictionary::<UInt16Type>().values(),
            other => unreachable!("strings are only coded with UInt8 or UInt16, not {other}"),
        };

        Some(words.as_string::<i32>())
    }


    pub fn bytes(&self) -> usize {
        self.values.get_array_memory_size()
    }
}


/// Codes `strings` with 1-byte codes for up to 256 distinct values and 2-byte codes for up to 65,536, unless more
/// than half the values are distinct: then coding would cost more than the text, so they stay as they are.
fn code_strings(strings: ArrayRef) -> Result<ArrayRef, ArrowError> {
    let limit = CODED16_MAX.min(strings.len() / 2);
    let Some(distinct) = count_distinct(strings.as_string::<i32>(), limit) else {
        return Ok(strings);
    };

    let key = if distinct <= CODED8_MAX {
        DataType::UInt8
    } else {
        DataType::UInt16
    };
    let coded = DataType::Dictionary(Box::new(key), Box::new(DataType::Utf8));

    arrow_cast::cast(&strings, &coded)
}


/// How many distinct non-null strings there are, or `None` as soon as there are more than `limit`.
fn count_distinct(strings: &StringArray, limit: usize) -> Option<usize> {
    let mut seen = FxHashSet::default();

    for word in strings.iter().flatten() {
        seen.insert(word);

        if seen.len() > limit {
            return None;
        }
    }

    Some(seen.len())
}


#[cfg(test)]
mod tests {
    use arrow_array::types::Date32Type;
    use arrow_array::{Int64Array, StringArray};

    use super::*;

    fn node(i: usize) -> NodeLocalId {
        NodeLocalId::new(i)
    }


    #[test]
    fn few_distinct_strings_get_one_byte_codes() {
        let status = StringArray::from(vec!["active", "banned", "active", "active"]);

        let property = PropertyColumn::new("status", PropertyKind::String, &status).unwrap();

        assert_eq!(
            property.values.data_type(),
            &DataType::Dictionary(Box::new(DataType::UInt8), Box::new(DataType::Utf8))
        );
        assert_eq!(property.code_of("banned"), Some(1));
        assert_eq!(property.code_of("inactive"), None);
    }


    #[test]
    fn mostly_unique_strings_stay_text() {
        let names = StringArray::from(vec!["ana", "ben", "cleo", "dan"]);

        let property = PropertyColumn::new("name", PropertyKind::String, &names).unwrap();

        assert_eq!(property.values.data_type(), &DataType::Utf8);
        assert_eq!(property.code_of("ana"), None);
    }


    #[test]
    fn numbers_are_cast_to_their_kind_and_keep_their_nulls() {
        let posts = Int64Array::from(vec![Some(3), None, Some(12)]);

        let property = PropertyColumn::new("posts", PropertyKind::Integer, &posts).unwrap();

        assert_eq!(property.values.data_type(), &DataType::Int32);
        assert!(property.has_value(node(0)));
        assert!(!property.has_value(node(1)));
    }


    #[test]
    fn dates_written_as_text_are_read_and_unreadable_ones_become_null() {
        let joined = StringArray::from(vec!["2024-03-05", "soon"]);

        let property = PropertyColumn::new("joined", PropertyKind::Date, &joined).unwrap();
        let days = property.values.as_primitive::<Date32Type>();

        assert_eq!(days.value(0), 19_787);
        assert!(!property.has_value(node(1)));
    }
}

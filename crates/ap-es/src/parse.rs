//! Streaming parser for `_cat?format=json` bodies: a JSON array of flat row objects is fed
//! straight into a [`RowSink`] (columns) with no intermediate tree. String values borrow from the
//! input whenever the JSON has no escapes, so a row costs no allocation.

use std::borrow::Cow;
use std::fmt;

use serde::de::{DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};

/// One cell. `_cat` with `format=json` yields strings (or `null`); numbers are tolerated too.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) enum Val<'a> {
    #[default]
    Null,
    Str(Cow<'a, str>),
    U(u64),
    I(i64),
    F(f64),
    B(bool),
}

impl Val<'_> {
    /// The text of the cell; `None` for null and empty strings. `-` is kept (it is meaningful
    /// for node roles).
    pub(crate) fn text(&self) -> Option<Cow<'_, str>> {
        match self {
            Val::Null => None,
            Val::Str(s) => (!s.is_empty()).then(|| Cow::Borrowed(s.as_ref())),
            Val::U(n) => Some(Cow::Owned(n.to_string())),
            Val::I(n) => Some(Cow::Owned(n.to_string())),
            Val::F(n) => Some(Cow::Owned(n.to_string())),
            Val::B(b) => Some(Cow::Owned(b.to_string())),
        }
    }

    /// Like [`Val::text`], but also `None` for the `-` placeholder ES prints for missing values.
    pub(crate) fn text_or_none(&self) -> Option<Cow<'_, str>> {
        self.text().filter(|t| t != "-")
    }

    pub(crate) fn u64(&self) -> Option<u64> {
        match self {
            Val::U(n) => Some(*n),
            Val::I(n) => u64::try_from(*n).ok(),
            Val::F(n) => float_to_u64(*n),
            Val::Str(s) => {
                let s = s.trim();
                if s.is_empty() || s == "-" {
                    return None;
                }
                s.parse::<u64>()
                    .ok()
                    .or_else(|| s.parse::<f64>().ok().and_then(float_to_u64))
            }
            _ => None,
        }
    }

    /// A duration in milliseconds: a plain number (`time=ms`), or the `_cat` form with a unit
    /// (`3.2d`, `5h`, `1.5m`, `20s`, `500ms`, `12micros`, `800nanos`), rounded to a millisecond.
    pub(crate) fn duration_ms(&self) -> Option<u64> {
        let Val::Str(s) = self else { return self.u64() };
        let s = s.trim();
        let split = s.find(|c: char| c.is_ascii_alphabetic()).unwrap_or(s.len());
        let (num, unit) = s.split_at(split);
        let per_ms: f64 = match unit {
            "" | "ms" => 1.0,
            "d" => 86_400_000.0,
            "h" => 3_600_000.0,
            "m" => 60_000.0,
            "s" => 1000.0,
            "micros" => 0.001,
            "nanos" => 0.000_001,
            _ => return None,
        };
        let v = num.parse::<f64>().ok()?;
        float_to_u64((v * per_ms).round())
    }

    pub(crate) fn i64(&self) -> Option<i64> {
        match self {
            Val::U(n) => i64::try_from(*n).ok(),
            Val::I(n) => Some(*n),
            Val::F(n) if n.is_finite() => Some(*n as i64),
            Val::Str(s) => {
                let s = s.trim();
                if s.is_empty() || s == "-" {
                    return None;
                }
                s.parse::<i64>().ok()
            }
            _ => None,
        }
    }

    /// `None` for null, empty, `-`, and unparseable or non-finite values.
    pub(crate) fn f64(&self) -> Option<f64> {
        let v = match self {
            Val::U(n) => *n as f64,
            Val::I(n) => *n as f64,
            Val::F(n) => *n,
            Val::Str(s) => {
                let s = s.trim();
                if s.is_empty() || s == "-" {
                    return None;
                }
                s.parse::<f64>().ok()?
            }
            _ => return None,
        };
        v.is_finite().then_some(v)
    }
}

fn float_to_u64(n: f64) -> Option<u64> {
    (n.is_finite() && n >= 0.0).then_some(n as u64)
}

impl<'de> serde::Deserialize<'de> for Val<'de> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(ValVisitor)
    }
}

struct ValVisitor;

impl<'de> Visitor<'de> for ValVisitor {
    type Value = Val<'de>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a scalar value")
    }

    fn visit_borrowed_str<E>(self, v: &'de str) -> Result<Self::Value, E> {
        Ok(Val::Str(Cow::Borrowed(v)))
    }

    fn visit_str<E>(self, v: &str) -> Result<Self::Value, E> {
        Ok(Val::Str(Cow::Owned(v.to_owned())))
    }

    fn visit_string<E>(self, v: String) -> Result<Self::Value, E> {
        Ok(Val::Str(Cow::Owned(v)))
    }

    fn visit_u64<E>(self, v: u64) -> Result<Self::Value, E> {
        Ok(Val::U(v))
    }

    fn visit_i64<E>(self, v: i64) -> Result<Self::Value, E> {
        Ok(Val::I(v))
    }

    fn visit_f64<E>(self, v: f64) -> Result<Self::Value, E> {
        Ok(Val::F(v))
    }

    fn visit_bool<E>(self, v: bool) -> Result<Self::Value, E> {
        Ok(Val::B(v))
    }

    fn visit_none<E>(self) -> Result<Self::Value, E> {
        Ok(Val::Null)
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E> {
        Ok(Val::Null)
    }

    // Nested values are not expected in flat `_cat` rows; skip them.
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
        Ok(Val::Null)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        while seq.next_element::<IgnoredAny>()?.is_some() {}
        Ok(Val::Null)
    }
}

/// Receives one row at a time, as `N` cells in the order of [`RowSink::KEYS`].
pub(crate) trait RowSink<const N: usize> {
    const KEYS: [&'static str; N];
    fn row(&mut self, cells: &[Val<'_>; N]);
    /// Called once before parsing with an upper bound of the number of rows, so columns can be
    /// allocated at their final size instead of growing by doubling.
    fn reserve(&mut self, _rows: usize) {}
}

/// Parses a JSON array of row objects into `sink`. Unknown keys are skipped.
pub(crate) fn parse_rows<const N: usize, S: RowSink<N>>(
    input: &[u8],
    sink: &mut S,
) -> Result<(), serde_json::Error> {
    // Counting `{` is a few milliseconds even for tens of MB (memchr) and bounds the row count.
    sink.reserve(memchr::memchr_iter(b'{', input).count());
    let mut de = serde_json::Deserializer::from_slice(input);
    ArraySeed::<N, S>(sink).deserialize(&mut de)?;
    de.end()
}

struct ArraySeed<'s, const N: usize, S>(&'s mut S);

impl<'de, const N: usize, S: RowSink<N>> DeserializeSeed<'de> for ArraySeed<'_, N, S> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_seq(self)
    }
}

impl<'de, const N: usize, S: RowSink<N>> Visitor<'de> for ArraySeed<'_, N, S> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an array of row objects")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        while seq
            .next_element_seed(RowSeed::<N, S>(&mut *self.0))?
            .is_some()
        {}
        Ok(())
    }
}

struct RowSeed<'s, const N: usize, S>(&'s mut S);

impl<'de, const N: usize, S: RowSink<N>> DeserializeSeed<'de> for RowSeed<'_, N, S> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_map(self)
    }
}

impl<'de, const N: usize, S: RowSink<N>> Visitor<'de> for RowSeed<'_, N, S> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a row object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        let mut cells: [Val<'de>; N] = std::array::from_fn(|_| Val::Null);
        while let Some(slot) = map.next_key_seed(KeySeed::<N, S>(std::marker::PhantomData))? {
            match slot {
                Some(i) => cells[i] = map.next_value::<Val<'de>>()?,
                None => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        self.0.row(&cells);
        Ok(())
    }
}

/// Maps a key to its slot without allocating; `None` for unknown keys.
struct KeySeed<const N: usize, S>(std::marker::PhantomData<S>);

impl<'de, const N: usize, S: RowSink<N>> DeserializeSeed<'de> for KeySeed<N, S> {
    type Value = Option<usize>;

    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Option<usize>, D::Error> {
        d.deserialize_str(self)
    }
}

impl<const N: usize, S: RowSink<N>> Visitor<'_> for KeySeed<N, S> {
    type Value = Option<usize>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a string key")
    }

    fn visit_str<E>(self, v: &str) -> Result<Self::Value, E> {
        Ok(S::KEYS.iter().position(|k| *k == v))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_parse_with_and_without_unit() {
        let ms = |s: &str| Val::Str(s.into()).duration_ms();
        assert_eq!(ms("259200000"), Some(259_200_000));
        assert_eq!(ms("3.2d"), Some(276_480_000));
        assert_eq!(ms("5h"), Some(18_000_000));
        assert_eq!(ms("1.5m"), Some(90_000));
        assert_eq!(ms("20s"), Some(20_000));
        assert_eq!(ms("500ms"), Some(500));
        assert_eq!(ms("2500micros"), Some(3));
        assert_eq!(ms("-"), None);
        assert_eq!(ms(""), None);
        assert_eq!(ms("3 weeks"), None);
        assert_eq!(Val::U(42).duration_ms(), Some(42));
        assert_eq!(Val::Null.duration_ms(), None);
    }

    struct Collect(Vec<Vec<Option<String>>>);

    impl RowSink<3> for Collect {
        const KEYS: [&'static str; 3] = ["a", "b", "c"];

        fn row(&mut self, cells: &[Val<'_>; 3]) {
            self.0.push(
                cells
                    .iter()
                    .map(|c| c.text_or_none().map(|t| t.into_owned()))
                    .collect(),
            );
        }
    }

    #[test]
    fn parses_rows_with_missing_unknown_and_escaped() {
        let json = r#"[
            {"a":"1","b":"x","c":null,"zzz":{"deep":[1,2,{"k":"v"}]}},
            {"c":"-","a":"","extra":"y"},
            {"b":"q\"uote","a":"é","c":7}
        ]"#;
        let mut sink = Collect(Vec::new());
        parse_rows(json.as_bytes(), &mut sink).expect("parse");
        assert_eq!(sink.0.len(), 3);
        assert_eq!(sink.0[0], vec![Some("1".into()), Some("x".into()), None]);
        assert_eq!(sink.0[1], vec![None, None, None]);
        assert_eq!(
            sink.0[2],
            vec![Some("é".into()), Some("q\"uote".into()), Some("7".into())]
        );
    }

    #[test]
    fn rejects_non_array_and_trailing_garbage() {
        let mut sink = Collect(Vec::new());
        assert!(parse_rows(br#"{"a":1}"#, &mut sink).is_err());
        assert!(parse_rows(br#"[] x"#, &mut sink).is_err());
        assert!(parse_rows(br#"[{"a":"1"#, &mut sink).is_err());
        assert!(parse_rows(b"[]", &mut sink).is_ok());
    }

    #[test]
    fn numeric_helpers() {
        assert_eq!(Val::Str("42".into()).u64(), Some(42));
        assert_eq!(Val::Str("-".into()).u64(), None);
        assert_eq!(Val::Str("".into()).u64(), None);
        assert_eq!(Val::Null.u64(), None);
        assert_eq!(Val::Str("12.0".into()).u64(), Some(12));
        assert_eq!(Val::Str("13.50".into()).f64(), Some(13.5));
        assert_eq!(Val::Str("nan".into()).f64(), None);
        assert_eq!(
            Val::Str("1752028410485".into()).i64(),
            Some(1_752_028_410_485)
        );
    }
}

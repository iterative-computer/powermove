//! How the format writes numbers: whole values as integers (`480`, not
//! `480.0`), others in the shortest form that reads back exactly. Sizes and
//! counts read leniently, so `3840.0` is a width too.
use serde::de::{self, Deserializer};
use serde::{Deserialize, Serialize, Serializer};

/// A number written the format's way.
pub(crate) struct Num(pub f64);

impl Serialize for Num {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        f64(&self.0, serializer)
    }
}

/// Whole numbers below 2⁵³ as integers; the rest as they are.
pub(crate) fn f64<S: Serializer>(value: &f64, serializer: S) -> Result<S::Ok, S::Error> {
    if value.fract() == 0. && value.abs() < 9_007_199_254_740_992. {
        serializer.serialize_i64(*value as i64)
    } else {
        serializer.serialize_f64(*value)
    }
}

pub(crate) fn opt_f64<S: Serializer>(
    value: &Option<f64>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match value {
        Some(value) => f64(value, serializer),
        None => serializer.serialize_none(),
    }
}

pub(crate) fn points<S: Serializer>(points: &[[f64; 3]], serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_seq(points.iter().map(|p| [Num(p[0]), Num(p[1]), Num(p[2])]))
}

/// Points as `[x, y, pressure]`, or `[x, y]` at half pressure.
pub(crate) fn de_points<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<[f64; 3]>, D::Error> {
    Vec::<Vec<f64>>::deserialize(deserializer)?
        .into_iter()
        .map(|p| match p[..] {
            [x, y] => Ok([x, y, 0.5]),
            [x, y, pressure] => Ok([x, y, pressure]),
            _ => Err(de::Error::custom("a point is [x, y] or [x, y, pressure]")),
        })
        .collect()
}

fn whole<E: de::Error>(value: f64, max: f64, what: &str) -> Result<f64, E> {
    if value.fract() == 0. && (0. ..=max).contains(&value) {
        Ok(value)
    } else {
        Err(E::custom(format!(
            "{value} is not a whole number of {what}"
        )))
    }
}

pub(crate) fn opt_u32<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<u32>, D::Error> {
    Option::<f64>::deserialize(deserializer)?
        .map(|v| whole(v, f64::from(u32::MAX), "pixels").map(|v| v as u32))
        .transpose()
}

pub(crate) fn opt_u64<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<u64>, D::Error> {
    Option::<f64>::deserialize(deserializer)?
        .map(|v| whole(v, 9_007_199_254_740_992., "bytes").map(|v| v as u64))
        .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_numbers_are_written_as_integers() {
        let text = |v: f64| serde_json::to_string(&Num(v)).unwrap();
        assert_eq!(text(480.), "480");
        assert_eq!(text(-12.), "-12");
        assert_eq!(text(-0.), "0");
        assert_eq!(text(23.976), "23.976");
        assert_eq!(text(0.1 + 0.2), "0.30000000000000004");
        assert_eq!(text(1e300), "1e+300");
    }
}

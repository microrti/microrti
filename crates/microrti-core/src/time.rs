//! The standardized logical time types of IEEE 1516.1-2025 (12.4): `HLAinteger64Time` and
//! `HLAfloat64Time`.
//!
//! A federation execution uses exactly one time representation, chosen by name when it is created.
//! [`LogicalTime`] and [`LogicalTimeInterval`] are small `Copy` enums holding a value of either
//! representation; [`TimeKind`] names the representation. On the wire a value is 8 bytes, big endian
//! (`HLAinteger64BE` or `HLAfloat64BE`).

use std::cmp::Ordering;

use serde::{Deserialize, Serialize};

use crate::exception::{ExceptionKind, RtiError, RtiResult};

/// Symbolic name of the 64-bit integer time representation.
pub const HLA_INTEGER64_TIME: &str = "HLAinteger64Time";
/// Symbolic name of the 64-bit float time representation.
pub const HLA_FLOAT64_TIME: &str = "HLAfloat64Time";

/// One of the standardized time representations.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum TimeKind {
    /// `HLAinteger64Time`: 64-bit signed integer, epsilon 1.
    Integer64,
    /// `HLAfloat64Time`: IEEE 754 double, epsilon is the smallest positive subnormal.
    Float64,
}

impl TimeKind {
    /// Symbolic name used by Create Federation Execution and Join Federation Execution.
    pub const fn name(self) -> &'static str {
        match self {
            TimeKind::Integer64 => HLA_INTEGER64_TIME,
            TimeKind::Float64 => HLA_FLOAT64_TIME,
        }
    }

    /// Looks a representation up by its symbolic name.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            HLA_INTEGER64_TIME => Some(TimeKind::Integer64),
            HLA_FLOAT64_TIME => Some(TimeKind::Float64),
            _ => None,
        }
    }

    /// Initial time (0 or 0.0).
    pub const fn initial(self) -> LogicalTime {
        match self {
            TimeKind::Integer64 => LogicalTime::Integer64(0),
            TimeKind::Float64 => LogicalTime::Float64(0.0),
        }
    }

    /// Final time (largest representable finite value).
    pub const fn final_time(self) -> LogicalTime {
        match self {
            TimeKind::Integer64 => LogicalTime::Integer64(i64::MAX),
            TimeKind::Float64 => LogicalTime::Float64(f64::MAX),
        }
    }

    /// Zero interval.
    pub const fn zero(self) -> LogicalTimeInterval {
        match self {
            TimeKind::Integer64 => LogicalTimeInterval::Integer64(0),
            TimeKind::Float64 => LogicalTimeInterval::Float64(0.0),
        }
    }

    /// Epsilon interval: 1 for integer time, the smallest positive subnormal for float time.
    pub const fn epsilon(self) -> LogicalTimeInterval {
        match self {
            TimeKind::Integer64 => LogicalTimeInterval::Integer64(1),
            TimeKind::Float64 => LogicalTimeInterval::Float64(f64::from_bits(1)),
        }
    }

    /// Decodes a logical time from its 8-byte wire form.
    pub fn decode_time(self, bytes: &[u8]) -> RtiResult<LogicalTime> {
        let raw = eight(bytes, "logical time")?;
        match self {
            TimeKind::Integer64 => Ok(LogicalTime::Integer64(i64::from_be_bytes(raw))),
            TimeKind::Float64 => {
                let v = f64::from_be_bytes(raw);
                if v.is_nan() {
                    return Err(RtiError::new(ExceptionKind::CouldNotDecode, "logical time is NaN"));
                }
                Ok(LogicalTime::Float64(v))
            }
        }
    }

    /// Decodes a logical time interval from its 8-byte wire form.
    pub fn decode_interval(self, bytes: &[u8]) -> RtiResult<LogicalTimeInterval> {
        let raw = eight(bytes, "logical time interval")?;
        match self {
            TimeKind::Integer64 => Ok(LogicalTimeInterval::Integer64(i64::from_be_bytes(raw))),
            TimeKind::Float64 => {
                let v = f64::from_be_bytes(raw);
                if v.is_nan() {
                    return Err(RtiError::new(ExceptionKind::CouldNotDecode, "logical time interval is NaN"));
                }
                Ok(LogicalTimeInterval::Float64(v))
            }
        }
    }
}

impl std::fmt::Display for TimeKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

fn eight(bytes: &[u8], what: &str) -> RtiResult<[u8; 8]> {
    bytes.try_into().map_err(|_| {
        RtiError::new(ExceptionKind::CouldNotDecode, format!("{what}: expected 8 bytes, got {}", bytes.len()))
    })
}

fn arithmetic(msg: impl Into<String>) -> RtiError {
    RtiError::new(ExceptionKind::IllegalTimeArithmetic, msg)
}

fn kind_mismatch() -> RtiError {
    RtiError::new(
        ExceptionKind::InvalidLogicalTimeInterval,
        "logical time and interval use different time representations",
    )
}

fn finite(value: f64, what: &str) -> RtiResult<f64> {
    if value.is_finite() { Ok(value) } else { Err(arithmetic(format!("{what} overflows"))) }
}

/// A point on the federation time axis, in one of the standardized representations.
///
/// Equality and ordering are total: values of the same kind compare by value (`-0.0` equals `0.0`), and
/// any integer time sorts before any float time. Mixing kinds never happens inside one federation
/// execution.
///
/// `LogicalTime::from(5_i64)` and `LogicalTime::try_from(2.5_f64)` build a value; the second refuses NaN
/// (`InvalidLogicalTime`). Nothing here panics.
///
/// ```
/// use microrti_core::{ExceptionKind, LogicalTime};
///
/// assert_eq!(LogicalTime::try_from(2.5), Ok(LogicalTime::Float64(2.5)));
/// assert_eq!(LogicalTime::try_from(f64::NAN).unwrap_err().kind, ExceptionKind::InvalidLogicalTime);
/// assert_eq!(LogicalTime::from(7), LogicalTime::Integer64(7));
/// ```
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub enum LogicalTime {
    /// `HLAinteger64Time` value.
    Integer64(i64),
    /// `HLAfloat64Time` value, never NaN: built with `try_from`, or decoded with [`TimeKind::decode_time`],
    /// which refuse it. A NaN written here directly is not checked; the RTI refuses it as an argument
    /// (`InvalidLogicalTime`).
    Float64(f64),
}

/// A (possibly zero) distance on the federation time axis; also used for lookahead.
///
/// Equality and ordering follow the same rules as [`LogicalTime`], and so do the conversions:
/// `LogicalTimeInterval::try_from(f64::NAN)` fails with `InvalidLogicalTimeInterval`.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub enum LogicalTimeInterval {
    /// `HLAinteger64Interval` value.
    Integer64(i64),
    /// `HLAfloat64Interval` value, never NaN: built with `try_from`, or decoded with
    /// [`TimeKind::decode_interval`], which refuse it. A NaN written here directly is not checked.
    Float64(f64),
}

fn cmp_f64(a: f64, b: f64) -> Ordering {
    if a == b { Ordering::Equal } else { a.total_cmp(&b) }
}

macro_rules! common_impls {
    ($ty:ident, $invalid:ident, $what:literal) => {
        impl $ty {
            /// Representation of this value.
            pub const fn kind(self) -> TimeKind {
                match self {
                    $ty::Integer64(_) => TimeKind::Integer64,
                    $ty::Float64(_) => TimeKind::Float64,
                }
            }

            /// 8-byte big-endian wire form (`HLAinteger64BE` or `HLAfloat64BE`).
            pub fn encode(self) -> [u8; 8] {
                match self {
                    $ty::Integer64(v) => v.to_be_bytes(),
                    $ty::Float64(v) => v.to_be_bytes(),
                }
            }

            /// The value as an `i64`, if this is an integer value.
            pub const fn as_i64(self) -> Option<i64> {
                match self {
                    $ty::Integer64(v) => Some(v),
                    $ty::Float64(_) => None,
                }
            }

            /// The value as an `f64` (integer values are converted).
            pub const fn as_f64(self) -> f64 {
                match self {
                    $ty::Integer64(v) => v as f64,
                    $ty::Float64(v) => v,
                }
            }
        }

        impl PartialEq for $ty {
            fn eq(&self, other: &Self) -> bool {
                self.cmp(other) == Ordering::Equal
            }
        }
        impl Eq for $ty {}
        impl PartialOrd for $ty {
            fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
                Some(self.cmp(other))
            }
        }
        impl Ord for $ty {
            fn cmp(&self, other: &Self) -> Ordering {
                match (self, other) {
                    ($ty::Integer64(a), $ty::Integer64(b)) => a.cmp(b),
                    ($ty::Float64(a), $ty::Float64(b)) => cmp_f64(*a, *b),
                    ($ty::Integer64(_), $ty::Float64(_)) => Ordering::Less,
                    ($ty::Float64(_), $ty::Integer64(_)) => Ordering::Greater,
                }
            }
        }
        impl std::fmt::Display for $ty {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                match self {
                    $ty::Integer64(v) => write!(f, "{v}"),
                    $ty::Float64(v) => write!(f, "{v}"),
                }
            }
        }
        impl From<i64> for $ty {
            fn from(v: i64) -> Self {
                $ty::Integer64(v)
            }
        }
        #[doc = concat!(
            "A `Float64` value. NaN is refused with `", stringify!($invalid), "`, the exception the RTI ",
            "raises for a NaN received as an argument."
        )]
        impl TryFrom<f64> for $ty {
            type Error = RtiError;

            fn try_from(v: f64) -> RtiResult<Self> {
                if v.is_nan() {
                    return Err(RtiError::new(ExceptionKind::$invalid, concat!($what, " cannot be NaN")));
                }
                Ok($ty::Float64(v))
            }
        }
    };
}

common_impls!(LogicalTime, InvalidLogicalTime, "a logical time");
common_impls!(LogicalTimeInterval, InvalidLogicalTimeInterval, "a logical time interval");

impl LogicalTime {
    /// True if this is the initial time of its representation.
    pub fn is_initial(self) -> bool {
        self == self.kind().initial()
    }

    /// True if this is the final time of its representation.
    pub fn is_final(self) -> bool {
        self == self.kind().final_time()
    }

    /// `self + interval`. Adding a positive interval always yields a larger value, even when float
    /// rounding would otherwise absorb it (12.4.2: epsilon acts as the smallest change of the result).
    ///
    /// Fails with `IllegalTimeArithmetic` on overflow and `InvalidLogicalTimeInterval` when the kinds differ.
    pub fn checked_add(self, interval: LogicalTimeInterval) -> RtiResult<LogicalTime> {
        match (self, interval) {
            (LogicalTime::Integer64(t), LogicalTimeInterval::Integer64(i)) => t
                .checked_add(i)
                .map(LogicalTime::Integer64)
                .ok_or_else(|| arithmetic(format!("{t} + {i} overflows"))),
            (LogicalTime::Float64(t), LogicalTimeInterval::Float64(i)) => {
                let mut r = t + i;
                if r == t && i > 0.0 {
                    r = t.next_up();
                } else if r == t && i < 0.0 {
                    r = t.next_down();
                }
                finite(r, "time + interval").map(LogicalTime::Float64)
            }
            _ => Err(kind_mismatch()),
        }
    }

    /// `self - interval`. Subtracting a positive interval always yields a smaller value.
    pub fn checked_sub(self, interval: LogicalTimeInterval) -> RtiResult<LogicalTime> {
        match (self, interval) {
            (LogicalTime::Integer64(t), LogicalTimeInterval::Integer64(i)) => t
                .checked_sub(i)
                .map(LogicalTime::Integer64)
                .ok_or_else(|| arithmetic(format!("{t} - {i} overflows"))),
            (LogicalTime::Float64(t), LogicalTimeInterval::Float64(i)) => {
                let mut r = t - i;
                if r == t && i > 0.0 {
                    r = t.next_down();
                } else if r == t && i < 0.0 {
                    r = t.next_up();
                }
                finite(r, "time - interval").map(LogicalTime::Float64)
            }
            _ => Err(kind_mismatch()),
        }
    }

    /// Absolute distance between two times of the same kind.
    pub fn distance(self, other: LogicalTime) -> RtiResult<LogicalTimeInterval> {
        match (self, other) {
            (LogicalTime::Integer64(a), LogicalTime::Integer64(b)) => {
                let (hi, lo) = if a >= b { (a, b) } else { (b, a) };
                hi.checked_sub(lo)
                    .map(LogicalTimeInterval::Integer64)
                    .ok_or_else(|| arithmetic("distance overflows"))
            }
            (LogicalTime::Float64(a), LogicalTime::Float64(b)) => {
                finite((a - b).abs(), "distance").map(LogicalTimeInterval::Float64)
            }
            _ => Err(RtiError::new(
                ExceptionKind::InvalidLogicalTime,
                "logical times of different representations",
            )),
        }
    }

    /// The next representable time after `self` (`self + epsilon`), saturating at the final time.
    pub fn next_after(self) -> LogicalTime {
        self.checked_add(self.kind().epsilon()).unwrap_or(self.kind().final_time())
    }
}

impl LogicalTimeInterval {
    /// True for the zero interval.
    pub fn is_zero(self) -> bool {
        self == self.kind().zero()
    }

    /// True for the epsilon interval.
    pub fn is_epsilon(self) -> bool {
        self == self.kind().epsilon()
    }

    /// True if the interval is negative (never valid as a lookahead).
    pub fn is_negative(self) -> bool {
        self < self.kind().zero()
    }

    /// `self + other`, failing with `IllegalTimeArithmetic` on overflow.
    ///
    /// For `HLAfloat64Time` the result is the sum rounded to the nearest value, even when that is `self`
    /// (`1e9 + epsilon` gives `1e9`): unlike [`LogicalTime::checked_add`], no change is forced. The standard
    /// is ambiguous here. 12.4 requires the change for a logical time moved by epsilon, and 12.4.2 can be
    /// read as asking it of every arithmetic operation with epsilon, intervals included; the Java API of
    /// Annex B asks it of interval arithmetic with any operand that is not zero, the C++ API of Annex C says
    /// nothing. Rust and the Java client of MicroRTI differ on purpose: the Java client follows its annex,
    /// this crate keeps the nearest value, since the RTI computes with intervals (the lookahead left during
    /// a reduction, 8.20, is the lookahead less the time advanced) and a forced change would put such a
    /// result below the exact value.
    pub fn checked_add(self, other: LogicalTimeInterval) -> RtiResult<LogicalTimeInterval> {
        match (self, other) {
            (LogicalTimeInterval::Integer64(a), LogicalTimeInterval::Integer64(b)) => a
                .checked_add(b)
                .map(LogicalTimeInterval::Integer64)
                .ok_or_else(|| arithmetic("interval sum overflows")),
            (LogicalTimeInterval::Float64(a), LogicalTimeInterval::Float64(b)) => {
                finite(a + b, "interval sum").map(LogicalTimeInterval::Float64)
            }
            _ => Err(kind_mismatch()),
        }
    }

    /// `self - other`, failing with `IllegalTimeArithmetic` on overflow. For `HLAfloat64Time`, the difference
    /// rounded to the nearest value, as for [`LogicalTimeInterval::checked_add`].
    pub fn checked_sub(self, other: LogicalTimeInterval) -> RtiResult<LogicalTimeInterval> {
        match (self, other) {
            (LogicalTimeInterval::Integer64(a), LogicalTimeInterval::Integer64(b)) => a
                .checked_sub(b)
                .map(LogicalTimeInterval::Integer64)
                .ok_or_else(|| arithmetic("interval difference overflows")),
            (LogicalTimeInterval::Float64(a), LogicalTimeInterval::Float64(b)) => {
                finite(a - b, "interval difference").map(LogicalTimeInterval::Float64)
            }
            _ => Err(kind_mismatch()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(TimeKind::from_name("HLAinteger64Time"), Some(TimeKind::Integer64));
        assert_eq!(TimeKind::from_name("HLAfloat64Time"), Some(TimeKind::Float64));
        assert_eq!(TimeKind::from_name("hlafloat64time"), None);
        assert_eq!(TimeKind::Float64.to_string(), "HLAfloat64Time");
    }

    #[test]
    fn wire_roundtrip() {
        let t = LogicalTime::Integer64(-42);
        assert_eq!(TimeKind::Integer64.decode_time(&t.encode()).unwrap(), t);
        let t = LogicalTime::Float64(12.5);
        assert_eq!(t.encode(), 12.5f64.to_be_bytes());
        assert_eq!(TimeKind::Float64.decode_time(&t.encode()).unwrap(), t);
        let i = LogicalTimeInterval::Float64(0.25);
        assert_eq!(TimeKind::Float64.decode_interval(&i.encode()).unwrap(), i);
        assert_eq!(
            TimeKind::Float64.decode_time(&[1, 2, 3]).unwrap_err().kind,
            ExceptionKind::CouldNotDecode
        );
        assert_eq!(
            TimeKind::Float64.decode_time(&f64::NAN.to_be_bytes()).unwrap_err().kind,
            ExceptionKind::CouldNotDecode
        );
    }

    #[test]
    fn standard_constants() {
        assert_eq!(TimeKind::Integer64.initial(), LogicalTime::Integer64(0));
        assert_eq!(TimeKind::Integer64.final_time(), LogicalTime::Integer64(i64::MAX));
        assert_eq!(TimeKind::Integer64.epsilon(), LogicalTimeInterval::Integer64(1));
        assert_eq!(TimeKind::Float64.final_time(), LogicalTime::Float64(f64::MAX));
        assert_eq!(TimeKind::Float64.epsilon().as_f64(), 5e-324);
        assert!(TimeKind::Float64.epsilon().is_epsilon());
        assert!(TimeKind::Float64.zero().is_zero());
    }

    #[test]
    fn epsilon_always_changes_the_value() {
        let t = LogicalTime::Float64(1.0e9);
        let up = t.checked_add(TimeKind::Float64.epsilon()).unwrap();
        assert!(up > t);
        assert_eq!(up, LogicalTime::Float64(1.0e9f64.next_up()));
        let down = t.checked_sub(TimeKind::Float64.epsilon()).unwrap();
        assert!(down < t);
        assert_eq!(LogicalTime::Integer64(5).next_after(), LogicalTime::Integer64(6));
        assert_eq!(TimeKind::Integer64.final_time().next_after(), TimeKind::Integer64.final_time());
    }

    /// Interval arithmetic keeps the nearest value, where a logical time is forced to change (see
    /// `LogicalTimeInterval::checked_add`).
    #[test]
    fn interval_arithmetic_keeps_the_nearest_value() {
        let epsilon = TimeKind::Float64.epsilon();
        let interval = LogicalTimeInterval::Float64(1.0e9);
        assert_eq!(interval.checked_add(epsilon), Ok(interval));
        assert_eq!(interval.checked_sub(epsilon), Ok(interval));
        // Less than half the distance between 1e9 and its neighbours (2^-23).
        let small = LogicalTimeInterval::Float64(5.0e-8);
        assert_eq!(interval.checked_sub(small), Ok(interval));
        assert_eq!(interval.checked_add(small), Ok(interval));
        // The same operand moves a logical time.
        let time = LogicalTime::Float64(1.0e9);
        assert_eq!(time.checked_add(epsilon), Ok(LogicalTime::Float64(1.0e9f64.next_up())));
        assert_eq!(time.checked_sub(small), Ok(LogicalTime::Float64(1.0e9f64.next_down())));
        // Nothing is absorbed: the exact sum.
        let quarter = LogicalTimeInterval::Float64(0.25);
        assert_eq!(quarter.checked_add(quarter), Ok(LogicalTimeInterval::Float64(0.5)));
        assert_eq!(
            LogicalTimeInterval::Integer64(7).checked_sub(LogicalTimeInterval::Integer64(1)),
            Ok(6.into())
        );
    }

    #[test]
    fn arithmetic_errors() {
        let e = LogicalTime::Integer64(i64::MAX).checked_add(LogicalTimeInterval::Integer64(1)).unwrap_err();
        assert_eq!(e.kind, ExceptionKind::IllegalTimeArithmetic);
        let e =
            LogicalTime::Float64(f64::MAX).checked_add(LogicalTimeInterval::Float64(f64::MAX)).unwrap_err();
        assert_eq!(e.kind, ExceptionKind::IllegalTimeArithmetic);
        let e = LogicalTime::Integer64(1).checked_add(LogicalTimeInterval::Float64(1.0)).unwrap_err();
        assert_eq!(e.kind, ExceptionKind::InvalidLogicalTimeInterval);
        assert_eq!(
            LogicalTime::Integer64(3).distance(LogicalTime::Integer64(10)).unwrap(),
            LogicalTimeInterval::Integer64(7)
        );
    }

    #[test]
    fn conversions_refuse_nan_without_panicking() {
        assert_eq!(LogicalTime::try_from(12.5), Ok(LogicalTime::Float64(12.5)));
        assert_eq!(LogicalTimeInterval::try_from(-0.25), Ok(LogicalTimeInterval::Float64(-0.25)));
        // What the decoders accept, the conversions accept: only NaN is refused.
        assert_eq!(LogicalTime::try_from(f64::INFINITY), Ok(LogicalTime::Float64(f64::INFINITY)));
        let time = LogicalTime::try_from(f64::NAN).unwrap_err();
        assert_eq!(time.kind, ExceptionKind::InvalidLogicalTime);
        assert_eq!(time.message, "a logical time cannot be NaN");
        let interval = LogicalTimeInterval::try_from(-f64::NAN).unwrap_err();
        assert_eq!(interval.kind, ExceptionKind::InvalidLogicalTimeInterval);
        assert_eq!(interval.message, "a logical time interval cannot be NaN");
        assert_eq!(LogicalTime::from(-3), LogicalTime::Integer64(-3));
        assert_eq!(LogicalTimeInterval::from(4), LogicalTimeInterval::Integer64(4));
    }

    #[test]
    fn ordering_is_total() {
        let mut v = vec![LogicalTime::Float64(2.0), LogicalTime::Float64(-1.0), LogicalTime::Float64(0.5)];
        v.sort();
        assert_eq!(v, vec![LogicalTime::Float64(-1.0), LogicalTime::Float64(0.5), LogicalTime::Float64(2.0)]);
        assert_eq!(LogicalTime::Float64(0.0), LogicalTime::Float64(-0.0));
        assert!(LogicalTimeInterval::Integer64(-1).is_negative());
    }
}

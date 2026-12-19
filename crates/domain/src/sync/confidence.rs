use std::fmt;

/// How well two timelines agree: 0 is no better than chance, 1 is identical.
#[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
pub struct Confidence(f64);

impl Confidence {
    pub const NONE: Self = Self(0.0);

    /// Anything outside 0 to 1, or not a number, is brought back into range.
    pub fn new(value: f64) -> Self {
        Self(if value.is_nan() {
            0.0
        } else {
            value.clamp(0.0, 1.0)
        })
    }

    pub const fn value(self) -> f64 {
        self.0
    }
}

impl fmt::Display for Confidence {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:.2}", self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_stay_in_range() {
        assert_eq!(Confidence::new(f64::NAN), Confidence::NONE);
        assert_eq!(Confidence::new(-1.0), Confidence::NONE);
        assert_eq!(Confidence::new(7.0).value().to_bits(), 1.0_f64.to_bits());
    }
}

//! Token totals accumulated across requests of a session or helper.

/// Token counts split by billing category, using saturating arithmetic.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct TokenTotals {
    pub input: u64,
    pub cache_write: u64,
    pub cache_read: u64,
    pub output: u64,
}

impl TokenTotals {
    /// All token counts at zero.
    pub const ZERO: Self = Self {
        input: 0,
        cache_write: 0,
        cache_read: 0,
        output: 0,
    };

    /// Sum of all token categories, saturating at `u64::MAX`.
    #[must_use]
    pub const fn total(self) -> u64 {
        self.input
            .saturating_add(self.cache_write)
            .saturating_add(self.cache_read)
            .saturating_add(self.output)
    }

    /// Sum of newly processed token categories (`input + cache_write + output`),
    /// excluding `cache_read`, saturating at `u64::MAX`.
    #[must_use]
    pub const fn new_tokens(self) -> u64 {
        self.input.saturating_add(self.cache_write).saturating_add(self.output)
    }

    /// Whether every token category is zero.
    #[must_use]
    pub const fn is_zero(self) -> bool {
        self.input == 0 && self.cache_write == 0 && self.cache_read == 0 && self.output == 0
    }

    /// Adds two totals category by category, saturating on overflow.
    #[must_use]
    pub const fn saturating_add(self, other: Self) -> Self {
        Self {
            input: self.input.saturating_add(other.input),
            cache_write: self.cache_write.saturating_add(other.cache_write),
            cache_read: self.cache_read.saturating_add(other.cache_read),
            output: self.output.saturating_add(other.output),
        }
    }

    /// Adds `other` into `self` category by category, saturating on overflow.
    pub fn add_assign(&mut self, other: Self) {
        *self = self.saturating_add(other);
    }

    /// Subtracts `other` from `self` category by category, saturating at zero.
    #[must_use]
    pub const fn saturating_sub(self, other: Self) -> Self {
        Self {
            input: self.input.saturating_sub(other.input),
            cache_write: self.cache_write.saturating_sub(other.cache_write),
            cache_read: self.cache_read.saturating_sub(other.cache_read),
            output: self.output.saturating_sub(other.output),
        }
    }

    /// Takes the category-wise maximum of two snapshots of the same request.
    #[must_use]
    pub const fn max_fields(self, other: Self) -> Self {
        Self {
            input: max_u64(self.input, other.input),
            cache_write: max_u64(self.cache_write, other.cache_write),
            cache_read: max_u64(self.cache_read, other.cache_read),
            output: max_u64(self.output, other.output),
        }
    }
}

const fn max_u64(a: u64, b: u64) -> u64 {
    if a >= b { a } else { b }
}

#[cfg(test)]
mod tests {
    use super::TokenTotals;

    #[test]
    fn totals_sum_and_saturate_without_overflow() {
        let a = TokenTotals {
            input: 100,
            cache_write: 2_000,
            cache_read: 50_000,
            output: 400,
        };
        let b = TokenTotals {
            input: 50,
            cache_write: 300,
            cache_read: 10_000,
            output: 100,
        };
        let sum = a.saturating_add(b);
        assert_eq!(
            sum,
            TokenTotals {
                input: 150,
                cache_write: 2_300,
                cache_read: 60_000,
                output: 500,
            }
        );
        assert_eq!(sum.total(), 62_950);
        assert_eq!(sum.new_tokens(), 2_950);
        assert!(!sum.is_zero());
        assert!(TokenTotals::ZERO.is_zero());
        assert_eq!(sum.saturating_sub(b), a);
        assert_eq!(b.saturating_sub(sum), TokenTotals::ZERO);

        let maxed = TokenTotals {
            input: u64::MAX,
            cache_write: u64::MAX,
            cache_read: u64::MAX,
            output: u64::MAX,
        };
        assert_eq!(maxed.saturating_add(a), maxed);
        assert_eq!(maxed.total(), u64::MAX);
        assert_eq!(maxed.new_tokens(), u64::MAX);
    }

    #[test]
    fn max_fields_keeps_the_larger_count_in_each_category() {
        let earlier = TokenTotals {
            input: 10,
            cache_write: 500,
            cache_read: 1_000,
            output: 20,
        };
        let later = TokenTotals {
            input: 10,
            cache_write: 500,
            cache_read: 1_000,
            output: 180,
        };
        assert_eq!(earlier.max_fields(later), later);
        assert_eq!(later.max_fields(earlier), later);
    }
}

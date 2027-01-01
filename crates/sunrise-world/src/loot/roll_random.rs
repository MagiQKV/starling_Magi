//! Object-safe borrowing of an engine random whose bound errors reach the caller.
pub use sunrise_core::random::InvalidBound;
use sunrise_core::random::RandomSource;

pub trait RollRandom {
    fn next_int(&mut self) -> i32;
    fn next_int_bound(&mut self, bound: i32) -> Result<i32, InvalidBound>;
    fn next_long(&mut self) -> i64;
    fn next_float(&mut self) -> f32;
    fn next_double(&mut self) -> f64;
    fn next_boolean(&mut self) -> bool;
    fn next_gaussian(&mut self) -> f64;
}

impl<R: RandomSource> RollRandom for R {
    fn next_int(&mut self) -> i32 {
        RandomSource::next_int(self)
    }
    fn next_int_bound(&mut self, bound: i32) -> Result<i32, InvalidBound> {
        RandomSource::next_int_bound(self, bound)
    }
    fn next_long(&mut self) -> i64 {
        RandomSource::next_long(self)
    }
    fn next_float(&mut self) -> f32 {
        RandomSource::next_float(self)
    }
    fn next_double(&mut self) -> f64 {
        RandomSource::next_double(self)
    }
    fn next_boolean(&mut self) -> bool {
        RandomSource::next_boolean(self)
    }
    fn next_gaussian(&mut self) -> f64 {
        RandomSource::next_gaussian(self)
    }
}

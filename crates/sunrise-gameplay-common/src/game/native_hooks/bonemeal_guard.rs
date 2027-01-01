//! Refuses a hook's `perform_bonemeal` on a position it is already growing, or one nested past the bound.
use std::cell::RefCell;
use sunrise_level::world::World;

const MAX_DEPTH: usize = 16;

thread_local! {
    static GROWING: RefCell<Vec<(usize, [i32; 3])>> = const { RefCell::new(Vec::new()) };
}

pub struct Guard;

impl Drop for Guard {
    fn drop(&mut self) {
        GROWING.with_borrow_mut(Vec::pop);
    }
}

pub fn enter(world: *const World, pos: [i32; 3]) -> Option<Guard> {
    let key = (world as usize, pos);
    GROWING.with_borrow_mut(|growing| {
        if growing.len() >= MAX_DEPTH || growing.contains(&key) {
            return None;
        }
        growing.push(key);
        Some(Guard)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_position_already_growing_and_a_chain_past_the_bound_are_refused() {
        let world = std::ptr::NonNull::<World>::dangling().as_ptr();
        let first = enter(world, [0; 3]).unwrap();
        assert!(enter(world, [0; 3]).is_none());
        let other = enter(world, [1, 0, 0]).unwrap();
        assert!(enter(world, [0; 3]).is_none());
        drop(other);
        drop(enter(world, [1, 0, 0]).unwrap());
        drop(first);
        let mut chain: Vec<_> = (0..MAX_DEPTH)
            .map(|x| enter(world, [x as i32, 0, 0]).unwrap())
            .collect();
        assert!(enter(world, [-1, 0, 0]).is_none());
        while chain.pop().is_some() {}
        assert!(enter(world, [-1, 0, 0]).is_some());
    }
}

//! Mod-pipeline tests: shared fixtures and the test suites split across includes.

use super::*;

mod pack_state;

include!("part1.rs");
include!("part2.rs");
include!("part3.rs");
include!("part4.rs");
include!("part5.rs");
include!("part6.rs");
include!("part7.rs");

#[cfg(any(test, feature = "test-support"))]
impl crate::game::ServerGame<'_> {
    #[cfg(any(test, feature = "test-support"))]
    pub fn tick_guests(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        self.tick_guests_inner(lp);
    }
}

#[cfg(any(test, feature = "test-support"))]
#[path = "tests/dig_tick_order_tests.rs"]
pub mod dig_tick_order_tests;

//! The side a helper over the read-only host runs on (`Level.isClientSide`).
use crate::testing::FakeHost;

/// A helper shared by both sides, written the way a port needs one: no `is_client` flag.
fn client_side(host: &dyn crate::Host) -> bool {
    host.is_client_side()
}

#[test]
fn a_helper_over_the_read_only_host_learns_its_side() {
    assert!(!client_side(&FakeHost::new()));
    let mut client = FakeHost::new();
    client.client_side = true;
    assert!(client_side(&client));
    // A read-only client hook's `&dyn ClientHost` answers the same side without a `HostSide`.
    let client_host: &dyn crate::ClientHost = &client;
    assert!(client_host.is_client_side());
}

use sunrise_core::nbt::Tag;
use sunrise_protocol::item::{Component, Hashed, NoNames, Stack, custom, persistent};

/// Proves that a registered custom component (including a per-stack instance identity
/// component) reaches the full hashed patch map (`Hashed::create` / `Hashed::matches`),
/// and that a stale client hash (missing or different ID) fails verification.
#[test]
fn custom_instance_identity_component_reaches_hashed_patch_and_stale_hash_fails() {
    let first = i32::try_from(persistent::BUILTIN_COMPONENT_COUNT).unwrap();
    custom::install(first, vec!["example:stack_id".into()]).unwrap();
    let id = persistent::component_id("example:stack_id").unwrap();

    let mut server_stack = Stack::new(1, 1);
    server_stack.added.push((id, Component::Nbt(Tag::Long(42))));
    let fresh_hash = Hashed::create(&server_stack, &NoNames).unwrap();
    assert!(
        fresh_hash.added.iter().any(|(cid, _)| *cid == id),
        "custom component must reach the hashed patch map"
    );
    assert!(fresh_hash.matches(&server_stack, &NoNames));

    // Client still holds no ID (stale hash): verification must fail.
    let bare_client_stack = Stack::new(1, 1);
    let stale_hash = Hashed::create(&bare_client_stack, &NoNames).unwrap();
    assert!(!stale_hash.matches(&server_stack, &NoNames));

    // Client holds a different ID (stale hash): verification must fail.
    let mut other_id_stack = Stack::new(1, 1);
    other_id_stack
        .added
        .push((id, Component::Nbt(Tag::Long(99))));
    let other_hash = Hashed::create(&other_id_stack, &NoNames).unwrap();
    assert!(!other_hash.matches(&server_stack, &NoNames));
}

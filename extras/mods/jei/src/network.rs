//! Typed `Wire` payloads for JEI client-server communication (cheat mode).
//!
//! Mirrors `mezz.jei.common.network.packets.*`:
//! - `RequestCheatPermission` (C2S) / `CheatPermission` (S2C)
//! - `GiveItemStack` (C2S)

use mod_api::{ItemStack, PayloadId, Wire};

/// Payload channel IDs under the `jei:` namespace.
pub const REQUEST_CHEAT_PERMISSION_ID: &str = "jei:request_cheat_permission";
pub const CHEAT_PERMISSION_ID: &str = "jei:cheat_permission";
pub const GIVE_ITEM_STACK_ID: &str = "jei:give_item_stack";

/// C2S: client asks whether it has server permission to use JEI cheat mode.
#[derive(Clone, Debug, PartialEq, Eq, Wire)]
pub struct RequestCheatPermission;

/// S2C: server tells the client whether JEI cheat mode is permitted.
#[derive(Clone, Debug, PartialEq, Eq, Wire)]
pub struct CheatPermission {
    pub has_permission: bool,
}

/// C2S: client requests giving `stack` to the player (JEI `PacketGiveItemStack`).
/// The server enforces vanilla `/give` permission (op level >= 2) or creative mode,
/// rejects air/unknown/zero-count stacks, and clamps stack count to `1..=max_stack_size`.
#[derive(Clone, Debug, PartialEq, Wire)]
pub struct GiveItemStack {
    pub stack: ItemStack,
}

/// Build a JEI payload channel ID.
pub fn payload_id(raw: &str) -> PayloadId {
    PayloadId(raw.to_owned())
}

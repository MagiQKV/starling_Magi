//! Optimistic block writes and reconciliation on the multiplayer client.
use crate::game::client_side::native_connection_groups::ReceivedGroup;
use sunrise_core::nbt::Tag;
use sunrise_level::containers::BlockEntity;
use sunrise_mod_runtime::attachments::ResidentAttachments;
use sunrise_world::registry::BlockStateId;

/// `BlockStatePredictionHandler.ServerVerifiedState`: the most recent sequence,
/// the server's latest state, and the player's position at the first prediction.
pub(in crate::game) struct Prediction {
    pub(in crate::game) sequence: i32,
    pub(in crate::game) state: BlockStateId,
    pub(in crate::game) player_pos: [f64; 3],
    pub(in crate::game) removed_entity: Option<Box<RemovedEntity>>,
    pub(in crate::game) group: Option<ReceivedGroup>,
    /// Each pending use's latest write here, by sequence; the highest shows.
    pub(in crate::game) writes: Vec<(i32, BlockStateId)>,
    /// The server's block entity data for the state it holds here, applied when the cell settles.
    pub(in crate::game) entity_data: Vec<(i32, mod_api::BlockEntityDataSource, Tag)>,
}

/// A predicted write displaced this entity. The server need not resend its payload
/// or its synced attachments when a denial puts the same block back.
pub(in crate::game) struct RemovedEntity {
    pub(in crate::game) state: BlockStateId,
    pub(in crate::game) entity: BlockEntity,
    pub(in crate::game) attachments: Option<ResidentAttachments>,
}

use sunrise_core::random::{EntityRandom, RandomSource};
use sunrise_level::random_source;

#[derive(Default)]
pub struct StrikeState {
    /// Mooshrooms and copper golems change once per bolt.
    pub converted: Vec<u32>,
    /// The mobs it has struck (`hitEntities`).
    pub hit: Vec<u32>,
    /// The dropped items in the strike box (`hitEntities` holds every entity).
    pub hit_items: Vec<u32>,
    /// Items a cushion dropped under it, spared for 20 ticks
    /// (`Cushion.dropItem`: `setInvulnerableTime(20)`).
    pub spared: Vec<u32>,
}

/// `LightningBolt`'s own state; the inherited entity fields live in the store's base and cold rows.
pub struct Bolt {
    /// Entity-owned registration metadata; content clones are detached.
    pub attachment_lifetime: sunrise_mod_runtime::attachments::AttachmentLifetime,
    pub life: i32,
    pub flashes: i32,
    pub seed: i64,
    pub visual_only: bool,
    pub strike: StrikeState,
    /// Blocks it set on fire (`blocksSetOnFire`).
    pub fires: i32,
    /// The player who channelled it (`LightningBolt.cause`): `Some(None)` for
    /// the host, `Some(Some(conn))` for a guest.
    pub cause: Option<Option<u32>>,
}

sunrise_mod_runtime::impl_attachment_lifetime!(Bolt);

impl Bolt {
    /// `LightningBolt.<init>`: `Entity.<init>` draws the UUID first, then `seed` and `flashes`.
    /// Returns the bolt, the random it drew from (its cold row's `Entity.random`) and its UUID.
    pub fn new(visual_only: bool) -> (Self, EntityRandom, [i32; 4]) {
        let mut random = random_source::fresh_entity_random();
        let uuid = sunrise_sim::save::insecure_uuid(&mut random);
        let seed = random.next_long();
        let flashes = random.next_int_bound(3).unwrap_or(0) + 1;
        (
            Self {
                attachment_lifetime: Default::default(),
                life: 2,
                flashes,
                seed,
                visual_only,
                strike: StrikeState::default(),
                fires: 0,
                cause: None,
            },
            random,
            uuid,
        )
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Bolt {
    /// A spent bolt, for tests that call `thunder_hit` directly.
    pub fn struck_at() -> Self {
        Self {
            attachment_lifetime: Default::default(),
            life: 0,
            flashes: 0,
            seed: 0,
            visual_only: false,
            strike: StrikeState::default(),
            fires: 0,
            cause: None,
        }
    }
}

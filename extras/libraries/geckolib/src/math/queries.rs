//! Standard Molang query names matching GeckoLib 26.3's `MolangQueries`.

/// Standard Molang query identifiers (`query.*`).
///
/// The parser automatically normalizes the `q.` shorthand prefix to `query.`.
pub struct MolangQueries;

impl MolangQueries {
    pub const ACTOR_COUNT: &'static str = "query.actor_count";
    pub const ANIM_TIME: &'static str = "query.anim_time";
    pub const BLOCK_STATE: &'static str = "query.block_state";
    pub const BLOCKING: &'static str = "query.blocking";
    pub const BODY_X_ROTATION: &'static str = "query.body_x_rotation";
    pub const BODY_Y_ROTATION: &'static str = "query.body_y_rotation";
    pub const CAN_CLIMB: &'static str = "query.can_climb";
    pub const CAN_FLY: &'static str = "query.can_fly";
    pub const CAN_SWIM: &'static str = "query.can_swim";
    pub const CAN_WALK: &'static str = "query.can_walk";
    pub const CARDINAL_FACING: &'static str = "query.cardinal_facing";
    pub const CARDINAL_FACING_2D: &'static str = "query.cardinal_facing_2d";
    pub const CARDINAL_PLAYER_FACING: &'static str = "query.cardinal_player_facing";
    pub const CONTROLLER_SPEED: &'static str = "query.controller_speed";
    pub const DAY: &'static str = "query.day";
    pub const DEATH_TICKS: &'static str = "query.death_ticks";
    pub const DISTANCE_FROM_CAMERA: &'static str = "query.distance_from_camera";
    pub const EQUIPMENT_COUNT: &'static str = "query.equipment_count";
    pub const FRAME_ALPHA: &'static str = "query.frame_alpha";
    pub const GET_ACTOR_INFO_ID: &'static str = "query.get_actor_info_id";
    pub const GROUND_SPEED: &'static str = "query.ground_speed";
    pub const HAS_CAPE: &'static str = "query.has_cape";
    pub const HAS_COLLISION: &'static str = "query.has_collision";
    pub const HAS_GRAVITY: &'static str = "query.has_gravity";
    pub const HAS_HEAD_GEAR: &'static str = "query.has_head_gear";
    pub const HAS_OWNER: &'static str = "query.has_owner";
    pub const HAS_PLAYER_RIDER: &'static str = "query.has_player_rider";
    pub const HAS_RIDER: &'static str = "query.has_rider";
    pub const HEAD_X_ROTATION: &'static str = "query.head_x_rotation";
    pub const HEAD_Y_ROTATION: &'static str = "query.head_y_rotation";
    pub const HEALTH: &'static str = "query.health";
    pub const HURT_TIME: &'static str = "query.hurt_time";
    pub const INVULNERABLE_TICKS: &'static str = "query.invulnerable_ticks";
    pub const IS_ALIVE: &'static str = "query.is_alive";
    pub const IS_ANGRY: &'static str = "query.is_angry";
    pub const IS_BABY: &'static str = "query.is_baby";
    pub const IS_BREATHING: &'static str = "query.is_breathing";
    pub const IS_ENCHANTED: &'static str = "query.is_enchanted";
    pub const IS_FIRE_IMMUNE: &'static str = "query.is_fire_immune";
    pub const IS_FIRST_PERSON: &'static str = "query.is_first_person";
    pub const IS_IN_CONTACT_WITH_WATER: &'static str = "query.is_in_contact_with_water";
    pub const IS_IN_LAVA: &'static str = "query.is_in_lava";
    pub const IS_IN_WATER: &'static str = "query.is_in_water";
    pub const IS_IN_WATER_OR_RAIN: &'static str = "query.is_in_water_or_rain";
    pub const IS_INVISIBLE: &'static str = "query.is_invisible";
    pub const IS_LEASHED: &'static str = "query.is_leashed";
    pub const IS_MOVING: &'static str = "query.is_moving";
    pub const IS_ON_FIRE: &'static str = "query.is_on_fire";
    pub const IS_ON_GROUND: &'static str = "query.is_on_ground";
    pub const IS_RIDING: &'static str = "query.is_riding";
    pub const IS_SADDLED: &'static str = "query.is_saddled";
    pub const IS_SILENT: &'static str = "query.is_silent";
    pub const IS_SNEAKING: &'static str = "query.is_sneaking";
    pub const IS_SPRINTING: &'static str = "query.is_sprinting";
    pub const IS_STACKABLE: &'static str = "query.is_stackable";
    pub const IS_SWIMMING: &'static str = "query.is_swimming";
    pub const IS_USING_ITEM: &'static str = "query.is_using_item";
    pub const IS_WALL_CLIMBING: &'static str = "query.is_wall_climbing";
    pub const ITEM_MAX_USE_DURATION: &'static str = "query.item_max_use_duration";
    pub const LIFE_TIME: &'static str = "query.life_time";
    pub const LIMB_SWING: &'static str = "query.limb_swing";
    pub const LIMB_SWING_AMOUNT: &'static str = "query.limb_swing_amount";
    pub const MAIN_HAND_ITEM_MAX_DURATION: &'static str = "query.main_hand_item_max_duration";
    pub const MAIN_HAND_ITEM_USE_DURATION: &'static str = "query.main_hand_item_use_duration";
    pub const MAX_DURABILITY: &'static str = "query.max_durability";
    pub const MAX_HEALTH: &'static str = "query.max_health";
    pub const MOON_BRIGHTNESS: &'static str = "query.moon_brightness";
    pub const MOON_PHASE: &'static str = "query.moon_phase";
    pub const MOVEMENT_DIRECTION: &'static str = "query.movement_direction";
    pub const PLAYER_LEVEL: &'static str = "query.player_level";
    pub const REMAINING_DURABILITY: &'static str = "query.remaining_durability";
    pub const RIDER_BODY_X_ROTATION: &'static str = "query.rider_body_x_rotation";
    pub const RIDER_BODY_Y_ROTATION: &'static str = "query.rider_body_y_rotation";
    pub const RIDER_HEAD_X_ROTATION: &'static str = "query.rider_head_x_rotation";
    pub const RIDER_HEAD_Y_ROTATION: &'static str = "query.rider_head_y_rotation";
    pub const SCALE: &'static str = "query.scale";
    pub const SLEEP_ROTATION: &'static str = "query.sleep_rotation";
    pub const TIME_OF_DAY: &'static str = "query.time_of_day";
    pub const TIME_STAMP: &'static str = "query.time_stamp";
    pub const VERTICAL_SPEED: &'static str = "query.vertical_speed";
    pub const YAW_SPEED: &'static str = "query.yaw_speed";

    /// Normalize Molang variable/query prefixes (`q.` -> `query.`, `v.` -> `variable.`,
    /// `t.` -> `temp.`, `c.` -> `context.`).
    pub fn normalize_name(raw: &str) -> String {
        let lower = raw.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("q.") {
            format!("query.{rest}")
        } else if let Some(rest) = lower.strip_prefix("v.") {
            format!("variable.{rest}")
        } else if let Some(rest) = lower.strip_prefix("t.") {
            format!("temp.{rest}")
        } else if let Some(rest) = lower.strip_prefix("c.") {
            format!("context.{rest}")
        } else {
            lower
        }
    }
}

//! A player's mode beside its record: game mode, abilities, permission, sleep and respawn fields.
use super::abilities::PlayerAbilities;
use sunrise_core::game_mode::GameMode;
use sunrise_core::geometry::Vec3;
use sunrise_protocol::packets::play;

/// The raw saved respawn point as `level.dat`/the player file stores it.
pub type SavedRespawn = (String, [i32; 3], f32, f32, bool);

/// A record's mode, abilities, permission, sleep and respawn fields, lent mutably.
pub struct ModeParts<'a> {
    mode: &'a mut GameMode,
    creative: &'a mut bool,
    pub previous_mode: &'a mut Option<GameMode>,
    pub abilities: &'a mut PlayerAbilities,
    pub permission: &'a mut u8,
    pub sleeping: &'a mut Option<[i32; 3]>,
    pub sleep_timer: &'a mut i32,
    pub woke_from: &'a mut Option<[i32; 3]>,
    pub spawn: &'a mut Option<Vec3>,
    pub respawn_saved: &'a mut Option<SavedRespawn>,
}

#[derive(Clone, Copy)]
pub struct ModePartsRef<'a> {
    pub mode: GameMode,
    pub previous_mode: Option<GameMode>,
    pub abilities: PlayerAbilities,
    pub permission: u8,
    pub sleeping: Option<[i32; 3]>,
    pub sleep_timer: i32,
    pub woke_from: Option<[i32; 3]>,
    pub spawn: Option<Vec3>,
    pub respawn_saved: Option<&'a SavedRespawn>,
}

impl<'a> ModeParts<'a> {
    /// Debug-asserts `*creative == (*mode == GameMode::Creative)`.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        mode: &'a mut GameMode,
        creative: &'a mut bool,
        previous_mode: &'a mut Option<GameMode>,
        abilities: &'a mut PlayerAbilities,
        permission: &'a mut u8,
        sleeping: &'a mut Option<[i32; 3]>,
        sleep_timer: &'a mut i32,
        woke_from: &'a mut Option<[i32; 3]>,
        spawn: &'a mut Option<Vec3>,
        respawn_saved: &'a mut Option<SavedRespawn>,
    ) -> Self {
        debug_assert_eq!(
            *creative,
            *mode == GameMode::Creative,
            "a record's creative cache follows its mode"
        );
        Self {
            mode,
            creative,
            previous_mode,
            abilities,
            permission,
            sleeping,
            sleep_timer,
            woke_from,
            spawn,
            respawn_saved,
        }
    }

    pub fn mode(&self) -> GameMode {
        *self.mode
    }

    /// Writes `mode` and `creative`; leaves `previous_mode` alone (load, defaults).
    pub fn set_mode(&mut self, to: GameMode) {
        *self.mode = to;
        *self.creative = to == GameMode::Creative;
    }

    /// `ServerPlayerGameMode.changeGameModeForPlayer`'s bookkeeping (was `Guest::change_game_mode`); false when equal.
    pub fn change_game_mode(&mut self, to: GameMode) -> bool {
        if to == *self.mode {
            return false;
        }
        *self.previous_mode = Some(*self.mode);
        self.set_mode(to);
        true
    }

    pub fn view(&self) -> ModePartsRef<'_> {
        ModePartsRef {
            mode: *self.mode,
            previous_mode: *self.previous_mode,
            abilities: *self.abilities,
            permission: *self.permission,
            sleeping: *self.sleeping,
            sleep_timer: *self.sleep_timer,
            woke_from: *self.woke_from,
            spawn: *self.spawn,
            respawn_saved: self.respawn_saved.as_ref(),
        }
    }

    pub fn reborrow(&mut self) -> ModeParts<'_> {
        ModeParts {
            mode: &mut *self.mode,
            creative: &mut *self.creative,
            previous_mode: &mut *self.previous_mode,
            abilities: &mut *self.abilities,
            permission: &mut *self.permission,
            sleeping: &mut *self.sleeping,
            sleep_timer: &mut *self.sleep_timer,
            woke_from: &mut *self.woke_from,
            spawn: &mut *self.spawn,
            respawn_saved: &mut *self.respawn_saved,
        }
    }
}

impl ModePartsRef<'_> {
    pub fn game_mode(self) -> i32 {
        self.mode.id()
    }

    pub fn creative(self) -> bool {
        self.mode == GameMode::Creative
    }

    pub fn spectator(self) -> bool {
        self.mode == GameMode::Spectator
    }

    pub fn is_sleeping(self) -> bool {
        self.sleeping.is_some()
    }

    /// `ServerPlayer.onUpdateAbilities`: the player's abilities, speeds included.
    pub fn abilities_packet(self) -> play::Clientbound {
        play::Clientbound::PlayerAbilities(self.abilities.packet())
    }
}

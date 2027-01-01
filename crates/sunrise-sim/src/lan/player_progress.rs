//! A player's progression beside its record: experience, score, effects, advancements, recipes and saved data.
use super::{
    BodyParts, BodyPartsRef, ModeParts, ModePartsRef, PlayerBodies, PlayerKey, PlayerParts,
    PlayerPartsRef,
};
use crate::{
    advancements::Progress,
    effects::{ModifiedEffectParticles, PlayerEffects},
    entities::Experience,
};
use std::collections::BTreeSet;
use sunrise_core::nbt::Tag;
use sunrise_mod_runtime::attachments::ResidentAttachments;

/// The server-only progression and data a player keeps across turns and saves.
#[derive(Clone, Debug, Default)]
pub struct PlayerData {
    /// `Player.enchantmentSeed` (the enchanting table's offers).
    pub xp_seed: i32,
    /// The swirls of the effects as the native mods left them, while one listens.
    pub modified_effect_particles: Option<ModifiedEffectParticles>,
    /// The player's advancement file was read from disk.
    pub disk_loaded: bool,
    /// `PlayerAdvancements.lastSelectedTab`: the tab the player last opened, as its id.
    pub selected_tab: Option<String>,
    /// `ServerPlayer.recipeBook`.
    pub recipe_book: crate::recipe_book::Settings,
    /// The compound this player was loaded from, for fields Sunrise does not model.
    pub persistent: Option<Tag>,
    /// Where the player last died (`Player.lastDeathLocation`), sent with the respawn.
    pub last_death: Option<(String, [i32; 3])>,
    /// `ServerPlayer.seenCredits`: the end poem has been shown.
    pub seen_credits: bool,
    /// `ServerPlayer.wonGame`: the End poem is showing until PERFORM_RESPAWN.
    pub won_game: bool,
    /// `ServerPlayer.postEffects`.
    pub post_effects: Vec<String>,
}

/// Mutable progression of one record: the `CommonPlayer` stores plus `ServerPlayer.data`.
pub struct ProgressParts<'a> {
    pub experience: &'a mut Experience,
    pub score: &'a mut i32,
    pub effects: &'a mut PlayerEffects,
    pub advancements: &'a mut Progress,
    pub advancements_changed: &'a mut BTreeSet<usize>,
    pub recipes_unlocked: &'a mut Vec<String>,
    pub data: &'a mut PlayerData,
    /// The record header's attachment map: it stays put while the boxes move.
    pub attachments: &'a mut ResidentAttachments,
}

#[derive(Clone, Copy)]
pub struct ProgressPartsRef<'a> {
    pub experience: Experience,
    pub score: i32,
    pub effects: &'a PlayerEffects,
    pub advancements: &'a Progress,
    pub advancements_changed: &'a BTreeSet<usize>,
    pub recipes_unlocked: &'a Vec<String>,
    pub data: &'a PlayerData,
    pub attachments: &'a ResidentAttachments,
}

impl<'a> ProgressParts<'a> {
    pub fn as_ref(&self) -> ProgressPartsRef<'_> {
        ProgressPartsRef {
            experience: *self.experience,
            score: *self.score,
            effects: &*self.effects,
            advancements: &*self.advancements,
            advancements_changed: &*self.advancements_changed,
            recipes_unlocked: &*self.recipes_unlocked,
            data: &*self.data,
            attachments: &*self.attachments,
        }
    }

    pub fn reborrow(&mut self) -> ProgressParts<'_> {
        ProgressParts {
            experience: &mut *self.experience,
            score: &mut *self.score,
            effects: &mut *self.effects,
            advancements: &mut *self.advancements,
            advancements_changed: &mut *self.advancements_changed,
            recipes_unlocked: &mut *self.recipes_unlocked,
            data: &mut *self.data,
            attachments: &mut *self.attachments,
        }
    }
}

/// Lends player progression by key; `None` = stale key, or a record this store cannot reach (as `PlayerBodies`).
pub trait PlayerProgress: PlayerBodies {
    fn progress_parts(&mut self, key: PlayerKey) -> Option<ProgressParts<'_>>;
    fn progress_view(&self, key: PlayerKey) -> Option<ProgressPartsRef<'_>>;
    /// Items, body, progression and mode of one record at once (disjoint borrows).
    fn all(
        &mut self,
        key: PlayerKey,
    ) -> Option<(
        PlayerParts<'_>,
        BodyParts<'_>,
        ProgressParts<'_>,
        ModeParts<'_>,
    )>;
    /// The read form of `all`: one lookup.
    fn all_view(
        &self,
        key: PlayerKey,
    ) -> Option<(
        PlayerPartsRef<'_>,
        BodyPartsRef<'_>,
        ProgressPartsRef<'_>,
        ModePartsRef<'_>,
    )>;
}

use crate::game::ServerGame;
use mod_api::EntityId;
use sunrise_gameplay_common::mount_rules::has_mount_menu;
use sunrise_level::containers::BlockEntity;
use sunrise_sim::store::key::EntityKey;

/// Authoritative per-turn input flags for the active server actor (guest or host-over-pipe).
/// `attack` and `use_item` are CONTINUATION flags (`play.digging.is_some()` / `self.using.is_some()`),
/// NOT initial-action triggers; `sneak` and `sprint` come from `Guest.{sneaking,sprinting}`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::game) struct ServerActingInput {
    pub sneak: bool,
    pub attack: bool,
    pub use_item: bool,
    pub sprint: bool,
}

/// Authoritative sign-editor open request recorded during a server guest turn.
/// Allowed-editor UUID is assigned in `lan_open_sign_editor` at turn drain (not here),
/// so a superseded request never leaves an un-sent sign reserved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::game) struct PendingSignEditor {
    pub pos: (i32, i32, i32),
    pub front: bool,
}

/// Authoritative UI open requests recorded during one server guest turn,
/// drained to clientbound packets on turn exit (`turns_server.rs:876-890`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::game) struct BlockOpenClearance {
    pub pos: (i32, i32, i32),
    pub menu: &'static str,
    pub state: sunrise_world::registry::BlockStateId,
    pub generation: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::game) struct ServerPendingGuestUi {
    pub sign_editor: Option<PendingSignEditor>,
    pub lectern: Option<(i32, i32, i32)>,
    pub command_block: Option<(i32, i32, i32)>,
    pub mount: Option<u32>,
    /// The block and menu type the turn's use already had authorized
    /// (`authorize_block_use`), for the menu install that ends the turn.
    pub block_open: Option<BlockOpenClearance>,
}

impl ServerGame<'_> {
    #[inline(always)]
    pub(in crate::game) fn server_acting_sneak(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> bool {
        assert!(
            self.is_logical_server(),
            "server_acting_sneak called on Client role"
        );
        lp.pl.action.input.sneak
    }

    #[inline(always)]
    pub(in crate::game) fn server_acting_attack(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> bool {
        assert!(
            self.is_logical_server(),
            "server_acting_attack called on Client role"
        );
        lp.pl.action.input.attack
    }

    #[inline(always)]
    pub(in crate::game::server_side) fn server_acting_use(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> bool {
        assert!(
            self.is_logical_server(),
            "server_acting_use called on Client role"
        );
        lp.pl.action.input.use_item
    }

    #[inline(always)]
    #[allow(dead_code)]
    pub(in crate::game::server_side) fn server_acting_sprint(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> bool {
        assert!(
            self.is_logical_server(),
            "server_acting_sprint called on Client role"
        );
        lp.pl.action.input.sprint
    }

    #[inline(always)]
    pub(in crate::game::server_side) fn server_set_acting_input(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        input: ServerActingInput,
    ) {
        assert!(
            self.is_logical_server(),
            "server_set_acting_input called on Client role"
        );
        lp.pl.action.input = input;
    }

    #[inline(always)]
    pub fn server_set_acting_sneak(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        held: bool,
    ) {
        assert!(
            self.is_logical_server(),
            "server_set_acting_sneak called on Client role"
        );
        lp.pl.action.input.sneak = held;
    }

    #[inline(always)]
    pub(in crate::game) fn server_set_acting_attack(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        held: bool,
    ) {
        assert!(
            self.is_logical_server(),
            "server_set_acting_attack called on Client role"
        );
        lp.pl.action.input.attack = held;
    }

    #[inline(always)]
    pub fn server_set_acting_use(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        held: bool,
    ) {
        assert!(
            self.is_logical_server(),
            "server_set_acting_use called on Client role"
        );
        lp.pl.action.input.use_item = held;
    }

    #[inline(always)]
    pub(in crate::game::server_side) fn server_clear_acting_input(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        assert!(
            self.is_logical_server(),
            "server_clear_acting_input called on Client role"
        );
        lp.pl.action.input = ServerActingInput::default();
    }

    pub(in crate::game) fn server_record_block_open(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: (i32, i32, i32),
        menu: &'static str,
    ) {
        lp.pl.out.pending_ui.block_open = Some(BlockOpenClearance {
            pos,
            menu,
            state: lp.common.lv.world.block(pos.0, pos.1, pos.2),
            generation: lp.common.lv.world.block_entities.generation(&pos),
        });
    }

    #[allow(dead_code)]
    #[inline(always)]
    pub(in crate::game) fn server_take_pending_guest_ui(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> ServerPendingGuestUi {
        assert!(
            self.is_logical_server(),
            "server_take_pending_guest_ui called on Client role"
        );
        std::mem::take(&mut lp.pl.out.pending_ui)
    }

    #[inline(always)]
    pub(in crate::game::server_side) fn server_replace_pending_guest_ui(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        next: ServerPendingGuestUi,
    ) -> ServerPendingGuestUi {
        assert!(
            self.is_logical_server(),
            "server_replace_pending_guest_ui called on Client role"
        );
        std::mem::replace(&mut lp.pl.out.pending_ui, next)
    }

    /// `SignBlock.openTextEdit` on a server-role game: checks fake-player admission,
    /// records the pending editor open (last-write-wins), clears active turn input,
    /// and notifies `PlayerOpenSign`. Authoritative `allowed_editor` UUID is assigned
    /// in `lan_open_sign_editor` at turn drain right before sending `OpenSignEditor`.
    pub(in crate::game) fn server_request_sign_editor(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: (i32, i32, i32),
        front: bool,
    ) {
        assert!(
            self.is_logical_server(),
            "server_request_sign_editor called on Client role"
        );
        if self.fake_blocks(lp, mod_api::FakeEffect::Menu) {
            return;
        }
        lp.pl.out.pending_ui.sign_editor = Some(PendingSignEditor { pos, front });
        lp.pl.action.input = ServerActingInput::default();
        self.open_sign_editor_server(lp, pos, front);
    }

    /// `LecternBlock.openScreen` on a server-role game: validates lectern has a book,
    /// awards `interact_with_lectern`, records pending open, and clears turn input.
    pub(in crate::game) fn server_request_lectern(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
    ) -> bool {
        assert!(
            self.is_logical_server(),
            "server_request_lectern called on Client role"
        );
        let key = (pos[0], pos[1], pos[2]);
        let has_book = matches!(
            lp.common.lv.world.block_entities.get(&key),
            Some(BlockEntity::Lectern(l)) if l.book.is_some()
        );
        if !has_book {
            return false;
        }
        self.award_custom_stat(lp, "interact_with_lectern", 1);
        lp.pl.out.pending_ui.lectern = Some(key);
        lp.pl.action.input = ServerActingInput::default();
        true
    }

    /// `Player.openCommandBlock` on a server-role game: validates block entity and
    /// authoritative world block state directly via `pack.assets.registry` (never calls
    /// client-private `block_state_at`), records pending open, and clears turn input.
    pub(in crate::game) fn server_request_command_block(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: (i32, i32, i32),
    ) {
        assert!(
            self.is_logical_server(),
            "server_request_command_block called on Client role"
        );
        if self.common.command_block(&lp.common, pos).is_none() {
            return;
        }
        let state = lp.common.lv.world.block(pos.0, pos.1, pos.2);
        if self.common.pack.assets.registry.state(state).is_none() {
            return;
        }
        lp.pl.out.pending_ui.command_block = Some(pos);
        lp.pl.action.input = ServerActingInput::default();
    }

    /// `AbstractHorse.openCustomInventoryScreen` on a server-role game.
    pub(in crate::game::server_side) fn server_request_mount_menu(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) {
        assert!(
            self.is_logical_server(),
            "server_request_mount_menu called on Client role"
        );
        let Some(m) = lp.common.lv.bodies.mobs.get(key) else {
            return;
        };
        if !has_mount_menu(m.species()) {
            return;
        }
        let Some(mob_id) = lp.common.lv.store.base(key).map(|base| base.id.get()) else {
            return;
        };
        lp.common.pl.station = None;
        lp.common.pl.container = None;
        lp.common.pl.craft_size = 2;
        lp.pl.action.input.use_item = false;
        lp.pl.out.pending_ui.mount = Some(mob_id);
    }

    /// `ServerboundPlayerCommandPacket::OPEN_INVENTORY` while riding a mount.
    /// Uses `m.extra.tame && synced.alive()` so an invalid mount returns `false` and
    /// preserves the chest-boat fallback in `packets_server.rs:606-607`.
    pub(in crate::game::server_side) fn server_open_ridden_mount_menu(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> bool {
        assert!(
            self.is_logical_server(),
            "server_open_ridden_mount_menu called on Client role"
        );
        let Some(key) = self
            .server_acting_vehicle_id(lp)
            .and_then(|id| mob_key_of(lp, id))
        else {
            return false;
        };
        let Some(m) = lp.common.lv.bodies.mobs.get(key) else {
            return false;
        };
        let Some(synced) = sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key) else {
            return false;
        };
        if !has_mount_menu(m.species()) || !m.extra.tame || !synced.alive() {
            return false;
        }
        self.server_request_mount_menu(lp, key);
        true
    }
}

/// The live entity a wire id names in the installed level.
pub(in crate::game) fn entity_key_of(
    lp: &crate::game::server_side::ServerTurn,
    id: u32,
) -> Option<EntityKey> {
    lp.common.lv.store.by_id(EntityId::new(id)?)?.entity_key()
}

/// The live mob a wire id names in the installed level.
pub(in crate::game) fn mob_key_of(
    lp: &crate::game::server_side::ServerTurn,
    id: u32,
) -> Option<EntityKey> {
    entity_key_of(lp, id).filter(|&key| lp.common.lv.bodies.mobs.contains(key))
}

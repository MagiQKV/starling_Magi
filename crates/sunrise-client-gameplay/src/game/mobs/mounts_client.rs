use crate::game::ClientGame;
use sunrise_client::hud::HudBatch;
use sunrise_sim::mobs::Species;
use sunrise_sim::store::{key::EntityKey, occupant::ClientOccupant};

impl ClientGame<'_> {
    /// The mount the local player rides: its wire id and replica key.
    fn riding_mount(&self, _lp: &crate::game::ClientTurn) -> Option<(u32, EntityKey)> {
        let wire = self.local_vehicle()?;
        let key = self.client.replicas.key_by_wire_i32(wire as i32)?;
        Some((wire, key))
    }

    /// `LocalPlayer.jumpableVehicle`: controlled vehicle when it can jump now.
    #[sunrise_mod_api_macros::replaceable]
    pub(in crate::game) fn jumpable_mount(&self, lp: &crate::game::ClientTurn) -> Option<u32> {
        let (wire, key) = self.riding_mount(lp)?;
        let (local, _) = self.client.replicas.local()?;
        let riding = self.client.replica_store.view().riding();
        if riding.first_passenger(ClientOccupant(key)) != Some(ClientOccupant(local)) {
            return None;
        }
        let mount = lp.common.lv.bodies.mobs.get(key)?;
        let mount_base = self.client.replica_store.base(key)?;
        let can_jump = sunrise_gameplay_common::game::mounts_common::jumps(mount.species())
            && mount.extra.saddled()
            && !(matches!(mount.species(), Species::Camel | Species::CamelHusk)
                && sunrise_sim::mobs::camel::refuse_to_move(mount, mount_base));
        can_jump.then_some(wire)
    }

    /// The jump bar when it is the contextual bar.
    pub(in crate::game) fn draw_jump_bar(
        &self,
        lp: &crate::game::ClientTurn,
        batch: &mut HudBatch,
        w: i32,
        h: i32,
    ) {
        let Some((_, key)) = self.riding_mount(lp) else {
            return;
        };
        let Some(m) = lp.common.lv.bodies.mobs.get(key) else {
            return;
        };
        // JumpableVehicleBar: `getJumpCooldown`, which only the camel's and
        // the nautilus' dash have; a horse always shows the progress.
        let cooldown = i32::from(
            lp.common.pl.mount.jump_ticks < 0
                && (matches!(m.species(), Species::Camel | Species::CamelHusk)
                    || sunrise_sim::mobs::nautilus::is_nautilus(m.species())),
        );
        let draws =
            sunrise_client::hud_overlays::jump_bar(w, h, cooldown, lp.common.pl.mount.jump_scale);
        sunrise_client::hud_layout::paint(batch, &self.client.gui.atlas, &draws);
    }
    /// `willPrioritizeJumpInfo`: charging a jump or recharging.
    pub(in crate::game) fn mount_jumping(&self, lp: &crate::game::ClientTurn) -> bool {
        lp.common.pl.mount.jump_scale > 0.0 || lp.common.pl.mount.jump_ticks < 0
    }
    pub(in crate::game) fn client_own_passenger_index(&self, vehicle: u32) -> usize {
        let (Some(vehicle), Some((local, _))) = (
            self.client.replicas.key_by_wire_i32(vehicle as i32),
            self.client.replicas.local(),
        ) else {
            return 0;
        };
        self.client
            .replica_store
            .view()
            .riding()
            .passengers_of(ClientOccupant(vehicle))
            .iter()
            .position(|&occupant| occupant.key() == local)
            .unwrap_or(0)
    }
}

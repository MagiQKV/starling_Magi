//! Particles a client of a server draws for a mob's entity event, which the
//! server does not send as a particle packet.
use crate::game::ClientGame;
use sunrise_core::{
    geometry::{
        Vec3,
        trig::{DEG_TO_RAD, Mth},
    },
    random::RandomSource,
};
use sunrise_level::particle_options::{ParticleOptions, ParticleType};
use sunrise_sim::{mobs::Species, store::key::EntityKey, store::occupant::ClientOccupant};

impl ClientGame<'_> {
    /// `Fox.handleEntityEvent(45)`: eight crumbs of the item in its mouth,
    /// thrown from in front of it along `Entity.getLookAngle`.
    pub(in crate::game::client_side) fn fox_eat_particles(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: u32,
    ) {
        let Some(key) = self.client.replicas.key_by_wire_i32(id as i32) else {
            return;
        };
        let Some(base) = self.client.replica_store.view().base(key).copied() else {
            return;
        };
        let Some(m) = lp
            .common
            .lv
            .bodies
            .mobs
            .get_mut(key)
            .filter(|m| m.species() == Species::Fox)
        else {
            return;
        };
        let Some(stack) = m
            .extra
            .slot_stack(sunrise_sim::mobs::finalize::MAINHAND)
            .cloned()
        else {
            return;
        };
        // Entity.calculateViewVector(xRot, yRot): the look's x and z.
        let x_rad = base.pitch * DEG_TO_RAD;
        let y_rad = -base.yaw * DEG_TO_RAD;
        let look = [
            f64::from(y_rad.msin() * x_rad.mcos()),
            f64::from(y_rad.mcos() * x_rad.mcos()),
        ];
        let p = base.position();
        let at = [p.x, p.y, p.z];
        let mut spawned = Vec::new();
        for _ in 0..8 {
            let d = Vec3::new(
                (f64::from(m.random.next_float()) - 0.5) * 0.1,
                f64::from(m.random.next_float()) * 0.1 + 0.1,
                0.0,
            )
            .rotate_x(-base.pitch * DEG_TO_RAD)
            .rotate_y(-base.yaw * DEG_TO_RAD);
            spawned.push((
                [at[0] + look[0] / 2.0, at[1], at[2] + look[1] / 2.0],
                [d.x, d.y + 0.05, d.z],
            ));
        }
        let options = self.item_particle(lp, &stack);
        for (p, v) in spawned {
            self.client.particles.0.add(&options, p, v);
        }
    }
    /// `Witch.handleEntityEvent(15)`: `nextInt(35) + 10` purple puffs about
    /// half a block over its head; the count is drawn again every pass, as
    /// the Java loop condition does.
    pub(in crate::game::client_side) fn witch_magic_particles(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: u32,
    ) {
        let Some(key) = self.client.replicas.key_by_wire_i32(id as i32) else {
            return;
        };
        let Some(base) = self.client.replica_store.view().base(key).copied() else {
            return;
        };
        let Some(m) = lp
            .common
            .lv
            .bodies
            .mobs
            .get_mut(key)
            .filter(|m| m.species() == Species::Witch)
        else {
            return;
        };
        let p = base.position();
        let (x, z) = (p.x, p.z);
        let top = m.bounds(&base).max_position().y;
        let spread = f64::from(0.13_f32);
        let mut spawned = Vec::new();
        let mut i = 0;
        while i < m.random.next_int_bound(35).unwrap_or(0) + 10 {
            spawned.push([
                x + m.random.next_gaussian() * spread,
                top + 0.5 + m.random.next_gaussian() * spread,
                z + m.random.next_gaussian() * spread,
            ]);
            i += 1;
        }
        let options = ParticleOptions::simple(ParticleType::Witch);
        for p in spawned {
            self.client.particles.0.add(&options, p, [0.0, 0.0, 0.0]);
        }
    }
    /// `Ravager.handleEntityEvent(69)`: forty puffs, then `applyRoarKnockbackClient` on what this client moves.
    pub(in crate::game::client_side) fn remote_ravager_roar(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: i32,
    ) {
        let Some(key) = self.client.replicas.key_by_wire_i32(id) else {
            return;
        };
        let Some(base) = self.client.replica_store.view().base(key).copied() else {
            return;
        };
        let Some(m) = lp
            .common
            .lv
            .bodies
            .mobs
            .get(key)
            .filter(|m| m.species() == Species::Ravager)
        else {
            return;
        };
        let (center, at, area) = (
            m.center(&base),
            base.position(),
            m.bounds(&base).inflate(Vec3::new(4.0, 4.0, 4.0)),
        );
        let options = ParticleOptions::simple(ParticleType::Poof);
        for _ in 0..40 {
            let r = self.client.particles.0.random();
            let v = [
                r.next_gaussian() * 0.2,
                r.next_gaussian() * 0.2,
                r.next_gaussian() * 0.2,
            ];
            self.client
                .particles
                .0
                .add(&options, center.components(), v);
        }
        let strong_knockback = |from: Vec3| {
            let (xd, zd) = (from.x - at.x, from.z - at.z);
            let dd = (xd * xd + zd * zd).max(0.001);
            Vec3::new(xd / dd * 4.0, 0.2, zd / dd * 4.0)
        };
        if let Some(view) = self.client_player_view(lp)
            && view.alive
            && view.bounds.intersects(area)
            && let Some(p) = lp.common.pl.player.as_mut()
        {
            p.velocity = p.velocity.add_vector(strong_knockback(p.position));
        }
        let pushed: Vec<(EntityKey, Vec3)> = self
            .controlled_mounts()
            .into_iter()
            .filter_map(|mount| {
                let base = self.client.replica_store.view().base(mount).copied()?;
                let living = lp.common.lv.bodies.mobs.get(mount)?;
                let synced = sunrise_sim::mobs::mob_synced_ref(&self.client.replica_store, mount)?;
                (living.species() != Species::Ravager
                    && synced.alive()
                    && living.bounds(&base).intersects(area))
                .then(|| {
                    (
                        mount,
                        base.velocity.add_vector(strong_knockback(base.position())),
                    )
                })
            })
            .collect();
        let mut edit = self.client.replica_store.edit();
        for (mount, velocity) in pushed {
            if let Some((mut actor, _)) = edit.turn_view(mount) {
                actor.set_velocity(velocity);
            }
        }
    }

    /// The replicas the local player rides and moves, nearest first (`isLocalInstanceAuthoritative`).
    fn controlled_mounts(&self) -> Vec<EntityKey> {
        let mut mounts = Vec::new();
        let mut next = self.local_vehicle_key();
        while let Some(vehicle) = next.filter(|&vehicle| self.controls_vehicle(vehicle)) {
            mounts.push(vehicle);
            next = self
                .client
                .replica_store
                .view()
                .riding()
                .vehicle_of(ClientOccupant(vehicle))
                .map(ClientOccupant::key);
        }
        mounts
    }
}

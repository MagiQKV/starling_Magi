//! Server-side directional push of mod moving colliders (`MoveWho::Entity(_)` only).
use super::move_gate::MoveWho;
use sunrise_core::geometry::{Aabb, Vec3};
use sunrise_gameplay_common::game::piston_push::{
    StepHeights,
    carrying::{Rider, cancel_shove_velocity, collect_sweeps, sweep_displacement},
};
use sunrise_world::entity_move::MoverType;
use sunrise_world::moving_colliders::{self, Prepared, Shove};

impl crate::game::ServerGame<'_> {
    pub(in crate::game::server_side) fn server_shove_pass(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        start: &Prepared,
        steps: &StepHeights,
        riders: &[Rider],
    ) {
        let end = self.placed_moving_colliders(lp);
        let sweeps = collect_sweeps(start, &end);
        let Some(reach) = sweeps
            .iter()
            .map(|(_, _, swept)| *swept)
            .reduce(Aabb::union_bounds)
        else {
            return;
        };
        let targets: Vec<_> = self
            .push_targets(lp, reach)
            .into_iter()
            .filter(|target| matches!(target, MoveWho::Entity(_)))
            .filter_map(|target| self.stable_push_target(lp, target))
            .collect();
        let mut current = end.clone();
        let mut stand_grid = None;
        let mut shoved = Vec::new();
        for (after, kind, swept) in sweeps {
            let source = after.id;
            let first = riders.partition_point(|rider| rider.support < source);
            let supported = &riders[first..];
            for &selected in &targets {
                if after.exempt.contains(&selected.id)
                    || supported
                        .iter()
                        .take_while(|r| r.support == source)
                        .any(|r| r.id == selected.id)
                {
                    continue;
                }
                let Some(target) = self.resolve_push_target(lp, selected) else {
                    continue;
                };
                let Some(body) = self.push_body(lp, target, None, steps) else {
                    continue;
                };
                if !swept.intersects(body.bounds) {
                    continue;
                }
                let (_, no_physics, rides) = self.server_carry_facts(lp, target);
                if no_physics || rides {
                    continue;
                }
                if let Some(movement) = sweep_displacement(&after.collider, kind, body.bounds) {
                    {
                        let _scope = moving_colliders::Scope::enter_level(
                            self.collider_level(lp),
                            current.clone(),
                        );
                        let _shove = Shove::enter(selected.id, source);
                        self.move_pushed_body(
                            lp,
                            MoverType::Carried,
                            target,
                            body,
                            movement,
                            false,
                            &mut stand_grid,
                        );
                    }
                    if let Some(MoveWho::Entity(key)) = self.resolve_push_target(lp, selected) {
                        if !shoved.contains(&key) {
                            shoved.push(key);
                        }
                        let base = lp.common.lv.store.base(key).copied();
                        if let Some(base) = base
                            && base.position().subtract(body.position) != Vec3::ZERO
                        {
                            let rise = after.collider.frame.origin.y - kind.before().frame.origin.y;
                            let normal = movement.normalize();
                            let velocity =
                                cancel_shove_velocity(base.velocity, normal, movement.y, rise);
                            if let Some((mut actor, _)) = self.edit_server(lp).turn_view(key) {
                                actor.set_velocity(velocity);
                            }
                        }
                    }
                    if current.placed().any(|p| p.exempt.contains(&selected.id)) {
                        // An owner or vehicle of a collider: its new pose obstructs later shoves.
                        if let Some(MoveWho::Entity(key)) = self.resolve_push_target(lp, selected) {
                            self.position_riders_below(lp, key);
                        }
                        current = self.placed_moving_colliders(lp);
                    }
                }
            }
        }
        for key in shoved {
            self.position_riders_below(lp, key);
        }
    }
}

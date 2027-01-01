use super::*;

impl ItemEntity {
    pub fn environment_tick(
        &mut self,
        pos: Vec3,
        fire_ticks: &mut i32,
        mut world: &World,
        facts: &BlockFacts,
        items: &Items,
        registry: &sunrise_world::registry::BlockRegistry,
        can_be_hurt_by: &dyn Fn(&ItemStack, &str) -> bool,
    ) -> ItemEnvironmentTick {
        self.environment_tick_inner(
            pos,
            fire_ticks,
            &mut world,
            facts,
            items,
            registry,
            can_be_hurt_by,
            |_, _| false,
            false,
        )
    }
    /// As `environment_tick`, allowing the caller to decide each actual damage attempt.
    pub fn environment_tick_with_hook(
        &mut self,
        pos: Vec3,
        fire_ticks: &mut i32,
        mut world: &mut World,
        facts: &BlockFacts,
        items: &Items,
        registry: &sunrise_world::registry::BlockRegistry,
        can_be_hurt_by: &dyn Fn(&ItemStack, &str) -> bool,
        mut invulnerable: impl FnMut(&mut World, &str) -> bool,
    ) -> ItemEnvironmentTick {
        self.environment_tick_inner(
            pos,
            fire_ticks,
            &mut world,
            facts,
            items,
            registry,
            can_be_hurt_by,
            |world, damage| invulnerable(world, damage),
            false,
        )
    }
    /// As `environment_tick_with_hook`, but keeps the stack's built-in container components when the item dies so the server can fire `ItemPart::item_destroyed` first.
    pub fn environment_tick_with_hook_deferring_spill(
        &mut self,
        pos: Vec3,
        fire_ticks: &mut i32,
        mut world: &mut World,
        facts: &BlockFacts,
        items: &Items,
        registry: &sunrise_world::registry::BlockRegistry,
        can_be_hurt_by: &dyn Fn(&ItemStack, &str) -> bool,
        mut invulnerable: impl FnMut(&mut World, &str) -> bool,
    ) -> ItemEnvironmentTick {
        self.environment_tick_inner(
            pos,
            fire_ticks,
            &mut world,
            facts,
            items,
            registry,
            can_be_hurt_by,
            |world, damage| invulnerable(world, damage),
            true,
        )
    }
    fn environment_tick_inner<W: std::ops::Deref<Target = World>>(
        &mut self,
        pos: Vec3,
        fire_ticks: &mut i32,
        world: &mut W,
        facts: &BlockFacts,
        items: &Items,
        registry: &sunrise_world::registry::BlockRegistry,
        can_be_hurt_by: &dyn Fn(&ItemStack, &str) -> bool,
        mut invulnerable: impl FnMut(&mut W, &str) -> bool,
        defer_spill: bool,
    ) -> ItemEnvironmentTick {
        let at = world.block(
            pos.x.floor() as i32,
            (pos.y + 0.1).floor() as i32,
            pos.z.floor() as i32,
        );
        let fluid = facts.get(at).fluid;
        let fire_immune = !can_be_hurt_by(&self.stack, "minecraft:in_fire");
        let mut spilled = Vec::new();
        let mut destroyed_by = None;
        let mut apply_damage = |item: &mut Self, amount: i32, damage: &'static str| {
            if defer_spill {
                item.health -= amount;
                if item.health <= 0 {
                    destroyed_by = Some(damage);
                }
            } else if let Some(contents) = item.hurt(items, amount) {
                spilled.extend(contents);
                destroyed_by = Some(damage);
            }
        };
        if self.health <= 0 {
            // Already killed earlier this tick (e.g. by a block's `EntityWrite::Hurt`).
            apply_damage(self, 0, "minecraft:generic");
            return ItemEnvironmentTick {
                alive: false,
                lava_hurt: false,
                spilled,
                destroyed_by,
            };
        }
        if fluid == Fluid::Water || fire_immune {
            *fire_ticks = 0;
        }
        if *fire_ticks > 0 {
            if *fire_ticks % 20 == 0
                && fluid != Fluid::Lava
                && can_be_hurt_by(&self.stack, "minecraft:on_fire")
                && !invulnerable(world, "minecraft:on_fire")
            {
                apply_damage(self, 1, "minecraft:on_fire");
            }
            *fire_ticks -= 1;
        }
        let mut lava_hurt = false;
        // LavaCauldronBlock.entityInside applies LAVA_IGNITE and then lavaHurt; removed items get no block effects.
        if self.health > 0 && !fire_immune {
            let contacts = usize::from(fluid == Fluid::Lava)
                + lava_cauldron_contacts(world, registry, self.bounds_at(pos));
            if contacts > 0 {
                *fire_ticks = (*fire_ticks).max(300);
            }
            // StepBasedCollector coalesces ignition but keeps each block's lavaHurt; stop once destroyed.
            for _ in 0..contacts {
                if self.health <= 0 {
                    break;
                }
                if can_be_hurt_by(&self.stack, "minecraft:lava")
                    && !invulnerable(world, "minecraft:lava")
                {
                    apply_damage(self, 4, "minecraft:lava");
                    lava_hurt = true;
                }
            }
        }
        let fire_damage =
            crate::motion::environment::fire_contact(world, registry, self.bounds_at(pos));
        if self.health > 0 && fire_damage > 0.0 && !fire_immune {
            *fire_ticks = (*fire_ticks).max(160);
            if can_be_hurt_by(&self.stack, "minecraft:in_fire")
                && !invulnerable(world, "minecraft:in_fire")
            {
                apply_damage(self, fire_damage as i32, "minecraft:in_fire");
            }
        }
        // CactusBlock.entityInside: an item has no hurt cooldown, so it loses 1 health every tick it touches a cactus.
        if self.health > 0
            && crate::motion::environment::cactus_contact(world, registry, self.bounds_at(pos))
            && can_be_hurt_by(&self.stack, "minecraft:cactus")
            && !invulnerable(world, "minecraft:cactus")
        {
            apply_damage(self, 1, "minecraft:cactus");
        }
        ItemEnvironmentTick {
            alive: self.health > 0,
            lava_hurt,
            spilled,
            destroyed_by,
        }
    }
}

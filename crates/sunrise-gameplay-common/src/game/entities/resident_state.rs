//! Typed per-family bodies of one level, keyed by the `EntityKey` its `EntityStore` minted.
use super::*;
use sunrise_mod_runtime::attachments::{AttachmentLifetime, HasAttachmentLifetime};
use sunrise_sim::store::{
    barrier::{BarrierActive, StoreBarrier},
    column::SlotColumn,
    family::Family,
    key::EntityKey,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LanAnim {
    pub epoch: u64,
    pub hurt: i32,
    pub dead: bool,
    pub swing: Option<i32>,
}

#[derive(Clone, Default)]
pub struct LivingCold {
    pub credit: Option<crate::game::combat_common::PlayerCredit>,
    pub lead_killer: Option<(u128, crate::game::Dim)>,
    pub love: Option<Option<u32>>,
    pub died: bool,
    pub ticked_pass: u64,
    pub previous: Option<LanAnim>,
    pub selected: Option<sunrise_sim::lan::track::lifecycle::ConnIncarnation>,
    pub stab: Option<(i64, usize)>,
}

struct DebugPlayerCredit(crate::game::combat_common::PlayerCredit);

impl std::fmt::Debug for DebugPlayerCredit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("PlayerCredit").field(&self.0.0).finish()
    }
}

impl std::fmt::Debug for LivingCold {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LivingCold")
            .field("credit", &self.credit.map(DebugPlayerCredit))
            .field("lead_killer", &self.lead_killer)
            .field("love", &self.love)
            .field("died", &self.died)
            .field("ticked_pass", &self.ticked_pass)
            .field("previous", &self.previous)
            .field("selected", &self.selected)
            .field("stab", &self.stab)
            .finish()
    }
}

impl PartialEq for LivingCold {
    fn eq(&self, other: &Self) -> bool {
        self.credit.map(|c| c.0) == other.credit.map(|c| c.0)
            && self.lead_killer == other.lead_killer
            && self.love == other.love
            && self.died == other.died
            && self.ticked_pass == other.ticked_pass
            && self.previous == other.previous
            && self.selected == other.selected
            && self.stab == other.stab
    }
}

impl Eq for LivingCold {}

/// Hands a callback every family row: `column: Body => Family, Target, holder name, [walked nonliving wind ride saved]`.
#[doc(hidden)]
#[macro_export]
macro_rules! level_family_table {
    ({$($callback:tt)+} $args:tt) => {
        $($callback)+! {
            $args
            mobs: sunrise_sim::mobs::Mob => Mob, Mob, "mob", [y n y y y],
            items: sunrise_sim::entities::ItemEntity => Item, Item, "item", [y y y n y],
            orbs: sunrise_sim::entities::ExperienceOrb => Orb, Orb, "orb", [y y y n y],
            projectiles: sunrise_sim::projectiles::Projectile => Projectile, Projectile, "projectile", [y y y y y],
            tridents: sunrise_sim::thrown_trident::ThrownTrident => Trident, Trident, "trident", [y y y y n],
            rockets: fireworks::Rocket => Rocket, Rocket, "rocket", [y y y y n],
            tnts: tnt_common::PrimedTnt => Tnt, Tnt, "tnt", [y y y y n],
            falling: FallingBlock => Falling, Falling, "falling", [y y y y n],
            boats: boats_common::Boat => Boat, Boat, "boat", [y y y y y],
            carts: minecarts::Minecart => Cart, Cart, "minecart", [y y y y y],
            armor_stands: sunrise_sim::entities::ArmorStand => ArmorStand, Stand, "armorstand", [y n y n y],
            item_frames: sunrise_sim::entities::ItemFrame => ItemFrame, Frame, "itemframe", [n n n n y],
            paintings: sunrise_sim::entities::Painting => Painting, Painting, "painting", [n n n n y],
            cushions: sunrise_sim::entities::Cushion => Cushion, Cushion, "cushion", [n n n n n],
            knots: $crate::leash_knot::Knot => Knot, Knot, "knot", [n n n n n],
            eyes: end_state::EyeOfEnder => EyeOfEnder, Eye, "eye", [n n n n n],
            hooks: fishing_common::Hook => Hook, Hook, "hook", [n n n y n],
            bolts: lightning_common::Bolt => Bolt, Bolt, "bolt", [n n n n n],
            crystals: dragon_common::Crystal => Crystal, Crystal, "crystal", [n n n y n],
            fangs: fangs_common::Fangs => Fangs, Fangs, "fangs", [n n n n n],
            ominous_spawners: ominous_item_spawner_common::OminousItemSpawner => OminousSpawner, Spawner, "spawner", [n n n n n],
            clouds: dragon_common::Breath => Cloud, Cloud, "cloud", [n n n y n],
            dragons: dragon_common::Dragon => Dragon, Dragon, "dragon", [n n n n n],
            others: commands_common::OtherEntity => Other, Other, "other", [n n n n n],
            general: general::GeneralRow => General, General, "general", [y n n y y],
        }
    };
}

/// Runs `$out` on the body `$key` holds in `$family`'s column of `$bodies` when the named set covers the family, else None; `mob =` answers the mob row: `none`, `with` an `Option` that is the answer itself, or `own`, `ref` or `mut` of an `Option` whose body `$out` reads by value, by shared borrow or by mutable borrow.
#[macro_export]
macro_rules! level_body {
    ($set:ident, $get:ident, $bodies:expr, $family:expr, $key:expr, mob = $mode:tt $(($mob:expr))?, $e:ident => $out:expr) => {
        $crate::level_family_table!(
            {$crate::__level_body_arms}
            ($set, $get, $bodies, $family, $key, [$mode $(($mob))?], $e, $out)
        )
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __level_body_arms {
    (
        ($set:ident, $get:ident, $bodies:expr, $family:expr, $key:expr, $mob:tt, $e:ident, $out:expr)
        $($field:ident: $body:ty => $fam:ident, $target:ident, $name:literal, $flags:tt,)*
    ) => {
        match $family {
            $(
                ::sunrise_sim::store::family::Family::$fam => $crate::__level_arm!(
                    $set, $flags, $fam, $mob, $bodies, $field, $get, $key, $e, $out
                ),
            )*
        }
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __level_arm {
    (walked, [$w:ident $n:ident $x:ident $r:ident $s:ident], $($rest:tt)*) => {
        $crate::__level_arm!(@ $w, $($rest)*)
    };
    (nonliving, [$w:ident $n:ident $x:ident $r:ident $s:ident], $($rest:tt)*) => {
        $crate::__level_arm!(@ $n, $($rest)*)
    };
    (wind, [$w:ident $n:ident $x:ident $r:ident $s:ident], $($rest:tt)*) => {
        $crate::__level_arm!(@ $x, $($rest)*)
    };
    (ride, [$w:ident $n:ident $x:ident $r:ident $s:ident], $($rest:tt)*) => {
        $crate::__level_arm!(@ $r, $($rest)*)
    };
    (saved, [$w:ident $n:ident $x:ident $r:ident $s:ident], $($rest:tt)*) => {
        $crate::__level_arm!(@ $s, $($rest)*)
    };
    (@ n, $($rest:tt)*) => {
        None
    };
    (@ y, Mob, [none], $($rest:tt)*) => {
        None
    };
    (@ y, Mob, [with ($m:expr)], $($rest:tt)*) => {
        $m
    };
    (@ y, Mob, [own ($m:expr)], $bodies:expr, $field:ident, $get:ident, $key:expr, $e:ident, $out:expr) => {
        $m.map(|$e| $out)
    };
    (@ y, Mob, [ref ($m:expr)], $bodies:expr, $field:ident, $get:ident, $key:expr, $e:ident, $out:expr) => {
        $m.as_ref().map(|$e| $out)
    };
    (@ y, Mob, [mut ($m:expr)], $bodies:expr, $field:ident, $get:ident, $key:expr, $e:ident, $out:expr) => {
        $m.as_mut().map(|$e| $out)
    };
    (@ y, $fam:ident, $mob:tt, $bodies:expr, $field:ident, $get:ident, $key:expr, $e:ident, $out:expr) => {
        $bodies.$field.$get($key).map(|$e| $out)
    };
}

macro_rules! level_flag {
    (y) => {
        true
    };
    (n) => {
        false
    };
}

macro_rules! level_bodies {
    (
        ()
        $($field:ident: $body:ty => $family:ident, $target:ident, $name:literal, [$walked:ident $nonliving:ident $wind:ident $ride:ident $saved:ident],)*
    ) => {
        /// One column per canonical family; the store owns identity, position and bounds.
        pub struct LevelBodies {
            $(pub $field: SlotColumn<$body>,)*
            pub living: SlotColumn<LivingCold>,
            pub pistons: SlotColumn<sunrise_world::piston_movement::PistonMovement>,
        }

        impl Default for LevelBodies {
            fn default() -> Self {
                let mut bodies = Self {
                    $($field: SlotColumn::default(),)*
                    living: SlotColumn::default(),
                    pistons: SlotColumn::default(),
                };
                bodies.mobs.ensure_species_index();
                bodies
            }
        }

        impl LevelBodies {
            /// Drops the body `key` holds in `family`'s column; false when it held none.
            pub fn remove(&mut self, family: Family, key: EntityKey) -> bool {
                let removed = match family {
                    $(Family::$family => self.$field.remove(key).is_some(),)*
                };
                self.living.remove(key);
                self.pistons.remove(key);
                removed
            }

            #[inline]
            pub fn needs_compact(&self) -> bool {
                self.living.needs_compact()
                    || self.pistons.needs_compact()
                    $(|| self.$field.needs_compact())*
            }

            /// Frees vacated slots in every column once the store's barrier allows it.
            pub fn compact(
                &mut self,
                barrier: &StoreBarrier,
            ) -> std::result::Result<usize, BarrierActive> {
                barrier.check_compact()?;
                if !self.needs_compact() {
                    return Ok(0);
                }
                let mut freed = 0;
                $(freed += self.$field.compact(barrier)?;)*
                freed += self.living.compact(barrier)?;
                freed += self.pistons.compact(barrier)?;
                Ok(freed)
            }

            pub fn clear(&mut self) {
                *self = Self::default();
            }

            /// The attachment lifetime slot of the body `key` holds in `family`'s column; none for a kind without one or an empty slot.
            pub fn attachment_lifetime_mut(
                &mut self,
                family: Family,
                key: EntityKey,
            ) -> Option<&mut AttachmentLifetime> {
                match family {
                    $(Family::$family => Some(self.$field.get_mut(key)?.attachment_lifetime()),)*
                }
            }
        }

        /// The holder name `AttachmentError::UnsupportedHolder` reports for `family`.
        pub const fn holder_family_name(family: Family) -> &'static str {
            match family {
                $(Family::$family => $name,)*
            }
        }

        /// Whether the shared entity walk covers `family` (the `walked` set of `level_body!`).
        pub const fn walks(family: Family) -> bool {
            match family {
                $(Family::$family => level_flag!($walked),)*
            }
        }

        /// Whether a piston moves `family` as a nonliving body (the `nonliving` set).
        pub const fn is_nonliving(family: Family) -> bool {
            match family {
                $(Family::$family => level_flag!($nonliving),)*
            }
        }

        /// Whether a wind burst can push `family` (the `wind` set).
        pub const fn takes_wind(family: Family) -> bool {
            match family {
                $(Family::$family => level_flag!($wind),)*
            }
        }

        /// Whether `family` resets its fall distance when it mounts a vehicle (the `ride` set).
        pub const fn rides_tick_enter(family: Family) -> bool {
            match family {
                $(Family::$family => level_flag!($ride),)*
            }
        }

        /// Whether a first store of `family` binds its saved attachments (the `saved` set).
        pub const fn has_saved_binding(family: Family) -> bool {
            match family {
                $(Family::$family => level_flag!($saved),)*
            }
        }
    };
}

level_family_table!({ level_bodies }());

impl LevelBodies {
    #[inline]
    pub fn living(&self, key: EntityKey) -> Option<&LivingCold> {
        self.living.get(key)
    }

    #[inline]
    pub fn living_mut(&mut self, key: EntityKey) -> Option<&mut LivingCold> {
        self.living.get_mut(key)
    }

    pub fn ensure_living_mut(&mut self, key: EntityKey) -> &mut LivingCold {
        if !self.living.contains(key) {
            self.living.insert(key, LivingCold::default());
        }
        self.living.get_mut(key).expect("living row just inserted")
    }

    pub fn edit_living<R>(
        &mut self,
        key: EntityKey,
        f: impl FnOnce(&mut LivingCold) -> R,
    ) -> Option<R> {
        self.living.get_mut(key).map(f)
    }

    #[inline]
    pub fn snapshot_living(&self, key: EntityKey) -> Option<LivingCold> {
        self.living.get(key).cloned()
    }

    pub fn restore_living(&mut self, key: EntityKey, was: Option<LivingCold>) {
        match was {
            Some(living) => {
                self.living.insert(key, living);
            }
            None => {
                self.living.remove(key);
            }
        }
    }

    #[inline]
    pub fn was_ticked(&self, key: EntityKey, pass: u64) -> bool {
        self.living.get(key).is_some_and(|c| c.ticked_pass == pass)
    }

    #[inline]
    pub fn mark_ticked(&mut self, key: EntityKey, pass: u64) {
        self.ensure_living_mut(key).ticked_pass = pass;
    }

    pub fn reset_ticked_passes(&mut self) {
        for (_, cold) in self.living.iter_mut() {
            cold.ticked_pass = 0;
        }
    }

    pub fn record_stab_contact(&mut self, key: EntityKey, game_time: i64, contact: usize) -> bool {
        let living = self.ensure_living_mut(key);
        if let Some((at, seen)) = living.stab
            && at == game_time
            && contact < seen
        {
            return false;
        }
        living.stab = Some((game_time, contact));
        true
    }

    #[inline]
    pub fn take_living(&mut self, key: EntityKey) -> Option<LivingCold> {
        self.living.remove(key)
    }

    pub fn install_transferred_living(&mut self, key: EntityKey, mut living: LivingCold) {
        living.ticked_pass = 0;
        living.previous = None;
        living.selected = None;
        living.stab = None;
        if living.credit.is_some()
            || living.lead_killer.is_some()
            || living.love.is_some()
            || living.died
        {
            self.living.insert(key, living);
        } else {
            self.living.remove(key);
        }
    }

    #[inline]
    pub fn piston_movement(
        &self,
        key: EntityKey,
    ) -> Option<&sunrise_world::piston_movement::PistonMovement> {
        self.pistons.get(key)
    }

    pub fn piston_movement_mut(
        &mut self,
        key: EntityKey,
    ) -> &mut sunrise_world::piston_movement::PistonMovement {
        if !self.pistons.contains(key) {
            self.pistons.insert(
                key,
                sunrise_world::piston_movement::PistonMovement::default(),
            );
        }
        self.pistons
            .get_mut(key)
            .expect("piston movement row just inserted")
    }

    #[inline]
    pub fn remove_piston_movement(
        &mut self,
        key: EntityKey,
    ) -> Option<sunrise_world::piston_movement::PistonMovement> {
        self.pistons.remove(key)
    }
}

pub trait ResidentStateGameExt1<'__sg>: crate::game::SideGame<'__sg> {
    /// `Player.drop(stack, false)`, as `ItemUtils.createFilledResult` drops what no longer fits
    /// in the inventory: thrown from the eyes, with no thrower, statistic or drop hook.
    fn drop_plain(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        stack: ItemStack,
    ) -> Option<u32> {
        self.drop_stack_from_eyes(lp, stack, false)
    }
}
impl<'__sg, G: crate::game::SideGame<'__sg>> ResidentStateGameExt1<'__sg> for G {}

#[cfg(test)]
mod tests {
    use super::*;

    const FAMILIES: [(Family, &str); 25] = [
        (Family::Mob, "mob"),
        (Family::Item, "item"),
        (Family::Orb, "orb"),
        (Family::Projectile, "projectile"),
        (Family::Trident, "trident"),
        (Family::Rocket, "rocket"),
        (Family::Tnt, "tnt"),
        (Family::Falling, "falling"),
        (Family::Boat, "boat"),
        (Family::Cart, "minecart"),
        (Family::ArmorStand, "armorstand"),
        (Family::ItemFrame, "itemframe"),
        (Family::Painting, "painting"),
        (Family::Cushion, "cushion"),
        (Family::Knot, "knot"),
        (Family::EyeOfEnder, "eye"),
        (Family::Hook, "hook"),
        (Family::Bolt, "bolt"),
        (Family::Crystal, "crystal"),
        (Family::Fangs, "fangs"),
        (Family::OminousSpawner, "spawner"),
        (Family::Cloud, "cloud"),
        (Family::Dragon, "dragon"),
        (Family::Other, "other"),
        (Family::General, "general"),
    ];

    fn members(set: fn(Family) -> bool) -> Vec<Family> {
        Family::ALL.into_iter().filter(|f| set(*f)).collect()
    }

    #[test]
    fn holder_names_are_pinned_per_family() {
        for (family, name) in FAMILIES {
            assert_eq!(holder_family_name(family), name, "{family:?}");
        }
    }

    #[test]
    fn walked_set_is_the_twelve_walk_families() {
        assert_eq!(
            members(walks),
            [
                Family::Mob,
                Family::Item,
                Family::Orb,
                Family::Projectile,
                Family::Trident,
                Family::Rocket,
                Family::Tnt,
                Family::Falling,
                Family::Boat,
                Family::Cart,
                Family::ArmorStand,
                Family::General,
            ]
        );
    }

    #[test]
    fn nonliving_set_is_the_nine_piston_bodies() {
        assert_eq!(
            members(is_nonliving),
            [
                Family::Item,
                Family::Orb,
                Family::Projectile,
                Family::Trident,
                Family::Rocket,
                Family::Tnt,
                Family::Falling,
                Family::Boat,
                Family::Cart,
            ]
        );
    }

    #[test]
    fn wind_set_is_the_eleven_families_without_general() {
        assert_eq!(
            members(takes_wind),
            [
                Family::Mob,
                Family::Item,
                Family::Orb,
                Family::Projectile,
                Family::Trident,
                Family::Rocket,
                Family::Tnt,
                Family::Falling,
                Family::Boat,
                Family::Cart,
                Family::ArmorStand,
            ]
        );
    }

    #[test]
    fn ride_set_has_hook_crystal_cloud_and_no_item_orb_stand() {
        assert_eq!(
            members(rides_tick_enter),
            [
                Family::Mob,
                Family::Projectile,
                Family::Trident,
                Family::Rocket,
                Family::Tnt,
                Family::Falling,
                Family::Boat,
                Family::Cart,
                Family::Hook,
                Family::Crystal,
                Family::Cloud,
                Family::General,
            ]
        );
    }

    #[test]
    fn saved_binding_set_is_the_ten_indexed_families() {
        assert_eq!(
            members(has_saved_binding),
            [
                Family::Mob,
                Family::Item,
                Family::Orb,
                Family::Projectile,
                Family::Boat,
                Family::Cart,
                Family::ArmorStand,
                Family::ItemFrame,
                Family::Painting,
                Family::General,
            ]
        );
    }

    #[test]
    fn dispatch_forms_answer_none_over_empty_columns() {
        let mut bodies = LevelBodies::default();
        let key = EntityKey::from_parts(0, 0);
        for family in Family::ALL {
            assert!(
                crate::level_body!(walked, get, &bodies, family, key, mob = none, _e => 1u8)
                    .is_none()
            );
            assert!(crate::level_body!(nonliving, get_mut, &mut bodies, family, key, mob = none, _e => 1u8).is_none());
            assert!(crate::level_body!(wind, get, &bodies, family, key, mob = own(None::<u8>), _e => 1u8).is_none());
            assert!(crate::level_body!(walked, get, &bodies, family, key, mob = with(None::<u8>), _e => 1u8).is_none());
            assert!(crate::level_body!(ride, get, &bodies, family, key, mob = ref(None::<u8>), _e => 1u8).is_none());
            assert!(crate::level_body!(saved, get_mut, &mut bodies, family, key, mob = mut(None::<u8>), _e => 1u8).is_none());
            assert!(bodies.attachment_lifetime_mut(family, key).is_none());
        }
    }

    #[test]
    fn living_and_piston_columns_lifecycle_and_transfer() {
        let mut bodies = LevelBodies::default();
        let key = EntityKey::from_parts(2, 1);
        assert!(bodies.living(key).is_none());
        assert!(!bodies.was_ticked(key, 1));
        bodies.mark_ticked(key, 3);
        assert!(bodies.was_ticked(key, 3));
        assert!(!bodies.was_ticked(key, 4));
        assert!(bodies.record_stab_contact(key, 10, 2));
        assert!(!bodies.record_stab_contact(key, 10, 1));
        assert!(bodies.record_stab_contact(key, 10, 2));
        assert!(bodies.record_stab_contact(key, 11, 0));
        let snap = bodies.snapshot_living(key);
        bodies.reset_ticked_passes();
        assert!(!bodies.was_ticked(key, 3));
        bodies.restore_living(key, snap);
        assert!(bodies.was_ticked(key, 3));
        let updated = bodies.edit_living(key, |cold| {
            cold.credit = Some(crate::game::combat_common::PlayerCredit(7));
            cold.previous = Some(LanAnim {
                epoch: 1,
                hurt: 2,
                dead: false,
                swing: Some(3),
            });
            cold.selected = sunrise_sim::lan::track::lifecycle::ConnIncarnation::from_u64(5);
            cold.died = true;
            cold.died
        });
        assert_eq!(updated, Some(true));
        let taken = bodies.take_living(key).expect("living row present");
        let dst = EntityKey::from_parts(0, 1);
        bodies.install_transferred_living(dst, taken);
        let transferred = bodies.living(dst).expect("surviving fields kept");
        assert_eq!(transferred.credit.map(|c| c.0), Some(7));
        assert!(transferred.died);
        assert_eq!(transferred.ticked_pass, 0);
        assert_eq!(transferred.previous, None);
        assert_eq!(transferred.selected, None);
        assert_eq!(transferred.stab, None);
        bodies.install_transferred_living(
            dst,
            LivingCold {
                ticked_pass: 9,
                stab: Some((1, 2)),
                ..LivingCold::default()
            },
        );
        assert!(bodies.living(dst).is_none());
        bodies.piston_movement_mut(key).game_time = 42;
        assert_eq!(bodies.piston_movement(key).map(|p| p.game_time), Some(42));
        assert!(!bodies.remove(Family::Mob, key));
        assert!(bodies.living(key).is_none());
        assert!(bodies.piston_movement(key).is_none());
        assert!(bodies.needs_compact());
        let barrier = StoreBarrier::new();
        assert!(bodies.compact(&barrier).expect("barrier idle") > 0);
        assert!(!bodies.needs_compact());
    }
}

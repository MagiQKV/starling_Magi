//! `EnderDragon.knockBack` and `hurt` for living mobs.
//! The dragon lives outside the normal mob array; its contacts must still reach them.
// Contact rules compared with the installed vanilla Java 26.3 EnderDragon.
use sunrise_core::geometry::{Aabb, Vec3};
use sunrise_sim::health::DamageLevel;
use sunrise_sim::mobs::{Damage, DamageKind, Mob, MobSyncedWork, Who};
use sunrise_sim::store::base::EntityBase;

pub struct Frame {
    pub dragon_id: u32,
    pub origin: Vec3,
    pub center: (f64, f64),
    pub wings: [Aabb; 2],
    pub heads: [Aabb; 2],
    pub sitting: bool,
    pub recently_hurt: bool,
}

/// Wings push even while perched and even when teams forbid damage.
/// The normal mob damage handler owns armor, invulnerability frames and last-attacker bookkeeping.
pub fn contact(
    level: &mut DamageLevel<'_>,
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    f: &Frame,
    teams_allow: bool,
) {
    for part in 0..4 {
        contact_part(level, m, base, synced, f, teams_allow, part);
    }
}
/// `EnderDragon.knockBack` / `hurt`: one wing or head contact; true when it runs post-attack effects,
/// even if the hurt cooldown refused the damage.
pub fn contact_part(
    level: &mut DamageLevel<'_>,
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    f: &Frame,
    teams_allow: bool,
    part: usize,
) -> bool {
    if f.recently_hurt || base.is_removed() || base.id.get() == f.dragon_id {
        return false;
    }
    let bounds = m.bounds(base);
    let source = Damage {
        kind: DamageKind::MobAttack,
        attacker: Some(Who::Mob(f.dragon_id)),
        from: Some([f.origin.x, f.origin.y, f.origin.z]),
        direct: None,
        direct_on_fire: false,
        attacker_species: None,
    };
    if part < 2 {
        if f.wings[part].intersects(bounds) {
            let dx = base.position().x - f.center.0;
            let dz = base.position().z - f.center.1;
            let dd = (dx * dx + dz * dz).max(0.1);
            base.velocity.x += dx / dd * 4.0;
            base.velocity.y += f64::from(0.2_f32);
            base.velocity.z += dz / dd * 4.0;
            if !f.sitting
                && teams_allow
                && m.ai.last_hurt_by_time < (base.tick_count as i32).saturating_sub(2)
            {
                m.damage(base, synced, level, 5.0, source);
                return true;
            }
        }
    } else if teams_allow && f.heads[part - 2].intersects(bounds) {
        m.damage(base, synced, level, 10.0, source);
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    fn box_at(x: f64) -> Aabb {
        Aabb::new(Vec3::new(x, -1.0, -1.0), Vec3::new(x + 2.0, 3.0, 1.0))
    }
    pub(super) fn base_of(kind: &Mob, at: Vec3) -> EntityBase {
        EntityBase::new(
            mod_api::EntityId::new(22).unwrap(),
            kind.kind.type_key,
            [0; 4],
            at,
            sunrise_sim::store::base::DEFAULT_MAX_AIR,
        )
    }
    fn setup() -> (Mob, EntityBase, MobSyncedWork, Frame) {
        let m = Mob::new(sunrise_sim::mobs::sensor_scan_tests::kind(), 0.0);
        let mut base = base_of(&m, Vec3::new(1.0, 0.0, 0.0));
        let mut synced = MobSyncedWork::for_mob(&m, None);
        synced.set_health(40.0);
        base.tick_count = 100;
        let f = Frame {
            dragon_id: 99,
            origin: Vec3::ZERO,
            center: (0.0, 0.0),
            wings: [box_at(0.0), box_at(100.0)],
            heads: [box_at(100.0), box_at(100.0)],
            sitting: false,
            recently_hurt: false,
        };
        (m, base, synced, f)
    }
    #[test]
    fn flying_wing_hurts_and_names_the_dragon() {
        let mut test_level = sunrise_sim::health::TestLevel::new(0);
        let level = &mut test_level.level();
        let (mut m, mut base, mut synced, f) = setup();
        contact(level, &mut m, &mut base, &mut synced, &f, true);
        assert_eq!(synced.health(), 35.0);
        assert_eq!(m.ai.last_hurt_by, Some(Who::Mob(99)));
    }
    #[test]
    fn perched_wing_pushes_without_damage() {
        let mut test_level = sunrise_sim::health::TestLevel::new(0);
        let level = &mut test_level.level();
        let (mut m, mut base, mut synced, mut f) = setup();
        f.sitting = true;
        contact(level, &mut m, &mut base, &mut synced, &f, true);
        assert_eq!(synced.health(), 40.0);
        assert_eq!(base.velocity, Vec3::new(4.0, f64::from(0.2_f32), 0.0));
    }
    #[test]
    fn team_protection_keeps_push_but_blocks_damage() {
        let mut test_level = sunrise_sim::health::TestLevel::new(0);
        let level = &mut test_level.level();
        let (mut m, mut base, mut synced, f) = setup();
        contact(level, &mut m, &mut base, &mut synced, &f, false);
        assert_eq!(synced.health(), 40.0);
        assert_eq!(base.velocity, Vec3::new(4.0, f64::from(0.2_f32), 0.0));
    }
    #[test]
    fn hurt_dragon_does_not_contact_mobs() {
        let mut test_level = sunrise_sim::health::TestLevel::new(0);
        let level = &mut test_level.level();
        let (mut m, mut base, mut synced, mut f) = setup();
        f.recently_hurt = true;
        contact(level, &mut m, &mut base, &mut synced, &f, true);
        assert_eq!(synced.health(), 40.0);
        assert_eq!(base.velocity, Vec3::ZERO);
    }
    #[test]
    fn head_hurts_even_when_perched() {
        let mut test_level = sunrise_sim::health::TestLevel::new(0);
        let level = &mut test_level.level();
        let (mut m, mut base, mut synced, mut f) = setup();
        f.sitting = true;
        f.wings = [box_at(100.0), box_at(100.0)];
        f.heads[0] = box_at(0.0);
        contact(level, &mut m, &mut base, &mut synced, &f, true);
        assert_eq!(synced.health(), 30.0);
    }
    #[test]
    fn recent_mob_attack_suppresses_wing_damage() {
        let mut test_level = sunrise_sim::health::TestLevel::new(0);
        let level = &mut test_level.level();
        let (mut m, mut base, mut synced, f) = setup();
        m.ai.last_hurt_by_time = 99;
        contact(level, &mut m, &mut base, &mut synced, &f, true);
        assert_eq!(synced.health(), 40.0);
        assert_eq!(base.velocity, Vec3::new(4.0, f64::from(0.2_f32), 0.0));
    }
}

#[cfg(test)]
mod parity {
    use super::*;
    #[test]
    #[ignore = "writes the vanilla parity transcript"]
    fn contact_transcript() {
        let mut test_level = sunrise_sim::health::TestLevel::new(0);
        let level = &mut test_level.level();
        let mut rows = Vec::new();
        for name in [
            "flying",
            "sitting",
            "two_wings",
            "team",
            "head",
            "hurt_dragon",
            "recent_victim",
        ] {
            let mut kind = (*sunrise_sim::mobs::sensor_scan_tests::kind()).clone();
            kind.id = "minecraft:enderman".into();
            kind.species = sunrise_sim::mobs::Species::Enderman;
            kind.max_health = 40.0;
            kind.width = 0.6;
            kind.height = 2.9;
            let mut m = Mob::new(std::sync::Arc::new(kind), 0.0);
            let mut base = super::tests::base_of(&m, Vec3::new(1.0, 0.0, 0.0));
            let mut synced = MobSyncedWork::for_mob(&m, None);
            base.tick_count = 100;
            let near = Aabb::new(Vec3::new(-10.0, -10.0, -10.0), Vec3::new(10.0, 10.0, 10.0));
            let far = near.move_by(Vec3::new(100.0, 0.0, 0.0));
            let mut f = Frame {
                dragon_id: 99,
                origin: Vec3::ZERO,
                center: (0.0, 0.0),
                wings: [near, far],
                heads: [far, far],
                sitting: name == "sitting",
                recently_hurt: name == "hurt_dragon",
            };
            if name == "two_wings" {
                f.wings = [near, near];
            }
            if name == "head" {
                f.wings = [far, far];
                f.heads = [near, far];
            }
            if name == "recent_victim" {
                m.ai.last_hurt_by = Some(Who::Mob(99));
                m.ai.last_hurt_by_time = 99;
            }
            contact(level, &mut m, &mut base, &mut synced, &f, name != "team");
            rows.push(serde_json::json!({"case":name,"health":synced.health(),"velocity":[base.velocity.x,base.velocity.y,base.velocity.z],"revenge":m.ai.last_hurt_by==Some(Who::Mob(99))}));
        }
        let path = std::env::var_os("SUNRISE_DRAGON_CONTACT_OUTPUT").expect("parity output path");
        std::fs::write(path, serde_json::to_vec_pretty(&rows).unwrap()).unwrap();
    }
}

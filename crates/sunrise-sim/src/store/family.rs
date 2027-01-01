/// The storage family of an entity kind (`FAMILY_OF` is total and single-valued), per target §5.6.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Family {
    Mob,
    Item,
    Orb,
    Projectile,
    Trident,
    Rocket,
    Tnt,
    Falling,
    Boat,
    Cart,
    ArmorStand,
    ItemFrame,
    Painting,
    Cushion,
    Knot,
    EyeOfEnder,
    Hook,
    Bolt,
    Crystal,
    Fangs,
    OminousSpawner,
    Cloud,
    Dragon,
    Other,
    General,
}

impl Family {
    pub const ALL: [Self; 25] = [
        Self::Mob,
        Self::Item,
        Self::Orb,
        Self::Projectile,
        Self::Trident,
        Self::Rocket,
        Self::Tnt,
        Self::Falling,
        Self::Boat,
        Self::Cart,
        Self::ArmorStand,
        Self::ItemFrame,
        Self::Painting,
        Self::Cushion,
        Self::Knot,
        Self::EyeOfEnder,
        Self::Hook,
        Self::Bolt,
        Self::Crystal,
        Self::Fangs,
        Self::OminousSpawner,
        Self::Cloud,
        Self::Dragon,
        Self::Other,
        Self::General,
    ];

    pub const COUNT: usize = Self::ALL.len();

    pub const fn index(self) -> usize {
        self as usize
    }

    pub const fn from_index(index: usize) -> Option<Self> {
        if index < Self::COUNT {
            Some(Self::ALL[index])
        } else {
            None
        }
    }
}

const _: () = {
    let mut i = 0;
    while i < Family::COUNT {
        assert!(Family::ALL[i].index() == i);
        i += 1;
    }
};

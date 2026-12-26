use sunrise_core::geometry::Vec3;

/// Runtime identity, list order, and motion shared by entity rows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EntityCore {
    /// Server entity ID (0 until tracked or assigned).
    pub id: u32,
    /// Insertion order stamped by the owning list.
    pub join: crate::join_seq::JoinSeq,
    pub position: Vec3,
    pub velocity: Vec3,
}

impl EntityCore {
    /// Creates an unjoined core for the owning list to stamp on insertion.
    #[inline]
    pub const fn new(id: u32, position: Vec3, velocity: Vec3) -> Self {
        Self {
            id,
            join: crate::join_seq::JoinSeq::UNJOINED,
            position,
            velocity,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::EntityCore;

    #[test]
    fn entity_core_layout() {
        assert_eq!(size_of::<EntityCore>(), 64);
        assert_eq!(align_of::<EntityCore>(), 8);
    }
}

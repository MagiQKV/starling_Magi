//! Common evoker fangs body shared by server spawning/loading and remote client packets.
use sunrise_core::random::RandomSource;

#[derive(Clone, Debug)]
pub struct Fangs {
    /// Entity-owned registration metadata; content clones are detached.
    pub(in crate::game) attachment_lifetime: sunrise_mod_runtime::attachments::AttachmentLifetime,
    pub warmup: i32,
    pub life: i32,
    pub owner: u32,
    pub started: bool,
}

sunrise_mod_runtime::impl_attachment_lifetime!(Fangs);

impl Fangs {
    /// A fresh `EvokerFangs` that bites after `delay` ticks for `owner`.
    pub fn new(delay: i32, owner: u32) -> Self {
        Self {
            attachment_lifetime: Default::default(),
            warmup: delay,
            life: 22,
            owner,
            started: false,
        }
    }
}

/// `EvokerFangs.handleEntityEvent`: `nextFloat() * 0.2 + 0.85`.
pub fn fang_attack_pitch(random: &mut impl RandomSource) -> f32 {
    random.next_float() * 0.2 + 0.85
}

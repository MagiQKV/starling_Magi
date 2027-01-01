use smallvec::SmallVec;
use std::fmt;
use sunrise_core::LevelKey;

/// The open view a binding serves: the own level or one of the viewed levels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ViewRole {
    Active,
    Viewed(u8),
}

/// A set of view roles; the own level and up to 31 viewed ones.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct RoleSet(u32);

impl RoleSet {
    pub const EMPTY: Self = Self(0);

    const fn bit(role: ViewRole) -> u32 {
        match role {
            ViewRole::Active => 1,
            ViewRole::Viewed(slot) => {
                assert!(slot < 31);
                1 << (slot as u32 + 1)
            }
        }
    }

    pub const fn of(roles: &[ViewRole]) -> Self {
        let mut bits = 0;
        let mut i = 0;
        while i < roles.len() {
            bits |= Self::bit(roles[i]);
            i += 1;
        }
        Self(bits)
    }

    pub const fn contains(self, role: ViewRole) -> bool {
        self.0 & Self::bit(role) != 0
    }

    pub const fn with(self, role: ViewRole) -> Self {
        Self(self.0 | Self::bit(role))
    }

    pub const fn intersect(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }

    pub const fn is_subset_of(self, other: Self) -> bool {
        self.0 & !other.0 == 0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// The roles in the set, `Active` first then viewed slots ascending.
    pub fn roles(self) -> impl Iterator<Item = ViewRole> {
        (0..32u32)
            .filter(move |bit| (self.0 >> bit) & 1 != 0)
            .map(|bit| match bit {
                0 => ViewRole::Active,
                slot => ViewRole::Viewed((slot - 1) as u8),
            })
    }
}

/// The generation of one role's binding: each rebuild of a role carries a later epoch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ViewEpoch(u64);

impl ViewEpoch {
    /// The epoch of a role's first binding.
    pub const FIRST: Self = Self(1);

    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }

    pub const fn get(self) -> u64 {
        self.0
    }

    /// The epoch after this one; `None` only after `u64::MAX` rebuilds.
    pub const fn next(self) -> Option<Self> {
        match self.0.checked_add(1) {
            Some(next) => Some(Self(next)),
            None => None,
        }
    }
}

/// One role bound to the level it views, at the epoch of that binding.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RoleBinding {
    pub role: ViewRole,
    pub epoch: ViewEpoch,
    pub level: LevelKey,
}

/// A transition that is not self-consistent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InvalidTransition {
    /// One role appears twice among the transition's bindings.
    DuplicateRole(ViewRole),
    /// A reopened role is not in the retired set.
    ReopenNotRetired(ViewRole),
}

impl fmt::Display for InvalidTransition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicateRole(role) => write!(f, "view role {role:?} is bound twice"),
            Self::ReopenNotRetired(role) => {
                write!(f, "view role {role:?} is reopened without being retired")
            }
        }
    }
}

impl std::error::Error for InvalidTransition {}

/// The one tagged transition both sides derive scope from: client retirement and server resend.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ViewTransition {
    /// Rebuilds only `a.role` and `b.role`; any third open view is kept.
    Swap { a: RoleBinding, b: RoleBinding },
    /// Rebuilds only this role.
    ReplaceSingle(RoleBinding),
    /// Retires `retire` and reopens exactly `reopen`; the rest of the open views are kept.
    Reset {
        retire: RoleSet,
        reopen: SmallVec<[RoleBinding; 3]>,
    },
}

impl ViewTransition {
    /// The roles whose client registries retire and rebuild.
    pub fn client_retirement_scope(&self) -> RoleSet {
        match self {
            Self::Swap { a, b } => RoleSet::of(&[a.role, b.role]),
            Self::ReplaceSingle(binding) => RoleSet::of(&[binding.role]),
            Self::Reset { retire, .. } => *retire,
        }
    }

    /// The exact bindings the server resends; every one of them is in the retirement scope.
    pub fn server_resend_scope(&self) -> SmallVec<[RoleBinding; 3]> {
        match self {
            Self::Swap { a, b } => smallvec::smallvec![*a, *b],
            Self::ReplaceSingle(binding) => smallvec::smallvec![*binding],
            Self::Reset { reopen, .. } => reopen.clone(),
        }
    }

    /// The binding this transition gives `role`, if it reopens it.
    pub fn binding_for(&self, role: ViewRole) -> Option<RoleBinding> {
        match self {
            Self::Swap { a, b } => [*a, *b].into_iter().find(|binding| binding.role == role),
            Self::ReplaceSingle(binding) => (binding.role == role).then_some(*binding),
            Self::Reset { reopen, .. } => reopen.iter().copied().find(|b| b.role == role),
        }
    }

    pub fn retires(&self, role: ViewRole) -> bool {
        self.client_retirement_scope().contains(role)
    }

    /// Checks that distinct roles are bound and that every resent role is retired.
    pub fn validate(&self) -> Result<(), InvalidTransition> {
        let resend = self.server_resend_scope();
        let mut seen = RoleSet::EMPTY;
        for binding in &resend {
            if seen.contains(binding.role) {
                return Err(InvalidTransition::DuplicateRole(binding.role));
            }
            seen = seen.with(binding.role);
        }
        match resend.iter().find(|binding| !self.retires(binding.role)) {
            Some(binding) => Err(InvalidTransition::ReopenNotRetired(binding.role)),
            None => Ok(()),
        }
    }
}

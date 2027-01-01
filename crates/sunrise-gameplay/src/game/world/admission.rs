//! Level admission: a fresh level choice is minted only from evidence of its ingress, and a mod handle is validated, never admitted (§3.1).
use super::levels::LevelId;
use crate::game::ServerGame;
use crate::game::server_side::ServerTurn;
use sunrise_gameplay_common::game::Dim;
use sunrise_gameplay_common::game::transactions::LevelKey;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::game) enum Admission {
    Startup,
    SceneWarm,
    JoinConfig,
    JoinFallback,
    RespawnRoute,
    PortalLink,
    Teleport,
    CarrierRecovery,
    CloneArgument,
    ExecuteIn,
    GameTestSetup,
    Harness,
}

/// Evidence of command text that arrived this turn; only the dimension argument parser and `execute in` build it.
pub(in crate::game) struct CommandText<'a>(&'a str);
/// Evidence of harness text; built only by the harness reader.
pub(in crate::game) struct HarnessText<'a>(&'a str);
/// Evidence of a test definition; built only by the test-definition loaders.
pub(in crate::game) struct TestDefinitionText<'a>(&'a str);
/// A dimension field decoded from disk this call, by the saved-position, carrier and respawn-config decoders.
pub(in crate::game) struct SavedLevelField<'a>(&'a str);

impl<'a> CommandText<'a> {
    pub(in crate::game) fn new(text: &'a str) -> Self {
        Self(text)
    }
}

impl<'a> HarnessText<'a> {
    pub(in crate::game) fn new(text: &'a str) -> Self {
        Self(text)
    }
}

impl<'a> TestDefinitionText<'a> {
    pub(in crate::game) fn new(text: &'a str) -> Self {
        Self(text)
    }
}

impl<'a> SavedLevelField<'a> {
    pub(in crate::game) fn decoded(text: &'a str) -> Self {
        Self(text)
    }
}

/// A dimension named by ingress text this turn. Not `Clone`.
pub(in crate::game) struct DimArg(Dim);
/// A dimension decoded from disk. Not `Clone`.
pub(in crate::game) struct SavedDim(Dim);

impl DimArg {
    pub(in crate::game) fn command(t: CommandText<'_>) -> Option<Self> {
        Dim::try_from_id(t.0).map(Self)
    }

    pub(in crate::game) fn harness(t: HarnessText<'_>) -> Option<Self> {
        Dim::try_from_id(t.0).map(Self)
    }

    pub(in crate::game) fn test_definition(t: TestDefinitionText<'_>) -> Option<Self> {
        Dim::try_from_id(t.0).map(Self)
    }
}

impl SavedDim {
    pub(in crate::game) fn decode(f: SavedLevelField<'_>) -> Option<Self> {
        Dim::try_from_id(f.0).map(Self)
    }
}

#[derive(Clone, Copy, Debug)]
pub(in crate::game) enum ArgumentUse {
    ExecuteIn,
    CloneArgument,
    Teleport,
    GameTestSetup,
    Harness,
}

#[derive(Clone, Copy, Debug)]
pub(in crate::game) enum SavedUse {
    JoinConfig,
    CarrierRecovery,
    RespawnRoute,
}

#[derive(Clone, Copy, Debug)]
pub(in crate::game) enum ConfigUse {
    Startup,
    SceneWarm,
}

#[derive(Clone, Copy, Debug)]
pub(in crate::game) enum PortalKind {
    NetherLink,
    EndEntry,
    EndExit,
}

/// A fresh level choice: minted at an ingress, consumed by `admit_level`. No `Clone`, no `From<Dim>`.
pub struct LevelChoice {
    dim: Dim,
    why: Admission,
}

impl LevelChoice {
    pub(in crate::game) fn argument(arg: DimArg, why: ArgumentUse) -> Self {
        let why = match why {
            ArgumentUse::ExecuteIn => Admission::ExecuteIn,
            ArgumentUse::CloneArgument => Admission::CloneArgument,
            ArgumentUse::Teleport => Admission::Teleport,
            ArgumentUse::GameTestSetup => Admission::GameTestSetup,
            ArgumentUse::Harness => Admission::Harness,
        };
        Self { dim: arg.0, why }
    }

    pub(in crate::game) fn saved(saved: SavedDim, why: SavedUse) -> Self {
        let why = match why {
            SavedUse::JoinConfig => Admission::JoinConfig,
            SavedUse::CarrierRecovery => Admission::CarrierRecovery,
            SavedUse::RespawnRoute => Admission::RespawnRoute,
        };
        Self { dim: saved.0, why }
    }

    /// The target is the portal rule applied to a validated live source; it is never passed in.
    pub(in crate::game) fn portal_link(source: &LiveLevel, kind: PortalKind) -> Option<Self> {
        let from = source.key().dim;
        let dim = match kind {
            PortalKind::NetherLink if from == Dim::Nether => Dim::Overworld,
            PortalKind::NetherLink => Dim::Nether,
            PortalKind::EndEntry if from != Dim::End => Dim::End,
            PortalKind::EndExit if from == Dim::End => Dim::Overworld,
            PortalKind::EndEntry | PortalKind::EndExit => return None,
        };
        Some(Self {
            dim,
            why: Admission::PortalLink,
        })
    }

    pub(in crate::game) fn configured(
        levels: &[Dim],
        index: usize,
        why: ConfigUse,
    ) -> Option<Self> {
        let why = match why {
            ConfigUse::Startup => Admission::Startup,
            ConfigUse::SceneWarm => Admission::SceneWarm,
        };
        levels.get(index).map(|&dim| Self { dim, why })
    }

    /// PlayerList.placeNewPlayer: a saved level the server cannot provide places the player in the Overworld.
    pub(in crate::game) fn join_fallback() -> Self {
        Self {
            dim: Dim::Overworld,
            why: Admission::JoinFallback,
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn fixture(dim: Dim) -> Self {
        Self {
            dim,
            why: Admission::Startup,
        }
    }

    pub(in crate::game) fn dim(&self) -> Dim {
        self.dim
    }

    pub(in crate::game) fn why(&self) -> Admission {
        self.why
    }
}

/// A validated mod handle: same world epoch, a live slot for its dimension, the same runtime generation.
pub(in crate::game) struct LiveLevel {
    id: LevelId,
    raw: mod_api::LevelRef,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::game) enum LevelRefRefusal {
    OtherWorld,
    Stale,
    NotLoaded,
    Unknown,
    ClientRole,
}

impl LiveLevel {
    pub(in crate::game) fn id(&self) -> LevelId {
        self.id
    }

    pub(in crate::game) fn key(&self) -> LevelKey {
        self.id.key
    }

    pub(in crate::game) fn raw(&self) -> mod_api::LevelRef {
        self.raw
    }
}

impl ServerGame<'_> {
    /// Validates a mod handle against the open world without opening anything.
    pub(in crate::game) fn live_level(
        &self,
        lp: &ServerTurn,
        level: mod_api::LevelRef,
    ) -> Result<LiveLevel, LevelRefRefusal> {
        if !self.common.is_logical_server() {
            return Err(LevelRefRefusal::ClientRole);
        }
        if self.common.native_lifecycle.epoch() != Some(level.epoch()) {
            return Err(LevelRefRefusal::OtherWorld);
        }
        let dim = mod_api::__private::dimension_id(level.dimension())
            .and_then(Dim::try_from_id)
            .ok_or(LevelRefRefusal::Unknown)?;
        let id = LevelId::loaded(lp, self, dim).ok_or(LevelRefRefusal::NotLoaded)?;
        if self.server.levels.0.runtime.generation_of_dim(dim) != level.generation() {
            return Err(LevelRefRefusal::Stale);
        }
        Ok(LiveLevel { id, raw: level })
    }
}

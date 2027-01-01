//! The `can_sustain_plant` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// `IBlockExtension.canSustainPlant` for the soil `ground` at `ground_pos` and the plant
    /// `state` on its `facing` side, asked before the plant's own rule wherever NeoForge asks
    /// it. `facing` is the soil's face the plant is on: `Up` for a plant standing on it, the
    /// side of the log for a cocoa pod and `Down` for a hanging mangrove propagule. In survival
    /// the plant is at `ground_pos` moved one block towards `facing`; elsewhere it may not be, as
    /// NeoForge passes: a chorus plant's shape update asks about the block below the plant with
    /// the position under that block, a crop's growth speed asks about the off-centre blocks
    /// around the one under it, and a chorus flower asks about the block under its stalk.
    /// Plants with vegetation rules ask it before their `may_place_on`, stems among them; sugar
    /// cane, cactus, bamboo and its sapling, chorus plants and flowers, cocoa, crops, mushrooms,
    /// big dripleaves and hanging mangrove propagules ask it in their own survival rule, before
    /// vanilla's tag, water or light checks. A lit crop whose soil answered `None`, and any lit
    /// lower pitcher crop, ask it again from their inherited vegetation rule, where the second
    /// answer decides. A mushroom asks it before its light override tag, but the
    /// tag wins. Sea pickles, a stem's support for its fruit, big dripleaf stems and growing
    /// plants such as kelp and vines don't ask it, as in NeoForge.
    /// In survival, `Some(true)` lets the plant stand there, `Some(false)` refuses it (a planted
    /// one pops off when its ground changes to this block), and left `None` the plant's own
    /// rule answers, as vanilla's does. A pitcher crop's lower half in low light stays only on a
    /// soil that answers `Some(true)`.
    /// Outside survival it is asked when bamboo is placed (either answer replaces the tag), when
    /// a chorus flower grows (for the block under it and under its stalk; either answer replaces
    /// the tag), for a chorus plant's `down` connection (on a shape update either answer
    /// decides; when the plant is placed or grown only `Some(true)` adds the connection), and by
    /// a crop's growth speed for each of the 9 blocks under and around it (either answer
    /// replaces `#minecraft:grows_crops`; once each per crop, stem or pitcher random tick, on
    /// the server). Answer only for your own soil. The level is read-only.
    /// Runs on every shape update of a plant over a part's block: keep it short.
    /// Asked on both sides, as vanilla asks it: a client asks it from its placement prediction
    /// and its own shape updates, with its loaded copy of the level (match `LevelSide`). Reads a
    /// client can't answer, tag tests among them, are `None` there, and
    /// `BlockEntityPartState::state_in` gives its default: never answer from those as if they
    /// were the server's. Answer `None` on a client where only a server can decide: the
    /// template's rule then predicts, and the server still decides.
    /// World generation asks it too on worker threads, before the block's own rule: the level is
    /// the generating region, without light, weather or item tags; outside it reads are `None`.
    /// Version 3 adds `facing`; version 2 is catalog metadata for the `LevelSide` signature.
    /// A disabled owner's subscribed soil rule supports plants of this type already beside or
    /// above it or settling there, but does not authorize a new planting; outside survival
    /// (placement, growth and connections) it leaves the vanilla rule.
    #[hook(
        receiver = "read",
        dispatch = "flat",
        side = "both",
        version = 3,
        contract = "replace",
        out = "sustains",
        scope = "block",
        inert = "signal",
        key = "ground",
        target = "sunrise_gameplay_common::game::native_hooks::can_sustain_plant::LevelView<'_>::native_can_sustain_plant",
        neoforge = "IBlockExtension.canSustainPlant"
    )]
    fn can_sustain_plant(
        dimension: LevelDimension,
        state: BlockState,
        ground: BlockState,
        ground_pos: BlockPos,
        facing: Direction,
        sustains: &mut Option<bool>,
        #[engine] inert: &mut bool,
    );
}

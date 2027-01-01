//! The cross-line proof fixture: one native part and a little content, made for one game line.
//! `README.md` says how the tests use it; this crate names no line.
//!
//! It is a proof fixture, not a mod to copy: after the game has loaded its content it reports what it
//! found and ends the run, as the daily's other native fixtures do.
use mod_api::{
    BlockPart, Flow, Hooks, Identifier, RandomTickEvent, Registrar, RegistrationContext,
    ReloadContext, TagsUpdatedEvent,
};

/// The block of `data/cross_line_proof/sunrise/block/ticker.json`, which the part is attached to.
const TICKER: &str = "cross_line_proof:ticker";
/// The item of `data/cross_line_proof/sunrise/item/token.json`.
const TOKEN: &str = "cross_line_proof:token";
/// The recipe of `data/cross_line_proof/recipe/token.json`, which crafts [`TOKEN`].
const RECIPE: &str = "cross_line_proof:token";

/// The native part: the block's random tick.
struct Ticker;

#[mod_api::sunrise_part]
impl BlockPart for Ticker {
    fn random_tick(
        &self,
        _: &mut dyn mod_api::LevelWriteHost,
        event: &mut RandomTickEvent,
    ) -> Flow {
        println!("{}", tick_line(event.pos.x, event.pos.y, event.pos.z));
        Flow::Continue
    }
}

#[derive(Default)]
struct Mod;

#[mod_api::sunrise_mod]
impl Hooks for Mod {
    /// Attach the part to the block the mod's content declares. A game that lacks the block refuses
    /// the start, naming this mod.
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        let ticker = r.block_key(TICKER);
        r.block_part(ticker, Ticker);
        println!("cross_line_proof part attached to {TICKER}");
    }

    /// Content and recipes are resolved by now: report what this mod's content became in the game.
    fn tags_updated(&self, context: &dyn ReloadContext, _: &mut TagsUpdatedEvent) {
        let token = context
            .item_key(&Identifier::parse(TOKEN).expect("a valid item id"))
            .is_some();
        let recipe = context
            .recipes_of_type("minecraft:crafting")
            .iter()
            .any(|recipe| recipe.id == RECIPE);
        println!("cross_line_proof content item={token} recipe={recipe}");
        // Flush stdout/stderr and give any async log writer a beat before exiting.
        let _ = std::io::Write::flush(&mut std::io::stdout());
        let _ = std::io::Write::flush(&mut std::io::stderr());
        std::thread::sleep(std::time::Duration::from_millis(100));
        std::process::exit(0);
    }
}

fn tick_line(x: i32, y: i32, z: i32) -> String {
    format!("cross_line_proof random_tick {x} {y} {z}")
}

// `cargo test` runs this without the game: keep the logic a hook uses in plain functions.
#[cfg(test)]
mod tests {
    #[test]
    fn the_tick_line_names_the_position() {
        assert_eq!(
            super::tick_line(1, -2, 3),
            "cross_line_proof random_tick 1 -2 3"
        );
    }
}

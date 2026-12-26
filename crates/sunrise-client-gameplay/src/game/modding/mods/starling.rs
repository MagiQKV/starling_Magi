//! Starling's part of the Mods page and of the content build, out of Sunrise's mod_client.rs: what
//! Starling adds there lives here, so a sync with Sunrise meets only the `mod` line.

use crate::game::ClientGame;
#[allow(unused_imports)]
use sunrise_mod_package::mod_list;

impl ClientGame<'_> {
    /// Lists the installed mods on the Mods page (Sunrise's `ModGameExt1::start_mods`), and on a
    /// phone the native mods the game doesn't have yet with Compile (`native_builds.rs`); the old
    /// Native mods row is gone, the page's top says which game runs. An inherent method, so every
    /// client caller of `start_mods` (the loading window, an import, the catalog) gets it.
    pub(in crate::game) fn start_mods(&mut self) {
        <Self as sunrise_gameplay_common::game::mods::ModGameExt1<'_>>::start_mods(self);
        #[cfg(target_os = "android")]
        {
            self.list_native_builds_row();
            self.offer_compile();
        }
    }

    /// The Mods page opened: native mods copied into the folder since the game started (the Files
    /// app, a computer) get their rows, as the catalog's do. Only a phone compiles them.
    #[cfg(target_os = "android")]
    pub(in crate::game) fn list_copied_native_mods(&mut self) {
        self.list_new_native_mods();
    }
    #[cfg(not(target_os = "android"))]
    pub(in crate::game) fn list_copied_native_mods(&mut self) {}

    /// Installed mod `i` was turned on or off on the Mods page: a native one changes which build
    /// the next start runs (`native_builds.rs`). Only a phone has builds.
    #[cfg(target_os = "android")]
    pub(in crate::game) fn mod_toggled(&mut self, i: usize) {
        self.native_mod_toggled(i);
    }
    #[cfg(not(target_os = "android"))]
    pub(in crate::game) fn mod_toggled(&mut self, _i: usize) {}

    /// A button of the Mods page's game with native mods (`native_builds.rs`).
    #[cfg(target_os = "android")]
    pub(in crate::game) fn native_game_button(&mut self, act: mod_list::NativeGameAct) {
        self.native_game_act(act);
    }
    #[cfg(not(target_os = "android"))]
    pub(in crate::game) fn native_game_button(&mut self, _act: mod_list::NativeGameAct) {}

    /// A native mod the catalog just put in the folder: its row on the Mods page, with Compile.
    #[cfg(target_os = "android")]
    pub(in crate::game) fn list_new_native_mods(&mut self) {
        let native_dir = sunrise_gameplay_common::game::game_dir().join(mod_list::NATIVE_DIR);
        let unbuilt = sunrise_gameplay_common::game::mods::not_built(
            &native_dir,
            self.common.mods.native.built(),
            &self.client.settings.mods,
        );
        self.client.settings.mods.installed.extend(unbuilt);
        self.offer_compile();
    }
}

/// The content build's end on a client (`content_root`): the mods adding blocks or items this
/// process loaded, which a world's own set is compared with, and every content mod it loaded (one
/// adding nothing is no world's content: world_content.rs `world_default`). The loading screen's
/// note about the build is done.
pub(super) fn content_built(
    mods: &[sunrise_sim::mod_content::ContentMod],
    note: Option<&(dyn Fn(Option<String>) + Send + Sync)>,
) {
    crate::game::client_side::world_content::set_running(
        (mods.iter())
            .filter(|m| !m.content.blocks.is_empty() || !m.content.items.is_empty())
            .map(|m| m.id.clone())
            .collect(),
    );
    crate::game::client_side::world_content::set_loaded(
        mods.iter().map(|m| m.id.clone()).collect(),
    );
    if let Some(note) = note {
        note(None);
    }
}

// No build says how far it is yet: the loading screen's note only clears (`note(None)`).
#[allow(dead_code)]
/// What the content build tells a loading screen while it works.
pub(in crate::game) enum ContentNote<'a> {
    /// A mod's assets coming from Modrinth: its name, and the bytes so far and in all.
    Fetching {
        name: &'a str,
        done: u64,
        total: u64,
    },
    /// The mods' root being built: their ids.
    Building(&'a str),
}

impl ContentNote<'_> {
    #[allow(dead_code)]
    /// The loading screen's line for it.
    pub(in crate::game) fn text(&self) -> String {
        let mb = |bytes: u64| bytes as f64 / 1_000_000.0;
        match self {
            ContentNote::Fetching { name, done, total } => format!(
                "Downloading {name}'s textures and models from Modrinth: {:.1} of {:.1} MB",
                mb(*done),
                mb(*total)
            ),
            ContentNote::Building(names) => {
                format!("Preparing mods: {names} (the first time takes a minute)")
            }
        }
    }
}

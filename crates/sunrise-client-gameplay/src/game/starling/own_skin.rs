//! The player's own name and skin from Options > Skin Customization (sunrise_client::own_skin):
//! the name kept for the next world or server, and the chosen PNG of `skins/` put in one of the
//! atlas's skin slots, where the local player's model (first and third person, the inventory's)
//! and the player list's head take it in place of the profile's skin (`update_remote_skins`).
//! Each profile (Microsoft, Ely.by, offline) wears its own choice; a Microsoft account can upload
//! it to its profile and an Ely.by account changes its own on ely.by, as in Horizon Android's
//! wardrobe.
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    mpsc::{Receiver, channel},
};
use std::time::{Duration, Instant};
use sunrise_client::{
    hud::HudBatch,
    mobs::{Mob, MobType},
    mobs_render::{ClientMobData, ClientMobModels, ClientMobRender, EntityModelDocument},
    offline_name,
    options_ui::Page,
    own_skin::{self, SkinChoice},
    text::Text,
    title::Mode,
    ui,
};

#[cfg(target_os = "android")]
#[path = "own_skin/wardrobe.rs"]
mod wardrobe;

/// The own skin's name in the atlas: one skin slot, written again when the skin changes.
const LOCATION: &str = "sunrise/own_skin";

/// How far the title screen's player is turned toward the menu, in degrees, as Bedrock's stands.
const TITLE_TURN: f32 = 25.0;
/// Degrees the title screen's player turns per GUI pixel dragged.
const TITLE_TURN_PER_PIXEL: f32 = 2.0;

/// The chosen skin and its image, read on first use.
#[derive(Default)]
pub(in crate::game) struct OwnSkin {
    #[cfg(target_os = "android")]
    wardrobe: wardrobe::Wardrobe,
    loaded: bool,
    choice: SkinChoice,
    /// The chosen skin's 64x64 RGBA; None for the default one.
    image: Option<Vec<u8>>,
    /// Whether the slot holds `image` as it is now.
    uploaded: bool,
    /// The title screen's player, its skin and name looked at every frame.
    title: Option<TitlePlayer>,
    /// Before the world's resources: the player's type and model read on a thread of its own,
    /// and the tables its model is drawn with (the model alone, no animations).
    title_model: Option<Receiver<Option<(Arc<MobType>, ClientMobModels)>>>,
    title_data: Option<(ClientMobModels, ClientMobData)>,
    /// When the title screen first had its player to show (a skin to come is waited for a while),
    /// and whether it shows now (its drag and button answer only then).
    title_since: Option<Instant>,
    title_visible: bool,
    /// How far a drag turned it, and the drag going on: where it began and the turn then.
    title_turn: f32,
    title_drag: Option<(f32, f32)>,
    /// Ely.by's skins by name, kept in `assets/skins/elyby.json` once read, and whether Skin
    /// Customization has them on (read on first use).
    elyby: sunrise_client::elyby::Lookup,
    elyby_kept: bool,
    elyby_on: Option<bool>,
    /// The name worlds open with, read again every few seconds.
    worlds_name: Option<(String, Instant)>,
    /// The profile whose own choice is on (`accounts::player_key`): another one playing puts its
    /// own on.
    profile: Option<String>,
}

/// The title screen's player: the model wearing the own skin, and the name worlds open with.
pub(in crate::game) struct TitlePlayer {
    mob: Mob,
    name: String,
}

/// What the player wears where no server gives a skin (`worn`).
enum Worn {
    Skin(String, bool),
    Default,
    /// Ely.by's answer or its skin's download, still to come.
    Waiting,
}

/// How long the title screen waits for a skin to come before it shows the default one.
const SKIN_WAIT: Duration = Duration::from_secs(3);

/// Where the title screen's player stands (GUI pixels).
struct TitleLayout {
    /// The model's box: the feet at its bottom, the hat inside it however it is turned.
    model: [f32; 4],
    /// GUI pixels a block.
    size: f32,
    /// Its Customize... button: x, y, width.
    button: [f32; 3],
}

const BUTTON_WIDTH: f32 = 90.0;

/// The title screen's player right of the menu's buttons (title.rs, Mode::Main: 200 wide in the
/// middle), a third of the screen tall and standing about where the scene's ground is, as
/// Bedrock's; its button under the feet. None where the screen leaves it too little room.
fn title_layout_in(w: f32, h: f32) -> Option<TitleLayout> {
    let (w, h) = (w.ceil(), h.ceil());
    let left = (w / 2.0).floor() + 100.0;
    let room = w - left;
    if room < BUTTON_WIDTH + 8.0 {
        return None;
    }
    let size = (h * 0.19).min(room / 1.6).min(72.0).floor();
    let mid = ((left + w) / 2.0).floor();
    let feet = (h * 0.74).floor();
    Some(TitleLayout {
        // `mob_preview` stands the feet 0.96 blocks under the box's middle.
        model: [
            mid - 0.7 * size,
            feet - 2.0 * size,
            mid + 0.7 * size,
            feet + 0.1 * size,
        ],
        size,
        button: [mid - BUTTON_WIDTH / 2.0, feet + 6.0, BUTTON_WIDTH],
    })
}

impl crate::game::ClientGame<'_> {
    /// Where sunrise-player.txt is: beside options.txt.
    fn player_dir() -> PathBuf {
        Self::options_path()
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default()
    }

    /// `skins/` beside options.txt.
    pub(in crate::game) fn skins_dir() -> PathBuf {
        Self::options_path().with_file_name(own_skin::DIR)
    }

    /// Wear `choice`: its image read now; why not, for a file that is no skin (the default skin
    /// shows then).
    fn put_on_skin(&mut self, choice: SkinChoice) -> Result<(), String> {
        let image = choice
            .file
            .as_deref()
            .map(|file| own_skin::load(&Self::skins_dir(), file))
            .transpose()?;
        let skin = &mut self.client.own_skin;
        skin.loaded = true;
        skin.image = image;
        skin.uploaded = false;
        skin.choice = choice;
        Ok(())
    }

    /// The local player's own skin in the atlas, and whether its model is slim; None for the
    /// profile's skin (the account's, else the default one).
    pub(in crate::game) fn own_skin_sprite(&mut self) -> Option<(String, bool)> {
        self.follow_skin_profile();
        if !self.client.own_skin.loaded
            && let Err(e) = self.put_on_profile_skin()
        {
            log::warn!("Sunrise: own skin: {e}");
        }
        // None for the default skin.
        self.client.own_skin.image.as_ref()?;
        // In its slot, marked shown; else (changed, evicted, or the atlas made again with the
        // packs) written there again.
        if !self.client.own_skin.uploaded
            || !self.client.gui.atlas.sprites.contains_key(LOCATION)
            || !self.show_skin(LOCATION)
        {
            let rgba = self.client.own_skin.image.clone()?;
            self.store_skin(LOCATION.to_owned(), rgba);
            self.client.own_skin.uploaded = true;
        }
        Some((LOCATION.to_owned(), self.client.own_skin.choice.slim))
    }

    /// Skin Customization's name: kept for the next world or server.
    pub(in crate::game) fn keep_player_name(&mut self, name: &str) {
        if let Err(e) = offline_name::choose(&Self::player_dir(), name) {
            log::warn!("Sunrise: {e}");
            self.client.chat_ui.options.skin_warning(e);
        }
        self.client.own_skin.worlds_name = None;
        self.client.own_skin.title = None;
    }

    /// Skin Customization's Ely.by Skins: kept, and the skins shown again.
    pub(in crate::game) fn keep_elyby(&mut self, on: bool) {
        if let Err(e) = sunrise_client::elyby::set_enabled(&Self::player_dir(), on) {
            log::warn!("Sunrise: could not keep Ely.by Skins: {e}");
        }
        self.client.own_skin.elyby_on = Some(on);
        self.client.own_skin.title = None;
    }

    fn elyby_enabled(&mut self) -> bool {
        if !self.client.own_skin.elyby_kept {
            self.client.own_skin.elyby_kept = true;
            let file = Self::player_dir().join("assets/skins/elyby.json");
            self.client.own_skin.elyby.keep_in(file);
        }
        *self
            .client
            .own_skin
            .elyby_on
            .get_or_insert_with(|| sunrise_client::elyby::enabled(&Self::player_dir()))
    }

    /// `name`'s skin on Ely.by, where Skin Customization has Ely.by Skins on and it answered.
    pub(in crate::game) fn elyby_textures(
        &mut self,
        name: &str,
    ) -> Option<sunrise_client::skins::Textures> {
        if !self.elyby_enabled() {
            return None;
        }
        self.client.own_skin.elyby.textures(name)
    }

    /// The playing Ely.by account's own skin: the one Ely.by named with the account, else its
    /// name's once Ely.by answered. Ely.by is where that account keeps it, whether or not Skin
    /// Customization looks other names up there. None for another account or none.
    pub(in crate::game) fn own_elyby_textures(
        &mut self,
    ) -> Option<sunrise_client::skins::Textures> {
        let session = sunrise_client::auth::current();
        if session.as_ref().is_some_and(|a| !a.is_ely()) {
            return None;
        }
        if let Some(textures) = Self::ely_account_textures() {
            return Some(textures);
        }
        let account = session?;
        // Its answers are kept in the same file.
        self.elyby_enabled();
        self.client.own_skin.elyby.textures(&account.name)
    }

    /// The playing Ely.by account's own skin as Ely.by named it at its sign-in or last renewal
    /// (`accounts::ely_skin`): there at once, with no lookup by name, no session yet and whether
    /// or not Ely.by Skins is on. None for another profile.
    fn ely_account_textures() -> Option<sunrise_client::skins::Textures> {
        let (url, slim) = sunrise_client::accounts::ely_skin()?;
        Some(sunrise_client::skins::Textures {
            skin: Some(url),
            slim,
            ..Default::default()
        })
    }

    /// The name worlds open with (`offline_name::for_worlds`), read at most every few seconds.
    fn worlds_name(&mut self) -> String {
        if let Some(name) = sunrise_client::accounts::player_name() {
            return name;
        }
        if let Some((name, read)) = &self.client.own_skin.worlds_name
            && read.elapsed() < Duration::from_secs(5)
        {
            return name.clone();
        }
        let name = offline_name::for_worlds(&Self::player_dir());
        self.client.own_skin.worlds_name = Some((name.clone(), Instant::now()));
        name
    }

    /// The skin the player wears where no server gives one (the title screen, the wardrobe): the
    /// file Skin Customization chose for the playing profile, else a Microsoft account's own, else,
    /// playing offline or as Ely.by, the one the name worlds open with has on Ely.by; telling a skin
    /// still to come from the default one. A world, single player too since Sunrise plays it
    /// through its own server, gets the player's skin in `update_remote_skins`.
    fn own_worn(&mut self) -> Worn {
        if let Some((skin, slim)) = self.own_skin_sprite() {
            return Worn::Skin(skin, slim);
        }
        // A Microsoft account's skin comes from its profile (remote.rs, `own_profile`; here the
        // one the accounts keep). An Ely.by account's is the one Ely.by named at its sign-in or
        // last renewal, else looked up on Ely.by by its name like an offline one's.
        let ely = match sunrise_client::auth::current() {
            Some(account) if !account.is_ely() => return self.account_worn(),
            Some(_) => true,
            None => false,
        };
        let textures = if let Some(textures) = Self::ely_account_textures() {
            textures
        } else {
            if !self.elyby_enabled() && !ely {
                return Worn::Default;
            }
            let name = self.worlds_name();
            let Some(textures) = self.client.own_skin.elyby.textures(&name) else {
                return if self.client.own_skin.elyby.waiting(&name) {
                    Worn::Waiting
                } else {
                    Worn::Default
                };
            };
            textures
        };
        self.worn_textures(&textures)
    }

    /// A Microsoft account's own skin as its profile last had it (`accounts::player_skin`, read
    /// again after an upload), where no file of the skins folder is chosen.
    fn account_worn(&mut self) -> Worn {
        let Some((url, slim)) = sunrise_client::accounts::player_skin() else {
            return Worn::Default;
        };
        let textures = sunrise_client::skins::Textures {
            skin: Some(url),
            slim,
            ..Default::default()
        };
        self.worn_textures(&textures)
    }

    /// `textures`' skin, once downloaded and in its atlas slot.
    fn worn_textures(&mut self, textures: &sunrise_client::skins::Textures) -> Worn {
        use sunrise_client::skins::{Download, Kind};
        let Some(url) = textures.skin.clone() else {
            return Worn::Default;
        };
        match self
            .client
            .skin_downloads
            .0
            .borrow_mut()
            .state(Kind::Skin, &url)
        {
            Download::Pending => return Worn::Waiting,
            Download::Failed => return Worn::Default,
            Download::Ready => {}
        }
        let lookup = {
            let mut downloads = self.client.skin_downloads.0.borrow_mut();
            sunrise_client::skins::lookup(textures, false, |kind, url| downloads.state(kind, url))
        };
        // The title screen has nothing else to put a download in the atlas: without this the skin
        // only came once a world had stored it.
        self.store_ready_skins();
        let location = match lookup {
            sunrise_client::skins::SkinLookup::Ready(skin) => skin.custom_body.map(|(at, _)| at),
            _ => None,
        };
        let Some(location) = location else {
            return Worn::Default;
        };
        // In its atlas slot; if not, queued again (the slot went to another skin) for the next frame.
        if self.again_skin(&location) {
            Worn::Skin(location, textures.slim)
        } else {
            Worn::Waiting
        }
    }

    /// The skins downloaded since the last call, put in the atlas's skin slots.
    pub(in crate::game) fn store_ready_skins(&mut self) {
        let ready: Vec<_> = self.client.skin_downloads.0.borrow_mut().take_ready();
        for (location, rgba) in ready {
            self.store_skin(location, rgba);
        }
    }

    /// Skin Customization's skin or model: kept and put on.
    pub(in crate::game) fn choose_own_skin(&mut self, choice: SkinChoice) {
        if let Err(error) = self.put_on_skin(choice.clone()) {
            log::warn!("Sunrise: own skin: {error}");
            self.client.chat_ui.options.refresh_skin_page();
            self.client.chat_ui.options.skin_warning(error);
            return;
        }
        if let Err(e) = self.keep_skin_choice(&choice) {
            log::warn!("Sunrise: could not keep the skin: {e}");
            self.client
                .chat_ui
                .options
                .skin_warning(format!("Could not keep the skin: {e}"));
        }
    }

    /// Skin Customization's Choose a File...: the system's picker, whose file comes through the
    /// import inbox (`own_skin_imported`).
    pub(in crate::game) fn pick_skin_file(&mut self) {
        #[cfg(target_os = "android")]
        self.pick_wardrobe_png(crate::ha_launcher::skins::library::Kind::Skin);
        #[cfg(not(target_os = "android"))]
        if !sunrise_client::platform::pick_file() {
            self.client
                .chat_ui
                .options
                .skin_warning("No file picker opened: put the skin in the skins folder".into());
        }
    }

    /// A skin the import inbox put in `skins/`: worn at once, the page showing it.
    pub(in crate::game) fn own_skin_imported(&mut self, path: &Path) {
        let Some(file) = path.file_name().and_then(|f| f.to_str()) else {
            return;
        };
        if !self.client.own_skin.loaded {
            let _ = self.put_on_profile_skin();
        }
        let choice = SkinChoice {
            file: Some(file.to_owned()),
            slim: self.client.own_skin.choice.slim,
        };
        if let Err(e) = self.keep_skin_choice(&choice) {
            log::warn!("Sunrise: could not keep the skin: {e}");
        }
        let worn = self.put_on_skin(choice);
        self.client.chat_ui.options.refresh_skin_page();
        if let Err(e) = worn {
            log::warn!("Sunrise: own skin: {e}");
            self.client.chat_ui.options.skin_warning(e);
        }
    }

    /// The playing profile's own choice (`SkinChoice::for_profile`), put on, the profile noted.
    fn put_on_profile_skin(&mut self) -> Result<(), String> {
        let key = sunrise_client::accounts::player_key();
        let choice = if cfg!(target_os = "android") {
            SkinChoice::for_game(&Self::player_dir(), key.as_deref())
        } else {
            SkinChoice::for_profile(&Self::player_dir(), key.as_deref())
        };
        self.client.own_skin.profile = key;
        if let Err(error) = self.put_on_skin(choice) {
            self.put_on_skin(SkinChoice::default())?;
            return Err(error);
        }
        Ok(())
    }

    /// Another profile plays than the one whose choice is on: its own goes on at the next look.
    fn follow_skin_profile(&mut self) {
        if self.client.own_skin.loaded
            && self.client.own_skin.profile != sunrise_client::accounts::player_key()
        {
            self.client.own_skin.loaded = false;
        }
    }

    /// Keep `choice` as the playing profile's own (beside the name, without profiles).
    fn keep_skin_choice(&mut self, choice: &SkinChoice) -> std::io::Result<()> {
        let key = sunrise_client::accounts::player_key();
        let kept = if cfg!(target_os = "android") {
            choice.save_for_game(&Self::player_dir(), key.as_deref())
        } else {
            choice.save_for_profile(&Self::player_dir(), key.as_deref())
        };
        self.client.own_skin.profile = key;
        kept
    }

    /// Skin Customization's account rows follow the playing profile and its upload.
    pub(in crate::game) fn show_skin_cloud(&mut self, lp: &mut crate::game::ClientTurn) {
        self.client.chat_ui.options.skin_cloud = sunrise_client::accounts::skin_cloud();
        #[cfg(target_os = "android")]
        self.show_wardrobe(lp);
        #[cfg(not(target_os = "android"))]
        let _ = lp;
    }

    /// Skin Customization's upload: the chosen skin, written anew, to the playing Microsoft
    /// account's profile (`accounts::upload_skin`), for every server to show.
    pub(in crate::game) fn upload_own_skin(&mut self, choice: SkinChoice) -> Result<(), String> {
        let key = sunrise_client::accounts::player_key().ok_or("starling.skin.error.signed_out")?;
        let file = choice.file.ok_or("starling.skin.upload_choose")?;
        let png = own_skin::upload_png(&Self::skins_dir(), &file)?;
        if !sunrise_client::accounts::upload_skin(key, png, choice.slim) {
            return Err("starling.skin.error.busy".into());
        }
        Ok(())
    }

    /// Skin Customization's ely.by button: the page where an Ely.by account changes its skin.
    pub(in crate::game) fn open_ely_skins(&mut self) {
        self.open_link(sunrise_client::accounts::ELY_SKINS);
    }

    /// Whether the title screen is on its main page, where its player stands.
    fn title_main(&self) -> bool {
        self.client
            .title
            .0
            .as_ref()
            .is_some_and(|t| matches!(t.mode, Mode::Main))
    }

    /// Where the title screen shows its player in a GUI `w` by `h`, once it is drawn there; None
    /// before, and on the title's other pages.
    fn title_layout(&self, w: f32, h: f32) -> Option<TitleLayout> {
        // The options and the credits opened over the title hide it without drawing it again, so
        // `title_visible` keeps the last frame's: under them, its place takes no finger or click.
        let hidden = matches!(
            self.client.screen,
            super::Screen::Options | super::Screen::Win
        );
        (self.title_main() && self.client.own_skin.title_visible && !hidden)
            .then(|| title_layout_in(w, h))
            .flatten()
    }

    /// The title screen's player's layout in the window as it is now.
    fn title_layout_now(&self) -> Option<TitleLayout> {
        let r = self.client.renderer.0.as_ref()?;
        let b = self.interface_batch([r.config.width, r.config.height]);
        self.title_layout(b.width, b.height)
    }

    /// Whether `(x, y)` (GUI pixels) is on the title screen's player, which a drag turns.
    pub(in crate::game) fn on_title_player(&self, (x, y): (f32, f32)) -> bool {
        self.title_layout_now().is_some_and(|l| {
            let [x0, y0, x1, y1] = l.model;
            x >= x0 && x < x1 && y >= y0 && y < y1
        })
    }

    /// Whether `cursor` is on the title screen's player or its Customize... button.
    pub(in crate::game) fn title_player_at(&self, cursor: (f32, f32)) -> bool {
        self.on_title_player(cursor)
            || self.title_layout_now().is_some_and(|l| {
                let [x, y, w] = l.button;
                ui::hovered(cursor, x, y, w, 20.0)
            })
    }

    /// A press on the title screen's player: Customize... opens Skin Customization, the player
    /// itself only turns while dragged (a tap there does nothing, so a drag never opens it).
    pub(in crate::game) fn press_title_player(&mut self, lp: &mut crate::game::ClientTurn) {
        if self.on_title_player(self.client.cursor) {
            self.client.own_skin.title_drag =
                Some((self.client.cursor.0, self.client.own_skin.title_turn));
        } else if self.title_player_at(self.client.cursor) {
            self.client.audio.0.play_button_click();
            self.open_options_at(lp, true, Page::Skin);
        }
    }

    /// The pointer moved: a drag on the title screen's player turns it, rightward to its left.
    pub(in crate::game) fn drag_title_player(&mut self) {
        if let Some((x, turn)) = self.client.own_skin.title_drag {
            self.client.own_skin.title_turn =
                turn - (self.client.cursor.0 - x) * TITLE_TURN_PER_PIXEL;
        }
    }

    /// The pointer let go: the drag ends where it turned the player.
    pub(in crate::game) fn release_title_player(&mut self) {
        self.client.own_skin.title_drag = None;
    }

    /// The title screen's player beside the menu, as Bedrock's: turned toward it and turning
    /// under a drag, the arms swaying as a still player's do, the name worlds open with over
    /// the head, and the button that changes skin and name under the feet.
    pub(in crate::game) fn draw_title_player(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        batch: &mut HudBatch,
    ) {
        self.client.own_skin.title_visible = false;
        if !self.title_main() {
            return;
        }
        if self.client.own_skin.title.is_none() {
            self.read_title_player();
        }
        if self.client.own_skin.title.is_none() {
            return;
        }
        // The skin and the name every frame (both kept, cheap to ask): a skin waiting for its
        // atlas slot or its download shows the first frame it has one, and the default one only
        // when it takes long (the first time a name is asked of Ely.by).
        let worn = self.own_worn();
        let since = *self
            .client
            .own_skin
            .title_since
            .get_or_insert_with(Instant::now);
        if matches!(worn, Worn::Waiting) && since.elapsed() < SKIN_WAIT {
            return;
        }
        let name = self.worlds_name();
        let Some(player) = self.client.own_skin.title.as_mut() else {
            return;
        };
        (player.mob.skin, player.mob.slim) = match worn {
            Worn::Skin(skin, slim) => (Some(skin), slim),
            Worn::Default | Worn::Waiting => (None, false),
        };
        player.name = name;
        self.client.own_skin.title_visible = true;
        let Some(layout) = self.title_layout(batch.width, batch.height) else {
            return;
        };
        let Some(player) = &self.client.own_skin.title else {
            return;
        };
        #[cfg_attr(not(target_os = "android"), allow(unused_mut))]
        let mut mob = player.mob.clone();
        #[cfg(target_os = "android")]
        self.dress_wardrobe_preview(&mut mob);
        // The world's mob tables once they loaded, else the title's own (only the model is drawn).
        let Some(data) = self.title_mob_tables() else {
            return;
        };
        let Some(player) = &self.client.own_skin.title else {
            return;
        };
        let [x0, y0, x1, _] = layout.model;
        let mid = (x0 + x1) / 2.0;
        // AnimationUtils.bobModelPart reads the age (the body's ticks below); the head looks a little around, slowly.
        let seconds = self.client.started.elapsed().as_secs_f32();
        let centre = (
            mid - 8.0 * (seconds * 0.45).sin(),
            (y0 + layout.model[3]) / 2.0,
        );
        let turn = TITLE_TURN + self.client.own_skin.title_turn;
        let (rect, size) = (layout.model, layout.size);
        let synced = sunrise_sim::mobs::MobSyncedWork::for_mob(&mob, None);
        let mut body = super::perspective::PreviewBody::standing(&mob, synced.read());
        body.base.tick_count = (seconds * 20.0) as u32;
        self.mob_preview(
            lp,
            &mob,
            body,
            Some(&data),
            batch,
            rect,
            size,
            0.0625,
            centre,
            turn,
        );
        let atlas = &self.client.gui.atlas;
        let name_x = (mid - HudBatch::text_width(atlas, &player.name) / 2.0).floor();
        batch.text(atlas, &player.name, name_x, y0 - 8.0, u32::MAX, true);
        let [bx, by, bw] = layout.button;
        let hover = ui::hovered(self.client.cursor, bx, by, bw, 20.0);
        let label = Text::translate("starling.skin.customize", &[]);
        ui::button(batch, atlas, bx, by, bw, 20.0, &label, true, hover);
    }

    /// The title screen's player's model (its skin and name come every frame): the world's
    /// player type once its resources loaded, else one read beside the menu, on a thread of its
    /// own (the entity models' file is large), with mob data of the blocks alone to draw it.
    fn read_title_player(&mut self) {
        let kind = if let Some(res) = self.client.client_res.get() {
            res.player_type().clone()
        } else if let Some(receive) = &self.client.own_skin.title_model {
            match receive.try_recv() {
                Ok(Some((kind, models))) => {
                    self.client.own_skin.title_data = Some((models, ClientMobData::default()));
                    Some(kind)
                }
                _ => None,
            }
        } else {
            let (send, receive) = channel();
            let root = self.options.resources.clone();
            let read = std::thread::Builder::new()
                .name("title player".into())
                .spawn(move || {
                    let _ = send.send(title_player_model(&root));
                });
            if let Err(e) = read {
                log::warn!("Sunrise: the title screen's player: {e}");
            }
            self.client.own_skin.title_model = Some(receive);
            None
        };
        let Some(kind) = kind else {
            return;
        };
        self.client.own_skin.title_model = None;
        self.client.own_skin.title = Some(TitlePlayer {
            mob: Mob::new(kind, 0.0),
            name: String::new(),
        });
    }

    /// The tables the title screen's player (and the wardrobe's) is drawn from: the world's once
    /// its client resources are in, else the title's own model read beside the menu.
    pub(in crate::game) fn title_mob_tables(&self) -> Option<ClientMobRender<'_>> {
        if let Some(res) = self.client.client_res.get() {
            return Some(ClientMobRender {
                models: res.client_mob_models(),
                data: res.client_mob_data(),
            });
        }
        let (models, data) = self.client.own_skin.title_data.as_ref()?;
        Some(ClientMobRender { models, data })
    }
}

/// The player's type and model, read beside the menu before the world's resources (the entity
/// models' file is large): only the player's visuals, as `ClientMobModels` would hold them.
fn title_player_model(root: &Path) -> Option<(Arc<MobType>, ClientMobModels)> {
    let document = EntityModelDocument::load(root).ok()?;
    let kind = super::perspective::player_type_with_document(root, &document)?;
    let visuals = ClientMobModels::player_visuals(&document)?;
    let models = ClientMobModels {
        types: [("minecraft:player".to_owned(), visuals)].into(),
    };
    Some((kind, models))
}

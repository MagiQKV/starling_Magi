//! Client mods' own sounds (`play_local_sound`) and their `SoundRef` handles: what each is
//! doing, stopping, fading, moving and re-pitching it, and the sounds and devices the client has.
use crate::game::ClientGame;
use mod_api::__private::game::*;
use mod_api::{SoundPlay, SoundRef, SoundState};
use std::cell::{Cell, RefCell};
use sunrise_client::sound_engine::InstanceId;
use sunrise_core::identifier::Identifier;
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
use sunrise_level::fast_hash::FxHashMap;

/// `Channel.setSelfPosition` sends float coordinates to the mixer.
fn sound_position_readable(position: [f64; 3]) -> bool {
    position.into_iter().all(|axis| (axis as f32).is_finite())
}

/// What a mod asked of one of its sounds, applied at the next audio update.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Change {
    Stop,
    Fade { volume: f32, ticks: u32 },
    Move { position: [f64; 3] },
    Pitch { pitch: f32 },
}
impl Change {
    /// It ends the sound when applied: a stop or an immediate fade to a nonpositive volume.
    fn stops(self) -> bool {
        match self {
            Change::Stop => true,
            Change::Fade { volume, ticks } => ticks == 0 && volume <= 0.0,
            Change::Move { .. } | Change::Pitch { .. } => false,
        }
    }
}

/// Client mods' sounds: those asked for since the last audio update, the changes asked of
/// them, and each started one's engine instance by its handle.
pub struct ModSounds {
    /// The last handle given; handles are never reused.
    last: Cell<u64>,
    /// Sounds asked for (`play_local_sound`), with their handle and the ticks each
    /// waits, until the next audio update plays them (`apply_mod_sounds`).
    pub queued: RefCell<Vec<(u64, SoundPlay, u32)>>,
    /// Stops, fades, moves and pitch changes asked for since the last audio update, in order.
    changes: RefCell<Vec<(u64, Change)>>,
    /// Each started sound's engine instance, until the engine lets it go.
    started: FxHashMap<u64, InstanceId>, // LOOKUP
}
impl Default for ModSounds {
    fn default() -> Self {
        Self {
            last: Cell::new(0),
            queued: RefCell::default(),
            changes: RefCell::default(),
            started: FxHashMap::default(),
        }
    }
}
impl ModSounds {
    /// Queues `sound` to start at the next audio update, `after` ticks from then. `seed` is the variant seed drawn at the call
    /// (`ClientLevel.playLocalSound`'s `random.nextLong()`), stored on the queued copy so the
    /// play is cloned once.
    pub fn queue(&self, sound: &SoundPlay, seed: Option<i64>, after: u32) -> SoundRef {
        let id = self.last.get() + 1;
        self.last.set(id);
        let mut queued = sound.clone();
        if seed.is_some() {
            queued.seed = seed;
        }
        self.queued.borrow_mut().push((id, queued, after));
        sound_ref(id)
    }
    pub(in crate::game::client_side) fn pending_checkpoint(&self) -> (usize, usize) {
        (self.queued.borrow().len(), self.changes.borrow().len())
    }

    pub(in crate::game::client_side) fn discard_pending_since(
        &self,
        (plays, changes): (usize, usize),
    ) {
        self.queued.borrow_mut().truncate(plays);
        self.changes.borrow_mut().truncate(changes);
        // Do not rewind `last`: a mod might have retained a handle to a discarded play.
    }

    /// Forgets every mod sound: the queued plays, the changes asked of them and the started
    /// ones' instances, as a level change stops every sound. Their handles read `Stopped`;
    /// handles are still never reused.
    pub(in crate::game::client_side) fn clear(&mut self) {
        self.queued.get_mut().clear();
        self.changes.get_mut().clear();
        self.started.clear();
    }
}

impl ClientGame<'_> {
    /// Queues a client-local sound for the next audio update, with a delay in unpaused
    /// sound-engine ticks (`ClientLevel.playLocalSound`, `SoundEngine.playDelayed`).
    pub(in crate::game) fn play_local_sound(
        &self,
        sound: &SoundPlay,
        after: u32,
    ) -> Option<SoundRef> {
        if !self.common.native_window()
            || !sunrise_gameplay_common::game::native_hooks::sound_and_shader_helpers::sound_id(
                &sound.identifier,
            )
            || !sound_position_readable(sound.position)
            || !sound.volume.is_finite()
            || !sound.pitch.is_finite()
            || !sound.effects.valid()
        {
            return None;
        }
        // An unseeded positioned play draws its seed from `ClientLevel.random` at the call, as
        // `ClientLevel.playLocalSound` does. Without a client level there is no such stream (and
        // no vanilla `playLocalSound`), so the play stays unseeded, like a listener-relative one.
        let seed = sound.seed.or_else(|| {
            (!sound.relative && self.native_client_level().is_some())
                .then(|| self.next_client_level_random_long())
        });
        Some(self.client.mod_sounds.queue(sound, seed, after))
    }

    /// Plays the sounds client mods asked for since the last update, then applies their stops
    /// and fades, and forgets the instances the engine let go. A play ended before this update
    /// never reaches the engine. Called from the audio update
    /// (`tick_sound_engine`), before the engine's own tick.
    pub(in crate::game::client_side) fn apply_mod_sounds(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) {
        let stopped: Vec<u64> = self
            .client
            .mod_sounds
            .changes
            .get_mut()
            .iter()
            .filter(|(_, change)| change.stops())
            .map(|&(id, _)| id)
            .collect();
        let queued = std::mem::take(self.client.mod_sounds.queued.get_mut());
        for (id, sound, after) in queued {
            if stopped.contains(&id) {
                continue;
            }
            let instance = self.play_audio_mod_sound(lp, &sound, after);
            self.client.mod_sounds.started.insert(id, instance);
        }
        let sounds = &mut self.client.mod_sounds;
        for (id, change) in sounds.changes.get_mut().drain(..) {
            let Some(&instance) = sounds.started.get(&id) else {
                continue;
            };
            match change {
                Change::Stop => self.client.audio.0.stop_mod_sound(instance),
                Change::Fade { volume, ticks } => {
                    self.client.audio.0.fade_mod_sound(instance, volume, ticks)
                }
                Change::Move { position } => self.client.audio.0.move_mod_sound(instance, position),
                Change::Pitch { pitch } => self.client.audio.0.set_mod_sound_pitch(instance, pitch),
            }
            if change.stops() {
                sounds.started.remove(&id);
            }
        }
        let audio = &self.client.audio.0;
        sounds
            .started
            .retain(|_, instance| audio.mod_sound_state(*instance) != SoundState::Stopped);
    }
    /// For a client mod: where its sound is. A stop or a fade to 0 at once asked since the last
    /// audio update already reads `Stopped`. None on a server.
    pub(in crate::game) fn sound_state(&self, sound: SoundRef) -> Option<SoundState> {
        if !self.common.native_window() {
            return None;
        }
        let id = sound.fields().id;
        let sounds = &self.client.mod_sounds;
        if sounds
            .changes
            .borrow()
            .iter()
            .any(|&(changed, change)| changed == id && change.stops())
        {
            return Some(SoundState::Stopped);
        }
        if sounds
            .queued
            .borrow()
            .iter()
            .any(|(queued, ..)| *queued == id)
        {
            return Some(SoundState::Waiting);
        }
        Some(
            sounds
                .started
                .get(&id)
                .map_or(SoundState::Stopped, |&instance| {
                    self.client.audio.0.mod_sound_state(instance)
                }),
        )
    }
    /// For a client mod: stops its sound for good at the next audio update. A waiting sound
    /// never starts and a looping one never repeats. False, changing nothing, for a sound that
    /// is already over, and on a server.
    pub(in crate::game) fn sound_stop(&self, sound: SoundRef) -> bool {
        self.change_mod_sound(sound, Change::Stop)
    }
    /// Changes this sound's volume over `ticks` unpaused sound-engine ticks; a nonpositive
    /// target stops it at the end. The mixer computes playback gain from the current volume.
    pub(in crate::game) fn sound_fade(&self, sound: SoundRef, volume: f32, ticks: u32) -> bool {
        if !volume.is_finite() {
            return false;
        }
        self.change_mod_sound(sound, Change::Fade { volume, ticks })
    }
    /// Moves the same instance from the next audio update, with no world-border check.
    pub(in crate::game) fn sound_move_to(&self, sound: SoundRef, position: [f64; 3]) -> bool {
        if !sound_position_readable(position) {
            return false;
        }
        self.change_mod_sound(sound, Change::Move { position })
    }
    /// Changes the base pitch of the same instance; the sound engine computes the final pitch.
    pub(in crate::game) fn sound_set_pitch(&self, sound: SoundRef, pitch: f32) -> bool {
        if !pitch.is_finite() {
            return false;
        }
        self.change_mod_sound(sound, Change::Pitch { pitch })
    }
    fn change_mod_sound(&self, sound: SoundRef, change: Change) -> bool {
        match self.sound_state(sound) {
            Some(SoundState::Waiting | SoundState::Playing) => {
                let id = sound.fields().id;
                self.client
                    .mod_sounds
                    .changes
                    .borrow_mut()
                    .push((id, change));
                true
            }
            _ => false,
        }
    }
    /// For a client mod: every sound event the client's resources have
    /// (`SoundManager.getAvailableSounds`), sorted. It builds a new list each call: ask from
    /// setup or a settings screen, not every frame. Empty on a server.
    pub(in crate::game) fn sound_events(&self) -> Vec<Identifier> {
        if !self.common.native_window() {
            return Vec::new();
        }
        self.client
            .audio
            .0
            .event_names()
            .iter()
            .filter_map(|name| Identifier::parse(name).ok())
            .collect()
    }
    /// For a client mod: the output devices sound can play on, by name
    /// (`SoundEngine.getAvailableSoundDevices`). Listing them probes every device (tens of
    /// milliseconds on some systems): ask from a settings screen, not every frame. Empty on a
    /// server and where sound is off.
    pub(in crate::game) fn audio_devices(&self) -> Vec<String> {
        if !self.common.native_window() {
            return Vec::new();
        }
        sunrise_client::audio::output_devices()
    }
    /// For a client mod: the output device the options ask for (`Options.soundDevice`), empty
    /// for the system's default. The sound plays on the default when that one can't be opened.
    /// Changing it keeps every mod sound playing, with its handle. Empty on a server.
    pub(in crate::game) fn audio_device(&self) -> String {
        if !self.common.native_window() {
            return String::new();
        }
        self.client.audio.0.device().to_owned()
    }
}

#[cfg(test)]
mod tests {
    use mod_api::__private::game::{Fields, sound_ref};
    use mod_api::{
        ClientHost, Flow, Hooks, ModEntry, RenderGuiPreEvent, SoundPlay, SoundRef, SoundSource,
        SoundState,
    };
    use mod_platform::testing::with_mods;
    use std::sync::{Arc, Mutex};
    use sunrise_core::identifier::Identifier;

    fn client_at<'a, 'g>(
        game: &'a mut crate::game::ClientGame<'g>,
        lp: &'a mut crate::game::ClientTurn,
    ) -> crate::game::client_side::ClientAt<'a, 'g> {
        crate::game::client_side::ClientAt { g: game, lp }
    }

    /// From a screen hook's read-only host: queues sounds to stop, fade and keep waiting.
    struct Player(Arc<Mutex<Vec<SoundRef>>>);
    #[mod_api::__subscriptions]
    impl Hooks for Player {
        fn render_gui_pre(&self, host: &dyn ClientHost, _: &mut RenderGuiPreEvent) -> Flow {
            let click = SoundPlay::ui("minecraft:ui.button.click");
            let stopped = host.play_local_sound(&click, 40).unwrap();
            let faded = host.play_local_sound(&click.clone().looping(0), 0).unwrap();
            let far = SoundPlay::at(
                &click.identifier,
                SoundSource::Blocks,
                [31_000_000.0, 64.0, 0.0],
            )
            .with_volume(-0.5)
            .with_pitch(-1.0)
            .looping(-1);
            let delayed = host.play_local_sound(&far, u32::MAX).unwrap();
            assert_eq!(delayed.state(host), Some(SoundState::Waiting));
            assert_eq!(stopped.state(host), Some(SoundState::Waiting), "queued");
            assert!(stopped.stop(host));
            assert_eq!(
                stopped.state(host),
                Some(SoundState::Stopped),
                "a stop reads at once"
            );
            assert!(!stopped.stop(host), "already over");
            assert!(!stopped.fade(host, 0.5, 10), "already over");
            assert!(!stopped.move_to(host, [0.0; 3]), "already over");
            assert!(!stopped.set_pitch(host, 1.0), "already over");
            assert!(!faded.move_to(host, [f64::NAN, 0.0, 0.0]));
            assert!(!delayed.move_to(host, [0.0, f64::MAX, 0.0]));
            assert!(delayed.move_to(host, [0.0, 31_000_000.0, 0.0]));
            assert!(!faded.set_pitch(host, f32::NAN));
            assert!(faded.set_pitch(host, -1.0));
            assert!(!faded.fade(host, f32::NAN, 10));
            assert!(faded.fade(host, -1.0, 20));
            assert_eq!(
                faded.state(host),
                Some(SoundState::Waiting),
                "fading out, not over"
            );
            assert!(
                host.play_local_sound(&SoundPlay::ui("not an id"), 0)
                    .is_none()
            );
            assert!(
                host.play_local_sound(&click.clone().with_pitch(f32::NAN), 0)
                    .is_none()
            );
            let mut unreadable = far;
            unreadable.position[0] = f64::MAX;
            assert!(host.play_local_sound(&unreadable, 0).is_none());
            unreadable.position[0] = 0.0;
            unreadable.effects.gain = f32::NAN;
            assert!(host.play_local_sound(&unreadable, 0).is_none());
            let _ = (
                host.sound_events(),
                host.audio_devices(),
                host.audio_device(),
            );
            self.0.lock().unwrap().extend([stopped, faded, delayed]);
            Flow::Continue
        }
    }

    /// `SoundRef`: a handle per play, its state, stop and fade asked from any client hook and
    /// applied at the next audio update; a stopped play never starts. Unknown handles and a
    /// server read as over or none.
    #[test]
    #[ignore = "daily"]
    fn a_client_mod_follows_stops_and_fades_its_own_sounds() {
        let kept = Arc::new(Mutex::new(Vec::new()));
        let mods: mod_api::Mods =
            vec![ModEntry::new("player", Box::new(Player(Arc::clone(&kept))))].into();
        with_mods(mods, || {
            super::super::native_entity_refs::tests::with_client_game(|game| {
                game.with_here(|game, lp| {
                    game.native_render_gui_pre(lp, &mut false);
                    let [stopped, faded, delayed] = kept.lock().unwrap()[..] else {
                        panic!("three handles");
                    };
                    assert_ne!(stopped, faded, "a handle per play");
                    game.tick_sound_engine(lp);
                    assert!(game.client.mod_sounds.queued.borrow().is_empty());
                    assert_eq!(game.sound_state(stopped), Some(SoundState::Stopped));
                    assert!(
                        !game
                            .client
                            .mod_sounds
                            .started
                            .contains_key(&stopped.fields().id),
                        "a stop lets the play go"
                    );
                    // Without an output device (a test machine) the engine starts nothing, so the
                    // faded loop is over here; with one it plays until its fade ends.
                    assert_ne!(game.sound_state(faded), Some(SoundState::Waiting));
                    assert_eq!(game.sound_state(delayed), Some(SoundState::Waiting));
                    // Every event the engine has, none dropped (prepared test resources may have
                    // no sounds at all).
                    let names = game.client.audio.0.event_names();
                    let events = game.sound_events();
                    assert_eq!(events.len(), names.len());
                    assert!(
                        names
                            .iter()
                            .all(|name| events.contains(&Identifier::parse(name).unwrap()))
                    );
                    // A handle no play has, and a server.
                    let unknown = sound_ref(999_999);
                    assert_eq!(game.sound_state(unknown), Some(SoundState::Stopped));
                    assert!(!game.sound_stop(unknown));
                    game.options.execution_role =
                        super::super::execution_role::ExecutionRole::DedicatedServer;
                    assert_eq!(game.sound_state(faded), None);
                    assert!(
                        game.play_local_sound(&SoundPlay::ui("minecraft:ui.button.click"), 0)
                            .is_none()
                    );
                    assert!(game.sound_events().is_empty());
                })
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_client_muffle_accepts_more_than_sixty_four_exempt_events() {
        super::super::native_entity_refs::tests::with_client_game(|game| {
            let exempt: Vec<_> = (0..65).map(|n| format!("test:sound.{n}")).collect();
            let exempt: Vec<_> = exempt.iter().map(String::as_str).collect();
            assert!(game.muffle_sounds(0.5, 0.5, 4, &exempt));
            assert!(!game.muffle_sounds(0.5, 0.5, 4, &["not an id"]));
        });
    }

    /// A play stopped before the audio update never reaches the engine, and a level change
    /// drops the plays still queued: their handles read `Stopped`, nothing plays later, and
    /// handles are still never reused.
    #[test]
    #[ignore = "daily"]
    fn stopped_and_level_cleared_plays_never_reach_the_engine() {
        super::super::native_entity_refs::tests::with_client_game(|game| {
            game.with_here(|game, lp| {
                game.client.audio.0.heard.clear();
                let harp = "minecraft:block.note_block.harp";
                let bell = "minecraft:block.note_block.bell";
                let stopped = game.play_local_sound(&SoundPlay::ui(harp), 0).unwrap();
                assert!(game.sound_stop(stopped));
                game.tick_sound_engine(lp);
                assert!(
                    !game.client.audio.0.heard.contains_key(harp),
                    "stopped before the update"
                );
                assert_eq!(game.sound_state(stopped), Some(SoundState::Stopped));

                let queued = game.play_local_sound(&SoundPlay::ui(bell), 20).unwrap();
                assert_eq!(game.sound_state(queued), Some(SoundState::Waiting));
                game.stop_sounds_for_new_level();
                assert_eq!(game.sound_state(queued), Some(SoundState::Stopped));
                assert!(!game.sound_stop(queued), "already over");
                game.tick_sound_engine(lp);
                assert!(
                    !game.client.audio.0.heard.contains_key(bell),
                    "cleared with the level"
                );

                let next = game.play_local_sound(&SoundPlay::ui(harp), 0).unwrap();
                assert!(next != stopped && next != queued, "a new handle");
            })
        });
    }

    /// `LevelRef::with_random` on a `ClientHost` lends `ClientLevel.random` (`Particles::level_random`)
    /// directly in vanilla's order, shared with `ClientHost::play_local_sound`, `player_menu_sound`
    /// and `lend_client_level_random` (`animate_tick`). Covers:
    /// - before login, stale epoch and foreign dimension decline without running the closure;
    /// - bundle-insert draw order: `nextFloat` for pitch then `nextLong` for seed, both from
    ///   `ClientLevel.random`, with variant selection matching vanilla's `RandomSource.create(seed)`;
    /// - explicit `SoundPlay::with_seed` draws nothing and picks the same vanilla variant;
    /// - unseeded `SoundPlay::ui` and refused `play_local_sound` draw nothing;
    /// - vanilla `player_menu_sound(INSERT)` advances the same stream in the same order;
    /// - draws inside `lend_client_level_random` interleave on one stream and survive unwind.
    #[test]
    #[ignore = "daily"]
    fn client_level_with_random_and_local_sounds_advance_one_stream_in_vanilla_order() {
        use mod_api::{DimensionKey, HostSide, LevelRef, WorldEpoch};
        use sunrise_core::random::{LegacyRandom, RandomSource as _};
        use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

        super::super::native_entity_refs::tests::with_client_game(|game| {
            game.with_here(|game, lp| {
            // Before login there is no loaded client level, so with_random declines.
            let unlogged_level = LevelRef::new(WorldEpoch::new(0), lp.common.lv.dim().key());
            let mut called = false;
            {
                let host: &mut dyn ClientHost = &mut client_at(game, lp);
                assert_eq!(unlogged_level.with_random(host, |_| called = true), None);
            }
            assert!(!called, "declined before login without running draw");

            let _server = super::super::native_client_session::tests::logged_client(game, lp);
            lp.common.pl.player.set_live(sunrise_sim::motion::PlayerMotion::new(
                game.common.motion,
                sunrise_core::geometry::Vec3::new(1.0, 64.0, 1.0),
            ));
            let level = game.native_client_level().expect("logged-in client level");

            // Register a multi-variant bundle insert event so we can verify vanilla's
            // RandomSource.create(seed) -> WeighedSoundEvents.getSound choice.
            game.client.audio.0.engine.registry.add_file(
                "minecraft",
                br#"{"item.bundle.insert":{"replace":true,"sounds":[
                    {"name":"item/bundle/insert1","weight":1},
                    {"name":"item/bundle/insert2","weight":3},
                    {"name":"item/bundle/insert3","weight":2}
                ]}}"#,
                &|_, _| true,
            );
            game.client.audio.0.engine.loaded = true;

            let expected_variant = |seed: i64| -> &'static str {
                match LegacyRandom::new(seed).next_int_bound(6).unwrap() {
                    0 => "minecraft:item/bundle/insert1",
                    1..=3 => "minecraft:item/bundle/insert2",
                    _ => "minecraft:item/bundle/insert3",
                }
            };

            *game.client.particles.0.level_random() = LegacyRandom::new(0x5eed_cafe);
            let mut expected = LegacyRandom::new(0x5eed_cafe);

            // Stale epoch and foreign dimension decline without drawing.
            let stale = LevelRef::new(
                WorldEpoch::new(level.epoch().get().wrapping_add(1)),
                level.dimension(),
            );
            let other_dim = if level.dimension() == DimensionKey::NETHER {
                DimensionKey::OVERWORLD
            } else {
                DimensionKey::NETHER
            };
            let foreign = LevelRef::new(level.epoch(), other_dim);
            {
                let host: &mut dyn ClientHost = &mut client_at(game, lp);
                assert_eq!(stale.with_random(host, |_| panic!("stale lent")), None);
                assert_eq!(foreign.with_random(host, |_| panic!("foreign lent")), None);
            }

            // 1. Mod bundle insert with unseeded SoundPlay::at: nextFloat for pitch, then
            //    play_local_sound draws nextLong at the call (before a subsequent draw in the
            //    same tick), matching vanilla BundleItem.playInsertSound -> ClientLevel.playLocalSound.
            let (pitch1, after1, handle1) = {
                let host: &mut dyn ClientHost = &mut client_at(game, lp);
                let pitch = 0.8 + level.with_random(host, |rng| rng.next_float()).unwrap() * 0.4;
                let play = SoundPlay::at(
                    "minecraft:item.bundle.insert",
                    SoundSource::Players,
                    [1.0, 64.0, 2.0],
                )
                .with_volume(0.8)
                .with_pitch(pitch);
                let handle = host.play_local_sound(&play, 0).unwrap();
                let after = level.with_random(host, |rng| rng.next_int()).unwrap();
                (pitch, after, handle)
            };
            assert_eq!(pitch1, 0.8 + expected.next_float() * 0.4);
            let expected_seed1 = expected.next_long();
            assert_eq!(
                after1,
                expected.next_int(),
                "play_local_sound drew its seed at the call, before the next draw"
            );
            game.tick_sound_engine(lp);
            let inst1 = game.client.mod_sounds.started[&handle1.fields().id];
            let sound1 = game
                .client
                .audio
                .0
                .engine
                .instance(inst1)
                .expect("sound instance started");
            assert_eq!(sound1.seed, Some(expected_seed1));
            assert_eq!(
                sound1.sound.as_ref().expect("resolved").location,
                expected_variant(expected_seed1)
            );

            // 2. Mod bundle insert via HostSide::Client drawing both pitch and seed explicitly,
            //    then playing with SoundPlay::with_seed: play_local_sound draws nothing extra.
            let (pitch2, seed2, handle2) = {
                let mut at = client_at(game, lp);
                let mut side = HostSide::Client(&mut at);
                let (pitch, seed) = level
                    .with_random(&mut side, |rng| {
                        (0.8 + rng.next_float() * 0.4, rng.next_long())
                    })
                    .unwrap();
                let HostSide::Client(client) = side else {
                    unreachable!();
                };
                let play = SoundPlay::at(
                    "minecraft:item.bundle.insert",
                    SoundSource::Players,
                    [1.0, 64.0, 2.0],
                )
                .with_volume(0.8)
                .with_pitch(pitch)
                .with_seed(seed);
                let handle = client.play_local_sound(&play, 0).unwrap();
                (pitch, seed, handle)
            };
            assert_eq!(pitch2, 0.8 + expected.next_float() * 0.4);
            assert_eq!(seed2, expected.next_long());
            game.tick_sound_engine(lp);
            let inst2 = game.client.mod_sounds.started[&handle2.fields().id];
            let sound2 = game
                .client
                .audio
                .0
                .engine
                .instance(inst2)
                .expect("seeded sound instance started");
            assert_eq!(sound2.seed, Some(seed2));
            assert_eq!(
                sound2.sound.as_ref().expect("resolved").location,
                expected_variant(seed2)
            );

            // 3. Unseeded UI play and refused positional play do not advance ClientLevel.random.
            {
                let host: &mut dyn ClientHost = &mut client_at(game, lp);
                let _ = host
                    .play_local_sound(&SoundPlay::ui("minecraft:item.bundle.insert"), 0)
                    .unwrap();
                assert!(
                    host.play_local_sound(
                        &SoundPlay::at("not an id", SoundSource::Players, [0.0; 3]),
                        0,
                    )
                    .is_none()
                );
            }
            assert_eq!(
                game.client.particles.0.level_random().state(),
                expected.state(),
                "UI and refused plays leave ClientLevel.random unchanged"
            );

            // 4. Vanilla client bundle insert (`player_menu_sound`) draws pitch then seed from
            //    the same ClientLevel.random stream in the same order.
            game.player_menu_sound(lp, sunrise_items::bundle::INSERT);
            let _ = expected.next_float();
            let _ = expected.next_long();
            assert_eq!(
                game.client.particles.0.level_random().state(),
                expected.state(),
                "vanilla player_menu_sound advances ClientLevel.random by nextFloat then nextLong"
            );

            // 5. Interleaved draws inside lend_client_level_random share one stream, and draws
            //    made before a panic stay in the stream.
            game.lend_client_level_random(|game, part_rng| {
                assert_eq!(part_rng.next_int(), expected.next_int());
                let host: &mut dyn ClientHost = &mut client_at(game, lp);
                assert_eq!(
                    level.with_random(host, |rng| rng.next_long()),
                    Some(expected.next_long())
                );
                assert_eq!(part_rng.next_float(), expected.next_float());
            });
            let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let host: &mut dyn ClientHost = &mut client_at(game, lp);
                let _ = level.with_random(host, |rng| {
                    let _ = rng.next_long();
                    panic!("draw unwinds");
                });
            }));
            assert!(panicked.is_err());
            let _ = expected.next_long();
            assert_eq!(
                game.client.particles.0.level_random().next_long(),
                expected.next_long(),
                "draws before unwind stay in ClientLevel.random"
            );
        })
        });
    }

    /// `Level.playSound(Entity, ...)` paths on the client (`client_play_player_bound_sound`,
    /// `predict_allay_interaction`, and `play_client_local_sound`) draw their seed from the
    /// client's `Level.soundSeedGenerator` (`Audio::sound_seed_random`) and leave
    /// `ClientLevel.random` (`ParticleEngine::level_random`) untouched, whereas
    /// `play_client_player_sound` (`LocalPlayer.playSound` -> `ClientLevel.playLocalSound`)
    /// draws from `ClientLevel.random` and leaves `Audio::sound_seed_random` untouched.
    #[test]
    #[ignore = "daily"]
    fn client_level_play_sound_paths_use_sound_seed_generator_not_level_random() {
        use mod_api::EntityId;
        use sunrise_core::geometry::Vec3;
        use sunrise_core::random::{LegacyRandom, RandomSource as _};
        use sunrise_gameplay_common::game::level_sounds_common::LevelSound;
        use sunrise_items::items::ItemStack;
        use sunrise_sim::first_person_sim::Hand;

        super::super::native_entity_refs::tests::with_client_game(|game| {
            game.with_here(|game, lp| {
                let _server = super::super::native_client_session::tests::logged_client(game, lp);
                lp.common
                    .pl
                    .player
                    .set_live(sunrise_sim::motion::PlayerMotion::new(
                        game.common.motion,
                        Vec3::new(1.0, 64.0, 1.0),
                    ));

                *game.client.particles.0.level_random() = LegacyRandom::new(0x1111_2222);
                *game.client.audio.0.sound_seed_random() = LegacyRandom::new(0x3333_4444);
                let mut expected_level = LegacyRandom::new(0x1111_2222);
                let mut expected_seeds = LegacyRandom::new(0x3333_4444);

                // 1. Player-bound sound (`InstrumentItem.play` -> `Level.playSound(Player, Entity, ...)`).
                game.client_play_player_bound_sound(
                    lp,
                    "minecraft:item.goat_horn.sound.0",
                    SoundSource::Records.index(),
                    8.0,
                    1.0,
                    true,
                );
                let _ = expected_seeds.next_long();
                assert_eq!(
                    game.client.particles.0.level_random().state(),
                    expected_level.state(),
                    "client_play_player_bound_sound leaves ClientLevel.random untouched"
                );
                assert_eq!(
                    game.client.audio.0.sound_seed_random().state(),
                    expected_seeds.state(),
                    "client_play_player_bound_sound advances soundSeedGenerator"
                );

                // 2. Allay interaction (`Allay.mobInteract` -> `Level.playSound(Player, Entity, ...)`).
                crate::game::client_side::native_render_pair_tests::spawn_entity(
                    game,
                    lp,
                    "minecraft:allay",
                    99,
                    [2.0, 64.0, 2.0],
                    0,
                );
                let allay = game
                    .client
                    .replicas
                    .key_by_wire(EntityId::new(99).expect("allay wire id"))
                    .expect("allay replica");
                assert!(
                    game.predict_allay_interaction(
                        lp,
                        allay,
                        Hand::Main,
                        Some(ItemStack::new("minecraft:apple", 1)),
                    ),
                    "giving an item to an empty-handed allay predicts Give"
                );
                let _ = expected_seeds.next_long();
                assert_eq!(
                    game.client.particles.0.level_random().state(),
                    expected_level.state(),
                    "predict_allay_interaction leaves ClientLevel.random untouched"
                );
                assert_eq!(
                    game.client.audio.0.sound_seed_random().state(),
                    expected_seeds.state(),
                    "predict_allay_interaction advances soundSeedGenerator"
                );

                // 3. `play_client_local_sound` (`Level.playSound(Player, ...)` — block place, sheep dye,
                //    wax/transform, door/bucket prediction, game-event sounds).
                game.play_client_local_sound(
                    lp,
                    LevelSound::new(
                        "minecraft:entity.arrow.hit_player",
                        [1.0, 65.0, 1.0],
                        0.18,
                        0.45,
                    )
                    .in_source(SoundSource::Players),
                );
                let _ = expected_seeds.next_long();
                assert_eq!(
                    game.client.particles.0.level_random().state(),
                    expected_level.state(),
                    "play_client_local_sound leaves ClientLevel.random untouched"
                );
                assert_eq!(
                    game.client.audio.0.sound_seed_random().state(),
                    expected_seeds.state(),
                    "play_client_local_sound advances soundSeedGenerator"
                );

                // 4. `play_client_player_sound` (`LocalPlayer.playSound` -> `ClientLevel.playLocalSound`).
                game.play_client_player_sound(lp, "minecraft:block.honey_block.slide", 1.0, 1.0);
                let _ = expected_level.next_long();
                assert_eq!(
                    game.client.particles.0.level_random().state(),
                    expected_level.state(),
                    "play_client_player_sound advances ClientLevel.random"
                );
                assert_eq!(
                    game.client.audio.0.sound_seed_random().state(),
                    expected_seeds.state(),
                    "play_client_player_sound leaves soundSeedGenerator untouched"
                );
            })
        });
    }
}

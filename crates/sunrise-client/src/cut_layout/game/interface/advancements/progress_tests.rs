use mod_api::ProgressType;
use mod_api::{
    AdvancementProgress, DataPackFilesEvent, Hooks, ModEntry, Mods, PlayerAdvancementProgressEvent,
    ServerHost,
};
use std::sync::Arc;
use std::sync::Mutex;
use sunrise_core::identifier::Identifier;
use sunrise_sim::advancements::Tree;
use sunrise_world::loot::{
    bind::{GenerationSources, LootRegistry},
    kinds::RegistryKind,
};
use sunrise_world::rows::{RegistryRows, RowRegistry};
use {
    sunrise_gameplay::game::native_entity_refs::tests::run_fresh_cases,
    sunrise_gameplay::game::native_guest_turn_tests::with_guests,
};

struct NoSources;

impl RegistryRows for NoSources {
    fn row(&self, _: RowRegistry, _: &Identifier) -> Option<u32> {
        None
    }
    fn has_tag(&self, _: RowRegistry, _: &Identifier, _: u32) -> bool {
        false
    }
}

impl GenerationSources for NoSources {
    fn rows(&self) -> &dyn RegistryRows {
        self
    }
    fn has_entry(&self, _: RegistryKind, _: &Identifier) -> bool {
        false
    }
    fn has_tag(&self, _: RegistryKind, _: &Identifier) -> bool {
        false
    }
    fn has_row_tag(&self, _: RowRegistry, _: &Identifier) -> bool {
        false
    }
    fn has_param_set(&self, _: &Identifier) -> bool {
        false
    }
    fn registered(&self) -> Option<&dyn LootRegistry> {
        None
    }
}

const ID: &str = "testmod:progress";
const DATE: &str = "2020-01-02 03:04:05 +0000";

#[derive(Debug)]
struct Observation {
    player: u128,
    criterion: String,
    kind: ProgressType,
    progress: AdvancementProgress,
    rewarded: Option<bool>,
}

struct Observer(Arc<Mutex<Vec<Observation>>>);
#[mod_api::__subscriptions]
impl Hooks for Observer {
    fn data_pack_files(&self, _: &mut dyn ServerHost, event: &mut DataPackFilesEvent<'_>) {
        if matches!(
            std::env::var("SUNRISE_PROGRESS_SNAPSHOT_CHILD").as_deref(),
            Ok("command-reload" | "nested-reload")
        ) {
            event.files.push((
                "advancement/testmod:progress".into(),
                br#"{
                "criteria": {
                    "alpha": {"trigger": "minecraft:tick"},
                    "gamma": {"trigger": "minecraft:impossible"}
                },
                "requirements": [["alpha"], ["gamma"]],
                "rewards": {"recipes": ["testmod:reward"], "experience": 7,
                    "loot": ["testmod:reward"], "function": "testmod:reward"}
            }"#
                .to_vec(),
            ));
            event.files.push((
                "recipe/testmod:reward".into(),
                br#"{"type":"minecraft:crafting_shapeless","ingredients":["minecraft:stone"],"result":{"id":"minecraft:diamond","count":1}}"#.to_vec(),
            ));
            event.files.push((
                "loot_table/testmod:reward".into(),
                br#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stone"}]}]}"#.to_vec(),
            ));
        }
    }

    fn player_advancement_progress(
        &self,
        host: &mut dyn ServerHost,
        event: &mut PlayerAdvancementProgressEvent<'_>,
    ) {
        if event.advancement != ID {
            return;
        }
        // Read through the Host during dispatch: no progress storage borrow is retained.
        let rewarded = host
            .player(event.player)
            .and_then(|player| player.has_discovered_recipe(host, "testmod:reward"));
        self.0.lock().unwrap().push(Observation {
            player: event.player,
            criterion: event.criterion.to_owned(),
            kind: event.progress_type,
            progress: event.progress.clone(),
            rewarded,
        });
    }
}

fn assert_progress(progress: &AdvancementProgress, obtained: [bool; 3], groups: u32, done: bool) {
    assert_eq!(
        progress
            .criteria
            .iter()
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>(),
        ["alpha", "beta", "gamma"]
    );
    assert_eq!(
        progress
            .criteria
            .iter()
            .map(|c| c.obtained_at.is_some())
            .collect::<Vec<_>>(),
        obtained
    );
    assert_eq!(
        progress.requirements,
        vec![vec!["alpha", "beta"], vec!["gamma"]]
    );
    assert_eq!(progress.completed_requirements, groups);
    assert_eq!(progress.done, done);
}

#[test]
#[ignore = "daily"]
fn progress_events_capture_each_players_full_mutation_state() {
    if run_fresh_cases(
        "cut_layout::game::server_side::advancements::progress_tests::progress_events_capture_each_players_full_mutation_state",
        "SUNRISE_PROGRESS_SNAPSHOT_CHILD",
        &[
            "acting",
            "first",
            "reload",
            "command-reload",
            "nested-reload",
        ],
    ) {
        return;
    }
    let observed = Arc::new(Mutex::new(Vec::new()));
    let mods: Mods = vec![ModEntry::new(
        "observer",
        Box::new(Observer(observed.clone())),
    )]
    .into();
    mod_platform::__private::install(mods);
    let scratch = std::env::current_dir().unwrap().join("progress-data");
    let dir = scratch.join("data/testmod/advancement");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("progress.json"),
        r#"{
        "criteria": {
            "alpha": {"trigger": "minecraft:tick"},
            "beta": {"trigger": "minecraft:tick"},
            "gamma": {"trigger": "minecraft:tick"}
        },
        "requirements": [["alpha", "beta"], ["gamma"]],
        "rewards": {"recipes": ["testmod:reward"]}
    }"#,
    )
    .unwrap();
    let case = std::env::var("SUNRISE_PROGRESS_SNAPSHOT_CHILD").unwrap();
    with_guests(|game| {
        game.with_turn(|game, lp| {
            if matches!(case.as_str(), "command-reload" | "nested-reload") {
                use sunrise_gameplay_common::game::lan_actions::GuestCommand;
                game.server
                    .session
                    .install_fixture_root(scratch.join("world"));
                let pack = game
                    .server
                    .session
                    .fixture_root_path()
                    .join("datapacks/test");
                std::fs::create_dir_all(pack.join("data/testmod/function")).unwrap();
                std::fs::write(
                    pack.join("pack.mcmeta"),
                    r#"{"pack":{"description":"test","pack_format":121}}"#,
                )
                .unwrap();
                std::fs::write(
                    pack.join("data/testmod/function/reward.mcfunction"),
                    "scoreboard players add @s reward_hits 1\n",
                )
                .unwrap();
                std::fs::write(
                    game.server
                        .session
                        .fixture_root_path()
                        .join("datapacks.json"),
                    r#"{"enabled":["file/test"],"disabled":[]}"#,
                )
                .unwrap();
                game.adv.tree = Arc::new(Tree::load(
                    &scratch.join("data"),
                    sunrise_world::loot::default_generation(),
                    &NoSources,
                ));
                game.score.board.add_objective(
                    "reward_hits",
                    "dummy",
                    serde_json::json!({"text":"reward_hits"}),
                    sunrise_game_data::scoreboard::RenderType::Integer,
                    false,
                    None,
                );
                let keys: Vec<_> = game
                    .server
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guests
                    .iter()
                    .map(|guest| guest.player)
                    .collect();
                for key in keys {
                    let record = game.server.players.get_mut(key).unwrap();
                    record.server.data.disk_loaded = true;
                    record.common.adv_progress.grant(ID, "gamma", DATE);
                }
                game.server.lan.as_mut().unwrap().hub.mods_loaded = true;
                let reload =
                    |game: &mut sunrise_gameplay::game::ServerGame<'_>,
                     lp: &mut sunrise_gameplay::game::server_side::ServerTurn| {
                        assert!(game.run_guest_command(
                            lp,
                            GuestCommand {
                                conn: 12,
                                command: "reload".into(),
                                permission: 4,
                                integrated: true,
                                quiet: false,
                            }
                        ));
                    };
                if case == "nested-reload" {
                    game.as_player(lp, 13, reload).unwrap();
                } else {
                    reload(game, lp);
                }
                assert!(
                    game.server
                        .fns
                        .0
                        .store
                        .functions
                        .contains_key("testmod:reward"),
                    "reward function was not loaded"
                );
                let events = observed.lock().unwrap();
                let first: Vec<_> = events.iter().filter(|event| event.player == 12).collect();
                assert_eq!(first.len(), 1);
                assert_eq!(first[0].criterion, "alpha");
                assert_eq!(first[0].kind, ProgressType::Grant);
                assert_eq!(
                    first[0].rewarded,
                    Some(false),
                    "live state is read before rewards"
                );
                let progress = &first[0].progress;
                assert_eq!(
                    progress
                        .criteria
                        .iter()
                        .map(|c| c.name.as_str())
                        .collect::<Vec<_>>(),
                    ["alpha", "gamma"]
                );
                assert!(progress.criteria[0].obtained_at.is_some());
                assert_eq!(progress.criteria[1].obtained_at.as_deref(), Some(DATE));
                assert_eq!(progress.requirements, vec![vec!["alpha"], vec!["gamma"]]);
                assert_eq!(progress.completed_requirements, 2);
                assert!(progress.done);
                assert_eq!(events.len(), 2, "each guest receives its progress event");
                for event in events.iter() {
                    if event.player == 12 {
                        assert_eq!(
                            event.progress.criteria[1].obtained_at.as_deref(),
                            Some(DATE)
                        );
                        assert!(event.progress.done);
                    }
                }
                let kept = first[0].progress.clone();
                drop(events);
                for conn in [12, 13] {
                    let guest = game.server.lan.as_ref().unwrap().hub.guest(conn).unwrap();
                    let record = game.server.players.get(guest.player).unwrap();
                    assert_eq!(
                        record.common.experience.total,
                        if conn == 12 { 7 } else { 0 }
                    );
                    {
                        let item = "minecraft:stone";
                        assert_eq!(
                            game.server
                                .players
                                .get(guest.player)
                                .unwrap()
                                .common
                                .inventory
                                .iter()
                                .flatten()
                                .filter(|stack| stack.item.as_ref() == item)
                                .map(|stack| stack.count as usize)
                                .sum::<usize>(),
                            usize::from(conn == 12),
                            "{conn}: {item}"
                        );
                    }
                    if conn == 13 && case == "nested-reload" {
                        continue;
                    }
                    assert!(
                        record.common.adv_progress.has(ID, "alpha"),
                        "alpha survives leaving the turn"
                    );
                    assert_eq!(record.common.adv_progress.criteria[ID]["gamma"], DATE);
                    assert!(
                        record.server.data.recipe_book.knows("testmod:reward"),
                        "reward belongs to the same live player"
                    );
                }
                assert_eq!(
                    game.score
                        .board
                        .score("guest12", "reward_hits")
                        .map(|score| score.value),
                    Some(1)
                );
                assert_eq!(
                    game.score
                        .board
                        .score("guest13", "reward_hits")
                        .map(|score| score.value),
                    None
                );
                if case == "nested-reload" {
                    game.as_player(lp, 13, |game, lp| game.tick_advancements(lp))
                        .unwrap();
                }
                reload(game, lp);
                assert_eq!(
                    observed.lock().unwrap().len(),
                    if case == "nested-reload" { 3 } else { 2 },
                    "a repeated reload makes no duplicate grant"
                );
                for conn in [12, 13] {
                    game.as_player(lp, conn, |game, lp| game.tick_advancements(lp))
                        .unwrap();
                    let guest = game.server.lan.as_ref().unwrap().hub.guest(conn).unwrap();
                    assert_eq!(
                        game.server
                            .players
                            .get(guest.player)
                            .unwrap()
                            .common
                            .experience
                            .total,
                        if conn == 12 || case == "nested-reload" {
                            7
                        } else {
                            0
                        }
                    );
                    {
                        let item = "minecraft:stone";
                        assert_eq!(
                            game.server
                                .players
                                .get(guest.player)
                                .unwrap()
                                .common
                                .inventory
                                .iter()
                                .flatten()
                                .filter(|stack| stack.item.as_ref() == item)
                                .map(|stack| stack.count as usize)
                                .sum::<usize>(),
                            usize::from(conn == 12 || case == "nested-reload"),
                            "{conn}: {item}"
                        );
                    }
                }
                assert_eq!(kept.criteria[1].obtained_at.as_deref(), Some(DATE));
                assert!(kept.done);
            } else if case == "acting" {
                game.adv.tree = Arc::new(Tree::load(
                    &scratch.join("data"),
                    sunrise_world::loot::default_generation(),
                    &NoSources,
                ));
                // Another player has unrelated progress: the acting snapshot must not use it.
                let other = game
                    .server
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guest(13)
                    .unwrap()
                    .player;
                game.server
                    .players
                    .get_mut(other)
                    .unwrap()
                    .common
                    .adv_progress
                    .grant(ID, "gamma", DATE);
                game.as_player(lp, 12, |game, lp| {
                    lp.common.pl.adv_progress.grant(ID, "alpha", DATE);
                    let index = game.adv.tree.by_id[ID];
                    assert!(game.grant_advancement(lp, index, Some("beta")));
                    assert!(
                        !game.grant_advancement(lp, index, Some("beta")),
                        "no duplicate event"
                    );
                    assert!(game.grant_advancement(lp, index, Some("gamma")));
                    assert!(game.revoke_advancement(lp, index, Some("alpha")));
                    assert!(game.revoke_advancement(lp, index, Some("beta")));
                    assert!(game.revoke_advancement(lp, index, Some("gamma")));
                    assert!(
                        !game.revoke_advancement(lp, index, Some("gamma")),
                        "no no-op event"
                    );
                })
                .unwrap();
                let events = observed.lock().unwrap();
                assert_eq!(events.len(), 5);
                assert!(events.iter().all(|event| event.player == 12));
                assert_eq!(
                    events
                        .iter()
                        .map(|event| (event.criterion.as_str(), event.kind))
                        .collect::<Vec<_>>(),
                    vec![
                        ("beta", ProgressType::Grant),
                        ("gamma", ProgressType::Grant),
                        ("alpha", ProgressType::Revoke),
                        ("beta", ProgressType::Revoke),
                        ("gamma", ProgressType::Revoke),
                    ]
                );
                assert_progress(&events[0].progress, [true, true, false], 1, false);
                assert_progress(&events[1].progress, [true, true, true], 2, true);
                assert_progress(&events[2].progress, [false, true, true], 2, true);
                assert_progress(&events[3].progress, [false, false, true], 1, false);
                assert_progress(&events[4].progress, [false, false, false], 0, false);
                assert_eq!(
                    events[0].progress.criteria[0].obtained_at.as_deref(),
                    Some(DATE)
                );
                assert_eq!(
                    events[0].progress.criteria[1].obtained_at,
                    events[1].progress.criteria[1].obtained_at
                );
                assert_eq!(
                    events[1].rewarded,
                    Some(false),
                    "completion is captured before rewards"
                );
            } else {
                let mut sync = sunrise_sim::lan::data::SyncData::empty();
                sync.advancements = sunrise_sim::lan::ServerAdvancements::load(
                    &scratch,
                    &sunrise_world::loot::PackOverlay::NONE,
                    // Rewards must name a recipe registered in the server's index.
                    sunrise_sim::lan::recipes::BookProjections::single_shapeless("testmod:reward"),
                    sunrise_world::loot::default_generation(),
                    &NoSources,
                );
                let reload = case == "reload";
                let keys: Vec<_> = game
                    .server
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guests
                    .iter()
                    .map(|guest| guest.player)
                    .collect();
                for key in keys {
                    game.server
                        .players
                        .get_mut(key)
                        .unwrap()
                        .server
                        .data
                        .disk_loaded = reload;
                }
                let other = game
                    .server
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guest(13)
                    .unwrap()
                    .player;
                game.server
                    .players
                    .get_mut(other)
                    .unwrap()
                    .common
                    .adv_progress
                    .grant(ID, "gamma", DATE);
                game.server.lan.as_mut().unwrap().hub.mods_loaded = reload;
                game.with_advancement_hub(lp, |hub, owners| {
                    hub.reload_resources(Arc::new(sync), owners)
                });
                if reload {
                    game.run_native_advancement_grants(lp);
                } else {
                    {
                        let _fixture_root = game.options.game_dir.clone().unwrap();
                        game.server.session.install_fixture_root(_fixture_root);
                    }
                    game.tick_server(lp, false).unwrap();
                }
                let events = observed.lock().unwrap();
                assert_eq!(
                    events.len(),
                    4,
                    "one mutation at a time, including each guest's prior progress"
                );
                assert!(events.iter().all(
                    |event| event.kind == ProgressType::Grant && event.rewarded == Some(false)
                ));
                let first: Vec<_> = events.iter().filter(|event| event.player == 12).collect();
                assert_eq!(
                    first
                        .iter()
                        .map(|event| event.criterion.as_str())
                        .collect::<Vec<_>>(),
                    ["alpha", "beta", "gamma"]
                );
                assert_progress(&first[0].progress, [true, false, false], 1, false);
                assert_progress(&first[1].progress, [true, true, false], 1, false);
                assert_progress(&first[2].progress, [true, true, true], 2, true);
                let second: Vec<_> = events.iter().filter(|event| event.player == 13).collect();
                assert_eq!(second.len(), 1);
                assert_eq!(second[0].criterion, "alpha");
                assert_progress(&second[0].progress, [true, false, true], 2, true);
                assert_eq!(
                    second[0].progress.criteria[2].obtained_at.as_deref(),
                    Some(DATE)
                );
                for conn in [12, 13] {
                    let key = game
                        .server
                        .lan
                        .as_ref()
                        .unwrap()
                        .hub
                        .guest(conn)
                        .unwrap()
                        .player;
                    assert!(
                        game.server
                            .players
                            .get(key)
                            .unwrap()
                            .server
                            .data
                            .recipe_book
                            .knows("testmod:reward")
                    );
                }
            }
        })
    });
    std::fs::remove_dir_all(scratch).unwrap();
}

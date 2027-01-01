#[allow(unused_macros)]
macro_rules! server_world_items {
    ($s:expr) => {
        match (&$s.common.server_items, $s.server.world_tables.0.as_ref()) {
            (Some(items), _) => &**items,
            (None, Some(t)) => &t.items,
            (None, None) => $s.common.res.items(),
        }
    };
}

#[allow(unused_macros)]
macro_rules! server_damage_tags {
    ($s:expr) => {
        &**$s
            .server
            .world_tables
            .0
            .as_ref()
            .expect("a hit lands in a world with tables")
            .tag_generation()
    };
}

#[allow(unused_macros)]
macro_rules! server_world_recipes {
    ($s:expr) => {
        match $s.server.world_tables.0.as_ref() {
            Some(t) => &t.recipes,
            None => $s.common.res.recipes(),
        }
    };
}

#[allow(unused_macros)]
macro_rules! server_world_stations {
    ($s:expr) => {
        match $s.server.world_tables.0.as_ref() {
            Some(t) => &t.stations,
            None => $s.common.res.stations(),
        }
    };
}

/// Direct `self.server` borrows leave sibling fields available for ordered ticks.
#[allow(unused_macros)]
macro_rules! server_game_side {
    ($lp:expr; $s:expr) => {
        server_game_side!($lp; $s; $lp.common.lv.dim())
    };
    ($lp:expr; $s:expr; $dim:expr) => {{
        let dim = $dim;
        let level = $s.common.native_lifecycle.epoch().and_then(|epoch| {
            let key = dim.key();
            let id = mod_api::__private::dimension_id(key)?;
            Some(mod_api::LevelRef::with_generation(
                epoch,
                key,
                $s.server.levels.0.runtime.generation_of(id),
            ))
        });
        let session_lock = $s.server.session.0.locked();
        let meta = sunrise_gameplay_common::game::native_surface::SideMeta {
            player_uuid: $s.server.players.actor_uuid(),
            player_incarnation: crate::game::server_side::world_ops_server::acting_player_incarnation(
                &$s.server.players,
                &$s.server.levels.0,
            ),
            level,
            session_lock,
            actor_attachments: sunrise_gameplay_common::game::native_surface::ActorAttachments(
                $s.server.players.installed_header().map(|header| &header.attachments),
            ),
        };
        sunrise_gameplay_common::game_side!($lp.common;
            $s.common,
            meta,
            $s.common.level.enabled_features.as_arc(),
            (session_lock && !$s.common.options.execution_role.is_client())
                .then(|| $s.common.res.items()),
            $lp.lv.streaming.biome_zoom;
            dim
        )
    }};
}

macro_rules! world_paintings {
    ($s:expr) => {
        match $s.server.world_tables.0.as_ref() {
            Some(tables) => &tables.painting_variants,
            None => &$s.common.painting_variants,
        }
    };
}

macro_rules! world_variants {
    ($s:expr) => {
        match $s.server.world_tables.0.as_ref() {
            Some(tables) => &*tables.variants,
            None => $s.common.res.variants(),
        }
    };
}

macro_rules! world_items {
    ($s:expr) => {
        server_world_items!($s)
    };
}

macro_rules! world_recipes {
    ($s:expr) => {
        server_world_recipes!($s)
    };
}

macro_rules! world_stations {
    ($s:expr) => {
        server_world_stations!($s)
    };
}

macro_rules! game_side {
    ($lp:expr; $s:expr) => {
        server_game_side!($lp; $s)
    };
}

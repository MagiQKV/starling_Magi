# Mob guest views can read settled parked players

The mob pass reads settled parked guests on later collections. It performs a full guest turn for the first collection and when a later guest needs acting-context work. View-only reads no longer call the guest lookup, loan, contact drain, menu, teleport, team or building-box replacement points that serve the real turn. Those points still serve real turns.

The following replacement keys are removed because their acting-context results also have a parked representation.

- `sunrise_gameplay::game::server_side::lan_mobs::ServerGame::lan_guest_views`
- `sunrise_gameplay::game::server_side::creatures_server::crate::game::ServerGame::player_view`
- `sunrise_gameplay::game::server_side::combat::crate::game::ServerGame::player_hurt_by`
- `sunrise_gameplay::game::server_side::piglins::ServerGame::wearing_gold`
- `sunrise_gameplay_common::game::game_mode_common::crate::game::CommonGame::spectator`
- `sunrise_gameplay_common::game::held_items::crate::game::CommonGame::held`
- `sunrise_gameplay_common::game::held_items::crate::game::CommonGame::held_slot`
- `sunrise_gameplay_common::game::held_items::crate::game::CommonGame::stack_in`

Mods can use entity tick hooks for live reads, living target hooks for target decisions, and the item part's piglin-neutral hook for applicable armor. The whole guest view has no direct replacement.

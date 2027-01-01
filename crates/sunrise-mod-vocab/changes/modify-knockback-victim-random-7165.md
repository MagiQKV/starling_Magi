# `ItemResource::modify_knockback` refuses a victim whose random the server does not keep

`modify_knockback` now draws the value effect from the victim's own `Entity.random`
(`victim.getRandom()`) or returns `None`, and never borrows the level's random in its place.
Before, a victim that is a valid entity the server keeps no `Entity.random` snapshot for (an
experience orb, a general row) silently drew the value effect from a copy of the level's random,
so which stream supplied the draw depended on the victim. The server's random-snapshot set now
also covers the rest of the entity families it keeps a per-entity random for — dropped items,
projectiles, thrown tridents, firework rockets and item frames — alongside players, mobs, armor
stands, boats, carts and the ender dragon.

A handle another level holds (a parked body, a player included) now refuses the read rather than
counting as an absent source: before, a parked non-mob `direct` or `causing` entity (an arrow in
another dimension) was dropped from the damage source and a value was still returned. A stale
handle still counts as absent, as in `EntityRef::hurt` (#7165).

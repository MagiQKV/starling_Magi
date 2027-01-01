# World generation asks the survival hooks

`can_survive`, `can_sustain_plant` and `may_place_on` now also answer while the world generates: when a feature (`minecraft:simple_block`) or a `minecraft:would_survive` predicate asks whether a block can stand somewhere, in the same order as on a live level (#4591). Before, only vanilla's exported rules decided there, so a mod's plant never generated on ground only its Part allows, and a block without an exported rule could not be placed by a feature that checks survival.

The hooks then run on world generation's worker threads, and `LevelSide::Server` is the region being generated. It answers blocks, fluids, block and fluid tags, sturdy faces, collision shapes and the world's enabled features. Each placed feature reads one published generation of the Parts and tags, even while `/reload` runs. Light is 0, there is no weather or sky, and item tags, block entities and positions outside the region answer `None`. A rule that reads light should leave a dark region to the block's own rule, or answer from the ground alone.

A block that declares vegetation rules on another template now needs `#minecraft:supports_vegetation` below it in world generation as well, as it does on a live level, unless its soil or its own `may_place_on` answers otherwise.

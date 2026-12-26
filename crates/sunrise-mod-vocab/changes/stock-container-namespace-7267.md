# Stock container behaviour applies to `minecraft:` ids only

Sunrise matched vanilla's copper chest, shulker box, chest boat and chest raft families by the end of the id, in any namespace. A mod block whose id ended in `copper_chest` or `shulker_box` therefore took vanilla's container title, the 27-slot chest menu (over its own mod menu), double-chest pairing, the shulker open and close sounds and the copper chest hinge sounds, and a mod entity ending in `_chest_boat` or `_chest_raft` took the chest menu. These now apply to `minecraft:` ids only, so a mod's own container keeps its own menu type, title and size (#7267).

A mod block that needs vanilla's behaviour does not get it by the name it picks. Nothing else about stock containers changes: every vanilla id answers as before.

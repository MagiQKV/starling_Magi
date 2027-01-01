# `hurt_enemy` hears a hit on the Ender Dragon

A player's melee hit that lands on an Ender Dragon part now fires `hurt_enemy` with the dragon as the target
(`entity` is the dragon's id, `kind` is `minecraft:ender_dragon`), as `Player.itemAttackInteraction` hands
`Item.hurtEnemy` the part's `parentMob` in vanilla 26.3. Before, only a hit on a mob fired it. The hook's
signature is unchanged.

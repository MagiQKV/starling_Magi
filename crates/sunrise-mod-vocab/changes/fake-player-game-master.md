# Test game-master authority with `FakeHost`

Set a `FakePlayer`'s mode with `set_game_mode` and its command permission with
`permission_level`. Setting the mode resets `infinite_materials` to the mode's
default; override it afterwards to test `instabuild` independently. The same
`PlayerRef` observes changes to either fact. `can_use_game_master_blocks` needs
both `instabuild` and permission level 2 or higher, not creative mode itself.
The fake returns `None` for stale handles instead of reading another player's facts.

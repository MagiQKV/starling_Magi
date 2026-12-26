# Connected textures: `connect` entry lists and `connect_group: "required"`

The `sunrise/connected/` asset files accept two more forms (#5081): `connect` may be a list of entries, each naming blocks or tags that join the rule, and `connect_group` may be `"required"`, which applies the rule only at positions that have a published connection group. Existing files keep their meaning; nothing to migrate. The book page `how-to/client/connected-textures.md` lists both.

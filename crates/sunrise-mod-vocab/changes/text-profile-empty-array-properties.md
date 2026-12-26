# A text player object reads an empty typed array as an empty property list

`TextHost::text_from_nbt` (`crates/sunrise-mod-vocab/src/host/text.rs`) now accepts an empty typed array (`[B;]`, `[I;]`, `[L;]`) as a value in the old map form of a player object's `properties`, as an empty list, because `NbtOps.getList` reads it that way for `ExtraCodecs.PROPERTY_MAP` (#7106). A non-empty typed array there is still refused.

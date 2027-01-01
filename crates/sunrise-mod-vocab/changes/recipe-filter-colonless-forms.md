# Recipe filters keep colonless globs and bare item forms

#7169: the typed recipe filters keep two forms the file loader took before them. `RecipePattern::parse` accepts a glob without a colon (`*_planks`), matched against the whole id; `RecipeItem::parse` reads an item or tag without a colon as `minecraft`'s (`stick` is `minecraft:stick`, `#logs` is `#minecraft:logs`), and a recipe's own bare reference in a valid item slot matches it. An empty namespace (`:stick`) is still refused in text and on the wire; an id pattern with neither a colon nor a `*` is still refused.

Nothing to change: these inputs were refused before and are accepted now.

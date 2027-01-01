# Cross-line proof fixture

One small mod made for whichever game line the test builds it for. It has:

- a **native part**: `BlockPart::random_tick` on the block `cross_line_proof:ticker`, attached in
  `Hooks::register`;
- **content**: that block, the item `cross_line_proof:token` and the recipe that crafts it
  (`data/` and `assets/`).

`sunrise-mod.toml` carries the placeholders `GAME` and `HEAD` in `[native]`; no file here names a game line.
The tests copy the folder and fill them in:

- `crates/sunrise-mod-package/tests/cross_line_proof.rs` reads the copy with the line-aware loader: it
  loads on its own line and is refused on another, naming both. No SDK is needed.
- `crates/cargo-sunrise-mod/tests/cross_line_proof.rs` (daily, `own-sdk`) builds the copy against the run's
  SDK and starts a dedicated server with it, then offers the same installation the package made for
  another line: the game must refuse it, naming both lines.

At startup the mod reports what it found in the loaded game and ends the run, as the other native fixtures
of the daily do (`m2m_mod_events`, `convention_tags`).

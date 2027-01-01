# `FakeHost` answers `ServerHost::world_dir` from the folder a test sets

`testing::FakeHost` now answers `ConfigServerHost::world_dir` instead of panicking, so a test can run code
that keeps its own data beside the world:

- a fresh fake answers `None`, as the method's doc says when no world is open;
- setting `host.world_dir` to `Some(folder)` answers that folder.

The fake creates nothing on disk: a test passes a temporary folder it owns. `world_dir` is the only method
of the `config` area the fake answers; the rest keep panicking by name.

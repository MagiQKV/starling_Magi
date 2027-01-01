# Send and observe payloads with `FakeHost`

`testing::with_registered_mods` installs a mod list's registered Parts (including payload
declarations) for a test closure and restores the prior thread-local Parts, controller, pose and
dispatch scopes on exit, refusal or unwind, so tokens handed out by `Hooks::register` stay live
inside the closure without calling private fixtures.

Typed clientbound `send`, `send_to_all`, explicit-recipient sends (`players_send_payload`,
`send_bundled_payloads`) and `PayloadBundle::send` / `send_to_all` now reach `FakeHost` instead of
panicking (level, near, chunk and entity recipient-discovery defaults still panic).
`PayloadTokensHost` answers from the installed load (`StaleToken` for tokens this load's registrar
did not hand out), and `PayloadsBackendMut` / `PayloadsServerHost` validate bundles through the
shared vocabulary validator and record each entry in `FakeHost::payloads` as a `FakePayload`
(`player`, `id`, `bytes`), answering `Queued` or the accepted count.

A `PlayerRef` the fake no longer has online answers `StaleEpoch` and records nothing, a bundle
records its entries in bundle order, and `FakeHost::payloads` joins `FakeHost::journal` (changing
the test-only field type to `FakeJournal<(FakePlayers, FakeLevel, FakeMenus, Vec<FakePayload>, Attachments)>`)
so an aborted transaction leaves no send behind.

//! The menus fake: blockless mod menus opened on a test host, their live data, and closes.
use super::{FakeHost, FakePlayers};
use crate::prelude::{MenusBackendMut, PlayerMenusBackend, PlayerMenusBackendMut};
use crate::{Hand, MenuDataRefusal, MenuKey, MenuRef, ModMenuOpen, OpenMenuError, PlayerRef, Text};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};

/// Opening bytes a [`ModMenuOpen`] carries at most under the fixture's 32 KiB cap.
const MAX_MENU_EXTRA: usize = 32 * 1024;

static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

fn next_generation() -> u64 {
    NEXT_GENERATION.fetch_add(1, Ordering::Relaxed)
}

fn player_key(player: PlayerRef) -> (u128, u64) {
    (player.uuid(), player.record().get())
}

// no wire: in-process testing harness state, not a mod boundary payload.
/// One blockless mod menu opened on a [`FakeHost`], its request fields, and live data slots.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct FakeModMenu {
    /// The live handle while it is open. It goes stale at the next open or close.
    pub menu: MenuRef,
    /// The declared content menu type it was opened as.
    pub kind: MenuKey,
    /// The title it was opened with.
    pub title: Text,
    /// Its one-time opening bytes.
    pub extra: Vec<u8>,
    /// Its live data, one entry per declared data slot.
    pub data: Vec<i32>,
    /// The screen position it was opened with, if any.
    pub pos: Option<[i32; 3]>,
    /// The hand its opener supplied, if any.
    pub hand: Option<Hand>,
}

// no wire: in-process testing harness state, not a mod boundary payload.
/// Blockless mod menus opened on a [`FakeHost`], with deferred transactional opens and closes.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct FakeMenus {
    /// Each player's open menu, by UUID, verified against their active `PlayerRef`.
    open: BTreeMap<u128, FakeModMenu>,
    /// Opens and closes requested inside a transaction, settled in order at root commit.
    staged: Vec<PendingMenuAction>,
    /// Each player identity's last window id (`ServerPlayer::containerCounter`).
    counters: BTreeMap<(u128, u64), i32>,
    /// Each player identity's live menu generation, unique across fakes.
    generations: BTreeMap<(u128, u64), u64>,
    /// Baseline generation for players with no open or closed menu yet on this fake.
    base_generation: u64,
    /// Next negative window id for staged open handles.
    next_staged: i32,
}

impl Default for FakeMenus {
    fn default() -> Self {
        Self {
            open: BTreeMap::new(),
            staged: Vec::new(),
            counters: BTreeMap::new(),
            generations: BTreeMap::new(),
            base_generation: next_generation(),
            next_staged: 0,
        }
    }
}

#[derive(Clone, Debug)]
enum PendingMenuAction {
    Open(OpenRequest),
    Close(MenuRef),
}

#[derive(Clone, Debug)]
struct OpenRequest {
    player: PlayerRef,
    kind: MenuKey,
    title: Text,
    extra: Vec<u8>,
    data: Vec<i32>,
    pos: Option<[i32; 3]>,
    hand: Option<Hand>,
}

impl FakeMenus {
    /// The open menu `menu` names, or `None` once it closed or was replaced.
    pub fn get(&self, menu: MenuRef) -> Option<&FakeModMenu> {
        self.open
            .get(&menu.player.uuid())
            .filter(|open| open.menu == menu)
    }
    /// The menu `player` has open, or `None` while they have only their inventory menu.
    pub fn for_player(&self, player: PlayerRef) -> Option<&FakeModMenu> {
        self.open
            .get(&player.uuid())
            .filter(|open| open.menu.player == player)
    }
    /// Every open menu, by player UUID.
    pub fn iter(&self) -> impl Iterator<Item = &FakeModMenu> {
        self.open.values()
    }

    /// The player's current menu handle: the open menu, or window 0 (their inventory menu).
    fn container_menu(&self, player: PlayerRef) -> MenuRef {
        self.for_player(player).map_or_else(
            || crate::__private::game::menu_ref(player, 0, self.generation(player)),
            |open| open.menu,
        )
    }
    fn generation(&self, player: PlayerRef) -> u64 {
        self.generations
            .get(&player_key(player))
            .copied()
            .unwrap_or(self.base_generation)
    }
    fn is_live_open(&self, menu: MenuRef) -> bool {
        menu.window > 0
            && self
                .open
                .get(&menu.player.uuid())
                .is_some_and(|open| open.menu == menu)
    }
    /// Install `request` as the player's live menu, replacing any previous one.
    fn install(&mut self, request: OpenRequest) -> MenuRef {
        let key = player_key(request.player);
        let counter = self.counters.entry(key).or_insert(0);
        *counter = *counter % 100 + 1;
        let generation = next_generation();
        self.generations.insert(key, generation);
        let menu = crate::__private::game::menu_ref(request.player, *counter, generation);
        self.open.insert(
            request.player.uuid(),
            FakeModMenu {
                menu,
                kind: request.kind,
                title: request.title,
                extra: request.extra,
                data: request.data,
                pos: request.pos,
                hand: request.hand,
            },
        );
        menu
    }
    /// Hold `request` for the outermost commit and return the staged handle naming it.
    fn stage_open(&mut self, request: OpenRequest) -> MenuRef {
        self.next_staged = self
            .next_staged
            .checked_sub(1)
            .filter(|&next| next < 0)
            .unwrap_or(-1);
        let staged = crate::__private::game::menu_ref(request.player, self.next_staged, 0);
        self.staged.push(PendingMenuAction::Open(request));
        staged
    }
    /// Hold a close of `menu` for the outermost commit while keeping the live menu visible.
    fn stage_close(&mut self, menu: MenuRef) -> bool {
        if !self.is_live_open(menu) {
            return false;
        }
        self.staged.push(PendingMenuAction::Close(menu));
        true
    }
    /// Settle staged opens and closes in request order once the outermost transaction committed.
    pub(super) fn commit_staged(&mut self, players: &FakePlayers) {
        for action in std::mem::take(&mut self.staged) {
            match action {
                PendingMenuAction::Open(request) => {
                    if players.resolve(request.player).is_some() {
                        self.install(request);
                    }
                }
                PendingMenuAction::Close(menu) => {
                    if players.resolve(menu.player).is_some() {
                        self.close(menu);
                    }
                }
            }
        }
    }
    /// Close `menu` if it is the player's live menu and it is not their inventory menu.
    fn close(&mut self, menu: MenuRef) -> bool {
        if !self.is_live_open(menu) {
            return false;
        }
        self.open.remove(&menu.player.uuid());
        self.generations
            .insert(player_key(menu.player), next_generation());
        true
    }
}

impl FakeHost {
    /// Validate the fixture subset of open checks and install or defer the menu request.
    fn open_mod_menu(
        &mut self,
        player: PlayerRef,
        request: ModMenuOpen,
    ) -> Result<Option<MenuRef>, OpenMenuError> {
        let id = crate::content::registry_keys::menu_key_id(request.menu)
            .ok_or(OpenMenuError::NotModMenu)?;
        let data_slots = self
            .registries
            .menu_data_slots(&id)
            .ok_or(OpenMenuError::NotModMenu)?;
        if request.data.len() != data_slots {
            return Err(OpenMenuError::DataCountMismatch);
        }
        if request.extra.len() > MAX_MENU_EXTRA {
            return Err(OpenMenuError::TooLarge);
        }
        self.players
            .resolve(player)
            .ok_or(OpenMenuError::PlayerUnavailable)?;
        let open = OpenRequest {
            player,
            kind: request.menu,
            title: request.title,
            extra: request.extra,
            data: request.data,
            pos: request.pos,
            hand: request.opening_hand,
        };
        if self.journal.depth() == 0 {
            return Ok(Some(self.menus.install(open)));
        }
        Ok(Some(self.menus.stage_open(open)))
    }
}

impl PlayerMenusBackend for FakeHost {
    /// The player's open mod menu, or their inventory menu (window 0) when none is open.
    fn player_container_menu(&self, player: PlayerRef) -> Option<MenuRef> {
        self.players.resolve(player)?;
        Some(self.menus.container_menu(player))
    }
}

impl PlayerMenusBackendMut for FakeHost {
    /// Opens a blockless mod menu after fixture-subset checks, deferring during a transaction.
    fn player_open_mod_menu(
        &mut self,
        player: PlayerRef,
        request: ModMenuOpen,
    ) -> Result<Option<MenuRef>, OpenMenuError> {
        self.open_mod_menu(player, request)
    }
}

impl MenusBackendMut for FakeHost {
    /// Closes the live mod menu, or defers the close until commit during a transaction.
    fn menu_close_container(&mut self, menu: MenuRef) -> bool {
        if self.players.resolve(menu.player).is_none() {
            return false;
        }
        if self.journal.depth() == 0 {
            self.menus.close(menu)
        } else {
            self.menus.stage_close(menu)
        }
    }
    /// Writes a live menu data slot, returning whether the value changed.
    fn menu_set_data_slot(
        &mut self,
        menu: MenuRef,
        index: usize,
        value: i32,
    ) -> Result<bool, MenuDataRefusal> {
        if self.players.resolve(menu.player).is_none()
            || menu.generation != self.menus.generation(menu.player)
        {
            return Err(MenuDataRefusal::Stale);
        }
        if menu.window < 0 {
            // A staged open identity, never a live window.
            return Err(MenuDataRefusal::Stale);
        }
        if menu.window == 0 {
            // The player's own inventory menu has no data slots to write.
            return Err(MenuDataRefusal::Unsupported);
        }
        let Some(open) = self.menus.open.get_mut(&menu.player.uuid()) else {
            return Err(MenuDataRefusal::Stale);
        };
        if open.menu != menu {
            return Err(MenuDataRefusal::Stale);
        }
        let Some(slot) = open.data.get_mut(index) else {
            return Err(MenuDataRefusal::InvalidIndex);
        };
        let changed = *slot != value;
        *slot = value;
        Ok(changed)
    }
}

#[cfg(test)]
mod tests {
    use crate::prelude::{KeysHost, PlayersHost};
    use crate::testing::FakeHost;
    use crate::{Hand, MenuDataRefusal, MenuKey, ModMenuOpen, OpenMenuError, PlayerRef, Text};

    /// A request for the fake's two-data-slot `test:status` menu.
    fn status(kind: MenuKey) -> ModMenuOpen {
        let mut request = ModMenuOpen::new(kind, Text::literal("Machine status"));
        request.data = vec![-80_000, 7];
        request
    }

    fn status_kind(host: &mut FakeHost) -> MenuKey {
        host.registries.menu_type("test:status", 2).unwrap()
    }

    fn joined() -> (FakeHost, PlayerRef) {
        let mut host = FakeHost::new();
        host.join(1, 10);
        let player = host.player(1).unwrap();
        (host, player)
    }

    #[test]
    fn a_declared_menu_type_is_listed_by_key_and_found_by_id_before_opening() {
        let (mut host, player) = joined();
        let first = host.registries.menu_type("test:alpha", 0).unwrap();
        let second = host.registries.menu_type("test:status", 2).unwrap();

        assert_eq!(host.menu_keys(), [first, second], "declaration order");
        assert_eq!(first.id(&host).as_deref(), Some("test:alpha"));
        assert_eq!(second.id(&host).as_deref(), Some("test:status"));
        let found = host
            .menu_keys()
            .into_iter()
            .find(|key| key.id(&host).as_deref() == Some("test:status"))
            .unwrap();
        let menu = player
            .open_mod_menu(&mut host, status(found))
            .unwrap()
            .unwrap();
        assert_eq!(host.menus.get(menu).unwrap().kind, second);
    }

    #[test]
    fn menu_declarations_stay_isolated_across_fake_hosts_for_disjoint_and_overlapping_types() {
        let (mut host_a, player_a) = joined();
        let (mut host_b, player_b) = joined();
        if crate::parts::installed().is_none() {
            crate::parts::install_input(
                crate::__private::parts_installation::InstalledInput::default(),
            );
        }
        crate::content::registry_keys::resolve_menus(["test:shared_table_entry"]).unwrap();
        let table_before = crate::content::registry_keys::menu_keys();

        let a_only = host_a.registries.menu_type("test:only_a", 1).unwrap();
        let a_shared = host_a.registries.menu_type("test:overlap", 2).unwrap();
        let b_only = host_b.registries.menu_type("test:only_b", 0).unwrap();
        let b_shared = host_b.registries.menu_type("test:overlap", 3).unwrap();

        assert_eq!(host_a.menu_keys(), [a_only, a_shared]);
        assert_eq!(host_b.menu_keys(), [b_only, b_shared]);
        assert_eq!(a_shared, b_shared);
        assert_eq!(crate::content::registry_keys::menu_keys(), table_before);

        assert_eq!(
            player_a.open_mod_menu(&mut host_a, ModMenuOpen::new(b_only, Text::literal("x"))),
            Err(OpenMenuError::NotModMenu)
        );
        assert_eq!(
            player_b.open_mod_menu(&mut host_b, ModMenuOpen::new(a_only, Text::literal("x"))),
            Err(OpenMenuError::NotModMenu)
        );

        let three_slots = || {
            let mut request = ModMenuOpen::new(b_shared, Text::literal("overlap"));
            request.data = vec![1, 2, 3];
            request
        };
        assert_eq!(
            player_a.open_mod_menu(&mut host_a, three_slots()),
            Err(OpenMenuError::DataCountMismatch)
        );
        assert!(player_b.open_mod_menu(&mut host_b, three_slots()).is_ok());
    }

    #[test]
    fn failed_menu_type_declaration_does_not_poison_retry_and_bare_ids_normalize() {
        let (mut host, player) = joined();
        assert!(host.registries.menu_type("Not Valid", 2).is_err());
        assert!(host.menu_keys().is_empty());

        let bare = host.registries.menu_type("bare_status", 2).unwrap();
        assert_eq!(bare.id(&host).as_deref(), Some("minecraft:bare_status"));
        assert_eq!(host.menu_keys(), [bare]);

        let updated = host
            .registries
            .menu_type("minecraft:bare_status", 3)
            .unwrap();
        assert_eq!(updated, bare);
        assert_eq!(host.menu_keys(), [bare]);

        let mut request = ModMenuOpen::new(bare, Text::literal("Normalized"));
        request.data = vec![10, 20, 30];
        let menu = player.open_mod_menu(&mut host, request).unwrap().unwrap();
        assert_eq!(host.menus.get(menu).unwrap().data, [10, 20, 30]);
    }

    #[test]
    fn opening_a_blockless_mod_menu_records_the_request_and_installs_it() {
        let (mut host, player) = joined();
        let kind = status_kind(&mut host);
        let mut request = ModMenuOpen::new(kind, Text::literal("Machine status"));
        request.extra = vec![1, 2, 3];
        request.data = vec![-80_000, 7];
        request.pos = Some([1, 64, 2]);
        request.opening_hand = Some(Hand::Main);

        let menu = player.open_mod_menu(&mut host, request).unwrap().unwrap();

        assert_eq!(player.container_menu(&host), Some(menu));
        let opened = host.menus.get(menu).expect("the opened menu is kept");
        assert_eq!(opened.kind, kind);
        assert_eq!(opened.title, Text::literal("Machine status"));
        assert_eq!(opened.extra, [1, 2, 3]);
        assert_eq!(opened.data, [-80_000, 7]);
        assert_eq!(opened.pos, Some([1, 64, 2]));
        assert_eq!(opened.hand, Some(Hand::Main));
    }

    #[test]
    fn opening_accepts_32_kib_extra_and_refused_replacement_keeps_existing_menu() {
        let (mut host, player) = joined();
        let kind = status_kind(&mut host);
        let mut max_extra = status(kind);
        max_extra.extra = vec![0x5a; 32 * 1024];

        let existing = player.open_mod_menu(&mut host, max_extra).unwrap().unwrap();
        assert_eq!(host.menus.get(existing).unwrap().extra.len(), 32 * 1024);

        let mut oversized = status(kind);
        oversized.extra = vec![0; 32 * 1024 + 1];
        assert_eq!(
            player.open_mod_menu(&mut host, oversized),
            Err(OpenMenuError::TooLarge)
        );
        assert_eq!(player.container_menu(&host), Some(existing));
        assert_eq!(host.menus.get(existing).unwrap().data, [-80_000, 7]);
        assert_eq!(existing.set_data_slot(&mut host, 0, 42), Ok(true));
    }

    #[test]
    fn opening_refuses_an_undeclared_type_a_wrong_data_count_oversized_extra_and_an_offline_player()
    {
        let (mut host, player) = joined();
        let kind = status_kind(&mut host);

        // A resolved menu key this fake never declared is refused as NotModMenu.
        crate::content::registry_keys::resolve_menus(["test:status", "test:other"]).unwrap();
        let undeclared = crate::content::registry_keys::menu_keys()[1];
        assert_eq!(
            player.open_mod_menu(&mut host, ModMenuOpen::new(undeclared, Text::literal("x"))),
            Err(OpenMenuError::NotModMenu)
        );

        let mut short = ModMenuOpen::new(kind, Text::literal("x"));
        short.data = vec![1];
        assert_eq!(
            player.open_mod_menu(&mut host, short),
            Err(OpenMenuError::DataCountMismatch)
        );

        let mut oversized = ModMenuOpen::new(kind, Text::literal("x"));
        oversized.data = vec![1, 2];
        oversized.extra = vec![0; 32 * 1024 + 1];
        assert_eq!(
            player.open_mod_menu(&mut host, oversized),
            Err(OpenMenuError::TooLarge)
        );

        let mut elsewhere = FakeHost::new();
        elsewhere.join(2, 20);
        let offline = elsewhere.player(2).unwrap();
        assert_eq!(
            offline.open_mod_menu(&mut host, status(kind)),
            Err(OpenMenuError::PlayerUnavailable)
        );
    }

    #[test]
    fn an_open_inside_a_transaction_installs_at_the_outermost_commit_and_an_abort_keeps_the_old_menu()
     {
        let (mut host, player) = joined();
        let kind = status_kind(&mut host);
        let first = player
            .open_mod_menu(&mut host, status(kind))
            .unwrap()
            .unwrap();

        let staged = host.with_test_transaction(|host, _| {
            let mut request = ModMenuOpen::new(kind, Text::literal("replaced"));
            request.data = vec![3, 4];
            let staged = player.open_mod_menu(&mut *host, request).unwrap().unwrap();
            assert_eq!(
                player.container_menu(&*host),
                Some(first),
                "the old menu stays live"
            );
            assert_eq!(
                staged.set_data_slot(&mut *host, 0, 5),
                Err(MenuDataRefusal::Stale),
                "a staged handle changes no live menu"
            );
            (false, staged)
        });
        assert_eq!(player.container_menu(&host), Some(first));
        assert!(host.menus.get(staged).is_none());

        let staged = host.with_test_transaction(|host, _| {
            let mut request = ModMenuOpen::new(kind, Text::literal("replaced"));
            request.data = vec![3, 4];
            let staged = player.open_mod_menu(&mut *host, request).unwrap().unwrap();
            (true, staged)
        });
        let second = player.container_menu(&host).unwrap();
        assert_ne!(second, staged, "the committed menu is the live handle");
        assert!(host.menus.get(staged).is_none());
        assert!(host.menus.get(first).is_none());
        assert_eq!(host.menus.get(second).unwrap().data, [3, 4]);
    }

    #[test]
    fn closing_inside_a_transaction_defers_until_root_commit_and_keeps_reads_and_writes_live() {
        let (mut host, player) = joined();
        let kind = status_kind(&mut host);
        let first = player
            .open_mod_menu(&mut host, status(kind))
            .unwrap()
            .unwrap();

        // Aborting a transaction with a deferred close keeps the menu open and restores its data.
        host.with_test_transaction(|host, _| {
            assert!(first.close_container(&mut *host));
            assert_eq!(player.container_menu(&*host), Some(first));
            assert_eq!(first.set_data_slot(&mut *host, 0, 99), Ok(true));
            assert_eq!(host.menus.get(first).unwrap().data, [99, 7]);
            (false, ())
        });
        assert_eq!(player.container_menu(&host), Some(first));
        assert_eq!(host.menus.get(first).unwrap().data, [-80_000, 7]);

        // An aborted inner close does not take effect when the outer transaction commits.
        host.with_test_transaction(|host, _| {
            host.with_test_transaction(|host, _| {
                assert!(first.close_container(&mut *host));
                (false, ())
            });
            assert_eq!(player.container_menu(&*host), Some(first));
            (true, ())
        });
        assert_eq!(player.container_menu(&host), Some(first));

        // A committed inner close stays deferred until the outer transaction settles.
        host.with_test_transaction(|host, _| {
            host.with_test_transaction(|host, _| {
                assert!(first.close_container(&mut *host));
                (true, ())
            });
            assert_eq!(player.container_menu(&*host), Some(first));
            assert_eq!(first.set_data_slot(&mut *host, 0, 55), Ok(true));
            (false, ())
        });
        assert_eq!(player.container_menu(&host), Some(first));
        assert_eq!(host.menus.get(first).unwrap().data, [-80_000, 7]);

        // Committing both nested transactions closes the menu at root settlement.
        host.with_test_transaction(|host, _| {
            host.with_test_transaction(|host, _| {
                assert!(first.close_container(&mut *host));
                (true, ())
            });
            assert_eq!(player.container_menu(&*host), Some(first));
            assert_eq!(first.set_data_slot(&mut *host, 0, 77), Ok(true));
            (true, ())
        });
        assert!(host.menus.get(first).is_none());
        assert_ne!(player.container_menu(&host), Some(first));
        assert_eq!(
            first.set_data_slot(&mut host, 0, 1),
            Err(MenuDataRefusal::Stale)
        );
    }

    #[test]
    fn deferred_close_and_open_settle_in_order_matching_addressed_generation() {
        let (mut host, player) = joined();
        let kind = status_kind(&mut host);
        let first = player
            .open_mod_menu(&mut host, status(kind))
            .unwrap()
            .unwrap();

        // Closing the old menu then opening a replacement leaves the replacement open.
        host.with_test_transaction(|host, _| {
            assert!(first.close_container(&mut *host));
            let mut next = ModMenuOpen::new(kind, Text::literal("after close"));
            next.data = vec![11, 12];
            player.open_mod_menu(&mut *host, next).unwrap().unwrap();
            (true, ())
        });
        let second = player.container_menu(&host).unwrap();
        assert_ne!(second, first);
        assert_eq!(host.menus.get(second).unwrap().data, [11, 12]);

        // Opening a replacement then closing the still-live prior handle leaves the replacement open.
        host.with_test_transaction(|host, _| {
            let mut next = ModMenuOpen::new(kind, Text::literal("before close"));
            next.data = vec![21, 22];
            let staged = player.open_mod_menu(&mut *host, next).unwrap().unwrap();
            assert!(!staged.close_container(&mut *host));
            assert!(second.close_container(&mut *host));
            (true, ())
        });
        let third = player.container_menu(&host).unwrap();
        assert_ne!(third, second);
        assert_eq!(host.menus.get(third).unwrap().data, [21, 22]);
        assert!(host.menus.get(second).is_none());
    }

    #[test]
    fn menu_handles_do_not_cross_talk_between_independent_fake_hosts() {
        let (mut host_a, player_a) = joined();
        let (mut host_b, player_b) = joined();
        let kind_a = status_kind(&mut host_a);
        let kind_b = status_kind(&mut host_b);

        let inv_a = player_a.container_menu(&host_a).unwrap();
        let inv_b = player_b.container_menu(&host_b).unwrap();
        assert_ne!(inv_a, inv_b);
        assert_eq!(
            inv_a.set_data_slot(&mut host_b, 0, 1),
            Err(MenuDataRefusal::Stale)
        );

        let menu_a = player_a
            .open_mod_menu(&mut host_a, status(kind_a))
            .unwrap()
            .unwrap();
        let menu_b = player_b
            .open_mod_menu(&mut host_b, status(kind_b))
            .unwrap()
            .unwrap();
        assert_ne!(menu_a, menu_b);
        assert!(host_b.menus.get(menu_a).is_none());
        assert_eq!(
            menu_a.set_data_slot(&mut host_b, 0, 99),
            Err(MenuDataRefusal::Stale)
        );
        assert_eq!(host_b.menus.get(menu_b).unwrap().data, [-80_000, 7]);
        assert!(!menu_a.close_container(&mut host_b));
        assert!(host_b.menus.get(menu_b).is_some());
    }

    #[test]
    fn changing_a_players_entity_id_invalidates_their_previous_menu_record() {
        let (mut host, player) = joined();
        let kind = status_kind(&mut host);
        let first = player
            .open_mod_menu(&mut host, status(kind))
            .unwrap()
            .unwrap();

        host.players = Default::default();
        host.join(1, 20);
        let changed = host.player(1).unwrap();
        assert!(player.container_menu(&host).is_none());
        assert!(host.menus.for_player(changed).is_none());

        let inventory = changed.container_menu(&host).unwrap();
        assert_ne!(inventory, first);
        assert_eq!(
            inventory.set_data_slot(&mut host, 0, 1),
            Err(MenuDataRefusal::Unsupported)
        );
        assert_eq!(
            first.set_data_slot(&mut host, 0, 1),
            Err(MenuDataRefusal::Stale)
        );
        assert!(!first.close_container(&mut host));

        let second = changed
            .open_mod_menu(&mut host, status(kind))
            .unwrap()
            .unwrap();
        assert_eq!(host.menus.for_player(changed).unwrap().menu, second);
        assert!(host.menus.get(first).is_none());
        assert_eq!(second.set_data_slot(&mut host, 0, 42), Ok(true));
        assert_eq!(host.menus.iter().count(), 1);
    }

    #[test]
    fn setting_a_data_slot_writes_the_live_value_and_refuses_stale_undeclared_and_the_inventory_menu()
     {
        let (mut host, player) = joined();
        let kind = status_kind(&mut host);
        let menu = player
            .open_mod_menu(&mut host, status(kind))
            .unwrap()
            .unwrap();

        assert_eq!(menu.set_data_slot(&mut host, 0, 9), Ok(true));
        assert_eq!(host.menus.get(menu).unwrap().data, [9, 7]);
        assert_eq!(menu.set_data_slot(&mut host, 0, 9), Ok(false));
        assert_eq!(
            menu.set_data_slot(&mut host, 2, 1),
            Err(MenuDataRefusal::InvalidIndex)
        );

        assert!(menu.close_container(&mut host));
        let inventory = player.container_menu(&host).unwrap();
        assert_eq!(
            menu.set_data_slot(&mut host, 0, 1),
            Err(MenuDataRefusal::Stale)
        );
        assert_eq!(
            inventory.set_data_slot(&mut host, 0, 1),
            Err(MenuDataRefusal::Unsupported)
        );
    }

    #[test]
    fn a_data_write_inside_a_transaction_is_pending_and_an_abort_restores_it() {
        let (mut host, player) = joined();
        let kind = status_kind(&mut host);
        let menu = player
            .open_mod_menu(&mut host, status(kind))
            .unwrap()
            .unwrap();

        host.with_test_transaction(|host, _| {
            assert_eq!(menu.set_data_slot(&mut *host, 0, 9), Ok(true));
            assert_eq!(host.menus.get(menu).unwrap().data, [9, 7]);
            assert_eq!(menu.set_data_slot(&mut *host, 0, 9), Ok(false));
            (false, ())
        });
        assert_eq!(host.menus.get(menu).unwrap().data, [-80_000, 7]);
    }

    #[test]
    fn closing_a_menu_removes_it_and_refuses_the_inventory_menu_and_a_stale_handle() {
        let (mut host, player) = joined();
        let kind = status_kind(&mut host);
        let menu = player
            .open_mod_menu(&mut host, status(kind))
            .unwrap()
            .unwrap();

        assert!(menu.close_container(&mut host));
        assert!(host.menus.get(menu).is_none());
        assert!(host.menus.iter().next().is_none());
        let inventory = player.container_menu(&host).unwrap();
        assert!(!menu.close_container(&mut host), "a closed handle is stale");
        assert!(
            !inventory.close_container(&mut host),
            "the inventory menu never opened"
        );
    }
}

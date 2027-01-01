use crate::game::server_side::lan_menus::MenuTarget;
use sunrise_sim::menu::{Menu as EngineMenu, MutationStamp, Snapshot};
use {
    crate::game::ServerGame, sunrise_gameplay_common::game::transactions::decision::ActionTarget,
    sunrise_gameplay_common::game::transactions::decision::Admission,
    sunrise_gameplay_common::game::transactions::decision::GameHost,
    sunrise_gameplay_common::game::transactions::decision::InvalidReason,
    sunrise_gameplay_common::game::transactions::decision::Journal,
    sunrise_gameplay_common::game::transactions::decision::MenuId,
    sunrise_gameplay_common::game::transactions::decision::Outcome,
    sunrise_gameplay_common::game::transactions::decision::OwnerStamp,
    sunrise_gameplay_common::game::transactions::decision::StaleReason,
    sunrise_gameplay_common::game::transactions::decision::engine::KeptOwner,
    sunrise_gameplay_common::game::transactions::decision::engine::Target,
};

/// The inventory menu a decision acts on: its exact player, body and window, and the owner instance admitted.
#[derive(Clone, Copy)]
pub struct ServerDecisionTarget {
    menu: MenuTarget,
    id: MenuId,
}

pub struct EngineReads {
    owner: OwnerStamp,
    value: MutationStamp,
    menu: EngineMenu,
}

/// The lower menu planner supplies already frozen values. None is no action,
/// which consumes the decision without dispatch. Effects remain in After.
pub struct EnginePlan(pub Option<Snapshot>);

impl ServerDecisionTarget {
    /// Check the active action before looking in a slot that an outer action
    /// might have lifted. A missing menu is never the reentrancy mechanism.
    pub fn admit(
        game: &ServerGame<'_>,
        lp: &crate::game::server_side::ServerTurn,
        conn: u32,
    ) -> Result<Self, Admission> {
        if game.transactions.frames.iter().any(|frame| {
            frame
                .action
                .as_ref()
                .and_then(|action| frame.actions.owners.get(&action.menu))
                .is_some_and(|kept| kept.target.conn == conn)
        }) {
            return Err(Admission::Busy);
        }
        let menu = MenuTarget::capture(game, conn).ok_or(Admission::MissingHolder)?;
        let menus = menu.read(game, lp).ok_or(Admission::MissingHolder)?;
        Ok(Self {
            menu,
            id: menus.crafting.inventory.id(),
        })
    }

    pub fn owner_id(&self) -> MenuId {
        self.id
    }

    pub fn read<'a>(
        &self,
        game: &'a ServerGame<'_>,
        lp: &'a crate::game::server_side::ServerTurn,
    ) -> Option<(OwnerStamp, &'a EngineMenu)> {
        let inventory = &self.menu.read(game, lp)?.crafting.inventory;
        Some((inventory.stamp(), inventory.as_deref()?))
    }

    /// Every route must use this boundary before taking or mutating its owner.
    /// First-write snapshots merge into the existing Host transaction journal.
    pub fn edit<R>(
        &self,
        game: &mut ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        edit: impl FnOnce(&mut EngineMenu) -> R,
    ) -> Option<R> {
        if self.read(game, lp)?.0.id != self.id {
            return None;
        }
        self.keep_in(game, lp);
        let menus = self.menu.apply(game, lp)?;
        let menu = menus.crafting.inventory.as_deref_mut()?;
        Some(edit(menu))
    }

    fn keep_in(&self, game: &mut ServerGame<'_>, lp: &crate::game::server_side::ServerTurn) {
        let Some(level) = game.transactions.last() else {
            return;
        };
        if level.actions.owners.contains_key(&self.id) {
            return;
        }
        let Some(menus) = self.menu.read(game, lp) else {
            return;
        };
        let value = (*menus.crafting.inventory).clone();
        game.transactions.last_mut().unwrap().actions.owners.insert(
            self.id,
            KeptOwner {
                target: Target {
                    conn: self.menu.conn(),
                    id: self.id,
                },
                value,
            },
        );
    }
}

fn rollback_kept_owner(
    kept: KeptOwner,
    game: &mut ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
) {
    let Some(menus) = game.guest_menus_mut(lp, kept.target.conn) else {
        return;
    };
    menus.crafting.inventory.restore(kept.value);
}

pub(in crate::game) fn rollback_in(
    mut journal: Journal,
    game: &mut ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
) {
    for kept in journal.take_owners() {
        rollback_kept_owner(kept, game, lp);
    }
    journal.rollback();
}

impl<'a, 'g> ActionTarget<GameHost<'a, 'g, ServerGame<'g>>> for ServerDecisionTarget {
    type Reads = EngineReads;
    type View = EngineMenu;
    type Plan = EnginePlan;
    type Frozen = EnginePlan;

    fn id(&self) -> MenuId {
        self.owner_id()
    }

    fn keep(
        &self,
        lp: &mut crate::game::server_side::ServerTurn,
        host: &mut GameHost<'a, 'g, ServerGame<'g>>,
    ) {
        self.keep_in(host.game, lp);
    }

    fn capture(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        host: &GameHost<'a, 'g, ServerGame<'g>>,
    ) -> Result<EngineReads, Outcome> {
        let (owner, menu) = self
            .read(host.game, lp)
            .ok_or(Outcome::Stale(StaleReason::MenuInstance))?;
        if owner.id != self.id {
            return Err(Outcome::Stale(StaleReason::MenuInstance));
        }
        Ok(EngineReads {
            owner,
            value: menu.mutation_stamp(),
            menu: menu.clone(),
        })
    }

    fn view(reads: &EngineReads) -> &EngineMenu {
        &reads.menu
    }

    fn freeze(&self, _reads: &EngineReads, plan: EnginePlan) -> Result<EnginePlan, InvalidReason> {
        Ok(plan)
    }

    fn empty(plan: &EnginePlan) -> bool {
        plan.0.is_none()
    }

    fn validate(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        host: &GameHost<'a, 'g, ServerGame<'g>>,
        reads: &EngineReads,
    ) -> Result<(), Outcome> {
        self.menu.validate(host.game)?;
        let (owner, menu) = self
            .read(host.game, lp)
            .ok_or(Outcome::Stale(StaleReason::MenuInstance))?;
        if owner != reads.owner {
            return Err(Outcome::Stale(StaleReason::MenuInstance));
        }
        if menu.mutation_stamp() != reads.value {
            return Err(Outcome::Stale(StaleReason::Mutation));
        }
        Ok(())
    }

    fn apply(
        &self,
        lp: &mut crate::game::server_side::ServerTurn,
        host: &mut GameHost<'a, 'g, ServerGame<'g>>,
        plan: EnginePlan,
    ) {
        if let Some(snapshot) = plan.0 {
            self.edit(host.game, lp, |menu| menu.restore(snapshot))
                .expect("validated live menu owner");
        }
    }
}

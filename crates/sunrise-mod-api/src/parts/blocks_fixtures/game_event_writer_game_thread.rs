/// Install a part on glass that, when a lever neighbour changes, emits `minecraft:block_change`
/// at its own centre and an unknown event from the in-line level writer, recording each answer,
/// and a mod that records every `vanilla_game_event` it hears, for real-game tests.
pub fn game_event_writer_game_thread() {
    struct Emitter {
        lever: BlockKey,
    }
    #[mod_api::sunrise_part]
    impl BlockPart for Emitter {
        fn neighbor_changed(
            &self,
            level: &mut dyn crate::LevelWriteHost,
            event: &mut crate::NeighborChangedEvent,
        ) {
            if event.changed != self.lever {
                return;
            }
            let at = [
                f64::from(event.pos.x) + 0.5,
                f64::from(event.pos.y) + 0.5,
                f64::from(event.pos.z) + 0.5,
            ];
            let answers = ["minecraft:block_change", "test:unknown"]
                .map(|id| level.game_event(id, at, crate::GameEventContext::default()));
            GAME_EVENT_ANSWERS.with(|r| r.borrow_mut().push(answers));
        }
    }
    struct EmitterMod;
    #[mod_api::__subscriptions]
    impl Hooks for EmitterMod {
        fn register(&self, r: &mut dyn Registrar, _: &crate::RegistrationContext) {
            let glass = r.block_key("minecraft:glass");
            let lever = r.block_key("minecraft:lever");
            r.block_part(glass, Emitter { lever });
        }
        fn vanilla_game_event(
            &self,
            _: &mut dyn crate::ServerHost,
            event: &mut crate::VanillaGameEventEvent<'_>,
        ) -> Flow {
            GAME_EVENTS_HEARD.with(|r| r.borrow_mut().push((event.pos, event.event.to_owned())));
            Flow::Continue
        }
    }
    let mods: crate::Mods = vec![ModEntry::new(
        "game_event_writer_test",
        Box::new(EmitterMod),
    )]
    .into();
    crate::__private::install(mods.clone());
    install_parts(&mods, &crate::parts::tests::rule_schema(), |_| false).unwrap();
    mark_game_thread();
}

std::thread_local! {
    static GAME_EVENT_ANSWERS: std::cell::RefCell<Vec<[bool; 2]>> = const { std::cell::RefCell::new(Vec::new()) };
    static GAME_EVENTS_HEARD: std::cell::RefCell<Vec<([f64; 3], String)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// What `LevelWriteHost::game_event` answered the emitting glass on this thread, per
/// `neighbor_changed` (`minecraft:block_change`, then the unknown event), taken.
pub fn game_event_answers() -> Vec<[bool; 2]> {
    GAME_EVENT_ANSWERS.with(|r| std::mem::take(&mut *r.borrow_mut()))
}

/// Every `vanilla_game_event` heard on this thread, with its position, taken.
pub fn game_events_heard() -> Vec<([f64; 3], String)> {
    GAME_EVENTS_HEARD.with(|r| std::mem::take(&mut *r.borrow_mut()))
}

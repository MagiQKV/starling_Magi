/// A reequip part: records the stacks, hand, slot and answer it was given, mutates local inputs, and sets its own answer.
struct ReequipProbe(bool, Arc<Mutex<Vec<(u32, u32, bool, bool)>>>);

impl ItemPart for ReequipProbe {
    fn item_subscribed(&self) -> &'static [Option<HookId>] {
        &[Some(HookId::ShouldCauseReequipAnimation)]
    }
    fn should_cause_reequip_animation(
        &self,
        _: &dyn ClientHost,
        event: &mut ShouldCauseReequipAnimationEvent<'_>,
    ) {
        assert!(matches!(event.hand, Hand::Main));
        let _: EquipmentSlot = event.slot;
        self.1.lock().unwrap().push((
            event.stack.count(),
            event.old.count(),
            event.slot_changed,
            event.reequip,
        ));
        event.hand = Hand::Off;
        event.slot_changed = false;
        event.reequip = self.0;
    }
}

#[test]
fn reequip_parts_start_from_vanillas_answer_and_answer_in_turn() {
    install(Vec::<ModEntry>::new().into());
    let heard = Arc::new(Mutex::new(Vec::new()));
    install_parts(Parts {
        items: [false, true]
            .map(|answer| leak(ReequipProbe(answer, heard.clone())) as &dyn ItemPart)
            .into(),
        ..Default::default()
    });
    let incoming = ItemStack {
        item: "fixture:apple".into(),
        count: 2,
    };
    let shown = ItemStack {
        item: "fixture:stick".into(),
        count: 1,
    };
    let mut reequip = true;
    dispatch_should_cause_reequip_animation(
        &TestHost,
        &incoming,
        &shown,
        Hand::Main,
        EquipmentSlot,
        true,
        &mut reequip,
    );
    // Each part gets fresh engine inputs, while the first part's `reequip` answer carries to the next.
    assert!(reequip);
    assert_eq!(
        *heard.lock().unwrap(),
        [(2, 1, true, true), (2, 1, true, false)]
    );
    install_parts(Parts::default());
}

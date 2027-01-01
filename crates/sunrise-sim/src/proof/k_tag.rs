//! PR-3 W2: the pure K-TAG authority, its live write borrow, the exact UTF-16 tag view and the record's body route.
#[cfg(test)]
mod tests {
    use crate::lan::player_record::PlayerBody;
    use crate::lan::{BodyCell, BodyState, HealthApply, PlayerBodies as _, TestSlab};
    use crate::motion::PlayerMotion;
    use crate::store::entity_store::{EntityStore, PlayerSyncedBody};
    use crate::store::level_lifetime::{LevelLives, LevelRegistryPin as _};
    use crate::store::occupant::ServerOccupant;
    use crate::store::owner::ServerDirectory;
    use crate::store::tags::{
        BodyUndoTags, LiveTagsMut, MAX_ENTITY_TAGS, TagAuthority, TagSet, TagUndoSlot,
    };
    use sunrise_core::{LevelKey, geometry::Vec3, nbt::JavaString};

    fn js(text: &str) -> JavaString {
        JavaString::from(text)
    }

    fn order(set: &TagSet) -> Vec<String> {
        set.iter().map(JavaString::to_string_lossy).collect()
    }

    fn numbered(count: usize) -> Vec<JavaString> {
        (0..count).map(|i| js(&format!("t{i}"))).collect()
    }

    fn fillers() -> Vec<JavaString> {
        (0..11).map(|i| js(&format!("filler{i}"))).collect()
    }

    fn with_slot<R>(
        set: &mut TagSet,
        f: impl FnOnce(&mut LiveTagsMut<'_>) -> R,
    ) -> (R, Vec<BodyUndoTags>) {
        let mut taken = false;
        let mut saved = Vec::new();
        let mut sink = |undo: BodyUndoTags| saved.push(undo);
        let out = {
            let mut live = LiveTagsMut::new(set, Some(TagUndoSlot::new(&mut taken, &mut sink)));
            f(&mut live)
        };
        (out, saved)
    }

    fn grown_a_and_p() -> TagSet {
        let mut set = TagAuthority::load_fresh(["a", "p"].map(js));
        let fillers = fillers();
        let mut live = LiveTagsMut::new(&mut set, None);
        for filler in &fillers {
            assert!(live.add(filler.clone()));
        }
        for filler in &fillers {
            assert!(live.remove(filler));
        }
        set
    }

    #[test]
    fn load_fresh_inserts_in_nbt_order_with_no_cap_and_collapses_duplicates() {
        let loaded = TagAuthority::load_fresh(numbered(MAX_ENTITY_TAGS + 76));
        assert_eq!(loaded.len(), MAX_ENTITY_TAGS + 76);
        let twice = TagAuthority::load_fresh(["a", "p", "a"].map(js));
        assert_eq!(twice.len(), 2);
        assert_eq!(order(&twice), ["p", "a"]);
    }

    #[test]
    fn a_lone_surrogate_tag_stays_distinct_and_round_trips_through_save_order() {
        let set = TagAuthority::load_fresh([JavaString(vec![0xFFFD]), JavaString(vec![0xD800])]);
        assert_eq!(set.len(), 2);
        let view = TagAuthority::view(&set);
        let expected: [&[u16]; 2] = [&[0xD800], &[0xFFFD]];
        assert!(view.iter_utf16().eq(expected));
        assert!(view.contains_utf16(&[0xD800]) && view.contains_utf16(&[0xFFFD]));
        let saved = TagAuthority::encode_in_order(&set);
        assert_eq!(saved, [JavaString(vec![0xD800]), JavaString(vec![0xFFFD])]);
        assert_eq!(TagAuthority::load_fresh(saved), set);
        let lone = TagAuthority::load_fresh([JavaString(vec![0xD800])]);
        let lone_view = TagAuthority::view(&lone);
        assert!(!lone_view.contains("\u{fffd}") && !lone_view.contains_utf16(&[0xFFFD]));
    }

    #[test]
    fn respawn_copy_adds_in_traversal_order_and_truncates_at_the_cap() {
        let loaded = TagAuthority::load_fresh(numbered(MAX_ENTITY_TAGS + 76));
        let mut respawned = TagSet::default();
        TagAuthority::copy_by_add(&loaded, &mut respawned);
        assert_eq!(respawned.len(), MAX_ENTITY_TAGS);
        let mut expected = TagSet::default();
        expected.extend(loaded.iter().take(MAX_ENTITY_TAGS).cloned());
        assert_eq!(respawned, expected);
        assert!(
            loaded
                .iter()
                .skip(MAX_ENTITY_TAGS)
                .all(|tag| !respawned.contains(tag))
        );
    }

    #[test]
    fn a_tag_add_that_resized_the_set_rolls_back_to_the_exact_pre_frame_buckets() {
        let mut set = TagAuthority::load_fresh(["a", "p"].map(js));
        assert_eq!(order(&set), ["p", "a"]);
        let pre = set.clone();
        let fillers = fillers();
        let (_, mut saved) = with_slot(&mut set, |live| {
            for filler in &fillers {
                assert!(live.add(filler.clone()));
            }
            for filler in &fillers {
                assert!(live.remove(filler));
            }
        });
        assert_eq!(saved.len(), 1);
        assert_eq!(set.len(), 2);
        assert_eq!(order(&set), ["a", "p"]);
        assert_ne!(set, pre);
        let restored = saved.remove(0).0;
        assert_eq!(restored, pre);
        assert_eq!(order(&restored), ["p", "a"]);
    }

    #[test]
    fn a_refused_add_takes_no_snapshot_and_a_reload_ignores_the_cap() {
        let mut set = TagAuthority::load_fresh(numbered(MAX_ENTITY_TAGS));
        let pre = set.clone();
        let (refusals, saved) = with_slot(&mut set, |live| {
            let at_cap = live.add(js("overflow"));
            live.reload_in_place(numbered(MAX_ENTITY_TAGS + 76));
            (at_cap, live.add(js("overflow-after-reload")))
        });
        assert_eq!(refusals, (false, false));
        assert_eq!(set.len(), MAX_ENTITY_TAGS + 76);
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].0, pre);
    }

    #[test]
    fn two_borrows_in_one_frame_share_the_snapshot_flag() {
        let mut set = TagAuthority::load_fresh([js("x")]);
        let pre = set.clone();
        let mut taken = false;
        let mut saved = Vec::new();
        let mut sink = |undo: BodyUndoTags| saved.push(undo);
        {
            let slot = TagUndoSlot::new(&mut taken, &mut sink);
            assert!(LiveTagsMut::new(&mut set, Some(slot)).add(js("a")));
        }
        {
            let slot = TagUndoSlot::new(&mut taken, &mut sink);
            assert!(LiveTagsMut::new(&mut set, Some(slot)).add(js("b")));
        }
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].0, pre);
        assert_eq!(set.len(), 3);
    }

    #[test]
    fn the_view_compares_by_membership_and_iterates_in_set_traversal_order() {
        let fresh = TagAuthority::load_fresh(["a", "p"].map(js));
        let grown = grown_a_and_p();
        assert_ne!(fresh, grown);
        let (fresh_view, grown_view) = (TagAuthority::view(&fresh), TagAuthority::view(&grown));
        assert_eq!(fresh_view, grown_view);
        assert!(!fresh_view.iter_utf16().eq(grown_view.iter_utf16()));
        let mut live_set = fresh.clone();
        let mut live = LiveTagsMut::new(&mut live_set, None);
        assert!(live.add(js("z")));
        assert!(live.view().contains("z") && live.view().contains_utf16(&[0x7A]));
        let viewed: Vec<Vec<u16>> = live.view().iter_utf16().map(<[u16]>::to_vec).collect();
        let traversal: Vec<Vec<u16>> = live.set().iter().map(|tag| tag.0.clone()).collect();
        assert_eq!(viewed, traversal);
        assert_ne!(live.view(), fresh_view);
    }

    #[test]
    fn a_record_without_a_settled_body_takes_tag_and_food_writes_through_its_cell() {
        let mut state = BodyState::default();
        let mut heard = (20, 5.0);
        let mut cell = BodyCell::new(&mut state, &mut heard);
        {
            let mut tags = cell.tags_mut();
            assert!(tags.add(js("a")) && !tags.add(js("a")));
            for tag in numbered(MAX_ENTITY_TAGS - 1) {
                assert!(tags.add(tag));
            }
            assert!(!tags.add(js("overflow")));
        }
        assert!(cell.tags().contains("a") && cell.view().tags().contains_utf16(&[0x61]));
        assert!(!cell.tags().contains("overflow"));
        assert!(cell.tags_mut().remove(&js("a")));
        assert!(!cell.tags().contains("a"));
        cell.set_food_level(7);
        cell.set_saturation(2.0);
        cell.set_exhaustion(1.5);
        cell.edit_food(|food| food.add_exhaustion(0.5));
        let view = cell.view();
        assert_eq!(
            (view.food(), view.saturation(), view.exhaustion()),
            (7, 2.0, 2.0)
        );
        assert!(cell.motion().is_none() && !cell.pending());
        assert_eq!(heard, (7, 2.0));
        assert!(state.as_ref().is_none() && state.is_none() && state.entity().is_none());
    }

    #[test]
    #[ignore = "daily"]
    fn tag_writes_keep_one_authority_and_set_order_from_bodyless_through_staging_to_live() {
        let v = crate::test_fixtures::prepared_vanilla();
        let mut state = BodyState::default();
        let mut heard = (20, 5.0);
        let held_order;
        {
            let mut cell = BodyCell::new(&mut state, &mut heard);
            assert!(cell.tags_mut().add(js("a")));
            cell.install(|_| Box::new(PlayerMotion::new(&v.motion, Vec3::ZERO)));
            assert!(cell.pending() && cell.tags().contains("a"));
            assert!(cell.tags_mut().add(js("b")));
            let body = cell.state().staging_entity().expect("a staged body");
            assert!(body.cold().tags().is_empty());
            held_order = order(&TagAuthority::load_fresh(["a", "b"].map(js)));
            cell.settle(HealthApply::Always);
            assert!(!cell.pending() && cell.tags().contains("a") && cell.tags().contains("b"));
            let live = cell.state().entity().expect("a settled body");
            assert_eq!(order(live.cold().tags()), held_order);
            assert!(cell.tags_mut().add(js("c")) && cell.tags_mut().remove(&js("a")));
            assert!(!cell.tags().contains("a") && cell.tags().contains("c"));
            let live = cell.state().entity().expect("a settled body");
            assert!(
                live.cold().tags().contains(&js("c")) && !live.cold().tags().contains(&js("a"))
            );
        }
        let pre_replace_order = order(state.entity().expect("live").cold().tags());
        let pre_replace_guard = state.current_guard().expect("live guard");
        let taken = state.take_live().expect("a settled body");
        assert!(state.entity().is_none() && state.current_guard().is_none());
        let mut other_state = BodyState::live(PlayerMotion::new(&v.motion, Vec3::ZERO));
        let foreign_taken = other_state.take_live().expect("other live");
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                state.restore_taken(foreign_taken);
            }))
            .is_err(),
            "restore_taken refuses another record's detached body while detached"
        );
        state.restore_taken(taken);
        assert_eq!(state.current_guard(), Some(pre_replace_guard));
        assert_eq!(
            order(state.entity().expect("restored").cold().tags()),
            pre_replace_order
        );
        let mut third_state = BodyState::live(PlayerMotion::new(&v.motion, Vec3::ZERO));
        let live_refusal_taken = third_state.take_live().expect("third live");
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                state.restore_taken(live_refusal_taken);
            }))
            .is_err(),
            "restore_taken never replaces a live body"
        );
        let wiped_motion = PlayerMotion::new(&v.motion, Vec3::ZERO);
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                state.set_live(wiped_motion);
            }))
            .is_err(),
            "set_live never replaces a live body"
        );
        let wiped_boxed = Box::new(PlayerMotion::new(&v.motion, Vec3::ZERO));
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                state.set_live_boxed(wiped_boxed);
            }))
            .is_err(),
            "set_live_boxed never replaces a live body"
        );
        assert_eq!(state.current_guard(), Some(pre_replace_guard));
        assert_eq!(
            order(state.entity().expect("live after refusals").cold().tags()),
            pre_replace_order
        );
        let mut slab = TestSlab::new();
        let (key, other) = (slab.alloc(), slab.alloc());
        {
            let mut body = slab.body_parts(key).expect("a fresh key is live").body;
            assert!(body.tags_mut().add(js("b")));
            assert!(body.tags_mut().add(js("c")));
            body.install(|_| Box::new(PlayerMotion::new(&v.motion, Vec3::ZERO)));
            assert!(body.current_guard().is_none());
            body.settle(HealthApply::Always);
        }
        let first = slab.current_player_body(key).expect("settled body guard");
        let foreign = PlayerBody {
            key: other,
            ..first
        };
        let mut lives = LevelLives::default();
        let lifetime = lives.open(LevelKey::OVERWORLD);
        let mut dir = ServerDirectory::default();
        let mut store = EntityStore::<ServerOccupant>::new(lifetime);
        {
            let pin = lives.pin(store.lifetime()).expect("open");
            let mut edit = store.edit_server_direct(&mut dir, pin);
            assert_eq!(
                edit.register_player_body(first, PlayerSyncedBody::new()),
                Ok(())
            );
            let mut bound = slab.bind_player_body(first).expect("matching live guard");
            assert_eq!(bound.player(), first);
            let mut live = edit.record_player(&mut bound).expect("admitted first body");
            assert!(live.with_tags(|tags| tags.add(js("first_only"))));
        }
        assert!(
            slab.bind_player_body(foreign).is_none(),
            "a record with no settled body never lends the live one of another"
        );
        assert!(
            slab.body_parts(key)
                .expect("live")
                .body
                .take_entity()
                .is_some()
        );
        assert!(slab.current_player_body(key).is_none());
        assert!(slab.bind_player_body(first).is_none());
        {
            let mut body = slab.body_parts(key).expect("live").body;
            body.install(|_| Box::new(PlayerMotion::new(&v.motion, Vec3::ZERO)));
            body.settle(HealthApply::Always);
        }
        let second = slab.current_player_body(key).expect("replacement guard");
        assert_ne!(second.guard, first.guard);
        let second_order = order(
            slab.body_view(key)
                .expect("live")
                .body
                .state()
                .entity()
                .expect("replacement live")
                .cold()
                .tags(),
        );
        assert!(
            slab.bind_player_body(first).is_none(),
            "a stale same-key guard is refused even while still admitted in EntityStore"
        );
        assert_eq!(
            order(
                slab.body_view(key)
                    .expect("live")
                    .body
                    .state()
                    .entity()
                    .expect("replacement live")
                    .cold()
                    .tags()
            ),
            second_order
        );
        {
            let pin = lives.pin(store.lifetime()).expect("open");
            let mut edit = store.edit_server_direct(&mut dir, pin);
            let mut bound = slab.bind_player_body(second).expect("replacement guard");
            assert_eq!(bound.player(), second);
            assert!(edit.record_player(&mut bound).is_none());
            assert_eq!(
                edit.register_player_body(second, PlayerSyncedBody::new()),
                Ok(())
            );
            assert!(edit.record_player(&mut bound).is_some());
        }
        slab.body_parts(key)
            .expect("live")
            .body
            .enter_scoped_temporary(PlayerMotion::new(&v.motion, Vec3::ZERO));
        let temp1 = slab.current_player_body(key).expect("temp1 guard");
        assert_ne!(temp1.guard, first.guard);
        assert_ne!(temp1.guard, second.guard);
        assert!(slab.bind_player_body(second).is_none());
        assert!(slab.bind_player_body(temp1).is_some());
        slab.body_parts(key)
            .expect("live")
            .body
            .exit_scoped_temporary();
        assert_eq!(slab.current_player_body(key), Some(second));
        assert!(slab.bind_player_body(temp1).is_none());
        assert_eq!(
            order(
                slab.body_view(key)
                    .expect("live")
                    .body
                    .state()
                    .entity()
                    .expect("restored after temp1")
                    .cold()
                    .tags()
            ),
            second_order
        );
        slab.body_parts(key)
            .expect("live")
            .body
            .enter_scoped_temporary(PlayerMotion::new(&v.motion, Vec3::ZERO));
        let temp2 = slab.current_player_body(key).expect("temp2 guard");
        assert_ne!(temp2.guard, first.guard);
        assert_ne!(temp2.guard, second.guard);
        assert_ne!(temp2.guard, temp1.guard);
        slab.body_parts(key)
            .expect("live")
            .body
            .exit_scoped_temporary();
        assert_eq!(slab.current_player_body(key), Some(second));
        assert_eq!(
            order(
                slab.body_view(key)
                    .expect("live")
                    .body
                    .state()
                    .entity()
                    .expect("restored after temp2")
                    .cold()
                    .tags()
            ),
            second_order
        );
        assert!(
            slab.body_parts(key)
                .expect("live")
                .body
                .take_entity()
                .is_some()
        );
        assert!(slab.bind_player_body(second).is_none());
        let left = slab.body_view(key).expect("live").body.tags();
        assert!(left.contains("b") && left.contains("c") && left.contains("first_only"));
    }
}

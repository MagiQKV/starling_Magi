#![cfg(test)]
#[cfg(test)]
mod tests {
    use mod_api::Holder;
    use sunrise_core::{geometry::Vec3, nbt::Tag};
    use sunrise_gameplay::game::native_entity_refs::tests::with_game;
    use sunrise_mod_runtime::attachments::{AttachmentCodec, AttachmentError, AttachmentType};
    use sunrise_sim::mobs::{Mob, conversion::Params};

    static MARK: AttachmentType<i32> = AttachmentType {
        namespace: "conversion_test",
        name: "mark",
        default: || 0,
        codec: Some(AttachmentCodec {
            encode: |n, _| Ok(Some([("n".into(), Tag::Int(*n))].into())),
            decode: |tag, _| match tag.get_str("n") {
                Some(Tag::Int(n)) => Ok(*n),
                _ => Err(AttachmentError::Decode),
            },
        }),
        copy_on_death: false,
        sync_codec: None,
    };
    static LOOSE: AttachmentType<i32> = AttachmentType {
        namespace: "conversion_test",
        name: "loose",
        default: || 0,
        codec: None,
        copy_on_death: false,
        sync_codec: None,
    };

    /// A villager struck into a witch keeps the attachment that has a codec and leaves the
    /// one without behind (`copyAttachmentsFrom(villager, false)`).
    #[test]
    #[ignore = "daily"]
    fn a_converted_mob_keeps_its_serializable_attachments() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                let kind = game
                    .res
                    .mob_types()
                    .get("minecraft:villager")
                    .unwrap()
                    .clone();
                let villager = Mob::new(kind, 0.0);
                let base = sunrise_sim::store::base::EntityBase::new(
                    mod_api::EntityId::new(500).unwrap(),
                    villager.kind.type_key,
                    [0, 0, 0, 500],
                    Vec3::new(0.5, 64.0, 0.5),
                    sunrise_sim::store::base::DEFAULT_MAX_AIR,
                );
                let villager_key = game.admit_new_mob(
                    lp,
                    base,
                    sunrise_sim::store::cold::ColdBase::new(),
                    villager.clone(),
                );
                MARK.set(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Holder::Entity(500),
                    7,
                )
                .unwrap();
                LOOSE
                    .set(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        Holder::Entity(500),
                        3,
                    )
                    .unwrap();
                let params = Params {
                    keep_equipment: false,
                    preserve_can_pick_up_loot: false,
                };
                let witch = game
                    .convert_to(
                        lp,
                        villager_key,
                        &villager,
                        "minecraft:witch",
                        params,
                        false,
                        |_, _lp, _| {},
                    )
                    .unwrap();
                assert_eq!(
                    MARK.get_existing(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        Holder::Entity(witch)
                    ),
                    Ok(Some(7))
                );
                assert_eq!(
                    LOOSE.get_existing(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        Holder::Entity(witch)
                    ),
                    Ok(None)
                );
            });
        });
    }
}

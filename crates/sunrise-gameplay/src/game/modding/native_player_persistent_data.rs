//! Scoped access to the compound mods keep on a server player (NeoForge's
//! `Entity.getPersistentData`).
use crate::game::server_side::player_resolve::PlayerHome;
use mod_api::{Compound, JavaString, PlayerPersistentDataError, PlayerRef, Tag};
use sunrise_core::nbt::{Limits, clone_tag};
use sunrise_sim::lan::PlayerProgress as _;

/// Whether the record's saved data is in the turn's boxes: the actor's, or a leased console's.
fn in_turn(home: PlayerHome) -> bool {
    matches!(
        home,
        PlayerHome::Actor | PlayerHome::Console { leased: true }
    )
}

/// The key NeoForge writes the mods' compound under in the player file.
const PERSISTENT_DATA: &str = "NeoForgeData";
/// The entry a death respawn and the first End exit carry over.
const PLAYER_PERSISTED: &str = "PlayerPersisted";

/// Check one new subtree at its real depth in the player file, including the compound wrappers
/// that NBT emits for mixed lists and single empty-key compounds inside compound lists.
fn check_saved_value(tag: &Tag, depth: usize) -> Result<(), PlayerPersistentDataError> {
    use PlayerPersistentDataError::{InvalidNbt, TooDeep};
    let limit = Limits::saved().max_depth;
    if depth >= limit && matches!(tag, Tag::Compound(_) | Tag::List(_)) {
        return Err(TooDeep);
    }
    match tag {
        Tag::End => Err(InvalidNbt),
        Tag::String(s) if s.modified_utf8_len() > usize::from(u16::MAX) => Err(InvalidNbt),
        Tag::ByteArray(values) if i32::try_from(values.len()).is_err() => Err(InvalidNbt),
        Tag::IntArray(values) if i32::try_from(values.len()).is_err() => Err(InvalidNbt),
        Tag::LongArray(values) if i32::try_from(values.len()).is_err() => Err(InvalidNbt),
        Tag::Compound(data) => {
            for (key, value) in data {
                if key.modified_utf8_len() > usize::from(u16::MAX) {
                    return Err(InvalidNbt);
                }
                check_saved_value(value, depth + 1)?;
            }
            Ok(())
        }
        Tag::List(values) => {
            if i32::try_from(values.len()).is_err() {
                return Err(InvalidNbt);
            }
            let compound_list = values.first().is_some_and(|first| {
                first.id() == 10 || values.iter().skip(1).any(|value| value.id() != first.id())
            });
            for value in values {
                let wrapped = compound_list
                    && match value {
                        Tag::Compound(data) => {
                            data.len() == 1
                                && data.keys().next().is_some_and(|key| key.0.is_empty())
                        }
                        _ => true,
                    };
                if wrapped && depth + 1 >= limit {
                    return Err(TooDeep);
                }
                check_saved_value(value, depth + 1 + usize::from(wrapped))?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Borrow the `NeoForgeData` persistent-data compound from a saved player root tag, if present.
pub(in crate::game) fn persistent_data_compound(saved: Option<&Tag>) -> Option<&Compound> {
    match saved?.get(PERSISTENT_DATA)? {
        Tag::Compound(data) => Some(data),
        _ => None,
    }
}

impl crate::game::ServerGame<'_> {
    /// The mods' compound on a player: the acting player's saved data is the level's for their
    /// turn, another's is their record's.
    pub(in crate::game) fn player_persistent_data<'a>(
        &'a self,
        lp: &'a crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> Option<&'a Compound> {
        if !self.common.is_logical_server() {
            return None;
        }
        let record = self.player_handle_key(lp, player)?;
        let target = self.resolve_player(lp, record).ok()?;
        let saved = if in_turn(target.home) {
            lp.pl.data.persistent.as_ref()
        } else {
            self.server
                .players
                .progress_view(record)?
                .data
                .persistent
                .as_ref()
        };
        persistent_data_compound(saved)
    }

    /// Edits one checked key directly on the acting player's or guest's saved compound, so
    /// living and dead online players both accept edits (NeoForge's `Entity.getPersistentData`).
    /// Only the submitted value needs to be copied.
    pub(in crate::game) fn player_set_persistent_data_key(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        key: &JavaString,
        value: Option<&Tag>,
    ) -> Result<(), PlayerPersistentDataError> {
        if !self.common.is_logical_server() {
            return Err(PlayerPersistentDataError::Client);
        }
        let record = self
            .player_handle_key(lp, player)
            .ok_or(PlayerPersistentDataError::Stale)?;
        let target = self
            .resolve_player(lp, record)
            .map_err(|_| PlayerPersistentDataError::Stale)?;
        if let Some(value) = value {
            if key.modified_utf8_len() > usize::from(u16::MAX) {
                return Err(PlayerPersistentDataError::InvalidNbt);
            }
            // The root is at depth 0, NeoForgeData at depth 1, and this entry at depth 2.
            check_saved_value(value, 2)?;
        }
        let has_key = |saved: Option<&Tag>| {
            matches!(
                saved.and_then(|tag| tag.get(PERSISTENT_DATA)),
                Some(Tag::Compound(data)) if data.contains_key(key)
            )
        };
        let edit = |saved: &mut Option<Tag>| {
            if let Some(Tag::Compound(data)) =
                saved.as_mut().and_then(|tag| tag.get_mut(PERSISTENT_DATA))
            {
                match value {
                    Some(value) => {
                        let value = clone_tag(value);
                        if let Some(entry) = data.get_mut(key) {
                            *entry = value;
                        } else {
                            data.insert(key.clone(), value);
                        }
                    }
                    None => {
                        data.remove(key);
                    }
                }
            } else if let Some(value) = value {
                let data = Tag::Compound(Compound::from([(key.clone(), clone_tag(value))]));
                if let Some(Tag::Compound(root)) = saved {
                    root.insert(PERSISTENT_DATA.into(), data);
                } else {
                    *saved = Some(Tag::compound([(PERSISTENT_DATA, data)]));
                }
            }
        };
        if in_turn(target.home) {
            if value.is_none() && !has_key(lp.pl.data.persistent.as_ref()) {
                return Ok(());
            }
            self.journal_player_extra(lp, player.uuid());
            edit(&mut lp.pl.data.persistent);
            return Ok(());
        }
        if value.is_none() {
            let progress = self
                .server
                .players
                .progress_view(record)
                .ok_or(PlayerPersistentDataError::Stale)?;
            if !has_key(progress.data.persistent.as_ref()) {
                return Ok(());
            }
        }
        let row = self.server.lan.as_ref().and_then(|host| {
            let guest = self.player_key_row(record)?;
            host.hub.guests.connection_index(guest.conn)
        });
        match row {
            Some(index) => self.journal_parked_player_extra(index),
            None => self.journal_player_extra(lp, player.uuid()),
        }
        let mut players = crate::game::server_side::players::ServerPlayers::new(
            &mut self.server.players,
            &mut lp.common.pl,
            &mut lp.pl,
        );
        let progress = players
            .progress_parts(record)
            .ok_or(PlayerPersistentDataError::Stale)?;
        edit(&mut progress.data.persistent);
        Ok(())
    }

    /// `PlayerList.respawn` after a death and after a first exit from the End: of the saved
    /// compound only `PlayerPersisted` goes to the new player (NeoForge's
    /// `PlayerEvent.Clone` keeps that sub-compound). Called before the respawn's clone event.
    pub(in crate::game::server_side) fn keep_only_player_persisted(&mut self, conn: u32) {
        let Some(key) = self
            .server
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn))
            .map(|g| g.player)
        else {
            return;
        };
        if let Some(record) = self.server.players.get_mut(key) {
            keep_player_persisted(&mut record.server.data.persistent);
        }
    }
}

/// Carries only `PlayerPersisted`, whatever its type. With no data to carry, the new
/// player has no stored compound.
fn keep_player_persisted(saved: &mut Option<Tag>) {
    let Some(Tag::Compound(root)) = saved else {
        return;
    };
    let data_key = PERSISTENT_DATA.into();
    let persisted_key = PLAYER_PERSISTED.into();
    if let Some(Tag::Compound(data)) = root.get_mut(&data_key)
        && let Some(value) = data.remove(&persisted_key)
    {
        *data = Compound::from([(persisted_key, value)]);
    } else {
        root.remove(&data_key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved(entries: Vec<(&str, Tag)>) -> Option<Tag> {
        let mut data = Compound::new();
        for (key, tag) in entries {
            data.insert(key.into(), tag);
        }
        let mut saved = Compound::new();
        saved.insert("Other".into(), Tag::Int(1));
        saved.insert(PERSISTENT_DATA.into(), Tag::Compound(data));
        Some(Tag::Compound(saved))
    }

    #[test]
    fn saved_depth_counts_mixed_list_wrappers() {
        fn mixed_at_depth(depth: usize) -> Tag {
            // The sole empty-key compound has to be wrapped, as does the scalar.
            let mut tag = Tag::List(vec![Tag::compound([("", Tag::Int(1))]), Tag::Int(2)]);
            for _ in 2..depth {
                tag = Tag::compound([("next", tag)]);
            }
            tag
        }
        // An entry starts at 2. A list at 509 can hold the wrapper at 510 and
        // its compound at 511. Pushing the list one deeper puts that compound at 512.
        assert_eq!(check_saved_value(&mixed_at_depth(509), 2), Ok(()));
        assert_eq!(
            check_saved_value(&mixed_at_depth(510), 2),
            Err(PlayerPersistentDataError::TooDeep)
        );
    }

    /// Only `PlayerPersisted` is kept, of any type; the player file's other keys stay.
    #[test]
    fn only_player_persisted_is_kept_whatever_its_type() {
        let mut compound = saved(vec![
            ("lost", Tag::Int(1)),
            (PLAYER_PERSISTED, Tag::String("kept".into())),
        ]);
        keep_player_persisted(&mut compound);
        assert_eq!(
            compound,
            saved(vec![(PLAYER_PERSISTED, Tag::String("kept".into()))])
        );
        let mut none = saved(vec![("lost", Tag::Int(1))]);
        keep_player_persisted(&mut none);
        let Some(Tag::Compound(root)) = &none else {
            panic!("the player file stays")
        };
        assert!(
            root.get(&PERSISTENT_DATA.into()).is_none(),
            "nothing kept, no key"
        );
        assert_eq!(root.get_str("Other"), Some(&Tag::Int(1)));
    }
}

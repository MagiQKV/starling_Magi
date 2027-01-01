use serde_json::json;
use std::sync::Arc;
use sunrise_gameplay_common::game::blockctl::BlockctlGameExt1;
use sunrise_gameplay_common::game::creatures::CreaturesControlGameExt1 as _;
use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;
use sunrise_gameplay_common::game::remote::RemoteStatusGameExt1 as _;
use sunrise_gameplay_common::game::{
    lan_common::LanSettings,
    owner_link::{ControlRequest, OwnerRequest, Snapshot},
};

const OWNER_LEVEL_REFUSED: &str = "the owner's level cannot be entered";

#[cfg(feature = "test-support")]
pub type ClientHandoff<'a> =
    dyn FnMut(&mut crate::game::ServerGame<'_>, &mut crate::game::server_side::ServerTurn) + 'a;

#[cfg(feature = "test-support")]
type TestTask = Box<
    dyn FnOnce(
            &mut crate::game::ServerGame<'_>,
            &mut crate::game::server_side::ServerTurn,
            &mut ClientHandoff<'_>,
        ) + Send,
>;

#[cfg(feature = "test-support")]
pub fn test_owner_request(
    task: impl FnOnce(
        &mut crate::game::ServerGame<'_>,
        &mut crate::game::server_side::ServerTurn,
        &mut ClientHandoff<'_>,
    ) + Send
    + 'static,
) -> OwnerRequest {
    let task: TestTask = Box::new(task);
    OwnerRequest::TestTask(Box::new(task))
}

impl crate::game::ServerGame<'_> {
    /// Answers one request of the window, on the server thread.
    pub fn serve_owner_request(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        request: OwnerRequest,
    ) {
        self.dispatch_owner_request(
            lp,
            request,
            #[cfg(feature = "test-support")]
            &mut |_, _| panic!("no client handoff on the server thread"),
        );
    }

    #[inline(always)]
    pub(in crate::game) fn dispatch_owner_request(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        request: OwnerRequest,
        #[cfg(feature = "test-support")] handoff: &mut ClientHandoff<'_>,
    ) {
        match request {
            OwnerRequest::Publish(settings, reply) => {
                let _ = reply.send(self.publish(lp, settings));
            }
            OwnerRequest::Unpublish(reply) => {
                let _ = reply.send(self.unpublish(lp));
            }
            OwnerRequest::LanStatus(reply) => {
                let _ = reply.send(self.lan_status(lp));
            }
            OwnerRequest::ServerOptions(reply) => {
                let _ = reply.send(self.server_options(lp));
            }
            OwnerRequest::ApplyWorldOptions {
                before,
                wanted,
                done,
            } => {
                let outcome = self.apply_world_options_server(lp, &before, &wanted);
                let _ = done.send(outcome);
            }
            OwnerRequest::LodSource(dim, reply) => {
                let _ = reply.send(self.lod_source_in(lp, dim));
            }
            OwnerRequest::SetPregen(enabled) => self.set_pregen_commands(lp, enabled),
            OwnerRequest::ReloadMods(reload) => self.apply_mods_reload(lp, *reload),
            OwnerRequest::StartServerCapture(target, live, reply) => {
                let started = self.start_server_capture(lp, target, live);
                match reply {
                    Some(reply) => {
                        let _ = reply.send(started);
                    }
                    None => {
                        if let Err(e) = started {
                            log::warn!("Sunrise: the server thread is not captured: {e}");
                        }
                    }
                }
            }
            OwnerRequest::StopServerCapture(reason, reply) => {
                self.stop_server_capture(lp, reason, reply)
            }
            OwnerRequest::MarkServerCapture(name) => self.mark_server_capture(&name),
            OwnerRequest::Control(request) => self.serve_control_request(lp, request),
            OwnerRequest::SaveForBackground => self.save_for_background_here(lp),
            #[cfg(any())]
            OwnerRequest::InTest(task) => task(self),
            #[cfg(feature = "test-support")]
            OwnerRequest::TestTask(task) => {
                let task = task.downcast::<TestTask>().expect("owner test task type");
                task(self, lp, handoff);
            }
        }
    }

    /// Answers one agent-control ask, on the server thread.
    fn serve_control_request(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        request: ControlRequest,
    ) {
        match request {
            ControlRequest::Blocks { lo, hi, reply } => {
                let out = self
                    .in_owner_level(lp, |g, lp| g.blocks_json(&lp.common, lo, hi))
                    .unwrap_or_else(|_| json!({ "error": OWNER_LEVEL_REFUSED }));
                let _ = reply.send(out);
            }
            ControlRequest::Simulation(reply) => {
                let out = self
                    .in_owner_level(lp, |g, lp| {
                        json!({ "game_time": g.level_data.game_time, "projectiles": g.projectiles_status(lp) })
                    })
                    .unwrap_or_else(|_| json!({ "error": OWNER_LEVEL_REFUSED }));
                let _ = reply.send(out);
            }
            ControlRequest::HoldServer { held, done } => {
                self.server.hold_server = held;
                let _ = done.send(());
            }
            ControlRequest::ConsoleCommand { command, reply } => {
                let _ = reply.send(self.owner_console_command(lp, &command));
            }
            ControlRequest::SetDayTime { time, done } => {
                self.common.set_day_time(&lp.common.lv, time);
                self.server_sync_hub_clocks(lp);
                let _ = done.send(());
            }
            ControlRequest::Summon {
                kind,
                at,
                baby,
                reply,
            } => {
                let id = self
                    .in_owner_level(lp, |g, lp| {
                        g.summon_command_mob(lp, &kind, Some(at), baby)
                            .map_err(|e| e.to_string())
                    })
                    .map_err(|_| OWNER_LEVEL_REFUSED.to_owned())
                    .and_then(|id| id);
                let _ = reply.send(id);
            }
            ControlRequest::MobsAt {
                radius,
                center,
                reply,
            } => {
                let out = self
                    .in_owner_level(lp, |g, lp| g.control_mobs_at(lp, radius, center))
                    .unwrap_or_else(|_| json!({ "error": OWNER_LEVEL_REFUSED }));
                let _ = reply.send(out);
            }
            ControlRequest::HurtLog(reply) => {
                let _ = reply.send(self.control_hurt_log(lp));
            }
            ControlRequest::Save { all, reply } => {
                let _ = reply.send(self.control_save(lp, all).map_err(|e| e.to_string()));
            }
            ControlRequest::BlockCommand { words, reply } => {
                let words: Vec<&str> = words.iter().map(String::as_str).collect();
                let out = self
                    .in_owner_level(lp, |g, lp| {
                        g.block_command_local(lp, &words).map_err(|e| e.to_string())
                    })
                    .map_err(|_| OWNER_LEVEL_REFUSED.to_owned())
                    .and_then(|out| out);
                let _ = reply.send(out);
            }
            ControlRequest::ServerSide(reply) => {
                let _ = reply.send(self.server_side(lp));
            }
            ControlRequest::MemorySample(request) => request.collect(|| self.server_side(lp)),
            ControlRequest::SetOp { name, level, reply } => {
                let _ = reply.send(self.lan_set_op(lp, &name, level));
            }
            ControlRequest::WorldRoot(reply) => {
                match self
                    .server
                    .session
                    .root()
                    .map_err(|e| e.to_string())
                    .and_then(|root| root.mod_world_dir().map_err(|e| e.to_string()))
                {
                    Ok(dir) => {
                        let _ = reply.send(dir);
                    }
                    Err(e) => log::warn!("no world directory to hand out: {e}"),
                }
            }
            ControlRequest::SaveThenWait { saved, copied } => {
                let _ = saved.send(self.save_game(lp).map_err(|e| e.to_string()));
                let _ = copied.recv();
            }
            ControlRequest::ShieldCooldown(reply) => {
                let out = self.in_owner_guest_turn(lp, |g, lp| g.shield_cooldown(lp));
                let _ = reply.send(out);
            }
            ControlRequest::Sculk { words, reply } => {
                let words: Vec<&str> = words.iter().map(String::as_str).collect();
                let out = self
                    .in_owner_guest_turn(lp, |g, lp| {
                        g.sculk_command(lp, &words).map_err(|e| e.to_string())
                    })
                    .and_then(|res| res);
                let _ = reply.send(out);
            }
            ControlRequest::DragonHurt { amount, reply } => {
                let out = self.in_owner_guest_turn(lp, |g, lp| {
                    let _ = g.hit_special(
                        lp,
                        sunrise_gameplay_common::game::dragon_common::SPECIAL,
                        amount,
                        true,
                        sunrise_sim::mobs::DamageKind::PlayerAttack,
                        None,
                    );
                });
                let _ = reply.send(out);
            }
            ControlRequest::StatusExtras(reply) => {
                let out = self.in_owner_guest_turn(lp, |g, lp| {
                    (
                        g.own_profile_uuid(lp)
                            .and_then(|owner| g.hook_status(&lp.common, owner)),
                        g.dragon_status(lp),
                    )
                });
                let _ = reply.send(out);
            }
            ControlRequest::GiveLevels { levels, reply } => {
                let out = self.in_owner_guest_turn(lp, |g, lp| {
                    g.give_levels(lp, levels);
                    lp.common.pl.experience.level
                });
                let _ = reply.send(out);
            }
            ControlRequest::StationEffect { effect, reply } => {
                let out = self.in_owner_guest_turn(lp, |g, lp| match effect {
                    None => {
                        let _ = g.remove_player_effects(lp, None);
                    }
                    Some(inst) => {
                        let _ = g.apply_player_effect(lp, inst);
                    }
                });
                if out.is_ok()
                    && let Some(host) = self.server.lan.as_mut()
                {
                    host.hub.sync_all_effects(
                        &crate::game::server_side::players::ServerPlayersRef::new(
                            &self.server.players,
                            &lp.common.pl,
                            &lp.pl,
                        ),
                    );
                }
                let _ = reply.send(out);
            }
        }
    }

    /// The command tree shows the pregen commands only while they are on.
    fn set_pregen_commands(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        enabled: bool,
    ) {
        use sunrise_command::vanilla;
        if self.common.ui.dispatcher.0.find("pregen").is_some() != enabled {
            vanilla::set_sunrise_commands(enabled);
            self.common.ui.dispatcher =
                super::chat_common::SessionDispatcher(Arc::new(vanilla::session_dispatcher(
                    &self.common.level.rule_registry,
                    &self.common.level.enabled_features,
                )));
            self.restore_native_commands();
            self.send_native_command_report(lp, true);
        }
    }

    pub(in crate::game::server_side) fn apply_world_options_server(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        before: &Snapshot,
        wanted: &Snapshot,
    ) -> (bool, Option<u16>) {
        if wanted.difficulty != before.difficulty {
            let name = sunrise_sim::world_options::DIFFICULTIES[usize::from(wanted.difficulty) & 3];
            self.as_console(lp, |g, lp| g.run_command(lp, &format!("difficulty {name}")));
        }
        if wanted.locked && !before.locked {
            self.common.level.difficulty_locked = true;
        }
        if wanted.default_mode != before.default_mode {
            self.set_default_game_mode(lp, wanted.default_mode);
        }
        if wanted.personal_mode != before.personal_mode {
            self.set_owner_mode(lp, wanted.personal_mode);
        }
        if wanted.cheats != before.cheats {
            self.set_allow_commands(wanted.cheats);
            self.owner_allow_commands(lp, wanted.cheats);
        }
        let mut closed = false;
        let settings_changed =
            wanted.guest_commands != before.guest_commands || wanted.force != before.force;
        if wanted.lan != before.lan || (wanted.lan && wanted.port != before.port) {
            closed = self.unpublish(lp);
            if wanted.lan {
                let _ = self.publish(
                    lp,
                    LanSettings {
                        port: wanted.port,
                        guest_commands: wanted.guest_commands,
                        force_game_mode: wanted.force,
                    },
                );
            }
        } else if settings_changed {
            self.lan_apply_settings(lp, wanted.guest_commands, wanted.force);
        }
        (closed, self.published_port())
    }
}

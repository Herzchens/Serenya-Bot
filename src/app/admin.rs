//! Voice recovery, statistics, diagnostics and Bot Owner administration.

use crate::tr;
use crate::ui::events::Event;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

use super::{App, Caller, Failed, Outcome, refuse};
use crate::commands::invocation::Invocation;
use crate::domain::input::format_time;
use crate::domain::perms::Denied;
use crate::logging::webhook::dropped_webhook_logs;
use crate::ui::reply::{Reply, counted};

/// Messages `cleanup` checks when not told, and at most.
const CLEANUP_DEFAULT: usize = 100;
const CLEANUP_MOST: usize = 2000;
const REPORT_LIFETIME: Duration = Duration::from_secs(10);

/// CPU share and resident memory of this process and its children.
pub(super) struct Usage {
    pub cpu_percent: f32,
    pub memory: u64,
    processes: usize,
}

async fn usage() -> Result<Usage, sysinfo::Error> {
    // Linux lists threads as processes too, and reading each takes most of the
    // time. They share the memory of theirs, so none is asked for.
    let kind = ProcessRefreshKind::nothing()
        .with_cpu()
        .with_memory()
        .without_tasks();
    let mut system = System::new()?;
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, kind);
    let root = Pid::from_u32(std::process::id());
    let mut tree = vec![root];
    let mut next = 0;
    while next < tree.len() {
        let parent = tree[next];
        next += 1;
        for (pid, process) in system.processes() {
            if process.parent() == Some(parent) && !tree.contains(pid) {
                tree.push(*pid);
            }
        }
    }
    // CPU usage is the difference between two samples.
    tokio::time::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL).await;
    system.refresh_processes_specifics(ProcessesToUpdate::Some(&tree), true, kind);
    let members = tree.iter().filter_map(|pid| system.process(*pid));
    Ok(Usage {
        cpu_percent: members.clone().map(|p| p.cpu_usage()).sum(),
        memory: members.clone().map(|p| p.memory()).sum(),
        processes: members.count(),
    })
}

pub(super) fn mebibytes(bytes: u64) -> String {
    format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
}

impl App {
    pub(super) fn require_owner(&self, caller: Caller) -> Result<(), Failed> {
        if self.is_owner(caller.user) {
            Ok(())
        } else {
            refuse(Denied::BotOwnerOnly.to_string())
        }
    }

    pub(super) async fn reconnect(&self, caller: Caller) -> Outcome {
        let Some(session) = self.session(caller.guild).await else {
            return refuse(tr!("admin.there_is_no_voice_session"));
        };
        if session.run(|s, _| s.channel.is_none()).await? {
            return refuse(tr!("admin.there_is_no_voice_session"));
        }
        self.control(caller, |state, actor, _| {
            Ok(state.gate(actor).manage_session()?)
        })
        .await?;
        let cooldown = Duration::from_secs(self.config().voice.reconnect_cooldown_seconds);
        // The entry also serialises attempts: it is written before any await.
        {
            let mut recent = self.reconnects();
            let now = Instant::now();
            if let Some(last) = recent.get(&caller.guild)
                && now.duration_since(*last) < cooldown
            {
                return refuse(tr!("admin.a_reconnect_was_just_attempted"));
            }
            // Expired cooldowns say nothing any more.
            recent.retain(|_, last| now.duration_since(*last) < cooldown);
            recent.insert(caller.guild, now);
        }
        if let Err(error) = self.rejoin(&session, caller.guild).await {
            return refuse(tr!("admin.reconnect_failed", error = error));
        }
        Ok(Reply::ok(tr!("admin.reconnected")))
    }

    pub(super) fn ping(&self, caller: Caller) -> Reply {
        match self.platform.latency(caller.guild) {
            Some(latency) => Reply::info(tr!("admin.latency", ms = latency.as_millis())),
            None => Reply::info(tr!("admin.pong_latency_is_not_measured")),
        }
    }

    pub(super) async fn stats(&self, caller: Caller) -> Outcome {
        let usage = usage().await?;
        let guild = self.services.store.guild_stats(caller.guild).await?;
        Ok(Reply::info("")
            .title(tr!("admin.statistics"))
            .field("CPU", format!("{:.1}%", usage.cpu_percent))
            .field(
                tr!("benchmark.memory"),
                format!(
                    "{} · {}",
                    mebibytes(usage.memory),
                    counted(usage.processes as u64, "process")
                ),
            )
            .field(tr!("admin.uptime"), format_time(self.started.elapsed()))
            .field(
                tr!("admin.active_streams"),
                self.services.engine.active_pipelines().to_string(),
            )
            .field(tr!("admin.songs_here"), guild.songs_played.to_string())
            .field(
                tr!("admin.listening_here"),
                format_time(Duration::from_secs(guild.listening_seconds)),
            ))
    }

    pub(super) async fn cleanup(&self, caller: Caller, invocation: &Invocation) -> Outcome {
        if !caller.moderator && !self.is_owner(caller.user) {
            return super::warn(Event::NotAllowed, tr!("admin.cleanup_permission"));
        }
        let amount = invocation.integer("amount").unwrap_or(CLEANUP_DEFAULT);
        if !(1..=CLEANUP_MOST).contains(&amount) {
            return refuse(tr!("admin.amount_range", most = CLEANUP_MOST));
        }
        let prefix = if self.config().bot.prefix_enabled {
            Some(self.prefix(caller.guild).await?)
        } else {
            None
        };
        let started = Instant::now();
        let done = match self
            .platform
            .cleanup(
                caller.guild,
                caller.text_channel,
                amount,
                prefix,
                self.services.panels.clone(),
            )
            .await
        {
            Ok(done) => done,
            Err(error) => {
                tracing::warn!(error, amount, "a cleanup failed");
                return refuse(tr!("admin.cleanup_failed", error = error));
            }
        };
        tracing::info!(
            scanned = done.scanned,
            removed = done.removed,
            kept = done.kept,
            stopped = done.stopped,
            took_ms = started.elapsed().as_millis() as u64,
            "cleaned up"
        );
        let mut report = tr!(
            "admin.cleanup_done",
            removed = counted(done.removed as u64, "message"),
            scanned = done.scanned
        );
        if done.stopped {
            report.push_str(&tr!("admin.cleanup_old"));
        } else if done.scanned >= amount && amount < CLEANUP_MOST {
            // What is wanted gone may well lie further up.
            report.push_str(&tr!("admin.cleanup_further", most = CLEANUP_MOST));
        }
        if done.kept > 0 {
            report.push_str(&tr!("admin.cleanup_kept", count = done.kept));
        }
        // The report must not become what the next cleanup is for.
        Ok(Reply::ok(report).private().vanishing(REPORT_LIFETIME))
    }

    pub(super) async fn diagnostics(&self, caller: Caller, invocation: &Invocation) -> Outcome {
        if !caller.guild_admin && !self.is_owner(caller.user) {
            return refuse(Denied::AdminOnly.to_string());
        }
        let session = self.session(caller.guild).await;
        if invocation.command.sub() == Some("voice") {
            let Some(session) = session else {
                return Ok(Reply::info(tr!("admin.no_voice_session")).private());
            };
            let (channel, listeners, status, owner) = session
                .run(|s, _| (s.channel, s.presence.count(), s.status(), s.session_owner))
                .await?;
            return Ok(Reply::info("")
                .title(tr!("admin.voice_diagnostics"))
                .field(
                    tr!("admin.channel"),
                    channel.map_or_else(|| tr!("admin.none"), |c| format!("<#{c}>")),
                )
                .field(tr!("admin.listeners"), listeners.to_string())
                .field(tr!("admin.state"), format!("{status:?}"))
                .field(
                    tr!("admin.session_owner"),
                    owner.map_or_else(|| tr!("admin.none"), |u| format!("<@{u}>")),
                )
                .private());
        }
        let queued = match session {
            Some(session) => session.run(|s, _| s.queue.len()).await?,
            None => 0,
        };
        let database = match self.services.store.health_check().await {
            Ok(()) => "ok".to_owned(),
            Err(error) => error.to_string(),
        };
        Ok(Reply::info("")
            .title(tr!("admin.server_diagnostics"))
            .field(tr!("admin.database"), database)
            .field(tr!("admin.queued"), queued.to_string())
            .field(
                "24/7",
                if self.stays_in(caller.guild).await? {
                    tr!("on")
                } else {
                    tr!("off")
                },
            )
            .field(
                tr!("system.providers"),
                self.services.resolver.status().len().to_string(),
            )
            .private())
    }

    pub(super) async fn admin(&self, caller: Caller, invocation: &Invocation) -> Outcome {
        self.require_owner(caller)?;
        let action = invocation.command.sub().unwrap_or_default();
        let reply = match action {
            "reload" => self.reload().await?,
            "diagnostics" => {
                let usage = usage().await?;
                let cache = self.services.resolver.cache_stats();
                let status = self.services.resolver.status();
                let offline = status.iter().filter(|s| s.offline.is_some());
                let offline: Vec<_> = offline.map(|s| self.source_label(s.id)).collect();
                Reply::info("")
                    .title(tr!("admin.host_diagnostics"))
                    .field(tr!("admin.build"), crate::build::IDENTITY)
                    .field(tr!("benchmark.memory"), mebibytes(usage.memory))
                    .field("CPU", format!("{:.1}%", usage.cpu_percent))
                    .field(
                        tr!("admin.sessions"),
                        self.sessions().await.len().to_string(),
                    )
                    .field(
                        tr!("benchmark.streams"),
                        self.services.engine.active_pipelines().to_string(),
                    )
                    .field(
                        tr!("admin.dsp_units"),
                        format!(
                            "{}/{}",
                            self.services.budget.used(),
                            self.services.budget.capacity()
                        ),
                    )
                    .field(
                        tr!("admin.cached"),
                        tr!(
                            "admin.cache_short",
                            search = cache.search,
                            streams = cache.stream
                        ),
                    )
                    .field(
                        tr!("admin.offline"),
                        if offline.is_empty() {
                            tr!("admin.none")
                        } else {
                            offline.join(", ")
                        },
                    )
                    .field(
                        tr!("admin.dropped_logs"),
                        dropped_webhook_logs().to_string(),
                    )
            }
            "provider-test" => {
                let wanted = match invocation.text("provider") {
                    Some(name) => Some(super::provider_id(name)?),
                    None => None,
                };
                let ids: Vec<_> = self
                    .services
                    .resolver
                    .status()
                    .into_iter()
                    .map(|s| s.id)
                    .filter(|id| wanted.is_none_or(|w| w == *id))
                    .collect();
                if ids.is_empty() {
                    return refuse(tr!("system.provider_off"));
                }
                let mut lines = Vec::new();
                for id in ids {
                    let result = match self.services.resolver.health_check(id).await {
                        Ok(()) => "ok".to_owned(),
                        Err(error) => error.to_string(),
                    };
                    lines.push(format!("{}: {result}", id.display_name()));
                }
                Reply::info(lines.join("\n")).title(tr!("admin.provider_test"))
            }
            "cache" => {
                if invocation.text("action") == Some("clear") {
                    self.services.resolver.clear_caches();
                    Reply::ok(tr!("admin.caches_cleared"))
                } else {
                    let c = self.services.resolver.cache_stats();
                    Reply::info(tr!(
                        "admin.cache_long",
                        search = c.search,
                        metadata = c.metadata,
                        streams = c.stream,
                        negative = c.negative
                    ))
                }
            }
            "sessions" => {
                let mut lines = Vec::new();
                for (guild, session) in self.sessions().await {
                    let (status, queued) = session.run(|s, _| (s.status(), s.queue.len())).await?;
                    lines.push(tr!(
                        "admin.session_line",
                        guild = guild,
                        status = format!("{status:?}"),
                        queued = queued
                    ));
                }
                Reply::info(if lines.is_empty() {
                    tr!("admin.no_sessions")
                } else {
                    lines.join("\n")
                })
            }
            "preflight" => {
                let report = crate::recovery::check_all(&self.config(), &self.services).await;
                let reply = if report.passed() {
                    Reply::ok(report.to_string())
                } else {
                    Reply::warn(report.to_string())
                };
                reply.title(tr!("admin.preflight"))
            }
            "maintenance" => {
                match invocation.text("mode") {
                    Some("on") => self.maintenance.store(true, Ordering::Relaxed),
                    Some("off") => self.maintenance.store(false, Ordering::Relaxed),
                    Some(_) => {}
                    None => {
                        self.maintenance.fetch_xor(true, Ordering::Relaxed);
                    }
                }
                Reply::info(if self.maintenance.load(Ordering::Relaxed) {
                    tr!("admin.maintenance_on")
                } else {
                    tr!("admin.maintenance_off")
                })
            }
            _ => return refuse(tr!("admin.unknown_administration_action")),
        };
        Ok(reply.private())
    }

    /// Reads the configuration file again. Only settings read on each use can
    /// change; the rest needs a restart. Nothing is applied if what changed
    /// was never checked or does not pass its check.
    async fn reload(&self) -> Result<Reply, Failed> {
        let Some(path) = &self.config_path else {
            return refuse(tr!("admin.this_instance_was_started_without"));
        };
        let config = serenya_store::Config::load(path)?;
        let (old, new) = (&self.config().features, &config.features);
        // Built and checked once, at startup.
        let fixed: Vec<&str> = [
            ("lyrics", old.lyrics != new.lyrics),
            ("dsp", old.dsp != new.dsp),
            ("history", old.history != new.history),
            // The commands are registered with Discord once, at startup.
            ("autoplay", old.autoplay != new.autoplay),
            ("playlists", old.playlists != new.playlists),
            ("import", old.import != new.import),
        ]
        .into_iter()
        .filter_map(|(name, changed)| changed.then_some(name))
        .collect();
        if !fixed.is_empty() {
            return refuse(tr!(
                "admin.reload_needs_restart",
                features = fixed.join(", features.")
            ));
        }
        if old.dsp_effects != new.dsp_effects {
            let report = crate::recovery::check_all(&config, &self.services).await;
            if !report.passed() {
                return refuse(tr!("admin.reload_preflight", report = report));
            }
        }
        crate::language::use_configured(&config.bot)?;
        self.replace_config(config);
        Ok(Reply::ok(tr!("admin.reloaded")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    /// Runs only as the child of the test below, until that ends it.
    #[test]
    fn helper() {
        if std::env::var_os("SERENYA_HELPER").is_some() {
            std::thread::sleep(Duration::from_secs(60));
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn counts_this_process_and_its_children() {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "app::admin::tests::helper"])
            .env("SERENYA_HELPER", "1")
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let busy = std::thread::spawn(|| {
            let began = Instant::now();
            while began.elapsed() < Duration::from_secs(1) {
                std::hint::spin_loop();
            }
        });
        // A share is only told of a process that had used time when it was first
        // looked at, and this one may be too young for the first tick.
        let own = [Pid::from_u32(std::process::id())];
        let used = ProcessRefreshKind::nothing().with_cpu();
        let mut system = System::new().unwrap();
        let time_of = |system: &System| system.process(own[0]).map(|p| p.accumulated_cpu_time());
        while time_of(&system).is_none_or(|time| time == 0) {
            system.refresh_processes_specifics(ProcessesToUpdate::Some(&own), true, used);
        }
        let usage = usage().await;
        child.kill().unwrap();
        child.wait().unwrap();
        busy.join().unwrap();
        let usage = usage.unwrap();
        assert!(usage.processes >= 2, "{}", usage.processes);
        assert!(usage.memory > 1024 * 1024, "{}", usage.memory);
        assert!(usage.cpu_percent > 0.0, "{}", usage.cpu_percent);
    }
}

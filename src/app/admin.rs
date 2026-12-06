//! Voice recovery, statistics, diagnostics and Bot Owner administration.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
use tokio::sync::Notify;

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

/// How long `reconnect` waits for Discord to report the departure.
const DEPARTURE_TIMEOUT: Duration = Duration::from_secs(5);

/// CPU share and resident memory of this process and its children.
pub(super) struct Usage {
    pub cpu_percent: f32,
    pub memory: u64,
    processes: usize,
}

async fn usage() -> Result<Usage, sysinfo::Error> {
    let kind = ProcessRefreshKind::nothing().with_cpu().with_memory();
    let mut system = System::new()?;
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, kind);
    // CPU usage is the difference between two samples.
    tokio::time::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL).await;
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, kind);
    let root = Pid::from_u32(std::process::id());
    let mut tree = vec![root];
    let mut next = 0;
    while next < tree.len() {
        let parent = tree[next];
        next += 1;
        for (pid, process) in system.processes() {
            // Threads are listed as processes on Linux and share memory.
            if process.parent() == Some(parent)
                && process.thread_kind().is_none()
                && !tree.contains(pid)
            {
                tree.push(*pid);
            }
        }
    }
    let members = tree.iter().filter_map(|pid| system.process(*pid));
    Ok(Usage {
        cpu_percent: members.clone().map(|p| p.cpu_usage()).sum(),
        memory: members.map(|p| p.memory()).sum(),
        processes: tree.len(),
    })
}

/// This process alone, cheap enough to sample every second without showing up
/// in what it measures. It starts no helper processes.
pub(super) struct Sampler {
    system: System,
    pid: Pid,
}

impl Sampler {
    pub fn new() -> Result<Self, sysinfo::Error> {
        let mut sampler = Self {
            system: System::new()?,
            pid: Pid::from_u32(std::process::id()),
        };
        sampler.sample();
        Ok(sampler)
    }

    /// CPU is the share since the previous sample.
    pub fn sample(&mut self) -> Usage {
        self.system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[self.pid]),
            false,
            ProcessRefreshKind::nothing().with_cpu().with_memory(),
        );
        let process = self.system.process(self.pid);
        Usage {
            cpu_percent: process.map_or(0.0, |p| p.cpu_usage()),
            memory: process.map_or(0, |p| p.memory()),
            processes: 1,
        }
    }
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
            return refuse("There is no voice session.");
        };
        let Some(channel) = session.run(|s, _| s.channel).await? else {
            return refuse("There is no voice session.");
        };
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
                return refuse("A reconnect was just attempted; wait a moment.");
            }
            recent.insert(caller.guild, now);
        }
        let position = session.run(|_, position| position).await?;
        let left = Arc::new(Notify::new());
        self.rejoining().insert(caller.guild, left.clone());
        self.platform.voice(caller.guild).disconnect().await;
        // Joining before Discord reports the departure would let that late
        // report cancel the join. Without a report, try anyway.
        let _ = tokio::time::timeout(DEPARTURE_TIMEOUT, left.notified()).await;
        let joined = self.platform.join(caller.guild, channel).await;
        self.rejoining().remove(&caller.guild);
        if let Err(error) = joined {
            return refuse(format!("Could not reconnect: {error}"));
        }
        session
            .run(move |state, _| state.reconnected(position))
            .await?;
        Ok(Reply::ok("Reconnected."))
    }

    pub(super) fn ping(&self, caller: Caller) -> Reply {
        match self.platform.latency(caller.guild) {
            Some(latency) => Reply::info(format!("Gateway latency: {} ms.", latency.as_millis())),
            None => Reply::info("Pong. Latency is not measured yet."),
        }
    }

    pub(super) async fn stats(&self, caller: Caller) -> Outcome {
        let usage = usage().await?;
        let guild = self.services.store.guild_stats(caller.guild).await?;
        Ok(Reply::info("")
            .title("Statistics")
            .field("CPU", format!("{:.1}%", usage.cpu_percent))
            .field(
                "Memory",
                format!(
                    "{} · {}",
                    mebibytes(usage.memory),
                    counted(usage.processes as u64, "process")
                ),
            )
            .field("Uptime", format_time(self.started.elapsed()))
            .field(
                "Active streams",
                self.services.engine.active_pipelines().to_string(),
            )
            .field("Songs played here", guild.songs_played.to_string())
            .field(
                "Listening time here",
                format_time(Duration::from_secs(guild.listening_seconds)),
            ))
    }

    pub(super) async fn cleanup(&self, caller: Caller, invocation: &Invocation) -> Outcome {
        self.require_owner(caller)?;
        let amount = invocation.integer("amount").unwrap_or(CLEANUP_DEFAULT);
        if !(1..=CLEANUP_MOST).contains(&amount) {
            return refuse(format!("Amount must be 1-{CLEANUP_MOST}."));
        }
        let prefix = if self.config().bot.prefix_enabled {
            Some(self.prefix(caller.guild).await?)
        } else {
            None
        };
        let done = match self
            .platform
            .cleanup(caller.guild, caller.text_channel, amount, prefix)
            .await
        {
            Ok(done) => done,
            Err(error) => return refuse(format!("Cleanup failed: {error}")),
        };
        let mut report = format!(
            "Deleted {} out of {} checked.",
            counted(done.removed as u64, "message"),
            done.scanned
        );
        if done.old > 0 {
            report.push_str(&format!(" Left {} older than 14 days.", done.old));
        }
        if done.kept > 0 {
            report.push_str(&format!(
                " Left {} from others: I need Manage Messages to delete those.",
                done.kept
            ));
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
                return Ok(Reply::info("No voice session.").private());
            };
            let (channel, listeners, status, owner) = session
                .run(|s, _| (s.channel, s.presence.count(), s.status(), s.session_owner))
                .await?;
            return Ok(Reply::info("")
                .title("Voice diagnostics")
                .field(
                    "Channel",
                    channel.map_or_else(|| "none".into(), |c| format!("<#{c}>")),
                )
                .field("Listeners", listeners.to_string())
                .field("State", format!("{status:?}"))
                .field(
                    "Session owner",
                    owner.map_or_else(|| "none".into(), |u| format!("<@{u}>")),
                )
                .private());
        }
        let queued = match session {
            Some(session) => session.run(|s, _| s.queue.len()).await?,
            None => 0,
        };
        let guild = self.services.store.guild_settings(caller.guild).await?;
        let database = match self.services.store.health_check().await {
            Ok(()) => "ok".to_owned(),
            Err(error) => error.to_string(),
        };
        Ok(Reply::info("")
            .title("Server diagnostics")
            .field("Database", database)
            .field("Queued", queued.to_string())
            .field("24/7", if guild.stay_247 { "on" } else { "off" })
            .field(
                "Providers",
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
                let cache = self.services.resolver.cache_stats().await;
                Reply::info("")
                    .title("Host diagnostics")
                    .field("Memory", mebibytes(usage.memory))
                    .field("CPU", format!("{:.1}%", usage.cpu_percent))
                    .field("Sessions", self.sessions().await.len().to_string())
                    .field(
                        "Streams",
                        self.services.engine.active_pipelines().to_string(),
                    )
                    .field(
                        "DSP units",
                        format!(
                            "{}/{}",
                            self.services.budget.used(),
                            self.services.budget.capacity()
                        ),
                    )
                    .field(
                        "Cached",
                        format!("search {} · streams {}", cache.search, cache.stream),
                    )
                    .field("Dropped webhook logs", dropped_webhook_logs().to_string())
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
                    return refuse("That provider is not enabled.");
                }
                let mut lines = Vec::new();
                for id in ids {
                    let result = match self.services.resolver.health_check(id).await {
                        Ok(()) => "ok".to_owned(),
                        Err(error) => error.to_string(),
                    };
                    lines.push(format!("{}: {result}", id.display_name()));
                }
                Reply::info(lines.join("\n")).title("Provider test")
            }
            "cache" => {
                if invocation.text("action") == Some("clear") {
                    self.services.resolver.clear_caches();
                    Reply::ok("Caches cleared.")
                } else {
                    let c = self.services.resolver.cache_stats().await;
                    Reply::info(format!(
                        "search {} · metadata {} · streams {} · negative {}",
                        c.search, c.metadata, c.stream, c.negative
                    ))
                }
            }
            "sessions" => {
                let mut lines = Vec::new();
                for (guild, session) in self.sessions().await {
                    let (status, queued) = session.run(|s, _| (s.status(), s.queue.len())).await?;
                    lines.push(format!("`{guild}` {status:?} · {queued} queued"));
                }
                Reply::info(if lines.is_empty() {
                    "No sessions.".to_owned()
                } else {
                    lines.join("\n")
                })
            }
            "preflight" => {
                let report = crate::preflight::run(&self.config(), &self.services).await;
                let reply = if report.passed() {
                    Reply::ok(report.to_string())
                } else {
                    Reply::warn(report.to_string())
                };
                reply.title("Preflight")
            }
            "maintenance" => {
                match invocation.text("mode") {
                    Some("on") => self.maintenance.store(true, Ordering::Relaxed),
                    Some("off") => self.maintenance.store(false, Ordering::Relaxed),
                    _ => {}
                }
                Reply::info(if self.maintenance.load(Ordering::Relaxed) {
                    "Maintenance mode is on: playback continues, new requests are refused."
                } else {
                    "Maintenance mode is off."
                })
            }
            _ => return refuse("Unknown administration action."),
        };
        Ok(reply.private())
    }

    /// Reads the configuration file again. Only settings read on each use can
    /// change; the rest needs a restart. Nothing is applied if what changed
    /// was never checked or does not pass its check.
    async fn reload(&self) -> Result<Reply, Failed> {
        let Some(path) = &self.config_path else {
            return refuse("This instance was started without a configuration file.");
        };
        let config = serenya_store::Config::load(path)?;
        let (old, new) = (&self.config().features, &config.features);
        // Built and checked once, at startup.
        let fixed: Vec<&str> = [
            ("lyrics", old.lyrics != new.lyrics),
            ("dsp", old.dsp != new.dsp),
            (
                "smart_mix_experimental",
                old.smart_mix_experimental != new.smart_mix_experimental,
            ),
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
            return refuse(format!(
                "Nothing was reloaded: changing features.{} needs a restart.",
                fixed.join(", features.")
            ));
        }
        if old.dsp_effects != new.dsp_effects {
            let report = crate::preflight::run(&config, &self.services).await;
            if !report.passed() {
                return refuse(format!(
                    "Nothing was reloaded:
{report}"
                ));
            }
        }
        crate::language::use_configured(&config.bot)?;
        self.replace_config(config);
        Ok(Reply::ok(
            "Reloaded prefix, links and emojis. Feature switches, providers, \
             credentials, storage, limits and logging apply after a restart.",
        ))
    }
}

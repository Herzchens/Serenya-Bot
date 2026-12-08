//! Starting the bot: configuration, logging, services, preflight, gateway.
//! Nothing here prompts; a problem ends the process with a message.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use resonare::Resonare;
use resonare::lyrics::{LyricsConfig, LyricsService};
use serenity::Client;
use serenity::http::Http;
use serenya_audio::{Engine, EngineConfig};
use serenya_dsp::Budget;
use serenya_store::{
    Config, ConfigError, LegacyReport, MAX_LEGACY_BYTES, Quality, Secret, Store, StoreLimits,
    migrate_toml,
};
use songbird::{SerenityInit, Songbird};
use std::io::Write;
use std::time::Duration;
use tokio::task::JoinSet;
use tracing_subscriber::Layer;
use tracing_subscriber::filter::{LevelFilter, Targets};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

use crate::app::App;
use crate::gateway::{self, Discord, Fleet, Handler, Handles};
use crate::logging::webhook::{self, WebhookLayer};
use crate::logging::{MakeRedactingWriter, register_secret_to_redact};
use crate::player::Services;
use crate::preflight;

#[derive(Debug, thiserror::Error)]
pub enum StartError {
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error("storage: {0}")]
    Storage(#[from] serenya_store::Error),
    #[error("providers: {0}")]
    Providers(#[from] resonare::Error),
    #[error("audio engine: {0}")]
    Audio(#[from] serenya_audio::AudioError),
    #[error("logging: {0}")]
    Logging(String),
    #[error("language: {0}")]
    Language(#[from] crate::language::LanguageError),
    #[error("preflight failed:\n{0}")]
    Preflight(preflight::Report),
    #[error("Discord: {0}")]
    Discord(Box<serenity::Error>),
    #[error("{0}")]
    Internal(String),
}

impl From<serenity::Error> for StartError {
    fn from(error: serenity::Error) -> Self {
        Self::Discord(Box::new(error))
    }
}

/// Keeps every configured secret out of the logs.
fn register_secrets(config: &Config) {
    let c = &config.resolver.credentials;
    let optional = [
        &config.logging.webhook_url,
        &c.spotify_sp_dc,
        &c.spotify_client_id,
        &c.spotify_client_secret,
        &c.jamendo_client_id,
        &c.audius_app_name,
        &c.youtube_cookie,
        &c.netease_cookie,
        &c.qqmusic_cookie,
        &c.bilibili_cookie,
        &c.soundcloud_client_id,
    ];
    let tokens = config.bot.accounts().into_iter().map(|(_, token)| token);
    for secret in optional.into_iter().flatten().chain(tokens) {
        register_secret_to_redact(Secret::expose(secret));
    }
}

/// Only our own crates log at the configured level; dependencies, which may
/// print request details, stay at warnings.
fn targets(level: LevelFilter) -> Targets {
    Targets::new()
        .with_default(level.min(LevelFilter::WARN))
        .with_target("serenya", level)
        .with_target("serenya_audio", level)
        .with_target("serenya_dsp", level)
        .with_target("serenya_store", level)
        .with_target("resonare", level)
}

fn init_logging(config: &Config) -> Result<(), StartError> {
    register_secrets(config);
    let level = |name: &str| {
        name.parse::<tracing::Level>()
            .map_err(|e| StartError::Logging(e.to_string()))
    };
    let console = tracing_subscriber::fmt::layer()
        .with_writer(MakeRedactingWriter)
        .with_filter(targets(level(config.logging.level.as_str())?.into()));
    let remote = match &config.logging.webhook_url {
        Some(url) if config.logging.webhook_enabled => {
            let client = resonare::net::guarded_client_builder(false)
                .build()
                .map_err(|e| StartError::Logging(e.without_url().to_string()))?;
            let minimum = level(config.logging.webhook_min_level.as_str())?;
            Some(
                WebhookLayer::new(url.expose().to_owned(), client, minimum, false)
                    .with_filter(targets(minimum.into())),
            )
        }
        _ => None,
    };
    tracing_subscriber::registry()
        .with(console)
        .with(remote)
        .try_init()
        .map_err(|e| StartError::Logging(e.to_string()))?;
    // A panic in a task would otherwise reach only stderr, unredacted.
    std::panic::set_hook(Box::new(|panic| {
        tracing::error!(%panic, "a task panicked");
    }));
    Ok(())
}

/// Builds what the configuration enables. Disabled features allocate nothing.
pub async fn services(config: &Config) -> Result<Services, StartError> {
    let resolver = Resonare::new(config.resonare_config())?;
    let engine = Engine::new(EngineConfig::default())?;
    let store = Store::open(&config.storage.path, StoreLimits::from_config(config)).await?;
    let lyrics = config
        .features
        .lyrics
        .then(|| LyricsService::new(resolver.http().clone(), LyricsConfig::default()));
    Ok(Services {
        resolver,
        engine,
        store,
        budget: Budget::new(config.limits.dsp_budget_units),
        lyrics,
        default_quality: Quality::default(),
        max_active_streams: config.limits.max_active_streams,
        emojis: std::sync::RwLock::new(config.application_emojis.clone()),
        owned_emojis: Default::default(),
        dsp: config.features.dsp,
        smart_mix: config.features.smart_mix_experimental,
        history: config.features.history,
        timings: Default::default(),
        playing_from: Default::default(),
    })
}

/// Services that have passed every check.
async fn prepare(config: &Config) -> Result<Services, StartError> {
    let services = services(config).await?;
    let report = preflight::run(config, &services).await;
    if !report.passed() {
        return Err(StartError::Preflight(report));
    }
    tracing::info!("preflight passed\n{report}");
    services.timings.mark_checked();
    Ok(services)
}

async fn interrupted() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut terminate) => tokio::select! {
                _ = terminate.recv() => {}
                _ = tokio::signal::ctrl_c() => {}
            },
            Err(error) => {
                tracing::error!(%error, "cannot listen for SIGTERM");
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    if let Err(error) = tokio::signal::ctrl_c().await {
        tracing::error!(%error, "cannot listen for Ctrl+C");
        std::future::pending::<()>().await;
    }
}

/// Signs every account in once, so that a bad or repeated one stops the start
/// before any of them connects.
async fn verify_accounts(config: &Config) -> Result<(), StartError> {
    let accounts = config.bot.accounts().into_iter().map(|(key, token)| {
        let http = Http::new(token.expose());
        let identity = async move {
            http.get_current_user()
                .await
                .map(|user| (user.id.get(), user.name.clone()))
                .map_err(|e| e.to_string())
        };
        (key, identity)
    });
    let limit = Duration::from_millis(config.startup.check_timeout_ms);
    let report = preflight::accounts(accounts, limit).await;
    if !report.passed() {
        return Err(StartError::Preflight(report));
    }
    tracing::info!("accounts verified\n{report}");
    Ok(())
}

/// Writes `to` from the TOML configuration at `from`. Neither file is ever
/// overwritten, and nothing is written unless the result loads.
pub fn migrate_config(from: &Path, to: &Path) -> Result<Vec<String>, StartError> {
    let failed =
        |path: &Path, e: std::io::Error| StartError::Internal(format!("{}: {e}", path.display()));
    let text = std::fs::read_to_string(from).map_err(|e| failed(from, e))?;
    let migrated = migrate_toml(&text)?;
    Config::from_yaml_with(&migrated.yaml, |name| std::env::var(name).ok())?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(to).map_err(|e| failed(to, e))?;
    file.write_all(migrated.yaml.as_bytes())
        .and_then(|()| file.sync_all())
        .map_err(|e| failed(to, e))?;
    Ok(migrated.notes)
}

/// Runs every configured account until interrupted. One of them failing stops
/// them all, so that a supervisor sees it.
async fn serve(config: Config, path: PathBuf) -> Result<(), StartError> {
    let services = Arc::new(prepare(&config).await?);
    verify_accounts(&config).await?;
    let config = Arc::new(config);
    let tokens = config.bot.accounts();
    let fleet = Arc::new(Fleet::new(tokens.len()));
    let mut apps: Vec<Arc<App>> = Vec::new();
    let mut clients = Vec::new();
    for (index, (key, token)) in tokens.into_iter().enumerate() {
        let songbird = Songbird::serenity();
        let platform = Arc::new(Discord::new(songbird.clone(), fleet.clone()));
        let app = Arc::new(match apps.first() {
            Some(first) => first.sibling(platform.clone()),
            None => App::new(
                config.clone(),
                Some(path.clone()),
                services.clone(),
                platform.clone(),
            ),
        });
        platform.report_to(Arc::downgrade(&app));
        let handler =
            Handler::new(app.clone(), fleet.clone(), index, key).map_err(StartError::Internal)?;
        let client = Client::builder(token.expose(), gateway::intents(config.bot.prefix_enabled))
            .event_handler(handler)
            .register_songbird_with(songbird)
            .await?;
        platform.attach(Handles {
            http: client.http.clone(),
            cache: client.cache.clone(),
            shards: client.shard_manager.clone(),
        });
        fleet.attach(index, client.cache.clone());
        apps.push(app);
        clients.push(client);
    }

    let shards: Vec<_> = clients.iter().map(|c| c.shard_manager.clone()).collect();
    let mut running = JoinSet::new();
    for mut client in clients {
        running.spawn(async move { client.start_autosharded().await });
    }
    let mut ended = tokio::select! {
        () = interrupted() => {
            tracing::info!("shutting down");
            None
        }
        first = running.join_next() => {
            tracing::error!(result = ?first, "a gateway connection ended; shutting down");
            first
        }
    };
    for app in &apps {
        app.shutdown().await;
    }
    for shards in &shards {
        shards.shutdown_all().await;
    }
    while let Some(next) = running.join_next().await {
        ended.get_or_insert(next);
    }
    match ended {
        Some(Ok(result)) => Ok(result?),
        Some(Err(error)) => Err(StartError::Internal(error.to_string())),
        None => Ok(()),
    }
}

/// Copies a 1.x `database.yml` into the configured 2.0 database. The source is
/// only read, and running this again adds nothing twice.
pub async fn import_legacy(database: &Path, config: &Path) -> Result<LegacyReport, StartError> {
    let config = Config::load(config)?;
    let unreadable = |e: std::io::Error| {
        StartError::Internal(format!("cannot read {}: {e}", database.display()))
    };
    let mut yaml = String::new();
    std::fs::File::open(database)
        .map_err(unreadable)?
        .take(MAX_LEGACY_BYTES as u64 + 1)
        .read_to_string(&mut yaml)
        .map_err(unreadable)?;
    if yaml.len() > MAX_LEGACY_BYTES {
        return Err(StartError::Internal("that database is too large".into()));
    }
    let store = Store::open(&config.storage.path, StoreLimits::from_config(&config)).await?;
    Ok(store.import_legacy_database(&yaml).await?)
}

/// Runs the bot until it is interrupted.
pub async fn run(path: &Path) -> Result<(), StartError> {
    let config = Config::load(path)?;
    init_logging(&config)?;
    crate::language::use_configured(&config.bot)?;
    let result = serve(config, path.to_path_buf()).await;
    if let Err(error) = &result {
        tracing::error!(%error, "stopped");
    }
    webhook::shutdown().await;
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(storage: &Path, extra: &str) -> Config {
        let text = format!(
            "bot:\n  bot-token: t\n  owner-id: 1\n\
             resolver:\n  providers: [direct]\n\
             features:\n  lyrics: false\n\
             storage:\n  path: '{}'\n{extra}",
            storage.display()
        );
        Config::from_yaml(&text, None).unwrap()
    }

    /// A directory of its own, removed afterwards.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("serenya-startup-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[tokio::test]
    async fn a_direct_only_host_passes_preflight_without_a_network() {
        let scratch = Scratch::new("ok");
        let config = config(&scratch.0.join("bot.db"), "");
        let services = prepare(&config).await.unwrap();
        assert!(services.lyrics.is_none());
        services.store.health_check().await.unwrap();
    }

    #[tokio::test]
    async fn a_failed_check_stops_the_start() {
        let scratch = Scratch::new("budget");
        let config = config(
            &scratch.0.join("bot.db"),
            // Too small for the heavier effects.
            "limits:\n  dsp-budget-units: 1\n",
        );
        assert!(matches!(
            prepare(&config).await,
            Err(StartError::Preflight(_))
        ));
    }

    #[test]
    fn migration_writes_a_new_file_and_never_replaces_one() {
        let scratch = Scratch::new("migrate");
        let (from, to) = (scratch.0.join("config.toml"), scratch.0.join("config.yml"));
        let old = "[bot]\ntoken = \"SECRET\"\n";
        std::fs::write(&from, old).unwrap();
        std::fs::write(&to, "mine").unwrap();
        let error = migrate_config(&from, &to).unwrap_err().to_string();
        assert!(!error.contains("SECRET"), "{error}");
        assert_eq!(std::fs::read_to_string(&to).unwrap(), "mine");

        std::fs::remove_file(&to).unwrap();
        migrate_config(&from, &to).unwrap();
        let config = Config::load(&to).unwrap();
        assert_eq!(config.bot.token.expose(), "SECRET");
        assert_eq!(std::fs::read_to_string(&from).unwrap(), old);

        // A source that would not load writes nothing.
        let bad = scratch.0.join("bad.toml");
        std::fs::write(&bad, "[voice]\nhold = 1\n").unwrap();
        assert!(migrate_config(&bad, &scratch.0.join("bad.yml")).is_err());
        assert!(!scratch.0.join("bad.yml").exists());
    }
}

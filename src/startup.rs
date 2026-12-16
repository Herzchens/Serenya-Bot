//! Starting the bot: configuration, logging, services, preflight, gateway.
//! Nothing here prompts; a problem ends the process with a message.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use resonare::lyrics::{LyricsConfig, LyricsService};
use resonare::{ProviderId, Resonare};
use serenity::client::ClientBuilder;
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
use tokio::sync::watch;
use tokio::task::JoinSet;
use tracing_subscriber::Layer;
use tracing_subscriber::filter::{LevelFilter, Targets};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

use crate::app::App;
use crate::gateway::{self, Discord, Fleet, Handler, Handles};
use crate::logging::requests::RequestLog;
use crate::logging::webhook::{self, WebhookLayer};
use crate::logging::{MakeRedactingWriter, register_secret_to_redact};
use crate::player::Services;
use crate::preflight;
use crate::supervisor::{Failure, Policy, supervise};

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
pub(crate) fn register_secrets(config: &Config) {
    let c = &config.resolver.credentials;
    let optional = [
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
    let secrets = optional
        .into_iter()
        .flatten()
        .chain(config.logging.webhooks())
        .chain(tokens);
    for secret in secrets {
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

/// The one client of every webhook, built when the first one needs it.
fn webhook_client() -> Result<reqwest::Client, StartError> {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    if let Some(client) = CLIENT.get() {
        return Ok(client.clone());
    }
    let client = resonare::net::guarded_client_builder(false)
        .build()
        .map_err(|e| StartError::Logging(e.without_url().to_string()))?;
    Ok(CLIENT.get_or_init(|| client).clone())
}

fn init_logging(config: &Config, no_color: bool) -> Result<(), StartError> {
    register_secrets(config);
    let level = |name: &str| {
        name.parse::<tracing::Level>()
            .map_err(|e| StartError::Logging(e.to_string()))
    };
    let console = tracing_subscriber::fmt::layer()
        .with_writer(MakeRedactingWriter)
        .with_ansi(!no_color)
        .with_filter(targets(level(config.logging.level.as_str())?.into()));
    let remote = if config.logging.webhook_enabled {
        let client = webhook_client()?;
        let minimum = level(config.logging.webhook_min_level.as_str())?;
        let url = |secret: &Secret| secret.expose().to_owned();
        let mut layer = WebhookLayer::routed(
            config.logging.webhook_url.as_ref().map(url),
            client.clone(),
            minimum,
        );
        for (account, hooks) in &config.logging.instances {
            if let Some(own) = &hooks.webhook_url {
                layer = layer.account(account.clone(), url(own), client.clone());
            }
        }
        Some(layer.with_filter(targets(minimum.into())))
    } else {
        None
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

/// Largest read buffer of one HTTP/1 connection. hyper lets it grow to about
/// 400 KiB, and the read-ahead of a playing stream keeps slices of it alive, so
/// a fast media server left each stream holding around 1 MiB. 64 KiB still
/// takes four TLS records per read.
const HTTP1_READ_BUFFER: usize = 64 * 1024;

fn client_tuning() -> resonare::ClientTuning {
    resonare::ClientTuning::new(|builder| builder.http1_max_buf_size(HTTP1_READ_BUFFER))
}

/// Builds what the configuration enables. Disabled features allocate nothing.
pub async fn services(config: &Config) -> Result<Services, StartError> {
    let mut resonare_config = config.resonare_config();
    resonare_config.client_tuning = Some(client_tuning());
    let resolver = Resonare::new(resonare_config)?;
    let engine = Engine::with_client(EngineConfig::default(), resolver.http().client().clone())?;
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
        streams: Arc::new(tokio::sync::Semaphore::new(
            config.limits.max_active_streams,
        )),
        imports: tokio::sync::Semaphore::new(crate::player::MAX_IMPORTS),
        emojis: std::sync::RwLock::new(config.application_emojis.clone()),
        owned_emojis: Default::default(),
        dsp: config.features.dsp,
        smart_mix: config.features.smart_mix_experimental,
        history: config.features.history,
        timings: Default::default(),
        playing_from: Default::default(),
    })
}

/// Services that have passed every check. The checks run in a child process
/// of this same binary (see [`preflight::in_child`]).
async fn prepare(config: &Config, path: &Path) -> Result<Services, StartError> {
    let services = services(config).await?;
    let program = std::env::current_exe()
        .map_err(|e| StartError::Internal(format!("cannot locate this program: {e}")))?;
    let report = preflight::in_child(&program, path)
        .await
        .map_err(StartError::Internal)?;
    admit(config, services, report)
}

/// Lets `services` serve when `report` has passed.
fn admit(
    config: &Config,
    services: Services,
    report: preflight::Report,
) -> Result<Services, StartError> {
    if !report.passed() {
        return Err(StartError::Preflight(report));
    }
    tracing::info!("preflight passed\n{report}");
    for id in ProviderId::ALL
        .into_iter()
        .filter(|id| preflight::may_be_suspended(*id))
    {
        let name = preflight::provider_check(id);
        if let Some(Err(error)) = report
            .checks
            .iter()
            .find(|c| c.name == name)
            .map(|c| &c.result)
        {
            tracing::warn!(provider = id.key(), %error, "provider left out for now after a failed check");
            services.resolver.suspend(
                id,
                preflight::SUSPENSION,
                &format!("startup check failed: {error}"),
            );
        }
    }
    services.timings.mark_checked();
    tokio::spawn(crate::memory::release_while_idle(
        services.streams.clone(),
        config.limits.max_active_streams,
    ));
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

/// The HTTP client of Discord's REST API, one for every account. Each client
/// loads the system's root certificates and keeps a TLS session cache of its
/// own, about 125 KiB; the token travels with each request, not the client.
fn discord_client() -> Result<reqwest::Client, reqwest::Error> {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    if let Some(client) = CLIENT.get() {
        return Ok(client.clone());
    }
    let client = reqwest::Client::builder().use_rustls_tls().build()?;
    Ok(CLIENT.get_or_init(|| client).clone())
}

/// REST client of one account.
fn account_http(token: &str) -> Result<Http, reqwest::Error> {
    Ok(serenity::http::HttpBuilder::new(token)
        .client(discord_client()?)
        .build())
}

/// Signs every account in once.
pub(crate) async fn check_accounts(config: &Config) -> preflight::Report {
    let accounts = config.bot.accounts().into_iter().map(|(key, token)| {
        let http = account_http(token.expose());
        let identity = async move {
            let http = http.map_err(|e| e.to_string())?;
            http.get_current_user()
                .await
                .map(|user| (user.id.get(), user.name.clone()))
                .map_err(|e| e.to_string())
        };
        (key, identity)
    });
    let limit = Duration::from_millis(config.startup.check_timeout_ms);
    preflight::accounts(accounts, limit).await
}

/// A bad or repeated account stops the start before any of them connects.
async fn verify_accounts(config: &Config) -> Result<(), StartError> {
    let report = check_accounts(config).await;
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

/// What every account is built from.
struct Host {
    config: Arc<Config>,
    /// Never connected; each connection takes a sibling of it, so accounts
    /// share services and configuration and nothing else.
    template: Arc<App>,
    fleet: Arc<Fleet>,
    /// Voice settings every account shares, one disposal thread among them.
    voice: songbird::Config,
}

/// Refusals that a restart cannot change.
fn fatal(error: &serenity::Error) -> bool {
    use serenity::gateway::GatewayError as G;
    use serenity::http::HttpError;
    match error {
        serenity::Error::Gateway(error) => matches!(
            error,
            G::InvalidAuthentication
                | G::NoAuthentication
                | G::InvalidGatewayIntents
                | G::DisallowedGatewayIntents
                | G::InvalidShardData
        ),
        serenity::Error::Http(HttpError::UnsuccessfulRequest(response)) => {
            response.status_code.as_u16() == 401
        }
        _ => false,
    }
}

fn failure(error: serenity::Error) -> Failure {
    Failure {
        fatal: fatal(&error),
        reason: error.to_string(),
    }
}

/// What an account keeps while its gateway client is rebuilt: sessions,
/// queues and the voice manager.
#[derive(Clone)]
struct Account {
    songbird: Arc<Songbird>,
    platform: Arc<Discord>,
    app: Arc<App>,
}

impl Account {
    fn new(host: &Host, index: usize, requests: Option<RequestLog>) -> Self {
        let songbird = Songbird::serenity_from_config(host.voice.clone());
        let platform = Arc::new(Discord::new(songbird.clone(), host.fleet.clone(), index));
        let app = Arc::new(
            host.template
                .sibling(platform.clone())
                .with_requests(requests),
        );
        platform.report_to(Arc::downgrade(&app));
        Self {
            songbird,
            platform,
            app,
        }
    }
}

/// One gateway connection of one account.
async fn connect(
    host: Arc<Host>,
    account: Account,
    index: usize,
    key: String,
    token: Secret,
    mut stop: watch::Receiver<bool>,
) -> Result<(), Failure> {
    let Account {
        songbird,
        platform,
        app,
    } = account;
    let handler =
        Handler::new(app.clone(), host.fleet.clone(), index, key).map_err(|reason| Failure {
            reason,
            fatal: true,
        })?;
    let intents = gateway::intents(host.config.bot.prefix_enabled);
    // The gateway keeps what it reads of each server itself; here only the
    // account's own user is needed.
    let mut cache = serenity::cache::Settings::default();
    cache.cache_guilds = false;
    cache.cache_channels = false;
    cache.cache_users = false;
    let http = account_http(token.expose()).map_err(|error| Failure {
        reason: error.to_string(),
        fatal: true,
    })?;
    let mut client = ClientBuilder::new_with_http(http, intents)
        .cache_settings(cache)
        .event_handler(handler)
        .register_songbird_with(songbird)
        .await
        .map_err(failure)?;
    platform.attach(Handles {
        http: client.http.clone(),
        cache: client.cache.clone(),
        shards: client.shard_manager.clone(),
    });
    host.fleet.attach(index, client.cache.clone());
    let shards = client.shard_manager.clone();
    // A task of its own, so that a panic ends this connection only.
    let mut gateway = crate::logging::spawn(async move { client.start_autosharded().await });
    let ended = tokio::select! {
        ended = &mut gateway => Some(ended),
        _ = stop.wait_for(|stop| *stop) => None,
    };
    host.fleet.detach(index);
    if ended.is_none() {
        // Asked to stop: listeners are told while the gateway still works.
        app.shutdown().await;
    } else {
        app.gateway_lost().await;
    }
    shards.shutdown_all().await;
    let lost = |reason: String| Failure {
        reason,
        fatal: false,
    };
    match ended {
        None => {
            // Asked to stop; how the gateway then ends is not a failure.
            let _ = gateway.await;
            Ok(())
        }
        Some(Ok(Ok(()))) => Err(lost("the gateway connection closed".into())),
        Some(Ok(Err(error))) => Err(failure(error)),
        Some(Err(error)) => Err(lost(error.to_string())),
    }
}

/// Runs every configured account until interrupted. An account that fails is
/// restarted or given up on by itself; the process ends only without any left.
async fn serve(config: Config, path: PathBuf) -> Result<(), StartError> {
    let services = Arc::new(prepare(&config, &path).await?);
    verify_accounts(&config).await?;
    let config = Arc::new(config);
    let tokens = config.bot.accounts();
    let fleet = Arc::new(Fleet::new(tokens.len()));
    // Songbird starts a thread per instance unless given one to share.
    let voice = songbird::Config::default().disposer(songbird::driver::DisposalThread::run());
    let unused = Arc::new(Discord::new(
        Songbird::serenity_from_config(voice.clone()),
        fleet.clone(),
        0,
    ));
    let host = Arc::new(Host {
        config: config.clone(),
        template: Arc::new(App::new(config.clone(), Some(path), services, unused)),
        fleet,
        voice,
    });
    let (stop, stopping) = watch::channel(false);
    // Accounts that share a webhook share its buffer.
    let mut logs: HashMap<String, RequestLog> = HashMap::new();
    let mut accounts = JoinSet::new();
    for (index, (key, token)) in tokens.into_iter().enumerate() {
        let (host, token, stopping) = (host.clone(), token.clone(), stopping.clone());
        let requests = match config.logging.request_webhook(&key) {
            Some(url) => Some(match logs.get(url.expose()) {
                Some(log) => log.clone(),
                None => {
                    let log = RequestLog::new(url.expose().to_owned(), webhook_client()?);
                    logs.insert(url.expose().to_owned(), log.clone());
                    log
                }
            }),
            None => None,
        };
        let span = crate::logging::account_span(&key);
        accounts.spawn(tracing::Instrument::instrument(
            async move {
                let name = key.clone();
                let account = Account::new(&host, index, requests);
                let ended = supervise(&name, Policy::default(), stopping, |stop| {
                    connect(
                        host.clone(),
                        account.clone(),
                        index,
                        key.clone(),
                        token.clone(),
                        stop,
                    )
                })
                .await;
                // Given up on, or stopped while waiting to reconnect.
                account.app.shutdown().await;
                if let Err(failure) = &ended {
                    tracing::error!(
                        account = %name,
                        reason = %failure.reason,
                        "account is out of service until the bot restarts"
                    );
                }
                ended.map_err(|failure| format!("{name}: {}", failure.reason))
            },
            span,
        ));
    }

    let mut lost = Vec::new();
    let interrupt = interrupted();
    tokio::pin!(interrupt);
    loop {
        tokio::select! {
            () = &mut interrupt, if !*stop.borrow() => {
                tracing::info!("shutting down");
                // Every supervisor may already have ended.
                let _ = stop.send(true);
            }
            ended = accounts.join_next() => match ended {
                Some(Ok(Ok(()))) => {}
                Some(Ok(Err(reason))) => lost.push(reason),
                Some(Err(error)) => lost.push(error.to_string()),
                None => break,
            },
        }
    }
    let counts = host.template.services.resolver.metrics();
    tracing::info!(%counts, "provider requests since the start");
    if *stop.borrow() {
        Ok(())
    } else {
        Err(StartError::Internal(format!(
            "no account is left running: {}",
            lost.join("; ")
        )))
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
pub async fn run(path: &Path, no_color: bool) -> Result<(), StartError> {
    let config = Config::load(path)?;
    init_logging(&config, no_color)?;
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
    use std::sync::atomic::{AtomicUsize, Ordering};

    use resonare::provider::{Link, SearchHit, SearchRequest};
    use resonare::{Capabilities, Provider};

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

    /// `prepare` with the checks run in this process, as the child runs them.
    async fn prepare_here(config: &Config) -> Result<Services, StartError> {
        let services = services(config).await?;
        let report = preflight::run(config, &services).await;
        admit(config, services, report)
    }

    #[tokio::test]
    async fn a_direct_only_host_passes_preflight_without_a_network() {
        let scratch = Scratch::new("ok");
        let config = config(&scratch.0.join("bot.db"), "");
        let services = prepare_here(&config).await.unwrap();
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
            prepare_here(&config).await,
            Err(StartError::Preflight(_))
        ));
    }

    /// Searchable and playable, finding nothing, and counting health checks.
    struct Hollow(Arc<AtomicUsize>, ProviderId);

    #[async_trait::async_trait]
    impl Provider for Hollow {
        fn id(&self) -> ProviderId {
            self.1
        }
        fn capabilities(&self) -> Capabilities {
            Capabilities {
                search: true,
                audio: true,
                ..Capabilities::default()
            }
        }
        fn parse_url(&self, _: &reqwest::Url) -> Option<Link> {
            None
        }
        async fn search(&self, _: &SearchRequest) -> resonare::Result<Vec<SearchHit>> {
            Ok(Vec::new())
        }
        async fn track(&self, id: &str) -> resonare::Result<resonare::TrackInfo> {
            Err(resonare::Error::NotFound(id.into()))
        }
        async fn health(&self) -> resonare::Result<()> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    #[tokio::test]
    async fn preflight_proves_delivery_instead_of_asking_twice_and_stays_strict() {
        let scratch = Scratch::new("hollow");
        let config = config(&scratch.0.join("bot.db"), "");
        let mut services = services(&config).await.unwrap();
        let checks = Arc::new(AtomicUsize::new(0));
        services.resolver = Resonare::with_providers(
            Default::default(),
            vec![Arc::new(Hollow(checks.clone(), ProviderId::Direct))],
        )
        .unwrap();
        let report = preflight::run(&config, &services).await;
        assert!(!report.passed(), "{report}");
        assert_eq!(checks.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn a_failing_youtube_check_suspends_it_instead_of_stopping_the_start() {
        let scratch = Scratch::new("youtube");
        let config = config(&scratch.0.join("bot.db"), "");
        let mut services = services(&config).await.unwrap();
        let providers: Vec<Arc<dyn Provider>> = vec![
            Arc::new(Hollow(Arc::default(), ProviderId::YouTube)),
            Arc::new(Hollow(Arc::default(), ProviderId::YouTubeMusic)),
        ];
        services.resolver = Resonare::with_providers(Default::default(), providers).unwrap();
        let report = preflight::run(&config, &services).await;
        assert!(
            report.to_string().contains("warn  provider youtube:"),
            "{report}"
        );
        let services = admit(&config, services, report).unwrap();
        for status in services.resolver.status() {
            assert!(!status.health.is_available(), "{:?}", status.id);
        }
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

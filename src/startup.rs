//! Starting the bot: configuration, logging, services, preflight, gateway.
//! Nothing here prompts; a problem ends the process with a message.

use std::collections::HashMap;
use std::future::Future;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use resonare::Resonare;
use resonare::lyrics::{LyricsConfig, LyricsService};
use serenity::client::ClientBuilder;
use serenity::http::Http;
use serenity::model::gateway::BotGateway;
use serenity::model::id::UserId;
use serenity::model::user::CurrentUser;
use serenya_audio::{Engine, EngineConfig};
use serenya_dsp::Budget;
use serenya_store::{Config, ConfigError, Quality, Secret, Store, StoreLimits};
use songbird::driver::{DisposalThread, Scheduler, SchedulerConfig, SchedulerMode};
use songbird::{SerenityInit, Songbird};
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
use crate::player::hints::Told;
use crate::player::{Segments, Services};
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
    /// Discord accepts none of the accounts any more.
    #[error("no account is left running: {0}")]
    Refused(String),
    #[error("{0}")]
    Internal(String),
}

impl StartError {
    /// Whether starting again would fail in the same way until the operator
    /// changes something.
    pub fn needs_operator(&self) -> bool {
        match self {
            Self::Config(_) | Self::Language(_) | Self::Refused(_) => true,
            Self::Preflight(report) => report.failed_for_certain(),
            _ => false,
        }
    }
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
        &c.audiomack_consumer_key,
        &c.audiomack_consumer_secret,
        &c.audius_app_name,
        &c.youtube_cookie,
        &c.netease_cookie,
        &c.qqmusic_cookie,
        &c.bilibili_cookie,
        &c.soundcloud_client_id,
        &c.twitch_auth_token,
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
        // Says once for each connection that losses would be noticed.
        .with_target("songbird::driver::tasks::mixer::delivery", level)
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
/// 400 KiB and holds more than two of them for each playing stream, besides what
/// that reads ahead. It also limits the headers of a response, for which 16 KiB
/// is what Node.js allows.
const HTTP1_READ_BUFFER: usize = 16 * 1024;

fn client_tuning() -> resonare::ClientTuning {
    resonare::ClientTuning::new(|builder| builder.http1_max_buf_size(HTTP1_READ_BUFFER))
}

/// Builds what the configuration enables. Disabled features allocate nothing.
pub async fn services(config: &Config) -> Result<Services, StartError> {
    let mut resonare_config = config.resonare_config();
    resonare_config.client_tuning = Some(client_tuning());
    // The database opens on a thread of its own, and so while the others are made.
    let (store, made) = tokio::join!(
        Store::open(&config.storage.path, StoreLimits::from_config(config)),
        async {
            let resolver = Resonare::new(resonare_config)?;
            let client = resolver.http().client().clone();
            let engine = Engine::with_client(EngineConfig::default(), client)?;
            Ok::<_, StartError>((resolver, engine))
        }
    );
    let (resolver, engine) = made?;
    let store = store?;
    let lyrics = config
        .features
        .lyrics
        .then(|| LyricsService::new(resolver.http().clone(), LyricsConfig::default()))
        .map(Arc::new);
    let client = resolver.http().client().clone();
    let segments = config
        .features
        .skip_segments
        .then(|| Segments::new(client, &config.features.segments_server))
        .map(Arc::new);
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
        left: Default::default(),
        imports: tokio::sync::Semaphore::new(crate::player::MAX_IMPORTS),
        emojis: std::sync::RwLock::new(config.application_emojis.clone()),
        owned_emojis: Default::default(),
        dsp: config.features.dsp,
        history: config.features.history,
        segments,
        timings: Default::default(),
        playing_from: Default::default(),
        recovery: Default::default(),
        load: Default::default(),
        panels: Default::default(),
        told: std::sync::RwLock::new(Told::from_config(config)),
        hinted: Default::default(),
    })
}

/// Services that have passed every check that may stop the start, and the checks
/// that go on. They run in a child process of this same binary (see
/// [`preflight::in_child`]).
async fn prepare(
    config: &Config,
    path: &Path,
) -> Result<(Services, preflight::Others), StartError> {
    let program = std::env::current_exe()
        .map_err(|e| StartError::Internal(format!("cannot locate this program: {e}")))?;
    let checks = preflight::in_child(&program, path).map_err(StartError::Internal)?;
    let services = services(config).await?;
    let resolver = services.resolver.clone();
    // What the checks look up stays in the child.
    crate::logging::spawn(keep_warm(resolver));
    let (report, others) = checks.decisive().await.map_err(StartError::Internal)?;
    Ok((admit(config, services, report)?, others))
}

/// Takes providers that `others` found out of reach out of service.
async fn finish_checks(services: Arc<Services>, others: preflight::Others) {
    match others.report().await {
        Ok(report) => {
            tracing::info!("the other checks are done\n{report}");
            services.recovery.record(&services.resolver, &report.checks);
        }
        Err(error) => tracing::error!(%error, "the providers could not all be checked"),
    }
}

/// Keeps at hand what a lookup needs before it can ask for a song, such as an
/// open connection. All accounts share it, and it does not depend on whether
/// anybody listens: the first to ask after a quiet night waits no longer than
/// the others.
async fn keep_warm(resolver: Resonare) {
    let mut turns = tokio::time::interval(resonare::net::WARM_UP_EVERY);
    turns.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        turns.tick().await;
        resolver.warm_up().await;
    }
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
    services.recovery.record(&services.resolver, &report.checks);
    services.timings.mark_checked();
    let (streams, load) = (services.streams.clone(), services.load.clone());
    let capacity = config.limits.max_active_streams;
    let (resolver, lyrics) = (services.resolver.clone(), services.lyrics.clone());
    let is_idle = move || streams.available_permits() + load.streams().paused >= capacity;
    tokio::spawn(crate::memory::release_regularly(
        is_idle,
        move || {
            resolver.trim();
            if let Some(lyrics) = &lyrics {
                lyrics.trim();
            }
        },
        services.left.clone(),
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

/// What Discord says of an account before it connects.
type SignIn = (BotGateway, UserId);

async fn sign_in(http: &Http) -> serenity::Result<(BotGateway, CurrentUser)> {
    tokio::try_join!(http.get_bot_gateway(), http.get_current_user())
}

/// Signs every account in once.
pub(crate) async fn check_accounts(
    config: &Config,
) -> (preflight::Report, HashMap<String, SignIn>) {
    let signed_in = Mutex::new(HashMap::new());
    let accounts = config.bot.accounts().into_iter().map(|(key, token)| {
        let http = account_http(token.expose());
        let (signed_in, account) = (&signed_in, key.clone());
        let identity = async move {
            let http = http.map_err(|error| Failure {
                reason: error.to_string(),
                fatal: true,
            })?;
            let (gateway, user) = sign_in(&http).await.map_err(failure)?;
            let mut signed_in = signed_in.lock().unwrap_or_else(PoisonError::into_inner);
            signed_in.insert(account, (gateway, user.id));
            Ok((user.id.get(), user.name.clone()))
        };
        (key, identity)
    });
    let limit = Duration::from_millis(config.startup.check_timeout_ms);
    let report = preflight::accounts(accounts, limit).await;
    let signed_in = signed_in.into_inner();
    (report, signed_in.unwrap_or_else(PoisonError::into_inner))
}

/// A refused or repeated account stops the start before any of them connects.
async fn verify_accounts(config: &Config) -> Result<HashMap<String, SignIn>, StartError> {
    let (report, signed_in) = check_accounts(config).await;
    if !report.passed() {
        return Err(StartError::Preflight(report));
    }
    tracing::info!("accounts checked\n{report}");
    Ok(signed_in)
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
        reason: crate::logging::causes(&error),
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
        let platform = Arc::new(Discord::new(
            songbird.clone(),
            host.voice.get_scheduler(),
            host.fleet.clone(),
            index,
        ));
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
    signed_in: Option<SignIn>,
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
    let (gateway, user) = match signed_in {
        Some(signed_in) => signed_in,
        None => {
            let (gateway, user) = sign_in(&http).await.map_err(failure)?;
            (gateway, user.id)
        }
    };
    let mut client = ClientBuilder::new_with_http(http, intents)
        .signed_in(gateway, user)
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
    host.fleet
        .attach(index, client.cache.clone(), client.http.clone());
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

/// Calls that one thread sends for. All threads together wake far less often with
/// 128, which cost less to send for than the waking. Calls that encode are not so
/// cheap: 16 of them have a thread, as songbird has it.
const CALLS_PER_THREAD: SchedulerMode = SchedulerMode::ByCost {
    least: NonZeroUsize::new(16).unwrap(),
    most: NonZeroUsize::new(128).unwrap(),
};

/// What the voice connections of all accounts share.
fn voice_config() -> songbird::Config {
    let mut scheduling = SchedulerConfig::default();
    // Songbird moves a call to another thread when a round takes too long. The
    // calls here only copy or encode, so a round is late when the processors
    // are busy elsewhere, and hundreds of threads more would not help then.
    scheduling.move_expensive_tasks = false;
    scheduling.strategy = CALLS_PER_THREAD;
    songbird::Config::default()
        .scheduler(Scheduler::new(scheduling))
        // Songbird starts a thread per instance unless given one to share.
        .disposer(DisposalThread::run())
}

/// Waits for every account to end, and asks them to at the first interrupt.
/// Returns why any of them ended on its own. A second interrupt does not wait
/// for them: Discord may be out of reach, and saying goodbye takes long then.
async fn until_ended<F: Future<Output = ()>>(
    interrupt: impl Fn() -> F,
    stop: &watch::Sender<bool>,
    mut accounts: JoinSet<Result<(), String>>,
) -> Result<Vec<String>, StartError> {
    let mut lost = Vec::new();
    let mut interrupted = std::pin::pin!(interrupt());
    loop {
        tokio::select! {
            () = &mut interrupted => {
                if *stop.borrow() {
                    let reason = "interrupted again before every account had left";
                    return Err(StartError::Internal(reason.into()));
                }
                interrupted.set(interrupt());
                tracing::info!("shutting down");
                // Every supervisor may already have ended.
                let _ = stop.send(true);
            }
            ended = accounts.join_next() => match ended {
                Some(Ok(Ok(()))) => {}
                Some(Ok(Err(reason))) => lost.push(reason),
                Some(Err(error)) => lost.push(error.to_string()),
                None => return Ok(lost),
            },
        }
    }
}

/// Runs every configured account until interrupted. An account that fails is
/// restarted or given up on by itself; the process ends only without any left.
async fn serve(config: Config, path: PathBuf) -> Result<(), StartError> {
    // Neither needs the other. What the first one finds is told first.
    let (services, accounts) = tokio::join!(prepare(&config, &path), verify_accounts(&config));
    let (services, others) = services?;
    let services = Arc::new(services);
    let mut signed_in = accounts?;
    crate::logging::spawn(finish_checks(services.clone(), others));
    let limit = Duration::from_millis(config.startup.check_timeout_ms);
    tokio::spawn(crate::recovery::keep_checking(services.clone(), limit));
    let config = Arc::new(config);
    let tokens = config.bot.accounts();
    let fleet = Arc::new(Fleet::new(tokens.len()));
    let voice = voice_config();
    let unused = Arc::new(Discord::new(
        Songbird::serenity_from_config(voice.clone()),
        voice.get_scheduler(),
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
        // Of use once: a connection that ended may have to go elsewhere.
        let mut signed_in = signed_in.remove(&key);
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
                        signed_in.take(),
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

    let lost = until_ended(interrupted, &stop, accounts).await?;
    let counts = host.template.services.resolver.metrics();
    tracing::info!(%counts, "provider requests since the start");
    if *stop.borrow() {
        Ok(())
    } else {
        Err(StartError::Refused(lost.join("; ")))
    }
}

/// Runs the bot until it is interrupted.
pub async fn run(path: &Path, no_color: bool) -> Result<(), StartError> {
    let config = Config::load(path)?;
    init_logging(&config, no_color)?;
    tracing::info!(build = crate::build::IDENTITY, "starting");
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
    use resonare::{Capabilities, Provider, ProviderId};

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

    /// Counts how often it is warmed up.
    struct Warmed(Arc<AtomicUsize>);

    #[async_trait::async_trait]
    impl Provider for Warmed {
        fn id(&self) -> ProviderId {
            ProviderId::Deezer
        }
        fn capabilities(&self) -> Capabilities {
            Capabilities::default()
        }
        fn parse_url(&self, _: &reqwest::Url) -> Option<Link> {
            None
        }
        async fn track(&self, id: &str) -> resonare::Result<resonare::TrackInfo> {
            Err(resonare::Error::NotFound(id.into()))
        }
        async fn warm_up(&self) -> resonare::Result<()> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        async fn health(&self) -> resonare::Result<()> {
            Ok(())
        }
    }

    #[tokio::test(start_paused = true)]
    async fn lookups_stay_warm_also_when_nobody_listens() {
        let warmed = Arc::new(AtomicUsize::new(0));
        let provider = Arc::new(Warmed(warmed.clone()));
        let config = resonare::ResonareConfig::default();
        let resolver = Resonare::with_providers(config, vec![provider]).unwrap();
        let task = tokio::spawn(keep_warm(resolver));
        tokio::time::sleep(resonare::net::WARM_UP_EVERY * 90 + Duration::from_secs(1)).await;
        assert_eq!(warmed.load(Ordering::SeqCst), 91);
        task.abort();
    }

    /// Not searchable, and out of reach for the first `.0` health checks.
    struct Stumbling(AtomicUsize);

    #[async_trait::async_trait]
    impl Provider for Stumbling {
        fn id(&self) -> ProviderId {
            ProviderId::Deezer
        }
        fn capabilities(&self) -> Capabilities {
            Capabilities::default()
        }
        fn parse_url(&self, _: &reqwest::Url) -> Option<Link> {
            None
        }
        async fn track(&self, id: &str) -> resonare::Result<resonare::TrackInfo> {
            Err(resonare::Error::NotFound(id.into()))
        }
        async fn health(&self) -> resonare::Result<()> {
            let left = self.0.load(Ordering::SeqCst);
            self.0.store(left.saturating_sub(1), Ordering::SeqCst);
            match left {
                0 => Ok(()),
                _ => Err(resonare::Error::Timeout),
            }
        }
    }

    #[tokio::test]
    async fn a_provider_gets_a_second_chance_and_then_the_bot_starts_without_it() {
        for (failures, works) in [(1, true), (2, false)] {
            let scratch = Scratch::new(&format!("stumble-{failures}"));
            let config = config(&scratch.0.join("bot.db"), "");
            let mut services = services(&config).await.unwrap();
            let provider = Arc::new(Stumbling(AtomicUsize::new(failures)));
            services.resolver =
                Resonare::with_providers(Default::default(), vec![provider]).unwrap();
            let report = preflight::run(&config, &services).await;
            assert_eq!(report.to_string().matches("provider deezer").count(), 1);
            let line = if works { "ok    " } else { "warn  " };
            assert!(
                report
                    .to_string()
                    .contains(&format!("{line}provider deezer"))
            );
            let services = admit(&config, services, report).unwrap();
            assert_eq!(services.resolver.status()[0].is_available(), works);
            let known = services.recovery.attempts(ProviderId::Deezer);
            assert_eq!(known.is_none(), works);
        }
    }

    /// Answers every request to sign in with what `.1` says next, and the last
    /// of it from then on.
    struct Locked(ProviderId, std::sync::Mutex<Vec<resonare::Error>>);

    #[async_trait::async_trait]
    impl Provider for Locked {
        fn id(&self) -> ProviderId {
            self.0
        }
        fn capabilities(&self) -> Capabilities {
            Capabilities::default()
        }
        fn parse_url(&self, _: &reqwest::Url) -> Option<Link> {
            None
        }
        async fn track(&self, id: &str) -> resonare::Result<resonare::TrackInfo> {
            Err(resonare::Error::NotFound(id.into()))
        }
        async fn health(&self) -> resonare::Result<()> {
            let mut answers = self.1.lock().unwrap();
            let answer = answers[0].clone();
            if answers.len() > 1 {
                answers.remove(0);
            }
            Err(answer)
        }
    }

    #[tokio::test]
    async fn only_credentials_that_were_refused_twice_stop_the_start() {
        use ProviderId::{Bilibili, Jamendo};
        let refused = |id| resonare::Error::Auth {
            provider: id,
            reason: "client id rejected".into(),
        };
        let outage = |id| resonare::Error::Unavailable {
            provider: id,
            reason: "HTTP 503".into(),
        };
        for (name, id, key, answers, starts) in [
            ("refused", Jamendo, true, vec![refused(Jamendo)], false),
            ("outage", Jamendo, true, vec![outage(Jamendo)], true),
            (
                "unsure",
                Jamendo,
                true,
                vec![refused(Jamendo), outage(Jamendo)],
                true,
            ),
            // Nothing the operator configured was refused.
            ("no-key", Jamendo, false, vec![refused(Jamendo)], true),
            ("no-login", Bilibili, true, vec![refused(Bilibili)], true),
        ] {
            let scratch = Scratch::new(name);
            let config = config(&scratch.0.join("bot.db"), "");
            let mut services = services(&config).await.unwrap();
            let mut keys = resonare::ResonareConfig::default();
            keys.credentials.jamendo_client_id = key.then(|| "id".to_owned());
            let provider = Arc::new(Locked(id, std::sync::Mutex::new(answers)));
            services.resolver = Resonare::with_providers(keys, vec![provider]).unwrap();
            let report = preflight::run(&config, &services).await;
            assert_eq!(report.passed(), starts, "{name}: {report}");
        }
    }

    /// Searchable and playable, finding nothing, and counting health checks.
    struct Hollow(Arc<AtomicUsize>, ProviderId);

    #[async_trait::async_trait]
    impl Provider for Hollow {
        fn id(&self) -> ProviderId {
            self.1
        }
        fn capabilities(&self) -> Capabilities {
            let mut can = Capabilities::default();
            can.search = true;
            can.audio = true;
            can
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
    async fn preflight_proves_delivery_instead_of_asking_twice() {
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
        assert!(report.checks.iter().any(|c| c.result.is_err()), "{report}");
        assert_eq!(checks.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn only_what_the_operator_must_mend_forbids_another_start() {
        let report = |error: &str| {
            let mut report = preflight::Report::default();
            let check = preflight::Check::new("database", true, Err(error.into()));
            report.checks.push(check);
            StartError::Preflight(report)
        };
        assert!(report("quick_check failed").needs_operator());
        assert!(!report(preflight::TIMED_OUT).needs_operator());
        assert!(StartError::Refused("401".into()).needs_operator());
        assert!(!StartError::Internal("no thread".into()).needs_operator());
        let invalid = Config::from_yaml("bot: {}", None).unwrap_err();
        assert!(StartError::Config(invalid).needs_operator());
    }

    #[tokio::test(start_paused = true)]
    async fn a_second_interrupt_does_not_wait_for_the_accounts() {
        let every_second = || tokio::time::sleep(Duration::from_secs(1));
        for (needs, clean) in [(500, true), (3_600_000, false)] {
            let (stop, mut stopping) = watch::channel(false);
            let mut accounts = JoinSet::new();
            accounts.spawn(async move {
                let _ = stopping.wait_for(|stop| *stop).await;
                tokio::time::sleep(Duration::from_millis(needs)).await;
                Ok(())
            });
            let began = tokio::time::Instant::now();
            let ended = until_ended(every_second, &stop, accounts).await;
            assert_eq!(ended.is_ok(), clean);
            assert!(began.elapsed() <= Duration::from_secs(2));
        }
    }
}

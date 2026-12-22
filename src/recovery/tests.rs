use std::sync::atomic::{AtomicUsize, Ordering};

use resonare::provider::Link;
use resonare::{Capabilities, Provider, TrackInfo};

use super::*;
use crate::player::tests::services;

/// Out of reach until `mended`, and counting how often it was asked.
struct Patient {
    id: ProviderId,
    mended: Arc<Mutex<Result<(), resonare::Error>>>,
    asked: Arc<AtomicUsize>,
    /// Checks at work at this moment, in all providers.
    at_once: Arc<AtomicUsize>,
}

#[async_trait::async_trait]
impl Provider for Patient {
    fn id(&self) -> ProviderId {
        self.id
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities::default()
    }
    fn parse_url(&self, _: &reqwest::Url) -> Option<Link> {
        None
    }
    async fn track(&self, id: &str) -> resonare::Result<TrackInfo> {
        Err(resonare::Error::NotFound(id.into()))
    }
    async fn health(&self) -> resonare::Result<()> {
        assert_eq!(self.at_once.fetch_add(1, Ordering::SeqCst), 0, "overlap");
        tokio::time::sleep(Duration::from_secs(1)).await;
        self.at_once.fetch_sub(1, Ordering::SeqCst);
        self.asked.fetch_add(1, Ordering::SeqCst);
        self.mended.lock().unwrap().clone()
    }
}

struct Ward {
    services: Arc<Services>,
    states: Vec<Arc<Mutex<Result<(), resonare::Error>>>>,
    asked: Arc<AtomicUsize>,
}

async fn ward(ids: &[ProviderId]) -> Ward {
    let mut services = Arc::into_inner(services().await).unwrap();
    let (asked, at_once) = (Arc::<AtomicUsize>::default(), Arc::default());
    let mut states = Vec::new();
    let mut providers: Vec<Arc<dyn Provider>> = Vec::new();
    for &id in ids {
        let mended = Arc::new(Mutex::new(Err(resonare::Error::Timeout)));
        states.push(mended.clone());
        providers.push(Arc::new(Patient {
            id,
            mended,
            asked: asked.clone(),
            at_once: Arc::clone(&at_once),
        }));
    }
    services.resolver = Resonare::with_providers(Default::default(), providers).unwrap();
    Ward {
        services: Arc::new(services),
        states,
        asked,
    }
}

fn failed(id: ProviderId, retry_after: Option<Duration>) -> Check {
    Check {
        provider: Some(id),
        retry_after,
        ..Check::new("provider", false, Err("timed out".into()))
    }
}

fn serving(ward: &Ward) -> Vec<bool> {
    let status = ward.services.resolver.status();
    status.iter().map(|s| s.is_available()).collect()
}

const LIMIT: Duration = Duration::from_secs(20);

#[tokio::test(start_paused = true)]
async fn an_offline_provider_is_checked_every_five_minutes_until_it_works() {
    let ward = ward(&[ProviderId::Deezer, ProviderId::Audius]).await;
    let recovery = &ward.services.recovery;
    let keeper = tokio::spawn(keep_checking(ward.services.clone(), LIMIT));
    tokio::time::sleep(Duration::from_secs(3600)).await;
    assert_eq!(ward.asked.load(Ordering::SeqCst), 0, "nothing to check");

    let down = [
        failed(ProviderId::Deezer, None),
        failed(ProviderId::Audius, None),
    ];
    recovery.record(&ward.services.resolver, &down);
    assert_eq!(serving(&ward), [false, false]);
    tokio::time::sleep(Duration::from_secs(299)).await;
    assert_eq!(ward.asked.load(Ordering::SeqCst), 0, "too early");
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(ward.asked.load(Ordering::SeqCst), 2);
    assert_eq!(serving(&ward), [false, false]);
    assert_eq!(recovery.attempts(ProviderId::Deezer).unwrap().count, 2);

    // One recovers: it serves again, and only the other is still asked.
    *ward.states[0].lock().unwrap() = Ok(());
    tokio::time::sleep(Duration::from_secs(305)).await;
    assert_eq!(ward.asked.load(Ordering::SeqCst), 4);
    assert_eq!(serving(&ward), [true, false]);
    assert_eq!(recovery.attempts(ProviderId::Deezer), None);
    tokio::time::sleep(Duration::from_secs(3000)).await;
    let asked = ward.asked.load(Ordering::SeqCst);
    assert!((13..=14).contains(&asked), "{asked}");
    assert!(!keeper.is_finished());
}

#[tokio::test(start_paused = true)]
async fn a_provider_that_asks_for_a_longer_pause_gets_it() {
    let ward = ward(&[ProviderId::Deezer]).await;
    tokio::spawn(keep_checking(ward.services.clone(), LIMIT));
    let pause = Some(Duration::from_secs(1000));
    let down = [failed(ProviderId::Deezer, pause)];
    ward.services
        .recovery
        .record(&ward.services.resolver, &down);
    tokio::time::sleep(Duration::from_secs(998)).await;
    assert_eq!(ward.asked.load(Ordering::SeqCst), 0);
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(ward.asked.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn a_check_by_hand_replaces_the_one_that_was_due() {
    let ward = ward(&[ProviderId::Deezer]).await;
    tokio::spawn(keep_checking(ward.services.clone(), LIMIT));
    let down = [failed(ProviderId::Deezer, None)];
    ward.services
        .recovery
        .record(&ward.services.resolver, &down);
    tokio::time::sleep(Duration::from_millis(299_500)).await;
    // Under way when the periodic check falls due, as `check_all` would be.
    *ward.states[0].lock().unwrap() = Ok(());
    {
        let _one = ward.services.recovery.checking.lock().await;
        let deadline = Instant::now() + LIMIT;
        let check = preflight::provider(&ward.services, ProviderId::Deezer, deadline).await;
        ward.services
            .recovery
            .record(&ward.services.resolver, &[check]);
    }
    assert_eq!(serving(&ward), [true]);
    tokio::time::sleep(Duration::from_secs(1000)).await;
    assert_eq!(ward.asked.load(Ordering::SeqCst), 1);
}

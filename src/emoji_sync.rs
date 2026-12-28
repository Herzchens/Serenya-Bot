//! `serenya sync-emojis`: gives every bot account the emojis in a folder.
//!
//! An emoji that already exists under a name is kept, a missing one is
//! uploaded, and nothing is ever deleted or replaced, so running it again
//! changes nothing. The IDs go into the configuration file.

use crate::cli::Output;
use serenya_store::Secret;
use std::collections::BTreeMap;
use std::path::Path;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use resonare::ProviderId;
use serde_json::json;
use serenity::all::{ApplicationId, Http};
use serenity::futures::future::BoxFuture;
use serenya_store::{Config, UI_EMOJIS, set_application_emojis};

use crate::player::Services;

/// Discord's limit for an emoji image.
/// The artwork shipped with the bot, rendered from `assets/emoji/src`.
const BUNDLED: &[(&str, &[u8])] = &[
    ("q_first", include_bytes!("../assets/emoji/q_first.png")),
    ("q_prev", include_bytes!("../assets/emoji/q_prev.png")),
    ("q_next", include_bytes!("../assets/emoji/q_next.png")),
    ("q_last", include_bytes!("../assets/emoji/q_last.png")),
    ("q_move", include_bytes!("../assets/emoji/q_move.png")),
    ("q_clear", include_bytes!("../assets/emoji/q_clear.png")),
    ("btn_steer", include_bytes!("../assets/emoji/btn_steer.png")),
    (
        "btn_remove",
        include_bytes!("../assets/emoji/btn_remove.png"),
    ),
    (
        "adv_history",
        include_bytes!("../assets/emoji/adv_history.png"),
    ),
    ("adv_leave", include_bytes!("../assets/emoji/adv_leave.png")),
    (
        "adv_quality",
        include_bytes!("../assets/emoji/adv_quality.png"),
    ),
    (
        "adv_reconnect",
        include_bytes!("../assets/emoji/adv_reconnect.png"),
    ),
    (
        "adv_refresh",
        include_bytes!("../assets/emoji/adv_refresh.png"),
    ),
    ("adv_save", include_bytes!("../assets/emoji/adv_save.png")),
    ("adv_seek", include_bytes!("../assets/emoji/adv_seek.png")),
    (
        "applemusic",
        include_bytes!("../assets/emoji/applemusic.png"),
    ),
    ("archive", include_bytes!("../assets/emoji/archive.png")),
    ("audius", include_bytes!("../assets/emoji/audius.png")),
    ("autoplay", include_bytes!("../assets/emoji/autoplay.png")),
    ("bandcamp", include_bytes!("../assets/emoji/bandcamp.png")),
    (
        "bar_cursor",
        include_bytes!("../assets/emoji/bar_cursor.png"),
    ),
    (
        "bar_end_empty",
        include_bytes!("../assets/emoji/bar_end_empty.png"),
    ),
    (
        "bar_mid_empty",
        include_bytes!("../assets/emoji/bar_mid_empty.png"),
    ),
    (
        "bar_mid_full",
        include_bytes!("../assets/emoji/bar_mid_full.png"),
    ),
    (
        "bar_start_full",
        include_bytes!("../assets/emoji/bar_start_full.png"),
    ),
    ("bilibili", include_bytes!("../assets/emoji/bilibili.png")),
    (
        "btn_autoplay_on",
        include_bytes!("../assets/emoji/btn_autoplay_on.png"),
    ),
    (
        "btn_favorite",
        include_bytes!("../assets/emoji/btn_favorite.png"),
    ),
    (
        "btn_filters",
        include_bytes!("../assets/emoji/btn_filters.png"),
    ),
    (
        "btn_forward",
        include_bytes!("../assets/emoji/btn_forward.png"),
    ),
    ("btn_loop", include_bytes!("../assets/emoji/btn_loop.png")),
    (
        "btn_loop_on",
        include_bytes!("../assets/emoji/btn_loop_on.png"),
    ),
    (
        "btn_loop_one",
        include_bytes!("../assets/emoji/btn_loop_one.png"),
    ),
    (
        "btn_lyrics",
        include_bytes!("../assets/emoji/btn_lyrics.png"),
    ),
    ("btn_muted", include_bytes!("../assets/emoji/btn_muted.png")),
    ("btn_sound", include_bytes!("../assets/emoji/btn_sound.png")),
    (
        "btn_quieter",
        include_bytes!("../assets/emoji/btn_quieter.png"),
    ),
    (
        "btn_louder",
        include_bytes!("../assets/emoji/btn_louder.png"),
    ),
    (
        "btn_volume",
        include_bytes!("../assets/emoji/btn_volume.png"),
    ),
    ("btn_pause", include_bytes!("../assets/emoji/btn_pause.png")),
    (
        "btn_previous",
        include_bytes!("../assets/emoji/btn_previous.png"),
    ),
    ("btn_queue", include_bytes!("../assets/emoji/btn_queue.png")),
    (
        "btn_resume",
        include_bytes!("../assets/emoji/btn_resume.png"),
    ),
    (
        "btn_rewind",
        include_bytes!("../assets/emoji/btn_rewind.png"),
    ),
    (
        "btn_shuffle",
        include_bytes!("../assets/emoji/btn_shuffle.png"),
    ),
    ("btn_skip", include_bytes!("../assets/emoji/btn_skip.png")),
    ("btn_sleep", include_bytes!("../assets/emoji/btn_sleep.png")),
    (
        "btn_songinfo",
        include_bytes!("../assets/emoji/btn_songinfo.png"),
    ),
    ("btn_stop", include_bytes!("../assets/emoji/btn_stop.png")),
    ("deezer", include_bytes!("../assets/emoji/deezer.png")),
    ("direct", include_bytes!("../assets/emoji/direct.png")),
    ("facebook", include_bytes!("../assets/emoji/facebook.png")),
    ("tiktok", include_bytes!("../assets/emoji/tiktok.png")),
    ("gdrive", include_bytes!("../assets/emoji/gdrive.png")),
    ("hearthis", include_bytes!("../assets/emoji/hearthis.png")),
    ("jamendo", include_bytes!("../assets/emoji/jamendo.png")),
    ("audiomack", include_bytes!("../assets/emoji/audiomack.png")),
    ("netease", include_bytes!("../assets/emoji/netease.png")),
    ("niconico", include_bytes!("../assets/emoji/niconico.png")),
    ("qqmusic", include_bytes!("../assets/emoji/qqmusic.png")),
    ("twitch", include_bytes!("../assets/emoji/twitch.png")),
    ("radio", include_bytes!("../assets/emoji/radio.png")),
    (
        "soundcloud",
        include_bytes!("../assets/emoji/soundcloud.png"),
    ),
    ("spotify", include_bytes!("../assets/emoji/spotify.png")),
    ("stay", include_bytes!("../assets/emoji/stay.png")),
    ("youtube", include_bytes!("../assets/emoji/youtube.png")),
    (
        "youtubemusic",
        include_bytes!("../assets/emoji/youtubemusic.png"),
    ),
];

const MAX_BYTES: u64 = 256 * 1024;

struct Existing {
    name: String,
    /// What a message contains to show it.
    mention: String,
}

fn mention(emoji: &serenity::all::Emoji) -> String {
    let animated = if emoji.animated { "a" } else { "" };
    format!("<{animated}:{}:{}>", emoji.name, emoji.id)
}

/// The two calls the sync makes. serenity's client waits out rate limits.
trait Api: Send + Sync {
    fn list(&self) -> BoxFuture<'_, Result<Vec<Existing>, String>>;
    fn create<'a>(&'a self, name: &'a str, image: String) -> BoxFuture<'a, Result<String, String>>;
}

impl Api for Http {
    fn list(&self) -> BoxFuture<'_, Result<Vec<Existing>, String>> {
        Box::pin(async move {
            let emojis = self.get_application_emojis().await;
            Ok(emojis
                .map_err(|e| e.to_string())?
                .iter()
                .map(|e| Existing {
                    name: e.name.clone(),
                    mention: mention(e),
                })
                .collect())
        })
    }

    fn create<'a>(&'a self, name: &'a str, image: String) -> BoxFuture<'a, Result<String, String>> {
        Box::pin(async move {
            let body = json!({"name": name, "image": image});
            let made = self.create_application_emoji(&body).await;
            Ok(mention(&made.map_err(|e| e.to_string())?))
        })
    }
}

/// Every emoji the bot knows how to use that has a file in `folder`, as the
/// data URI Discord takes.
fn images(folder: &Path) -> Result<BTreeMap<&'static str, String>, String> {
    let mut found = BTreeMap::new();
    let names = ProviderId::ALL.iter().map(|p| p.key()).chain(UI_EMOJIS);
    for name in names {
        for (extension, kind) in [("png", "image/png"), ("gif", "image/gif")] {
            let path = folder.join(format!("{name}.{extension}"));
            let Ok(metadata) = std::fs::metadata(&path) else {
                continue;
            };
            if metadata.len() > MAX_BYTES {
                return Err(format!("{} is larger than 256 KiB", path.display()));
            }
            let bytes =
                std::fs::read(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
            let magic: &[u8] = if extension == "png" {
                b"\x89PNG"
            } else {
                b"GIF8"
            };
            if !bytes.starts_with(magic) {
                return Err(format!("{} is not a {extension} image", path.display()));
            }
            found.insert(
                name,
                format!("data:{kind};base64,{}", STANDARD.encode(bytes)),
            );
            break;
        }
    }
    if found.is_empty() {
        return Err(format!("no emoji images in {}", folder.display()));
    }
    Ok(found)
}

/// Returns each name's mention and how many had to be uploaded. What was done
/// before a failure is returned with it, to be recorded.
/// Gives `application` every bundled emoji it lacks and returns the ones it
/// has, by name. One listing per start; nothing is ever deleted.
async fn complete(api: &dyn Api) -> BTreeMap<String, String> {
    let mut have: BTreeMap<String, String> = match api.list().await {
        Ok(existing) => existing.into_iter().map(|e| (e.name, e.mention)).collect(),
        Err(error) => {
            tracing::warn!(%error, "cannot list the application emojis");
            return BTreeMap::new();
        }
    };
    let mut refused = false;
    for (name, bytes) in BUNDLED {
        if have.contains_key(*name) {
            continue;
        }
        let image = format!("data:image/png;base64,{}", STANDARD.encode(bytes));
        match api.create(name, image).await {
            Ok(mention) => {
                have.insert((*name).to_owned(), mention);
            }
            Err(error) => {
                tracing::warn!(%error, name, "cannot upload an application emoji");
                refused = true;
            }
        }
    }
    // Another process of the same application may have uploaded meanwhile.
    if refused && let Ok(existing) = api.list().await {
        have.extend(existing.into_iter().map(|e| (e.name, e.mention)));
    }
    have
}

/// Completes the emojis of the account behind `http` and publishes them.
pub async fn provision(http: &Http, application: u64, services: &Services) {
    let have = complete(http).await;
    tracing::info!(application, count = have.len(), "application emojis ready");
    services.provide_emojis(application, have);
}

async fn sync(
    api: &dyn Api,
    images: &BTreeMap<&'static str, String>,
) -> (Vec<(&'static str, String)>, usize, Option<String>) {
    let mut done = Vec::new();
    let mut uploaded = 0;
    let existing = match api.list().await {
        Ok(existing) => existing,
        Err(error) => return (done, uploaded, Some(error)),
    };
    for (&name, image) in images {
        if let Some(found) = existing.iter().find(|e| e.name == name) {
            done.push((name, found.mention.clone()));
            continue;
        }
        match api.create(name, image.clone()).await {
            Ok(mention) => {
                done.push((name, mention));
                uploaded += 1;
            }
            Err(error) => return (done, uploaded, Some(format!("{name}: {error}"))),
        }
    }
    (done, uploaded, None)
}

fn record(path: &Path, application: u64, values: &[(&str, String)]) -> Result<(), String> {
    // Read again: the previous account has just written to it.
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let updated = set_application_emojis(&text, application, values).map_err(|e| e.to_string())?;
    if updated == text {
        return Ok(());
    }
    let temporary = path.with_extension("yml.tmp");
    let write = || -> std::io::Result<()> {
        // Keeps the permissions of the file that holds the tokens.
        std::fs::copy(path, &temporary)?;
        std::fs::write(&temporary, &updated)?;
        std::fs::rename(&temporary, path)
    };
    write().map_err(|e| {
        // Best effort: the original is still in place.
        let _ = std::fs::remove_file(&temporary);
        format!("cannot write {}: {e}", path.display())
    })
}

/// What one account ended with: emojis recorded and uploaded, or why not.
type Synced = Result<(usize, usize), String>;

/// Runs `one` for every account; a failing account does not stop the others.
async fn across<A>(
    accounts: Vec<(String, A)>,
    one: impl AsyncFn(A) -> Synced,
) -> Vec<(String, Synced)> {
    let mut results = Vec::with_capacity(accounts.len());
    for (key, account) in accounts {
        results.push((key, one(account).await));
    }
    results
}

pub async fn run(folder: &Path, config: &Path, output: Output) -> Result<(), String> {
    let images = images(folder)?;
    let loaded = Config::load(config).map_err(|e| e.to_string())?;
    let results = across(loaded.bot.accounts(), async |token: &Secret| {
        let http = Http::new(token.expose());
        let info = http
            .get_current_application_info()
            .await
            .map_err(|e| e.to_string())?;
        let application: ApplicationId = info.id;
        http.set_application_id(application);
        let (done, uploaded, failed) = sync(&http, &images).await;
        if !done.is_empty() {
            record(config, application.get(), &done)?;
        }
        failed.map_or(Ok((done.len(), uploaded)), Err)
    })
    .await;
    if output.json {
        let accounts: Vec<_> = results
            .iter()
            .map(|(key, result)| match result {
                Ok((recorded, uploaded)) => serde_json::json!({
                    "account": key, "ok": true, "recorded": recorded, "uploaded": uploaded,
                }),
                Err(error) => {
                    serde_json::json!({ "account": key, "ok": false, "error": error })
                }
            })
            .collect();
        println!("{:#}", serde_json::Value::from(accounts));
    } else {
        for (key, result) in &results {
            match result {
                Ok((recorded, uploaded)) if !output.quiet => {
                    println!("bot.{key}: {recorded} emojis recorded, {uploaded} uploaded");
                }
                Ok(_) => {}
                Err(error) => println!("bot.{key}: FAIL: {error}"),
            }
        }
    }
    let failed = results.iter().filter(|(_, result)| result.is_err()).count();
    if failed == 0 {
        Ok(())
    } else {
        Err(format!("{failed} of {} accounts failed", results.len()))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    #[tokio::test]
    async fn a_failing_account_does_not_stop_the_others() {
        let accounts = vec![("a".to_owned(), 0), ("b".to_owned(), 1)];
        let results = across(accounts, async |n| {
            if n == 0 {
                Err("refused".into())
            } else {
                Ok((n, 0))
            }
        })
        .await;
        assert_eq!(
            results,
            [
                ("a".into(), Err("refused".into())),
                ("b".into(), Ok((1, 0)))
            ]
        );
    }

    #[derive(Default)]
    struct Fake(Mutex<Vec<String>>);

    impl Api for Fake {
        fn list(&self) -> BoxFuture<'_, Result<Vec<Existing>, String>> {
            let names = self.0.lock().unwrap().clone();
            Box::pin(async move {
                Ok(names
                    .into_iter()
                    .map(|name| Existing {
                        mention: format!("<:{name}:1>"),
                        name,
                    })
                    .collect())
            })
        }

        fn create<'a>(&'a self, name: &'a str, _: String) -> BoxFuture<'a, Result<String, String>> {
            Box::pin(async move {
                let mut names = self.0.lock().unwrap();
                if name == "stay" {
                    return Err("refused".into());
                }
                names.push(name.to_owned());
                Ok(format!("<:{name}:1>"))
            })
        }
    }

    #[tokio::test]
    async fn a_second_run_uploads_nothing_and_a_failure_keeps_what_was_done() {
        let api = Fake::default();
        api.0.lock().unwrap().push("spotify".into());
        let mut images = BTreeMap::from([("spotify", String::new()), ("autoplay", String::new())]);
        let (done, uploaded, failed) = sync(&api, &images).await;
        assert_eq!((done.len(), uploaded, failed), (2, 1, None));
        let (_, uploaded, _) = sync(&api, &images).await;
        assert_eq!(uploaded, 0);
        images.insert("stay", String::new());
        let (done, _, failed) = sync(&api, &images).await;
        assert_eq!(done.len(), 2);
        assert!(failed.unwrap().contains("stay"));
    }

    #[test]
    fn only_real_images_of_known_names_are_taken() {
        let folder = std::env::temp_dir().join(format!("serenya-emoji-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        assert!(images(&folder).is_err());
        std::fs::write(folder.join("youtube.png"), b"\x89PNGdata").unwrap();
        std::fs::write(folder.join("unknown.png"), b"\x89PNGdata").unwrap();
        let found = images(&folder).unwrap();
        assert_eq!(found.keys().copied().collect::<Vec<_>>(), ["youtube"]);
        std::fs::write(folder.join("stay.png"), b"<svg/>").unwrap();
        assert!(images(&folder).is_err());
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[tokio::test]
    async fn provisioning_uploads_what_is_missing_once_and_survives_a_refusal() {
        let api = Fake::default();
        api.0.lock().unwrap().push("spotify".into());
        let have = complete(&api).await;
        // `stay` is refused by the fake; everything else is there.
        assert_eq!(have.len(), BUNDLED.len() - 1);
        let uploaded = api.0.lock().unwrap().len();
        complete(&api).await;
        assert_eq!(api.0.lock().unwrap().len(), uploaded);
    }

    #[test]
    fn every_known_name_is_bundled_as_a_small_png() {
        let known = ProviderId::ALL.iter().map(|p| p.key()).chain(UI_EMOJIS);
        for name in known {
            let found = BUNDLED.iter().find(|(n, _)| *n == name);
            let (_, bytes) = found.unwrap_or_else(|| panic!("{name} is not bundled"));
            assert!(
                bytes.starts_with(&[0x89, b'P', b'N', b'G']) && (bytes.len() as u64) < MAX_BYTES
            );
        }
    }
}

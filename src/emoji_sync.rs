//! `serenya sync-emojis`: gives every bot account the emojis in a folder.
//!
//! An emoji that already exists under a name is kept, a missing one is
//! uploaded, and nothing is ever deleted or replaced, so running it again
//! changes nothing. The IDs go into the configuration file.

use std::collections::BTreeMap;
use std::path::Path;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use resonare::ProviderId;
use serde_json::json;
use serenity::all::{ApplicationId, Http};
use serenity::futures::future::BoxFuture;
use serenya_store::{Config, UI_EMOJIS, set_application_emojis};

/// Discord's limit for an emoji image.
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

pub async fn run(folder: &Path, config: &Path) -> Result<(), String> {
    let images = images(folder)?;
    let loaded = Config::load(config).map_err(|e| e.to_string())?;
    for (key, token) in loaded.bot.accounts() {
        let http = Http::new(token.expose());
        let info = http
            .get_current_application_info()
            .await
            .map_err(|e| format!("bot.{key}: {e}"))?;
        let application: ApplicationId = info.id;
        http.set_application_id(application);
        let (done, uploaded, failed) = sync(&http, &images).await;
        if !done.is_empty() {
            record(config, application.get(), &done)?;
        }
        println!(
            "bot.{key}: {} emojis recorded, {uploaded} uploaded",
            done.len()
        );
        if let Some(error) = failed {
            return Err(format!("bot.{key}: {error}"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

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
}

//! Resonare with the line protocol of the other adapters.
use resonare::{
    EntityKind, MatchMode, ProviderId, Resolution, ResolveOptions, Resonare, ResonareConfig,
};
use serde_json::{Value, json};
use std::io::{BufRead, Write};

async fn ask(r: &Resonare, op: &str, arg: &Value) -> Result<Value, String> {
    let s = |e: resonare::Error| e.to_string();
    if op == "search" {
        let provider = if arg[0] == "youtube" {
            ProviderId::YouTube
        } else {
            ProviderId::SoundCloud
        };
        let options = ResolveOptions {
            provider: Some(provider),
            ..Default::default()
        };
        return Ok(
            json!({"n": r.search(arg[1].as_str().unwrap_or_default(), EntityKind::Track, &options).await.map_err(s)?.len()}),
        );
    }
    match r
        .resolve(arg.as_str().unwrap_or_default(), &ResolveOptions::default())
        .await
        .map_err(s)?
    {
        Resolution::Track(t) if op == "audio" => {
            let a = r
                .resolve_audio(&t, MatchMode::Strict, &[])
                .await
                .map_err(s)?;
            let headers: serde_json::Map<_, _> = a
                .source
                .headers
                .iter()
                .map(|(k, v)| (k.clone(), json!(v)))
                .collect();
            Ok(
                json!({"title": t.title, "url": a.source.url, "headers": headers, "delivery": format!("{:?}", a.source.delivery)}),
            )
        }
        Resolution::Track(t) => Ok(json!({"title": t.title})),
        Resolution::Collection(c) => Ok(json!({"n": c.tracks.len()})),
        Resolution::Choices(c) => Ok(json!({"n": c.len()})),
    }
}

#[tokio::main]
async fn main() {
    let resolver = Resonare::new(ResonareConfig::default()).expect("resolver");
    println!("{}", json!({"ready": env!("CARGO_PKG_VERSION")}));
    for line in std::io::stdin().lock().lines() {
        let q: Value = serde_json::from_str(&line.expect("line")).expect("question");
        let answer = ask(&resolver, q["op"].as_str().unwrap_or_default(), &q["arg"])
            .await
            .unwrap_or_else(|e| json!({"error": e}));
        println!("{answer}");
        let _ = std::io::stdout().flush();
    }
}

//! serenity is patched to a newer websocket stack (see vendor/README.md). This
//! proves that stack can still complete a TLS handshake with Discord.

use std::sync::Arc;
use std::time::Duration;

use serenity::all::{GatewayIntents, Shard, ShardId, ShardInfo};
use tokio::sync::Mutex;

/// Opens the public gateway. Nothing is identified, so no token is sent.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs network access to Discord"]
async fn the_gateway_websocket_connects() {
    let url = Arc::new(Mutex::new("wss://gateway.discord.gg".to_owned()));
    let shard = Shard::new(
        url,
        "unused",
        ShardInfo {
            id: ShardId(0),
            total: 1,
        },
        GatewayIntents::empty(),
        None,
    );
    tokio::time::timeout(Duration::from_secs(20), shard)
        .await
        .expect("timed out")
        .expect("the websocket handshake failed");
}

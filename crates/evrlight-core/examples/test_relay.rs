//! A minimal local Nostr relay for trying the desktop application on local
//! networks. In-memory, no persistence, no authentication: development only.
//!
//! ```text
//! cargo run -p evrlight-core --features mock --example test_relay -- 127.0.0.1:7777
//! ```
//! Then add `ws://127.0.0.1:7777` as the relay in the application's settings.

use evrlight_core::nostr::relay::testing::TestRelay;

#[tokio::main]
async fn main() {
    let addr = std::env::args().nth(1).unwrap_or_else(|| "127.0.0.1:7777".to_string());
    let relay = TestRelay::start_at(&addr).await;
    println!("test relay listening on {}", relay.url);
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(30)).await;
        println!("{} events stored", relay.stored().len());
    }
}

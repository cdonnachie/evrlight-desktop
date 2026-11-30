//! A small relay pool: connect, subscribe, publish, reconnect, de-duplicate.
//!
//! Relays are untrusted. Every incoming event has its id and signature
//! verified before anyone sees it, each event is delivered once no matter how
//! many relays return it, and oversized frames are dropped. A relay can still
//! withhold or delay events and can see connection metadata; see
//! `docs/NOSTR.md`.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use nostr::{Event, JsonUtil};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message;

use crate::error::{Error, Result};

const MAX_FRAME_BYTES: usize = 256 * 1024;
const DEDUP_CAPACITY: usize = 20_000;
const PUBLISH_TIMEOUT: Duration = Duration::from_secs(6);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(12);
const MAX_BACKOFF: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelayState {
    Connecting,
    Connected,
    Disconnected,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayStatus {
    pub url: String,
    pub state: RelayState,
    pub last_error: Option<String>,
    pub events_received: u64,
    /// Events dropped because their id or signature did not verify.
    pub events_rejected: u64,
    pub reconnects: u64,
}

#[derive(Clone, Debug)]
pub struct RelayEvent {
    pub relay: String,
    pub event: Event,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublishOutcome {
    pub accepted: Vec<String>,
    pub rejected: Vec<(String, String)>,
    pub unreachable: Vec<String>,
}

enum Command {
    Send(String),
    Publish { event_id: String, frame: String, done: oneshot::Sender<std::result::Result<(), String>> },
}

struct Relay {
    commands: mpsc::UnboundedSender<Command>,
    status: Arc<Mutex<RelayStatus>>,
    task: tokio::task::JoinHandle<()>,
}

struct Shared {
    subscriptions: Mutex<BTreeMap<String, Vec<Value>>>,
    events: broadcast::Sender<RelayEvent>,
    seen: Mutex<(HashSet<String>, VecDeque<String>)>,
}

impl Shared {
    /// Returns true the first time an event id is offered.
    fn first_sighting(&self, id: &str) -> bool {
        let mut seen = self.seen.lock().unwrap();
        if !seen.0.insert(id.to_string()) {
            return false;
        }
        seen.1.push_back(id.to_string());
        if seen.1.len() > DEDUP_CAPACITY {
            if let Some(old) = seen.1.pop_front() {
                seen.0.remove(&old);
            }
        }
        true
    }
}

pub struct RelayPool {
    shared: Arc<Shared>,
    relays: Mutex<HashMap<String, Relay>>,
}

/// Normalise and vet a relay address. Only `wss://` is accepted, except
/// `ws://` to this machine (for local relays and tests).
pub fn normalize_relay_url(input: &str) -> Result<String> {
    let trimmed = input.trim();
    let with_scheme = if trimmed.contains("://") { trimmed.to_string() } else { format!("wss://{trimmed}") };
    let url = url::Url::parse(&with_scheme).map_err(|_| Error::validation("not a valid relay address"))?;
    let host = url.host_str().ok_or_else(|| Error::validation("relay address has no host"))?;
    let local = matches!(host, "127.0.0.1" | "localhost" | "[::1]");
    match url.scheme() {
        "wss" => {}
        "ws" if local => {}
        "ws" => return Err(Error::validation("relay addresses must use wss:// (encrypted)")),
        _ => return Err(Error::validation("relay addresses must start with wss://")),
    }
    Ok(url.as_str().trim_end_matches('/').to_string())
}

impl RelayPool {
    pub fn new() -> Arc<Self> {
        // tokio-tungstenite builds its TLS config from the process default.
        let _ = rustls::crypto::ring::default_provider().install_default();
        let (events, _) = broadcast::channel(1024);
        Arc::new(RelayPool {
            shared: Arc::new(Shared {
                subscriptions: Mutex::new(BTreeMap::new()),
                events,
                seen: Mutex::new((HashSet::new(), VecDeque::new())),
            }),
            relays: Mutex::new(HashMap::new()),
        })
    }

    /// Replace the set of relays. Existing connections to relays that remain
    /// are kept.
    pub fn set_relays(&self, urls: &[String]) -> Result<()> {
        let wanted: Vec<String> = urls.iter().map(|u| normalize_relay_url(u)).collect::<Result<_>>()?;
        let mut relays = self.relays.lock().unwrap();
        relays.retain(|url, relay| {
            let keep = wanted.contains(url);
            if !keep {
                relay.task.abort();
            }
            keep
        });
        for url in wanted {
            if relays.contains_key(&url) {
                continue;
            }
            let (tx, rx) = mpsc::unbounded_channel();
            let status = Arc::new(Mutex::new(RelayStatus {
                url: url.clone(),
                state: RelayState::Connecting,
                last_error: None,
                events_received: 0,
                events_rejected: 0,
                reconnects: 0,
            }));
            let task = tokio::spawn(run_relay(url.clone(), rx, status.clone(), self.shared.clone()));
            relays.insert(url, Relay { commands: tx, status, task });
        }
        Ok(())
    }

    pub fn statuses(&self) -> Vec<RelayStatus> {
        let mut out: Vec<RelayStatus> = self.relays.lock().unwrap().values().map(|r| r.status.lock().unwrap().clone()).collect();
        out.sort_by(|a, b| a.url.cmp(&b.url));
        out
    }

    pub fn connected_count(&self) -> usize {
        self.statuses().iter().filter(|s| s.state == RelayState::Connected).count()
    }

    /// Receive verified, de-duplicated events from all relays.
    pub fn events(&self) -> broadcast::Receiver<RelayEvent> {
        self.shared.events.subscribe()
    }

    /// Create or replace a subscription. It is re-sent automatically whenever
    /// a relay reconnects.
    pub fn subscribe(&self, id: &str, filters: Vec<Value>) {
        self.shared.subscriptions.lock().unwrap().insert(id.to_string(), filters.clone());
        let mut frame = vec![json!("REQ"), json!(id)];
        frame.extend(filters);
        let text = Value::Array(frame).to_string();
        for relay in self.relays.lock().unwrap().values() {
            let _ = relay.commands.send(Command::Send(text.clone()));
        }
    }

    pub fn unsubscribe(&self, id: &str) {
        if self.shared.subscriptions.lock().unwrap().remove(id).is_some() {
            let text = json!(["CLOSE", id]).to_string();
            for relay in self.relays.lock().unwrap().values() {
                let _ = relay.commands.send(Command::Send(text.clone()));
            }
        }
    }

    /// Send an event to every connected relay and wait for their verdicts.
    /// Fails only if no relay accepted it.
    pub async fn publish(&self, event: &Event) -> Result<PublishOutcome> {
        let frame = json!(["EVENT", serde_json::from_str::<Value>(&event.as_json())?]).to_string();
        let event_id = event.id.to_hex();
        let mut waits = Vec::new();
        let mut outcome = PublishOutcome::default();
        {
            let relays = self.relays.lock().unwrap();
            for (url, relay) in relays.iter() {
                if relay.status.lock().unwrap().state != RelayState::Connected {
                    outcome.unreachable.push(url.clone());
                    continue;
                }
                let (done, rx) = oneshot::channel();
                if relay.commands.send(Command::Publish { event_id: event_id.clone(), frame: frame.clone(), done }).is_ok() {
                    waits.push((url.clone(), rx));
                } else {
                    outcome.unreachable.push(url.clone());
                }
            }
        }
        for (url, rx) in waits {
            match tokio::time::timeout(PUBLISH_TIMEOUT, rx).await {
                Ok(Ok(Ok(()))) => outcome.accepted.push(url),
                Ok(Ok(Err(reason))) => outcome.rejected.push((url, reason)),
                _ => outcome.unreachable.push(url),
            }
        }
        // Our own events should not come back to us as news.
        self.shared.first_sighting(&event_id);
        if outcome.accepted.is_empty() {
            let detail = outcome
                .rejected
                .first()
                .map(|(u, r)| format!("{u} refused it: {r}"))
                .unwrap_or_else(|| "no relay is connected".to_string());
            return Err(Error::transient(format!("the message could not be published ({detail})")));
        }
        Ok(outcome)
    }
}

impl Drop for RelayPool {
    fn drop(&mut self) {
        for relay in self.relays.lock().unwrap().values() {
            relay.task.abort();
        }
    }
}

async fn run_relay(url: String, mut commands: mpsc::UnboundedReceiver<Command>, status: Arc<Mutex<RelayStatus>>, shared: Arc<Shared>) {
    let mut backoff = Duration::from_secs(1);
    loop {
        status.lock().unwrap().state = RelayState::Connecting;
        let connected = tokio::time::timeout(CONNECT_TIMEOUT, tokio_tungstenite::connect_async(url.as_str())).await;
        let stream = match connected {
            Ok(Ok((stream, _))) => stream,
            failed => {
                let reason = match failed {
                    Ok(Err(e)) => short_error(&e.to_string()),
                    _ => "connection timed out".to_string(),
                };
                mark_down(&status, reason, false);
                drain_while_down(&mut commands);
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(MAX_BACKOFF);
                continue;
            }
        };
        backoff = Duration::from_secs(1);
        {
            let mut s = status.lock().unwrap();
            s.state = RelayState::Connected;
            s.last_error = None;
        }
        let (mut sink, mut source) = stream.split();
        // Re-establish every subscription on each (re)connection.
        let subs: Vec<String> = shared
            .subscriptions
            .lock()
            .unwrap()
            .iter()
            .map(|(id, filters)| {
                let mut frame = vec![json!("REQ"), json!(id)];
                frame.extend(filters.iter().cloned());
                Value::Array(frame).to_string()
            })
            .collect();
        let mut failed = false;
        for sub in subs {
            if sink.send(Message::Text(sub.into())).await.is_err() {
                failed = true;
                break;
            }
        }
        let mut pending: HashMap<String, oneshot::Sender<std::result::Result<(), String>>> = HashMap::new();
        let mut ping = tokio::time::interval(Duration::from_secs(25));
        ping.tick().await;
        let mut reason = String::from("connection closed");
        // Runs until the connection ends (every exit is a `break` or `return`);
        // skipped entirely if re-subscribing already failed.
        #[allow(clippy::while_immutable_condition)]
        while !failed {
            tokio::select! {
                incoming = source.next() => match incoming {
                    Some(Ok(Message::Text(text))) => handle_frame(text.as_str(), &url, &status, &shared, &mut pending),
                    Some(Ok(Message::Ping(payload))) => { let _ = sink.send(Message::Pong(payload)).await; }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Ok(_)) => {}
                    Some(Err(e)) => { reason = short_error(&e.to_string()); break; }
                },
                command = commands.recv() => match command {
                    Some(Command::Send(text)) => {
                        if sink.send(Message::Text(text.into())).await.is_err() { break; }
                    }
                    Some(Command::Publish { event_id, frame, done }) => {
                        if sink.send(Message::Text(frame.into())).await.is_err() {
                            let _ = done.send(Err("connection lost".into()));
                            break;
                        }
                        pending.insert(event_id, done);
                    }
                    // The pool was dropped.
                    None => return,
                },
                _ = ping.tick() => {
                    if sink.send(Message::Ping(Vec::new().into())).await.is_err() { break; }
                }
            }
        }
        for (_, done) in pending {
            let _ = done.send(Err("connection lost".into()));
        }
        mark_down(&status, reason, true);
        tokio::time::sleep(backoff).await;
    }
}

fn mark_down(status: &Arc<Mutex<RelayStatus>>, reason: String, was_connected: bool) {
    let mut s = status.lock().unwrap();
    s.state = RelayState::Disconnected;
    s.last_error = Some(reason);
    if was_connected {
        s.reconnects += 1;
    }
}

/// While a relay is down, fail queued publishes fast and drop queued
/// subscription frames (they are re-sent from the shared table on reconnect).
fn drain_while_down(commands: &mut mpsc::UnboundedReceiver<Command>) {
    while let Ok(command) = commands.try_recv() {
        if let Command::Publish { done, .. } = command {
            let _ = done.send(Err("not connected".into()));
        }
    }
}

fn short_error(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(160).collect()
}

fn handle_frame(
    text: &str,
    url: &str,
    status: &Arc<Mutex<RelayStatus>>,
    shared: &Arc<Shared>,
    pending: &mut HashMap<String, oneshot::Sender<std::result::Result<(), String>>>,
) {
    if text.len() > MAX_FRAME_BYTES {
        status.lock().unwrap().events_rejected += 1;
        return;
    }
    let Ok(Value::Array(parts)) = serde_json::from_str::<Value>(text) else { return };
    match parts.first().and_then(Value::as_str) {
        Some("EVENT") if parts.len() >= 3 => {
            let parsed = Event::from_json(parts[2].to_string());
            let event = match parsed {
                // The relay's word is not enough: check the id and signature here.
                Ok(e) if e.verify().is_ok() => e,
                _ => {
                    status.lock().unwrap().events_rejected += 1;
                    return;
                }
            };
            status.lock().unwrap().events_received += 1;
            if shared.first_sighting(&event.id.to_hex()) {
                let _ = shared.events.send(RelayEvent { relay: url.to_string(), event });
            }
        }
        Some("OK") if parts.len() >= 3 => {
            if let Some(done) = parts[1].as_str().and_then(|id| pending.remove(id)) {
                let accepted = parts[2].as_bool().unwrap_or(false);
                let message = parts.get(3).and_then(Value::as_str).unwrap_or("").to_string();
                let _ = done.send(if accepted { Ok(()) } else { Err(short_error(&message)) });
            }
        }
        Some("NOTICE") | Some("CLOSED") => {
            let message = parts.last().and_then(Value::as_str).unwrap_or("");
            status.lock().unwrap().last_error = Some(short_error(message));
        }
        _ => {}
    }
}

/// A minimal in-process relay for tests: stores events, answers `REQ` with
/// matching stored events, forwards new ones, and replies `OK`.
#[cfg(any(test, feature = "mock"))]
pub mod testing {
    use super::*;
    use tokio::net::TcpListener;

    #[derive(Default)]
    struct State {
        events: Vec<Value>,
        /// Raw frames to push to every new subscriber (for hostile-relay tests).
        inject: Vec<String>,
        reject_with: Option<String>,
        connections: Vec<tokio::task::JoinHandle<()>>,
    }

    pub struct TestRelay {
        pub url: String,
        state: Arc<Mutex<State>>,
        live: broadcast::Sender<Value>,
        accept_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
        addr: std::net::SocketAddr,
    }

    fn matches(filter: &Value, event: &Value) -> bool {
        let in_list = |key: &str, value: &Value| -> bool {
            filter.get(key).and_then(Value::as_array).is_none_or(|list| list.contains(value))
        };
        if !in_list("kinds", &event["kind"]) || !in_list("authors", &event["pubkey"]) || !in_list("ids", &event["id"]) {
            return false;
        }
        if let Some(since) = filter.get("since").and_then(Value::as_u64) {
            if event["created_at"].as_u64().unwrap_or(0) < since {
                return false;
            }
        }
        for (key, wanted) in filter.as_object().into_iter().flatten() {
            let Some(tag_name) = key.strip_prefix('#') else { continue };
            let wanted = wanted.as_array().cloned().unwrap_or_default();
            let has = event["tags"].as_array().into_iter().flatten().any(|t| t[0] == tag_name && wanted.contains(&t[1]));
            if !has {
                return false;
            }
        }
        true
    }

    impl TestRelay {
        pub async fn start() -> Arc<TestRelay> {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            Self::start_on(listener).await
        }

        /// Listen on a fixed local address (for manual testing with the desktop app).
        pub async fn start_at(addr: &str) -> Arc<TestRelay> {
            let listener = TcpListener::bind(addr).await.expect("address is free");
            Self::start_on(listener).await
        }

        async fn start_on(listener: TcpListener) -> Arc<TestRelay> {
            let addr = listener.local_addr().unwrap();
            let (live, _) = broadcast::channel(256);
            let relay = Arc::new(TestRelay {
                url: format!("ws://{addr}"),
                state: Arc::new(Mutex::new(State::default())),
                live,
                accept_task: Mutex::new(None),
                addr,
            });
            relay.spawn_accept(listener);
            relay
        }

        fn spawn_accept(self: &Arc<Self>, listener: TcpListener) {
            let state = self.state.clone();
            let live = self.live.clone();
            let task = tokio::spawn(async move {
                loop {
                    let Ok((socket, _)) = listener.accept().await else { break };
                    let state2 = state.clone();
                    let live2 = live.clone();
                    let handle = tokio::spawn(async move {
                        let Ok(ws) = tokio_tungstenite::accept_async(socket).await else { return };
                        serve(ws, state2, live2).await;
                    });
                    state.lock().unwrap().connections.push(handle);
                }
            });
            *self.accept_task.lock().unwrap() = Some(task);
        }

        /// Drop every connection and stop listening, as if the relay went down.
        pub fn stop(&self) {
            if let Some(task) = self.accept_task.lock().unwrap().take() {
                task.abort();
            }
            for c in self.state.lock().unwrap().connections.drain(..) {
                c.abort();
            }
        }

        /// Come back on the same address, keeping stored events.
        pub async fn restart(self: &Arc<Self>) {
            for _ in 0..50 {
                if let Ok(listener) = TcpListener::bind(self.addr).await {
                    self.spawn_accept(listener);
                    return;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            panic!("could not rebind test relay");
        }

        pub fn stored(&self) -> Vec<Value> {
            self.state.lock().unwrap().events.clone()
        }

        /// Make the relay send this raw frame to every new subscription.
        pub fn inject_frame(&self, frame: String) {
            self.state.lock().unwrap().inject.push(frame);
        }

        pub fn reject_publishes(&self, reason: Option<&str>) {
            self.state.lock().unwrap().reject_with = reason.map(str::to_string);
        }
    }

    async fn serve(
        ws: tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
        state: Arc<Mutex<State>>,
        live: broadcast::Sender<Value>,
    ) {
        let (mut sink, mut source) = ws.split();
        let mut subs: HashMap<String, Vec<Value>> = HashMap::new();
        let mut feed = live.subscribe();
        loop {
            tokio::select! {
                msg = source.next() => {
                    let Some(Ok(Message::Text(text))) = msg else {
                        if matches!(msg, Some(Ok(_))) { continue; }
                        break;
                    };
                    let Ok(Value::Array(parts)) = serde_json::from_str::<Value>(text.as_str()) else { continue };
                    match parts.first().and_then(Value::as_str) {
                        Some("REQ") => {
                            let id = parts[1].as_str().unwrap_or_default().to_string();
                            let filters: Vec<Value> = parts[2..].to_vec();
                            let (stored, injected) = {
                                let s = state.lock().unwrap();
                                (s.events.clone(), s.inject.clone())
                            };
                            for e in stored.iter().filter(|e| filters.iter().any(|f| matches(f, e))) {
                                let _ = sink.send(Message::Text(json!(["EVENT", id, e]).to_string().into())).await;
                            }
                            for frame in injected {
                                let _ = sink.send(Message::Text(frame.replace("$SUB", &id).into())).await;
                            }
                            let _ = sink.send(Message::Text(json!(["EOSE", id]).to_string().into())).await;
                            subs.insert(id, filters);
                        }
                        Some("CLOSE") => { subs.remove(parts[1].as_str().unwrap_or_default()); }
                        Some("EVENT") => {
                            let event = parts[1].clone();
                            let id = event["id"].clone();
                            let reject = state.lock().unwrap().reject_with.clone();
                            if let Some(reason) = reject {
                                let _ = sink.send(Message::Text(json!(["OK", id, false, reason]).to_string().into())).await;
                                continue;
                            }
                            {
                                let mut s = state.lock().unwrap();
                                // Replaceable kinds keep only the newest per author, as a real relay does.
                                let kind = event["kind"].as_u64().unwrap_or(0);
                                if (10_000..20_000).contains(&kind) || kind == 0 {
                                    s.events.retain(|e| !(e["kind"] == event["kind"] && e["pubkey"] == event["pubkey"]));
                                }
                                if !s.events.iter().any(|e| e["id"] == id) {
                                    s.events.push(event.clone());
                                }
                            }
                            let _ = sink.send(Message::Text(json!(["OK", id, true, ""]).to_string().into())).await;
                            let _ = live.send(event);
                        }
                        _ => {}
                    }
                }
                fresh = feed.recv() => {
                    let Ok(event) = fresh else { continue };
                    for (id, filters) in &subs {
                        if filters.iter().any(|f| matches(f, &event)) {
                            let _ = sink.send(Message::Text(json!(["EVENT", id, event]).to_string().into())).await;
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::TestRelay;
    use super::*;
    use crate::nostr::signer::{EventDraft, LocalSigner, NostrSigner};

    async fn note(signer: &LocalSigner, text: &str, at: u64) -> Event {
        signer.sign(EventDraft { kind: 1, content: text.into(), tags: vec![], created_at: at }).await.unwrap()
    }

    async fn wait_connected(pool: &RelayPool, n: usize) {
        for _ in 0..100 {
            if pool.connected_count() >= n {
                return;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        panic!("relays did not connect: {:?}", pool.statuses());
    }

    async fn next_event(rx: &mut broadcast::Receiver<RelayEvent>) -> Option<RelayEvent> {
        tokio::time::timeout(Duration::from_millis(700), rx.recv()).await.ok()?.ok()
    }

    #[test]
    fn relay_addresses_are_vetted() {
        assert_eq!(normalize_relay_url("nostr4evr.evrmorecoin.org").unwrap(), "wss://nostr4evr.evrmorecoin.org");
        assert_eq!(normalize_relay_url(" wss://relay.example/ ").unwrap(), "wss://relay.example");
        assert!(normalize_relay_url("ws://127.0.0.1:7000").is_ok());
        assert!(normalize_relay_url("ws://relay.example").is_err());
        assert!(normalize_relay_url("https://relay.example").is_err());
        assert!(normalize_relay_url("").is_err());
    }

    #[tokio::test]
    async fn events_from_several_relays_are_delivered_once() {
        let a = TestRelay::start().await;
        let b = TestRelay::start().await;
        let author = LocalSigner::generate();

        let publisher = RelayPool::new();
        publisher.set_relays(&[a.url.clone(), b.url.clone()]).unwrap();
        wait_connected(&publisher, 2).await;

        let reader = RelayPool::new();
        reader.set_relays(&[a.url.clone(), b.url.clone()]).unwrap();
        wait_connected(&reader, 2).await;
        let mut rx = reader.events();
        reader.subscribe("notes", vec![json!({ "kinds": [1] })]);

        let event = note(&author, "hello", 100).await;
        let outcome = publisher.publish(&event).await.unwrap();
        assert_eq!(outcome.accepted.len(), 2);
        assert_eq!(a.stored().len(), 1);
        assert_eq!(b.stored().len(), 1);

        let got = next_event(&mut rx).await.expect("event delivered");
        assert_eq!(got.event.id, event.id);
        assert!(next_event(&mut rx).await.is_none(), "the copy from the second relay is suppressed");
        let total: u64 = reader.statuses().iter().map(|s| s.events_received).sum();
        assert_eq!(total, 2, "both relays did send it");
    }

    #[tokio::test]
    async fn forged_and_malformed_events_from_a_relay_are_dropped() {
        let relay = TestRelay::start().await;
        let author = LocalSigner::generate();
        let genuine = note(&author, "real", 100).await;
        let mut forged: Value = serde_json::from_str(&genuine.as_json()).unwrap();
        forged["content"] = "altered by the relay".into();
        relay.inject_frame(json!(["EVENT", "$SUB", forged]).to_string());
        relay.inject_frame("not json at all".into());
        relay.inject_frame(json!(["EVENT", "$SUB", { "id": "zz" }]).to_string());
        relay.inject_frame(json!(["EVENT", "$SUB", serde_json::from_str::<Value>(&genuine.as_json()).unwrap()]).to_string());

        let pool = RelayPool::new();
        pool.set_relays(&[relay.url.clone()]).unwrap();
        wait_connected(&pool, 1).await;
        let mut rx = pool.events();
        pool.subscribe("s", vec![json!({ "kinds": [1] })]);

        let got = next_event(&mut rx).await.expect("the genuine event arrives");
        assert_eq!(got.event.content, "real");
        assert!(next_event(&mut rx).await.is_none());
        let status = &pool.statuses()[0];
        assert_eq!(status.events_rejected, 2);
        assert_eq!(status.events_received, 1);
    }

    #[tokio::test]
    async fn reconnects_and_resubscribes_after_a_relay_outage() {
        let relay = TestRelay::start().await;
        let author = LocalSigner::generate();
        let pool = RelayPool::new();
        pool.set_relays(&[relay.url.clone()]).unwrap();
        wait_connected(&pool, 1).await;
        let mut rx = pool.events();
        pool.subscribe("s", vec![json!({ "kinds": [1] })]);

        relay.stop();
        for _ in 0..100 {
            if pool.connected_count() == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        assert_eq!(pool.statuses()[0].state, RelayState::Disconnected);
        // Publishing while down fails cleanly rather than hanging or pretending.
        let lost = note(&author, "while down", 100).await;
        assert!(pool.publish(&lost).await.unwrap_err().is_transient());

        relay.restart().await;
        wait_connected(&pool, 1).await;
        assert!(pool.statuses()[0].reconnects >= 1);

        // The subscription was restored without the caller doing anything.
        let other = RelayPool::new();
        other.set_relays(&[relay.url.clone()]).unwrap();
        wait_connected(&other, 1).await;
        let fresh = note(&author, "after the outage", 200).await;
        other.publish(&fresh).await.unwrap();
        let got = next_event(&mut rx).await.expect("event after reconnect");
        assert_eq!(got.event.id, fresh.id);
    }

    #[tokio::test]
    async fn publish_reports_refusals_and_unreachable_relays() {
        let good = TestRelay::start().await;
        let strict = TestRelay::start().await;
        strict.reject_publishes(Some("blocked: pay to write"));
        let pool = RelayPool::new();
        // The third address has nothing listening.
        pool.set_relays(&[good.url.clone(), strict.url.clone(), "ws://127.0.0.1:9".into()]).unwrap();
        wait_connected(&pool, 2).await;
        let event = note(&LocalSigner::generate(), "x", 1).await;
        let outcome = pool.publish(&event).await.unwrap();
        assert_eq!(outcome.accepted, vec![good.url.clone()]);
        assert_eq!(outcome.rejected, vec![(strict.url.clone(), "blocked: pay to write".to_string())]);
        assert_eq!(outcome.unreachable.len(), 1);

        // If every relay refuses, the caller is told.
        good.reject_publishes(Some("rate-limited"));
        let event = note(&LocalSigner::generate(), "y", 2).await;
        let err = pool.publish(&event).await.unwrap_err().to_string();
        assert!(err.contains("refused"), "{err}");

        // Removing relays drops their connections.
        pool.set_relays(&[good.url.clone()]).unwrap();
        assert_eq!(pool.statuses().len(), 1);
    }
}

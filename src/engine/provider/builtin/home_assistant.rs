//! A provider backed by Home Assistant's WebSocket API.
//!
//! The provider keeps one background connection: it authenticates with a
//! long-lived access token, loads `get_states` once, then follows
//! `state_changed` events so the entry list stays current without doing any
//! I/O on keystrokes. Snapshots are shared with `query()` through an
//! `Arc<RwLock<Arc<[Entry]>>>`; reconnects happen with capped backoff.

use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, RwLock};
use std::thread;
use std::time::Duration;

use anyhow::{Context, bail};
use serde::Deserialize;
use serde_json::{Value, json};
use tungstenite::Message;
use tungstenite::client::connect;
use tungstenite::protocol::WebSocket;
use tungstenite::stream::MaybeTlsStream;

use crate::engine::provider::{
    Entry, HandleContext, InitContext, MatchField, Provider, ProviderMeta, ProviderResult,
    QueryContext, entry, parse_extra_config,
};

type Socket = WebSocket<MaybeTlsStream<TcpStream>>;

const DEFAULT_URL: &str = "http://localhost:8123";
const WEBSOCKET_PATH: &str = "/api/websocket";
const STATUS_ID: &str = "home-assistant-status";
/// How often the listener wakes up to check for shutdown while waiting for an
/// event, so it can exit shortly after `Drop` flips the flag.
const EVENT_POLL: Duration = Duration::from_millis(500);
const MAX_BACKOFF: Duration = Duration::from_secs(30);
const ERROR_EXCERPT: usize = 300;

/// Per-provider configuration from
/// `[engine.provider.builtin.home-assistant.extra]`.
#[derive(Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct HomeAssistantConfig {
    /// Base URL, e.g. `https://home.example`. The provider derives
    /// `wss://home.example/api/websocket`. Existing `ws://`/`wss://` endpoints
    /// are accepted as well.
    pub url: String,
    /// Home Assistant long-lived access token. Mutually exclusive with
    /// `token_file`.
    pub token: String,
    /// Path to a file containing the token. Its contents are trimmed, so a
    /// trailing newline from `echo` is fine. `~/` is expanded. Mutually
    /// exclusive with `token`.
    pub token_file: Option<PathBuf>,
    /// Time budget for each step of the startup handshake.
    pub timeout_secs: u64,
}

impl Default for HomeAssistantConfig {
    fn default() -> Self {
        Self {
            url: DEFAULT_URL.into(),
            token: String::new(),
            token_file: None,
            timeout_secs: 5,
        }
    }
}

// Keep an access token out of debug output if a config ever gets printed.
impl fmt::Debug for HomeAssistantConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HomeAssistantConfig")
            .field("url", &self.url)
            .field("token", &"<redacted>")
            .field("token_file", &self.token_file)
            .field("timeout_secs", &self.timeout_secs)
            .finish()
    }
}

/// Turn a normal Home Assistant base URL into its WebSocket API endpoint:
/// `http://` → `ws://`, `https://` → `wss://`, then `/api/websocket` is
/// appended. A subpath is kept (`https://host/ha` →
/// `wss://host/ha/api/websocket`), and a full `ws://`/`wss://` endpoint is
/// left alone if it already ends in the API path.
fn endpoint(config: &HomeAssistantConfig) -> anyhow::Result<String> {
    let raw = config.url.trim();
    let url = if let Some(rest) = raw.strip_prefix("http://") {
        format!("ws://{rest}")
    } else if let Some(rest) = raw.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if raw.starts_with("ws://") || raw.starts_with("wss://") {
        raw.to_owned()
    } else {
        bail!("invalid url {:?}: expected http:// or https://", config.url);
    };

    if url.contains('?') || url.contains('#') {
        bail!(
            "invalid url {:?}: query and fragment are not supported",
            config.url
        );
    }
    let authority = url
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(&url)
        .split('/')
        .next()
        .unwrap_or("");
    if authority.is_empty() {
        bail!("invalid url {:?}: missing host", config.url);
    }
    let url = url.trim_end_matches('/');
    if url.ends_with(WEBSOCKET_PATH) {
        Ok(url.to_owned())
    } else {
        Ok(format!("{url}{WEBSOCKET_PATH}"))
    }
}

fn expand_home(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix("~/")
        && let Ok(home) = std::env::var("HOME")
    {
        PathBuf::from(home).join(rest)
    } else {
        path.to_path_buf()
    }
}

/// Read the token from a file, or use the inline one. Setting both is an error
/// rather than a silent choice between two possibly different credentials.
fn resolve_token(config: &HomeAssistantConfig) -> Result<String, String> {
    let inline = config.token.trim();
    match (&config.token_file, inline.is_empty()) {
        (Some(_), false) => Err("set only one of extra.token and extra.token_file".into()),
        (Some(path), true) => {
            let path = expand_home(path);
            let contents = std::fs::read_to_string(&path)
                .map_err(|e| format!("cannot read token file {}: {e}", path.display()))?;
            let token = contents.trim().to_owned();
            if token.is_empty() {
                return Err(format!("token file {} is empty", path.display()));
            }
            Ok(token)
        }
        (None, true) => {
            Err("a long-lived access token is required in extra.token or extra.token_file".into())
        }
        (None, false) => Ok(inline.to_owned()),
    }
}

/// Validate and resolve the config at init, so a typo disables the provider
/// with a clear reason instead of producing a reconnect loop that can never
/// succeed. The returned config holds the resolved token; it is moved straight
/// into the listener and never stored on the provider.
fn resolve_config(config: HomeAssistantConfig) -> Result<HomeAssistantConfig, String> {
    let mut config = config;
    config.token = resolve_token(&config)?;
    endpoint(&config).map_err(|e| e.to_string())?;
    if config.timeout_secs == 0 {
        return Err("timeout_secs must be greater than zero".into());
    }
    Ok(config)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum OutgoingCommand {
    Toggle { entity_id: String },
}

/// Exposes Home Assistant entities as searchable entries.
///
/// Triggered by `#`. The first connection and every reconnect run on a
/// background thread; `query()` only clones the last complete snapshot.
/// Toggleable entities are toggled via `homeassistant.toggle` on selection;
/// other entities copy their entity id to the clipboard.
pub struct HomeAssistantProvider {
    entries: Arc<RwLock<Arc<[Entry]>>>,
    connected: Arc<AtomicBool>,
    shutdown: Arc<AtomicBool>,
    command_tx: Option<mpsc::Sender<OutgoingCommand>>,
    debug: bool,
}

impl Default for HomeAssistantProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl HomeAssistantProvider {
    pub fn new() -> Self {
        Self {
            entries: Arc::new(RwLock::new(Arc::from(Vec::new()))),
            connected: Arc::new(AtomicBool::new(false)),
            shutdown: Arc::new(AtomicBool::new(false)),
            command_tx: None,
            debug: false,
        }
    }
}

impl Drop for HomeAssistantProvider {
    fn drop(&mut self) {
        // The listener polls this flag at least every EVENT_POLL, so it exits
        // without needing to be joined (which could block on a dead socket).
        self.shutdown.store(true, Ordering::Release);
    }
}

impl Provider for HomeAssistantProvider {
    fn meta(&self) -> ProviderMeta {
        ProviderMeta::builder("home-assistant")
            .name("Home Assistant")
            .prefix("#")
            .prefix_only(true)
            .build()
    }

    fn init(&mut self, ctx: InitContext) -> ProviderResult {
        let raw = match parse_extra_config::<HomeAssistantConfig>(&ctx.extra) {
            Err(result) => return result,
            Ok(Some(config)) => config,
            Ok(None) => HomeAssistantConfig::default(),
        };
        let config = match resolve_config(raw) {
            Ok(config) => config,
            Err(msg) => {
                return ProviderResult::Config {
                    msg,
                    critical: true,
                };
            }
        };

        self.debug = ctx.debug;
        let (command_tx, command_rx) = mpsc::channel();
        let entries = Arc::clone(&self.entries);
        let connected = Arc::clone(&self.connected);
        let shutdown = Arc::clone(&self.shutdown);
        let debug = self.debug;
        if thread::Builder::new()
            .name("huffi-home-assistant".into())
            .spawn(move || listen(config, entries, connected, shutdown, command_rx, debug))
            .is_err()
        {
            return ProviderResult::Other("could not start the Home Assistant listener".into());
        }
        self.command_tx = Some(command_tx);
        ProviderResult::Ok
    }

    fn query(&mut self, _ctx: QueryContext) -> Arc<[Entry]> {
        let snapshot = Arc::clone(
            &*self
                .entries
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        );
        if snapshot.is_empty() {
            let connected = self.connected.load(Ordering::Acquire);
            Arc::from([entry(
                STATUS_ID,
                if connected {
                    "No Home Assistant entities"
                } else {
                    "Connecting to Home Assistant…"
                },
            )
            .subtitle("Home Assistant")
            .score(1.0)])
        } else {
            snapshot
        }
    }

    fn handle(&mut self, ctx: HandleContext) {
        let Some(entity_id) = ctx.entry_id.strip_prefix("home-assistant-") else {
            return;
        };
        if !is_toggleable_domain(domain_of(entity_id)) {
            return;
        }
        let Some(tx) = &self.command_tx else {
            return;
        };
        let _ = tx.send(OutgoingCommand::Toggle {
            entity_id: entity_id.to_owned(),
        });
    }
}

/// Own the socket for the lifetime of the connection: publish the first
/// snapshot, then apply events until the socket or the app goes away.
fn listen(
    config: HomeAssistantConfig,
    entries: Arc<RwLock<Arc<[Entry]>>>,
    connected: Arc<AtomicBool>,
    shutdown: Arc<AtomicBool>,
    command_rx: mpsc::Receiver<OutgoingCommand>,
    debug: bool,
) {
    let mut backoff = Duration::from_secs(1);
    while !shutdown.load(Ordering::Acquire) {
        drain_commands(&command_rx);
        match open_connection(&config) {
            Ok((mut socket, initial)) => {
                *entries
                    .write()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = initial;
                connected.store(true, Ordering::Release);
                backoff = Duration::from_secs(1);
                let mut next_id = 3u64;
                // Drop toggles queued while disconnected; they would be stale.
                drain_commands(&command_rx);

                loop {
                    if shutdown.load(Ordering::Acquire) {
                        break;
                    }
                    match socket.read() {
                        Ok(Message::Text(text)) => {
                            log_event(&text, debug);
                            apply_message(&text, &entries);
                        }
                        Ok(Message::Close(_)) => break,
                        Ok(_) => {}
                        Err(tungstenite::Error::Io(e))
                            if matches!(
                                e.kind(),
                                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                            ) => {}
                        Err(e) => {
                            if !shutdown.load(Ordering::Acquire) {
                                eprintln!("[home-assistant] connection lost: {e}");
                            }
                            break;
                        }
                    }
                    if !flush_commands(&mut socket, &command_rx, &mut next_id) {
                        break;
                    }
                }
                connected.store(false, Ordering::Release);
            }
            Err(e) => {
                if !shutdown.load(Ordering::Acquire) {
                    eprintln!("[home-assistant] {e}; retrying in {}s", backoff.as_secs());
                }
            }
        }
        sleep_interruptible(backoff, &shutdown);
        backoff = backoff.saturating_mul(2).min(MAX_BACKOFF);
    }
}

fn drain_commands(command_rx: &mpsc::Receiver<OutgoingCommand>) {
    while command_rx.try_recv().is_ok() {}
}

fn flush_commands(
    socket: &mut Socket,
    command_rx: &mpsc::Receiver<OutgoingCommand>,
    next_id: &mut u64,
) -> bool {
    loop {
        match command_rx.try_recv() {
            Ok(OutgoingCommand::Toggle { entity_id }) => {
                let payload = toggle_command(*next_id, &entity_id);
                *next_id = next_id.saturating_add(1);
                if let Err(e) = send_json(socket, &payload) {
                    eprintln!("[home-assistant] failed to send toggle for {entity_id}: {e}");
                    return false;
                }
            }
            Err(mpsc::TryRecvError::Empty) => return true,
            Err(mpsc::TryRecvError::Disconnected) => return true,
        }
    }
}

fn sleep_interruptible(duration: Duration, shutdown: &AtomicBool) {
    let step = Duration::from_millis(100);
    let mut left = duration;
    while left > Duration::ZERO && !shutdown.load(Ordering::Acquire) {
        let nap = left.min(step);
        thread::sleep(nap);
        left = left.saturating_sub(nap);
    }
}

/// Connect, authenticate, fetch all states and subscribe to changes. The
/// caller gets a socket whose read timeout is switch to the event poll
/// interval and a snapshot built from the states reply.
fn open_connection(config: &HomeAssistantConfig) -> anyhow::Result<(Socket, Arc<[Entry]>)> {
    let endpoint = endpoint(config)?;
    let (mut socket, _) = connect(endpoint.as_str())
        .with_context(|| format!("cannot connect to Home Assistant at {endpoint}"))?;
    set_read_timeout(&mut socket, Duration::from_secs(config.timeout_secs))?;

    authenticate(&mut socket, config)?;
    let states = command(&mut socket, 1, "get_states", &json!({}))?;
    let entries = entries_from_states(&states)?;
    command(
        &mut socket,
        2,
        "subscribe_events",
        &json!({ "event_type": "state_changed" }),
    )?;

    set_read_timeout(&mut socket, EVENT_POLL)?;
    Ok((socket, entries))
}

/// Set a read timeout on the underlying transport so a silent server cannot
/// keep the listener (or a handshake) blocked forever.
fn set_read_timeout(socket: &mut Socket, timeout: Duration) -> anyhow::Result<()> {
    match socket.get_mut() {
        MaybeTlsStream::Plain(stream) => stream.set_read_timeout(Some(timeout))?,
        MaybeTlsStream::Rustls(stream) => stream.sock.set_read_timeout(Some(timeout))?,
        _ => {}
    }
    Ok(())
}

fn authenticate(socket: &mut Socket, config: &HomeAssistantConfig) -> anyhow::Result<()> {
    let greeting = read_json(socket)?;
    if greeting.get("type").and_then(Value::as_str) != Some("auth_required") {
        bail!(
            "expected auth_required, got {}",
            excerpt(&greeting.to_string())
        );
    }

    send_json(
        socket,
        &json!({ "type": "auth", "access_token": config.token }),
    )?;
    let reply = read_json(socket)?;
    match reply.get("type").and_then(Value::as_str) {
        Some("auth_ok") => Ok(()),
        Some("auth_invalid") => bail!(
            "authentication failed: {}",
            reply
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("invalid access token")
        ),
        other => bail!(
            "expected auth_ok, got {}",
            other
                .map(excerpt)
                .unwrap_or_else(|| excerpt(&reply.to_string()))
        ),
    }
}

/// Send a WebSocket command and wait for its matching `result` reply. Event
/// frames can arrive in between and are skipped.
fn command(socket: &mut Socket, id: u64, command: &str, extra: &Value) -> anyhow::Result<Value> {
    let mut request = extra.clone();
    request["id"] = json!(id);
    request["type"] = json!(command);
    send_json(socket, &request)?;

    loop {
        let reply = read_json(socket)?;
        if reply.get("id").and_then(Value::as_u64) != Some(id)
            || reply.get("type").and_then(Value::as_str) != Some("result")
        {
            continue;
        }
        if reply.get("success") != Some(&Value::Bool(true)) {
            bail!("{command} failed: {}", excerpt(&reply.to_string()));
        }
        return Ok(reply.get("result").cloned().unwrap_or(Value::Null));
    }
}

fn send_json(socket: &mut Socket, value: &Value) -> anyhow::Result<()> {
    socket
        .send(Message::text(value.to_string()))
        .context("websocket send failed")
}

fn read_json(socket: &mut Socket) -> anyhow::Result<Value> {
    loop {
        match socket.read() {
            Ok(Message::Text(text)) => {
                return serde_json::from_str(&text)
                    .with_context(|| format!("invalid JSON: {}", excerpt(&text)));
            }
            Ok(Message::Close(frame)) => {
                bail!(
                    "connection closed by Home Assistant: {}",
                    frame
                        .map(|f| f.reason.to_string())
                        .unwrap_or_else(|| "no reason".into())
                );
            }
            Ok(_) => continue,
            Err(tungstenite::Error::Io(e))
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                bail!("timed out waiting for a reply from Home Assistant");
            }
            Err(e) => return Err(e).context("websocket read failed"),
        }
    }
}

/// Build the entry list from a `get_states` result.
fn entries_from_states(states: &Value) -> anyhow::Result<Arc<[Entry]>> {
    let states = states
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("get_states returned a non-array result"))?;
    let mut entries: Vec<Entry> = states.iter().filter_map(entry_from_state).collect();
    entries.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(Arc::from(entries))
}

fn entry_from_state(state: &Value) -> Option<Entry> {
    let entity_id = state.get("entity_id")?.as_str()?;
    let attributes = state.get("attributes");
    let name = attributes
        .and_then(|a| a["friendly_name"].as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(entity_id);
    let state_text = state.get("state").map(json_text).unwrap_or_default();
    let unit = attributes
        .and_then(|a| a["unit_of_measurement"].as_str())
        .filter(|s| !s.is_empty());
    let subtitle = match unit {
        Some(unit) if !state_text.is_empty() => format!("{state_text} {unit}"),
        _ => state_text.clone(),
    };
    let domain = entity_id.split('.').next().unwrap_or("");

    let mut details = BTreeMap::new();
    details.insert("entity".into(), entity_id.into());
    details.insert("domain".into(), domain.into());
    details.insert("state".into(), state_text);
    if let Some(unit) = unit {
        details.insert("unit".into(), unit.into());
    }
    if let Some(class) = attributes.and_then(|a| a["device_class"].as_str()) {
        details.insert("device-class".into(), class.into());
    }
    let icon_name = attributes
        .and_then(|a| a["icon"].as_str())
        .filter(|s| !s.is_empty());
    if let Some(icon_name) = icon_name {
        details.insert("icon".into(), icon_name.into());
    }

    let mut builder = entry(entry_id(entity_id), name)
        .subtitle(subtitle)
        .comment(entity_id)
        .details(details)
        .history_key(entry_id(entity_id));
    if let Some(icon) = icon_for_name(icon_name, domain) {
        builder = builder.icon_nerdfont(icon);
    }
    if !is_toggleable_domain(domain) {
        builder = builder.clipboard(entity_id);
    }
    Some(builder.match_fields(vec![
        MatchField {
            text: name.into(),
            weight: 1.0,
        },
        MatchField {
            text: entity_id.into(),
            weight: 0.8,
        },
    ]))
}

fn entry_id(entity_id: &str) -> String {
    format!("home-assistant-{entity_id}")
}

fn domain_of(entity_id: &str) -> &str {
    entity_id.split('.').next().unwrap_or("")
}

fn is_toggleable_domain(domain: &str) -> bool {
    matches!(
        domain,
        "automation"
            | "climate"
            | "cover"
            | "fan"
            | "group"
            | "humidifier"
            | "input_boolean"
            | "light"
            | "lock"
            | "media_player"
            | "remote"
            | "siren"
            | "switch"
            | "vacuum"
            | "valve"
            | "water_heater"
    )
}

fn toggle_command(id: u64, entity_id: &str) -> Value {
    json!({
        "id": id,
        "type": "call_service",
        "domain": "homeassistant",
        "service": "toggle",
        "service_data": { "entity_id": entity_id }
    })
}

fn icon_for_name(icon_name: Option<&str>, domain: &str) -> Option<String> {
    if let Some(icon_name) = icon_name {
        let normalized = icon_name.trim();
        if !normalized.is_empty() {
            return Some(normalized.to_owned());
        }
    }
    Some(domain_icon_name(domain).to_owned())
}

fn domain_icon_name(domain: &str) -> &'static str {
    match domain {
        "light" => "md-lightbulb",
        "switch" | "input_boolean" => "md-toggle_switch",
        "fan" => "md-fan",
        "climate" => "md-thermostat",
        "cover" => "md-window_shutter",
        "lock" => "md-lock",
        "media_player" => "md-cast",
        "camera" => "md-camera",
        "automation" => "md-robot",
        "script" => "md-script_text",
        "scene" => "md-palette",
        "person" => "md-account",
        "sensor" | "binary_sensor" => "md-eye",
        "weather" => "md-weather_partly_cloudy",
        "vacuum" => "md-robot_vacuum",
        "button" | "input_button" => "md-gesture_tap_button",
        "humidifier" => "md-air_humidifier",
        "siren" => "md-bullhorn",
        "remote" => "md-remote",
        "water_heater" => "md-water_boiler",
        "valve" => "md-pipe_valve",
        "update" => "md-package_up",
        "device_tracker" => "md-crosshairs_gps",
        "alarm_control_panel" => "md-shield_home",
        "timer" => "md-timer_outline",
        "calendar" => "md-calendar",
        "sun" => "md-white_balance_sunny",
        _ => "md-home_assistant",
    }
}

fn json_text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// Apply one incoming WebSocket frame. Only `state_changed` events with a
/// full `new_state` (or a null one, meaning the entity was removed) change the
/// snapshot; everything else is ignored.
fn is_event_frame(text: &str) -> bool {
    serde_json::from_str::<Value>(text)
        .ok()
        .and_then(|message| {
            message
                .get("type")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .is_some_and(|kind| kind == "event")
}

fn log_event(text: &str, debug: bool) {
    if debug && is_event_frame(text) {
        println!("[home-assistant] event {text}");
    }
}

fn apply_message(text: &str, entries: &Arc<RwLock<Arc<[Entry]>>>) {
    let Ok(message) = serde_json::from_str::<Value>(text) else {
        return;
    };
    if message.get("type").and_then(Value::as_str) != Some("event") {
        return;
    }
    let event = &message["event"];
    if event["event_type"].as_str() != Some("state_changed") {
        return;
    }
    let Some(entity_id) = event["data"]["entity_id"].as_str() else {
        return;
    };
    let new_state = event["data"]
        .get("new_state")
        .filter(|state| !state.is_null());

    let mut snapshot = entries
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut items = snapshot.to_vec();
    let key = entry_id(entity_id);
    let position = items.partition_point(|e| e.id.as_str() < key.as_str());
    let exists = items.get(position).is_some_and(|e| e.id == key);
    match new_state.and_then(entry_from_state) {
        Some(updated) if exists => items[position] = updated,
        Some(updated) => items.insert(position, updated),
        None if exists => {
            items.remove(position);
        }
        None => {}
    }
    *snapshot = Arc::from(items);
}

fn excerpt(text: &str) -> String {
    let text = text.trim();
    let short: String = text.chars().take(ERROR_EXCERPT).collect();
    if short.chars().count() < text.chars().count() {
        format!("{short}…")
    } else {
        short
    }
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;
    use std::sync::atomic::AtomicU64;
    use std::time::Instant;

    use super::*;
    use crate::engine::provider::{Action, Generation, Icon, Rank};
    use crate::engine::scoring::history::{KnownHistory, QueryHistory};
    use tungstenite::accept;

    fn query_context() -> QueryContext<'static> {
        static HISTORY: QueryHistory = QueryHistory::EMPTY;
        static KEYS: KnownHistory = KnownHistory::EMPTY;
        QueryContext {
            prefix: Some("#"),
            query: "",
            original: "#",
            history: &HISTORY,
            known_history_keys: &KEYS,
            generation: Generation::default(),
        }
    }

    fn states() -> Value {
        json!([
            {
                "entity_id": "light.kitchen",
                "state": "on",
                "attributes": {
                    "friendly_name": "Kitchen Light",
                    "device_class": "light"
                }
            },
            {
                "entity_id": "sensor.outside_temp",
                "state": "3.5",
                "attributes": {
                    "friendly_name": "Outside Temperature",
                    "unit_of_measurement": "°C"
                }
            }
        ])
    }

    #[test]
    fn provider_is_gated_behind_a_hash_prefix() {
        let meta = HomeAssistantProvider::new().meta();
        assert_eq!(meta.id, "home-assistant");
        assert_eq!(meta.prefixes, vec!["#"]);
        assert!(meta.prefix_only);
    }

    #[test]
    fn config_defaults_and_overrides() {
        assert_eq!(HomeAssistantConfig::default().url, DEFAULT_URL);
        let config: HomeAssistantConfig = serde_json::from_value(json!({
            "url": "https://ha.example",
            "token": "secret",
            "timeout_secs": 9
        }))
        .expect("valid config");
        assert_eq!(config.url, "https://ha.example");
        assert_eq!(config.token, "secret");
        assert_eq!(config.timeout_secs, 9);
        assert_eq!(
            endpoint(&config).expect("endpoint"),
            "wss://ha.example/api/websocket"
        );
    }

    #[test]
    fn a_base_url_becomes_a_websocket_endpoint() {
        let cases = [
            ("http://localhost:8123", "ws://localhost:8123/api/websocket"),
            ("https://home.example", "wss://home.example/api/websocket"),
            ("https://home.example/", "wss://home.example/api/websocket"),
            (
                "https://home.example/ha",
                "wss://home.example/ha/api/websocket",
            ),
            (
                "wss://home.example/api/websocket",
                "wss://home.example/api/websocket",
            ),
            ("ws://localhost:8123", "ws://localhost:8123/api/websocket"),
        ];
        for (url, expected) in cases {
            let config = HomeAssistantConfig {
                url: url.into(),
                ..HomeAssistantConfig::default()
            };
            assert_eq!(endpoint(&config).expect("endpoint"), expected, "{url}");
        }
    }

    #[test]
    fn config_needs_a_token_and_a_valid_base_url() {
        assert!(resolve_config(HomeAssistantConfig::default()).is_err());
        for bad in [
            "localhost:8123",
            "ftp://home.example",
            "https://",
            "https://home.example/?x=1",
        ] {
            let config = HomeAssistantConfig {
                url: bad.into(),
                token: "secret".into(),
                ..HomeAssistantConfig::default()
            };
            assert!(resolve_config(config).is_err(), "{bad} should be rejected");
        }
        let config = HomeAssistantConfig {
            token: "  ".into(),
            ..HomeAssistantConfig::default()
        };
        assert!(resolve_config(config).is_err());
        let config = resolve_config(HomeAssistantConfig {
            token: "secret".into(),
            ..HomeAssistantConfig::default()
        })
        .expect("valid config");
        assert_eq!(config.token, "secret");
    }

    fn token_file(contents: &str) -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "huffi-ha-token-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::write(&path, contents).expect("write token file");
        path
    }

    #[test]
    fn a_token_file_is_trimmed_and_never_printed() {
        let path = token_file("  file-token\n");
        let config = resolve_config(HomeAssistantConfig {
            token_file: Some(path.clone()),
            ..HomeAssistantConfig::default()
        })
        .expect("valid config");
        assert_eq!(config.token, "file-token");
        let debug = format!("{config:?}");
        assert!(debug.contains("<redacted>"), "{debug}");
        assert!(!debug.contains("file-token"), "{debug}");
        assert_eq!(
            expand_home(Path::new("secrets/token")),
            Path::new("secrets/token")
        );
        std::fs::remove_file(path).expect("remove token file");
    }

    #[test]
    fn inline_token_and_token_file_are_mutually_exclusive() {
        let path = token_file("file-token");
        let error = resolve_config(HomeAssistantConfig {
            token: "inline-token".into(),
            token_file: Some(path.clone()),
            ..HomeAssistantConfig::default()
        })
        .expect_err("two credentials are ambiguous");
        assert!(error.contains("only one"), "{error}");
        std::fs::remove_file(path).expect("remove token file");
    }

    #[test]
    fn a_missing_or_empty_token_file_is_reported() {
        let missing =
            std::env::temp_dir().join(format!("huffi-ha-token-missing-{}", std::process::id()));
        let error = resolve_config(HomeAssistantConfig {
            token_file: Some(missing),
            ..HomeAssistantConfig::default()
        })
        .expect_err("the file does not exist");
        assert!(error.contains("cannot read token file"), "{error}");

        let empty = token_file("  \n");
        let error = resolve_config(HomeAssistantConfig {
            token_file: Some(empty.clone()),
            ..HomeAssistantConfig::default()
        })
        .expect_err("the file has no token");
        assert!(error.contains("is empty"), "{error}");
        std::fs::remove_file(empty).expect("remove token file");
    }

    #[test]
    fn init_rejects_a_missing_token_without_starting_a_listener() {
        let mut provider = HomeAssistantProvider::new();
        let result = provider.init(InitContext {
            data_dir: &std::env::temp_dir(),
            extra: None,

            debug: false,
        });
        assert!(matches!(
            result,
            ProviderResult::Config { critical: true, .. }
        ));
        // No socket or thread was started, so there is nothing to shut down.
    }

    #[test]
    fn states_become_sorted_fuzzy_matched_entries_with_stable_keys() {
        let entries = entries_from_states(&states()).expect("entries");
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].id, "home-assistant-light.kitchen");
        assert_eq!(entries[0].title, "Kitchen Light");
        assert_eq!(
            entries[0].icon,
            Some(Icon::Glyph(
                crate::utils::nerdfont::mdi("lightbulb")
                    .unwrap()
                    .to_string()
            ))
        );
        assert_eq!(entries[0].subtitle.as_deref(), Some("on"));
        assert_eq!(entries[0].comment.as_deref(), Some("light.kitchen"));
        assert_eq!(entries[0].details["entity"], "light.kitchen");
        assert_eq!(entries[0].details["domain"], "light");
        assert_eq!(entries[0].details["device-class"], "light");
        assert_eq!(
            entries[0].history_key.as_deref(),
            Some("home-assistant-light.kitchen")
        );
        assert_eq!(
            entries[1].subtitle.as_deref(),
            Some("3.5 °C"),
            "the unit belongs in the subtitle and in a named detail"
        );
        assert_eq!(entries[1].details["unit"], "°C");
        // Toggleable entities (lights/switches/...) toggle on selection; the
        // actual service call happens in handle() on the websocket thread.
        assert_eq!(entries[0].action, Action::NoOp);
        match &entries[1].action {
            Action::Clipboard { value } => assert_eq!(value, "sensor.outside_temp"),
            other => panic!("expected a clipboard action, got {other:?}"),
        }
        match &entries[0].rank {
            Rank::MatchFields(fields) => {
                assert_eq!(fields[0].text, "Kitchen Light");
                assert_eq!(fields[1].text, "light.kitchen");
            }
            other => panic!("expected match fields, got {other:?}"),
        }
    }

    #[test]
    fn entity_id_is_the_title_when_there_is_no_friendly_name() {
        let entries = entries_from_states(&json!([{
            "entity_id": "switch.pump", "state": "off", "attributes": {}
        }]))
        .expect("entries");
        assert_eq!(entries[0].title, "switch.pump");
        assert_eq!(
            entries[0].icon,
            Some(Icon::Glyph(
                crate::utils::nerdfont::lookup("md-toggle_switch")
                    .unwrap()
                    .to_string()
            ))
        );
        assert_eq!(entries[0].subtitle.as_deref(), Some("off"));
    }

    #[test]
    fn explicit_mdi_icon_is_used_for_title_prefix() {
        let entries = entries_from_states(&json!([{
            "entity_id": "light.desk",
            "state": "on",
            "attributes": { "friendly_name": "Desk", "icon": "mdi:desk-lamp" }
        }]))
        .expect("entries");
        assert_eq!(entries[0].title, "Desk");
        assert_eq!(
            entries[0].icon,
            Some(Icon::Glyph(
                crate::utils::nerdfont::mdi("mdi:desk-lamp")
                    .unwrap()
                    .to_string()
            ))
        );
        assert_eq!(entries[0].details["icon"], "mdi:desk-lamp");
    }

    #[test]
    fn state_changed_events_add_update_and_remove_entries() {
        let shared = Arc::new(RwLock::new(
            entries_from_states(&states()).expect("entries"),
        ));

        let turned_off = json!({
            "type": "event",
            "event": {
                "event_type": "state_changed",
                "data": {
                    "entity_id": "light.kitchen",
                    "new_state": {
                        "entity_id": "light.kitchen",
                        "state": "off",
                        "attributes": { "friendly_name": "Kitchen Light" }
                    }
                }
            }
        });
        apply_message(&turned_off.to_string(), &shared);
        let entries = snapshot(&shared);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].subtitle.as_deref(), Some("off"));

        let added = json!({
            "type": "event",
            "event": {
                "event_type": "state_changed",
                "data": {
                    "entity_id": "light.new",
                    "new_state": {
                        "entity_id": "light.new",
                        "state": "on",
                        "attributes": { "friendly_name": "New Light" }
                    }
                }
            }
        });
        apply_message(&added.to_string(), &shared);
        let entries = snapshot(&shared);
        assert_eq!(entries.len(), 3);
        assert!(
            entries.iter().any(|e| e.id == "home-assistant-light.new"),
            "a new entity is inserted in id order: {entries:?}"
        );
        assert!(
            entries.windows(2).all(|pair| pair[0].id < pair[1].id),
            "entries stay sorted so the next event can use a binary search"
        );

        let removed = json!({
            "type": "event",
            "event": {
                "event_type": "state_changed",
                "data": { "entity_id": "light.kitchen", "new_state": null }
            }
        });
        apply_message(&removed.to_string(), &shared);
        let entries = snapshot(&shared);
        assert_eq!(entries.len(), 2);
        assert!(
            entries
                .iter()
                .all(|e| e.id != "home-assistant-light.kitchen")
        );
    }

    #[test]
    fn unrelated_frames_leave_the_snapshot_alone() {
        let shared = Arc::new(RwLock::new(
            entries_from_states(&states()).expect("entries"),
        ));
        let frames = [
            json!({"type": "event", "event": {"event_type": "call_service"}}).to_string(),
            json!({"type": "result", "id": 3, "success": true}).to_string(),
            "not json at all".into(),
        ];
        for text in frames {
            apply_message(&text, &shared);
        }
        assert_eq!(snapshot(&shared).len(), 2);
    }

    fn snapshot(shared: &RwLock<Arc<[Entry]>>) -> Arc<[Entry]> {
        Arc::clone(&*shared.read().unwrap_or_else(|e| e.into_inner()))
    }

    #[test]
    fn query_shows_a_status_row_until_states_arrive() {
        let mut provider = HomeAssistantProvider::new();
        let entries = provider.query(query_context());
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].id, STATUS_ID);
        assert_eq!(entries[0].title, "Connecting to Home Assistant…");

        provider.connected.store(true, Ordering::Release);
        let entries = provider.query(query_context());
        assert_eq!(entries[0].title, "No Home Assistant entities");

        *provider.entries.write().unwrap_or_else(|e| e.into_inner()) =
            entries_from_states(&states()).expect("entries");
        let entries = provider.query(query_context());
        assert_eq!(
            entries.len(),
            2,
            "the status row is replaced by real entries"
        );
    }

    /// Script a minimal Home Assistant server: greet, authenticate, answer the
    /// two commands, then close. No real instance is needed for the handshake
    /// test.
    fn serve_ha(states: Value) -> (String, thread::JoinHandle<()>) {
        serve_ha_with_toggle(states, false)
    }

    fn serve_ha_with_toggle(
        states: Value,
        expect_toggle: bool,
    ) -> (String, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let url = format!("http://{}", listener.local_addr().expect("addr"));
        let handle = thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            let mut socket = accept(stream).expect("websocket handshake");
            send(
                &mut socket,
                &json!({"type": "auth_required", "ha_version": "2026.1"}),
            );

            let auth = receive(&mut socket);
            assert_eq!(auth["type"], "auth");
            assert_eq!(auth["access_token"], "test-token");
            send(
                &mut socket,
                &json!({"type": "auth_ok", "ha_version": "2026.1"}),
            );

            for _ in 0..2 {
                let request = receive(&mut socket);
                let id = request["id"].as_u64().expect("command id");
                let result = match request["type"].as_str() {
                    Some("get_states") => states.clone(),
                    Some("subscribe_events") => Value::Null,
                    other => panic!("unexpected command {other:?}"),
                };
                send(
                    &mut socket,
                    &json!({"id": id, "type": "result", "success": true, "result": result}),
                );
            }
            if expect_toggle {
                let request = receive(&mut socket);
                assert_eq!(request["type"], "call_service");
                assert_eq!(request["domain"], "homeassistant");
                assert_eq!(request["service"], "toggle");
                assert_eq!(request["service_data"]["entity_id"], "light.kitchen");
                let id = request["id"].as_u64().expect("command id");
                send(
                    &mut socket,
                    &json!({"id": id, "type": "result", "success": true, "result": null}),
                );
            }
            let _ = socket.close(None);
        });
        (url, handle)
    }

    fn send(socket: &mut WebSocket<TcpStream>, value: &Value) {
        socket
            .send(Message::text(value.to_string()))
            .expect("send frame");
    }

    fn receive(socket: &mut WebSocket<TcpStream>) -> Value {
        let Message::Text(text) = socket.read().expect("read frame") else {
            panic!("expected a text frame");
        };
        serde_json::from_str(&text).expect("valid JSON")
    }

    #[test]
    fn full_handshake_loads_entities_from_a_fake_server() {
        let (url, server) = serve_ha(states());
        let config = HomeAssistantConfig {
            url,
            token: "test-token".into(),
            ..HomeAssistantConfig::default()
        };
        let (mut socket, entries) = open_connection(&config).expect("connected");
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].title, "Kitchen Light");
        assert_eq!(entries[1].title, "Outside Temperature");
        assert!(matches!(entries[0].icon, Some(Icon::Glyph(_))));
        assert!(matches!(entries[1].icon, Some(Icon::Glyph(_))));
        let _ = socket.close(None);
        server.join().expect("server thread");
    }

    #[test]
    fn excerpts_bound_error_messages() {
        let long = "x".repeat(1000);
        let short = excerpt(&long);
        assert!(short.chars().count() <= ERROR_EXCERPT + 1);
        assert!(short.ends_with('…'));
    }

    #[test]
    fn init_publishes_states_through_query() {
        let (url, server) = serve_ha(states());
        let mut provider = HomeAssistantProvider::new();
        let result = provider.init(InitContext {
            data_dir: &std::env::temp_dir(),
            extra: Some(json!({ "url": url, "token": "test-token" })),
            debug: false,
        });
        assert!(matches!(result, ProviderResult::Ok), "{result:?}");

        let deadline = Instant::now() + Duration::from_secs(3);
        let entries = loop {
            let entries = provider.query(query_context());
            if entries.len() == 2 {
                break entries;
            }
            assert!(
                Instant::now() < deadline,
                "no entities arrived: {entries:?}"
            );
            thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(entries[0].title, "Kitchen Light");
        assert_eq!(entries[1].title, "Outside Temperature");
        assert!(matches!(entries[0].icon, Some(Icon::Glyph(_))));
        assert!(matches!(entries[1].icon, Some(Icon::Glyph(_))));

        provider.shutdown.store(true, Ordering::Release);
        server.join().expect("server thread");
    }

    #[test]
    fn toggleable_domains_cover_common_switchable_entities() {
        for domain in [
            "light",
            "switch",
            "input_boolean",
            "automation",
            "fan",
            "cover",
            "lock",
        ] {
            assert!(is_toggleable_domain(domain), "{domain}");
        }
        for domain in ["sensor", "binary_sensor", "person", "weather", "sun"] {
            assert!(!is_toggleable_domain(domain), "{domain}");
        }
    }

    #[test]
    fn handle_enqueues_a_toggle_for_toggleable_entities() {
        let (tx, rx) = mpsc::channel();
        let mut provider = HomeAssistantProvider::new();
        provider.command_tx = Some(tx);
        let history = QueryHistory::EMPTY;
        let known = KnownHistory::EMPTY;
        let ctx = HandleContext {
            entry_id: "home-assistant-light.kitchen",
            query: QueryContext {
                prefix: Some("#"),
                query: "",
                original: "#",
                history: &history,
                known_history_keys: &known,
                generation: Generation::default(),
            },
        };
        provider.handle(ctx);
        assert_eq!(
            rx.try_recv().expect("command"),
            OutgoingCommand::Toggle {
                entity_id: "light.kitchen".into()
            }
        );
    }

    #[test]
    fn handle_ignores_non_toggleable_entities() {
        let (tx, rx) = mpsc::channel();
        let mut provider = HomeAssistantProvider::new();
        provider.command_tx = Some(tx);
        let history = QueryHistory::EMPTY;
        let known = KnownHistory::EMPTY;
        let ctx = HandleContext {
            entry_id: "home-assistant-sensor.outside_temp",
            query: QueryContext {
                prefix: Some("#"),
                query: "",
                original: "#",
                history: &history,
                known_history_keys: &known,
                generation: Generation::default(),
            },
        };
        provider.handle(ctx);
        assert!(matches!(rx.try_recv(), Err(mpsc::TryRecvError::Empty)));
    }

    #[test]
    fn event_frame_detection_only_matches_events() {
        assert!(is_event_frame(
            r#"{"type":"event","event":{"event_type":"state_changed"}}"#
        ));
        assert!(!is_event_frame(
            r#"{"type":"result","id":1,"success":true}"#
        ));
        assert!(!is_event_frame("not json"));
    }

    #[test]
    fn toggle_command_targets_homeassistant_toggle() {
        assert_eq!(
            toggle_command(7, "light.kitchen"),
            json!({
                "id": 7,
                "type": "call_service",
                "domain": "homeassistant",
                "service": "toggle",
                "service_data": { "entity_id": "light.kitchen" }
            })
        );
    }

    #[test]
    fn handle_sends_a_toggle_service_call_over_the_socket() {
        let (url, server) = serve_ha_with_toggle(states(), true);
        let (command_tx, command_rx) = mpsc::channel();
        let entries = Arc::new(RwLock::new(Arc::from(Vec::new())));
        let connected = Arc::new(AtomicBool::new(false));
        let shutdown = Arc::new(AtomicBool::new(false));
        let config = HomeAssistantConfig {
            url,
            token: "test-token".into(),
            ..HomeAssistantConfig::default()
        };
        let shutdown_for_thread = Arc::clone(&shutdown);
        let connected_for_test = Arc::clone(&connected);
        let worker = thread::spawn(move || {
            listen(
                config,
                entries,
                connected,
                shutdown_for_thread,
                command_rx,
                false,
            )
        });

        let deadline = Instant::now() + Duration::from_secs(3);
        while !connected_for_test.load(Ordering::Acquire) {
            assert!(Instant::now() < deadline, "listener did not connect");
            thread::sleep(Duration::from_millis(10));
        }

        command_tx
            .send(OutgoingCommand::Toggle {
                entity_id: "light.kitchen".into(),
            })
            .expect("send command");

        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if server.is_finished() {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "server did not receive toggle command"
            );
            thread::sleep(Duration::from_millis(10));
        }
        shutdown.store(true, Ordering::Release);
        worker.join().expect("worker");
        server.join().expect("server thread");
    }

    #[test]
    fn a_rejected_token_is_reported_without_leaking_it() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let url = format!("http://{}", listener.local_addr().expect("addr"));
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            let mut socket = accept(stream).expect("websocket handshake");
            send(&mut socket, &json!({"type": "auth_required"}));
            let _ = receive(&mut socket);
            send(
                &mut socket,
                &json!({"type": "auth_invalid", "message": "Invalid access token"}),
            );
            let _ = socket.close(None);
        });
        let config = HomeAssistantConfig {
            url,
            token: "test-token".into(),
            ..HomeAssistantConfig::default()
        };
        let error = open_connection(&config).expect_err("authentication fails");
        let message = format!("{error:#}");
        assert!(message.contains("Invalid access token"), "{message}");
        assert!(!message.contains("test-token"), "{message}");
        server.join().expect("server thread");
    }
}

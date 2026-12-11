use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use crate::engine::provider::{
    Entry, InitContext, Provider, ProviderMeta, ProviderResult, QueryContext, entry,
};

/// Provides entries that expose launcher-internal state: uptime, control
/// socket path, data path, pid, version, and dry-run mode.
///
/// Triggered by the `@` prefix. Values are copied to the clipboard when
/// selected, so typing `@socket` and pressing enter puts the control socket
/// path on your clipboard.
pub struct MetaProvider {
    control_socket: PathBuf,
    data_dir: PathBuf,
    dry_run: bool,
    started: Instant,
    started_at: SystemTime,
}

impl MetaProvider {
    pub fn new(
        control_socket: impl AsRef<Path>,
        data_dir: impl AsRef<Path>,
        dry_run: bool,
    ) -> Self {
        Self {
            control_socket: control_socket.as_ref().to_path_buf(),
            data_dir: data_dir.as_ref().to_path_buf(),
            dry_run,
            started: Instant::now(),
            started_at: SystemTime::now(),
        }
    }

    fn uptime(&self) -> Duration {
        self.started.elapsed()
    }

    fn pid(&self) -> u32 {
        std::process::id()
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }
}

impl Provider for MetaProvider {
    fn meta(&self) -> ProviderMeta {
        ProviderMeta::builder("meta")
            .prefix("@")
            .prefix_only(true)
            .build()
    }

    fn init(&mut self, _ctx: InitContext) -> ProviderResult {
        ProviderResult::Ok
    }

    fn query(&mut self, _ctx: QueryContext) -> Arc<[Entry]> {
        let uptime = format_uptime(self.uptime());
        let socket = self.control_socket.to_string_lossy().into_owned();
        let data = self.data_dir.to_string_lossy().into_owned();
        let pid = self.pid().to_string();
        let version = self.version().to_string();
        let dry_run = if self.dry_run { "on" } else { "off" };
        let started_at = started_at_string(self.started_at).unwrap_or_default();

        let fixed = [
            meta_entry("meta-uptime", "Uptime", uptime),
            meta_entry("meta-socket", "Control socket", socket),
            meta_entry("meta-data", "Data path", data.clone()),
            meta_entry("meta-pid", "PID", pid.clone()),
            meta_entry("meta-version", "Version", version),
            meta_entry("meta-dry-run", "Dry-run", dry_run.to_string()),
            meta_entry("meta-started-at", "Started at", started_at),
        ];
        let memory = proc_status_field("VmRSS:")
            .map(|rss| meta_entry("meta-memory", "Memory (RSS)", format!("{rss} KiB")));
        let threads = proc_status_field("Threads:")
            .map(|threads| meta_entry("meta-threads", "Threads", threads.to_string()));
        let actions = [
            entry("meta-kill", "Quit huffi")
                .subtitle(format!("terminate pid {pid}"))
                .exec(vec!["kill".into(), pid])
                .track_history()
                .match_field("Quit huffi"),
            entry("meta-open-data", "Open data folder")
                .subtitle(data.clone())
                .exec(vec!["xdg-open".into(), data])
                .track_history()
                .match_field("Open data folder"),
        ];

        Arc::from_iter(
            fixed
                .into_iter()
                .chain(memory)
                .chain(threads)
                .chain(actions),
        )
    }
}

/// Build an entry that displays a label with the value as subtitle and
/// copies that value to the clipboard when selected. Only the label is
/// fuzzy-matched, so `@uptime` finds the entry but arbitrary path fragments
/// do not.
fn meta_entry(id: &str, label: &str, value: String) -> Entry {
    entry(id, label)
        .subtitle(value.clone())
        .clipboard(value)
        .track_history()
        .match_field(label)
}

/// Read a numeric field from `/proc/self/status` (e.g. `VmRSS:` in KiB or
/// `Threads:`). Returns `None` if the field is absent or unparsable.
fn proc_status_field(field: &str) -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    proc_status_parses_field(&status, field)
}

fn proc_status_parses_field(status: &str, field: &str) -> Option<u64> {
    let rest = status.lines().find_map(|line| line.strip_prefix(field))?;
    rest.split_whitespace().next()?.parse().ok()
}

/// Format a duration as compact non-zero components, e.g. `1d 2h 3m 4s`.
fn format_uptime(d: Duration) -> String {
    let total = d.as_secs();
    let days = total / 86400;
    let hours = total % 86400 / 3600;
    let minutes = total % 3600 / 60;
    let seconds = total % 60;

    let mut parts = Vec::new();
    if days > 0 {
        parts.push(format!("{days}d"));
    }
    if hours > 0 {
        parts.push(format!("{hours}h"));
    }
    if minutes > 0 {
        parts.push(format!("{minutes}m"));
    }
    if seconds > 0 || parts.is_empty() {
        parts.push(format!("{seconds}s"));
    }
    parts.join(" ")
}

/// Format a wall-clock time as UTC `YYYY-MM-DD HH:MM:SS`.
fn started_at_string(t: SystemTime) -> Option<String> {
    use std::fmt::Write;

    let unix = t.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
    let days = unix / 86400;
    let (y, m, d) = civil_from_days(days as i64);

    let mut s = String::new();
    write!(
        s,
        "{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}",
        unix % 86400 / 3600,
        unix % 3600 / 60,
        unix % 60
    )
    .ok()?;
    Some(s)
}

/// Convert days since 1970-01-01 to a (year, month, day) civil date.
/// Howard Hinnant's `civil_from_days` algorithm.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::provider::Generation;
    use crate::engine::scoring::history::{KnownHistory, QueryHistory};

    fn provider(dir: &str) -> MetaProvider {
        let mut p = MetaProvider::new("/tmp/x.sock", dir, false);
        assert!(matches!(
            p.init(InitContext {
                data_dir: Path::new(dir),
                extra: None,

                debug: false,
            }),
            ProviderResult::Ok
        ));
        p
    }

    #[test]
    fn returns_entries_without_prefix() {
        assert!(
            !provider("/tmp/data")
                .query(QueryContext {
                    prefix: None,
                    query: "",
                    original: "",
                    history: &QueryHistory::EMPTY,
                    known_history_keys: &KnownHistory::EMPTY,
                    generation: Generation::default(),
                })
                .is_empty(),
            "prefix_only gating is the collection's job, not the provider's query"
        );
        assert!(
            !provider("/tmp/data")
                .query(QueryContext {
                    prefix: None,
                    query: "uptime",
                    original: "uptime",
                    history: &QueryHistory::EMPTY,
                    known_history_keys: &KnownHistory::EMPTY,
                    generation: Generation::default(),
                })
                .is_empty()
        );
    }

    #[test]
    fn returns_entries_with_prefix() {
        let mut p = provider("/tmp/data");
        let entries = p.query(QueryContext {
            prefix: Some("@"),
            query: "",
            original: "@",
            history: &QueryHistory::EMPTY,
            known_history_keys: &KnownHistory::EMPTY,
            generation: Generation::default(),
        });
        assert_eq!(entries.len(), 11);
        assert!(entries.iter().any(|e| e.id == "meta-uptime"));
        assert!(entries.iter().any(|e| e.id == "meta-socket"));
        assert!(entries.iter().any(|e| e.id == "meta-dry-run"));
        assert!(entries.iter().any(|e| e.id == "meta-started-at"));
        assert!(entries.iter().any(|e| e.id == "meta-memory"));
        assert!(entries.iter().any(|e| e.id == "meta-threads"));
        assert!(entries.iter().any(|e| e.id == "meta-kill"));
        assert!(entries.iter().any(|e| e.id == "meta-open-data"));
    }

    #[test]
    fn every_entry_carries_a_namespaced_history_key() {
        let mut p = provider("/tmp/data");
        let entries = p.query(QueryContext {
            prefix: Some("@"),
            query: "",
            original: "@",
            history: &QueryHistory::EMPTY,
            known_history_keys: &KnownHistory::EMPTY,
            generation: Generation::default(),
        });
        for e in entries.iter() {
            assert!(
                e.id.starts_with("meta-"),
                "id {} must carry the provider prefix",
                e.id
            );
            assert_eq!(
                e.history_key.as_deref(),
                Some(e.id.as_str()),
                "{} must key history by its namespaced id",
                e.id
            );
        }
    }

    #[test]
    fn memory_and_threads_entries_carry_values() {
        let mut p = provider("/tmp/data");
        let entries = p.query(QueryContext {
            prefix: Some("@"),
            query: "",
            original: "@",
            history: &QueryHistory::EMPTY,
            known_history_keys: &KnownHistory::EMPTY,
            generation: Generation::default(),
        });
        let memory = entries
            .iter()
            .find(|e| e.id == "meta-memory")
            .expect("meta-memory entry");
        assert!(memory.subtitle.as_deref().unwrap().ends_with("KiB"));
        let threads = entries
            .iter()
            .find(|e| e.id == "meta-threads")
            .expect("meta-threads entry");
        assert!(threads.subtitle.as_deref().unwrap().parse::<u64>().is_ok());
    }

    #[test]
    fn proc_status_parses_numeric_fields() {
        let status = "Name:\thuffi\nThreads:\t7\nVmRSS:\t   12345 kB\n";
        assert_eq!(proc_status_parses_field(status, "Threads:"), Some(7));
        assert_eq!(proc_status_parses_field(status, "VmRSS:"), Some(12345));
        assert_eq!(proc_status_parses_field(status, "Nope:"), None);
    }

    #[test]
    fn kill_entry_runs_kill_on_pid() {
        let mut p = provider("/tmp/data");
        let entries = p.query(QueryContext {
            prefix: Some("@"),
            query: "",
            original: "@",
            history: &QueryHistory::EMPTY,
            known_history_keys: &KnownHistory::EMPTY,
            generation: Generation::default(),
        });
        let kill = entries
            .iter()
            .find(|e| e.id == "meta-kill")
            .expect("meta-kill entry");
        assert_eq!(kill.title, "Quit huffi");
        match &kill.action {
            crate::engine::provider::Action::Exec { args, mode, .. } => {
                assert_eq!(*mode, crate::engine::provider::ExecMode::Direct);
                assert_eq!(args[0], "kill");
                assert_eq!(args[1], std::process::id().to_string());
            }
            _ => panic!("expected Exec action"),
        }
    }

    #[test]
    fn open_data_entry_runs_xdg_open_on_folder() {
        let mut p = provider("/tmp/data");
        let entries = p.query(QueryContext {
            prefix: Some("@"),
            query: "",
            original: "@",
            history: &QueryHistory::EMPTY,
            known_history_keys: &KnownHistory::EMPTY,
            generation: Generation::default(),
        });
        let open = entries
            .iter()
            .find(|e| e.id == "meta-open-data")
            .expect("meta-open-data entry");
        assert_eq!(open.title, "Open data folder");
        assert_eq!(open.subtitle.as_deref(), Some("/tmp/data"));
        match &open.action {
            crate::engine::provider::Action::Exec { args, mode, .. } => {
                assert_eq!(*mode, crate::engine::provider::ExecMode::Direct);
                assert_eq!(args, &vec!["xdg-open".to_string(), "/tmp/data".to_string()]);
            }
            _ => panic!("expected Exec action"),
        }
    }

    #[test]
    fn socket_entry_carries_value_and_copy_action() {
        let mut p = provider("/tmp/data");
        let entries = p.query(QueryContext {
            prefix: Some("@"),
            query: "sock",
            original: "@sock",
            history: &QueryHistory::EMPTY,
            known_history_keys: &KnownHistory::EMPTY,
            generation: Generation::default(),
        });
        let socket = entries
            .iter()
            .find(|e| e.id == "meta-socket")
            .expect("meta-socket entry");
        assert_eq!(socket.title, "Control socket");
        assert_eq!(socket.subtitle.as_deref(), Some("/tmp/x.sock"));
        match &socket.action {
            crate::engine::provider::Action::Clipboard { value } => {
                assert_eq!(value, "/tmp/x.sock");
            }
            other => panic!("expected Clipboard action, got {other:?}"),
        }
    }

    #[test]
    fn dry_run_reflected_in_entry() {
        let mut p = MetaProvider::new("/tmp/x.sock", "/tmp/data", true);
        assert!(matches!(
            p.init(InitContext {
                data_dir: Path::new("/tmp/data"),
                extra: None,

                debug: false,
            }),
            ProviderResult::Ok
        ));
        let entries = p.query(QueryContext {
            prefix: Some("@"),
            query: "",
            original: "@",
            history: &QueryHistory::EMPTY,
            known_history_keys: &KnownHistory::EMPTY,
            generation: Generation::default(),
        });
        let dry = entries
            .iter()
            .find(|e| e.id == "meta-dry-run")
            .expect("meta-dry-run entry");
        assert_eq!(dry.title, "Dry-run");
        assert_eq!(dry.subtitle.as_deref(), Some("on"));
    }

    #[test]
    fn value_not_in_match_fields() {
        let mut p = MetaProvider::new("/tmp/unlikely-path.sock", "/tmp/data", false);
        assert!(matches!(
            p.init(InitContext {
                data_dir: Path::new("/tmp/data"),
                extra: None,

                debug: false,
            }),
            ProviderResult::Ok
        ));
        let entries = p.query(QueryContext {
            prefix: Some("@"),
            query: "",
            original: "@",
            history: &QueryHistory::EMPTY,
            known_history_keys: &KnownHistory::EMPTY,
            generation: Generation::default(),
        });
        let socket = entries
            .iter()
            .find(|e| e.id == "meta-socket")
            .expect("meta-socket entry");
        match &socket.rank {
            crate::engine::provider::Rank::MatchFields(fields) => {
                assert!(
                    fields.iter().all(|f| f.text != "/tmp/unlikely-path.sock"),
                    "value should not be fuzzy-matched"
                );
            }
            other => panic!("expected MatchFields, got {other:?}"),
        }
    }

    #[test]
    fn uptime_formatting() {
        assert_eq!(format_uptime(Duration::from_secs(0)), "0s");
        assert_eq!(format_uptime(Duration::from_secs(5)), "5s");
        assert_eq!(format_uptime(Duration::from_secs(65)), "1m 5s");
        assert_eq!(format_uptime(Duration::from_secs(3661)), "1h 1m 1s");
        assert_eq!(format_uptime(Duration::from_secs(90061)), "1d 1h 1m 1s");
    }

    #[test]
    fn civil_date_known_value() {
        // 2026-08-09
        let days = 20674;
        assert_eq!(civil_from_days(days), (2026, 8, 9));
    }
}

//! Watching Steam's record of Wallpaper Engine workshop subscriptions.
//!
//! Steam keeps `steamapps\workshop\appworkshop_431960.acf` (KeyValues text) next to the
//! `content\431960\<id>` folders. A snapshot maps each item id to a version stamp; diffing two
//! snapshots tells what was subscribed, updated or removed.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::Duration;

/// A KeyValues value: text or a nested block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyValue {
    Text(String),
    Block(Vec<(String, KeyValue)>),
}

impl KeyValue {
    /// First child named `key` (case-insensitive), if this is a block.
    pub fn get(&self, key: &str) -> Option<&KeyValue> {
        match self {
            KeyValue::Block(items) => items
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(key))
                .map(|(_, v)| v),
            KeyValue::Text(_) => None,
        }
    }

    /// The text, if this is a text value.
    pub fn text(&self) -> Option<&str> {
        match self {
            KeyValue::Text(s) => Some(s),
            KeyValue::Block(_) => None,
        }
    }

    /// Children of a block (empty for text).
    pub fn children(&self) -> &[(String, KeyValue)] {
        match self {
            KeyValue::Block(items) => items,
            KeyValue::Text(_) => &[],
        }
    }
}

/// Parses KeyValues text into a top-level block. Tolerant: `//` comments, unquoted tokens,
/// `[$WIN32]`-style conditions (ignored), missing closing braces and stray `}` are accepted.
pub fn parse_keyvalues(text: &str) -> KeyValue {
    let tokens = tokenize(text);
    let mut pos = 0;
    let mut items = Vec::new();
    // A stray `}` at top level ends parse_block early; keep reading what follows.
    while pos < tokens.len() {
        items.extend(parse_block(&tokens, &mut pos));
    }
    KeyValue::Block(items)
}

#[derive(Debug, PartialEq)]
enum Tok {
    Str(String),
    Open,
    Close,
}

fn tokenize(text: &str) -> Vec<Tok> {
    let mut out = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' => out.push(Tok::Open),
            '}' => out.push(Tok::Close),
            '"' => {
                let mut s = String::new();
                while let Some(c) = chars.next() {
                    match c {
                        '"' => break,
                        '\\' => match chars.next() {
                            Some('n') => s.push('\n'),
                            Some('t') => s.push('\t'),
                            Some(e) => s.push(e),
                            None => {}
                        },
                        _ => s.push(c),
                    }
                }
                out.push(Tok::Str(s));
            }
            '/' if chars.peek() == Some(&'/') => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        break;
                    }
                }
            }
            '[' => {
                // Platform conditions like [$WIN32] carry no data for us.
                for c in chars.by_ref() {
                    if c == ']' {
                        break;
                    }
                }
            }
            c if c.is_whitespace() => {}
            c => {
                let mut s = String::from(c);
                while let Some(&n) = chars.peek() {
                    if n.is_whitespace() || matches!(n, '{' | '}' | '"') {
                        break;
                    }
                    s.push(n);
                    chars.next();
                }
                out.push(Tok::Str(s));
            }
        }
    }
    out
}

fn parse_block(tokens: &[Tok], pos: &mut usize) -> Vec<(String, KeyValue)> {
    let mut items = Vec::new();
    while *pos < tokens.len() {
        match &tokens[*pos] {
            Tok::Close => {
                *pos += 1;
                return items;
            }
            Tok::Open => {
                // A block without a key: keep its content under an empty key.
                *pos += 1;
                items.push((String::new(), KeyValue::Block(parse_block(tokens, pos))));
            }
            Tok::Str(key) => {
                *pos += 1;
                match tokens.get(*pos) {
                    Some(Tok::Str(v)) => {
                        items.push((key.clone(), KeyValue::Text(v.clone())));
                        *pos += 1;
                    }
                    Some(Tok::Open) => {
                        *pos += 1;
                        items.push((key.clone(), KeyValue::Block(parse_block(tokens, pos))));
                    }
                    Some(Tok::Close) | None => {
                        items.push((key.clone(), KeyValue::Text(String::new())))
                    }
                }
            }
        }
    }
    items
}

/// Item id → version stamp (empty when only the folder is known).
pub type Snapshot = BTreeMap<String, String>;

/// What changed between two snapshots. Each list is sorted.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Changes {
    pub added: Vec<String>,
    pub updated: Vec<String>,
    pub removed: Vec<String>,
}

impl Changes {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.updated.is_empty() && self.removed.is_empty()
    }
}

/// Subscribed items in an `appworkshop_431960.acf` text: ids from `WorkshopItemDetails` and
/// `WorkshopItemsInstalled`, stamped with `timeupdated` and `manifest`.
pub fn subscriptions_from_acf(text: &str) -> Snapshot {
    let root = parse_keyvalues(text);
    let app = root.get("AppWorkshop").unwrap_or(&root);
    let mut out = Snapshot::new();
    for section in ["WorkshopItemsInstalled", "WorkshopItemDetails"] {
        for (id, item) in app.get(section).map(KeyValue::children).unwrap_or(&[]) {
            if !crate::is_workshop_id(id) {
                continue;
            }
            let field = |k: &str| {
                item.get(k)
                    .and_then(KeyValue::text)
                    .unwrap_or("")
                    .to_string()
            };
            let stamp = format!("{}:{}", field("timeupdated"), field("manifest"));
            // Details are written after install records, so they win when both exist.
            out.insert(id.clone(), stamp);
        }
    }
    out
}

/// Compares two snapshots.
pub fn diff(old: &Snapshot, new: &Snapshot) -> Changes {
    let mut c = Changes::default();
    for (id, stamp) in new {
        match old.get(id) {
            None => c.added.push(id.clone()),
            Some(s) if s != stamp && !s.is_empty() && !stamp.is_empty() => {
                c.updated.push(id.clone())
            }
            Some(_) => {}
        }
    }
    c.removed = old
        .keys()
        .filter(|id| !new.contains_key(*id))
        .cloned()
        .collect();
    c
}

/// `<library>\steamapps\workshop\appworkshop_431960.acf` for a `...\workshop\content\431960` folder.
pub fn acf_path_for(content_dir: &Path) -> Option<PathBuf> {
    Some(
        content_dir
            .parent()?
            .parent()?
            .join(format!("appworkshop_{}.acf", wf_library::WE_APP_ID)),
    )
}

/// Reads the current state of the given workshop content folders and their `.acf` files.
pub fn snapshot(content_dirs: &[PathBuf]) -> Snapshot {
    let mut out = Snapshot::new();
    for dir in content_dirs {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if e.path().is_dir() && crate::is_workshop_id(&name) {
                    out.entry(name).or_default();
                }
            }
        }
        if let Some(text) = acf_path_for(dir).and_then(|p| std::fs::read_to_string(p).ok()) {
            out.extend(subscriptions_from_acf(&text));
        }
    }
    out
}

/// Polls workshop folders for subscription changes.
pub struct SubscriptionWatcher {
    dirs: Vec<PathBuf>,
    last: Snapshot,
}

impl SubscriptionWatcher {
    /// Watches `content_dirs`, taking the current state as the baseline.
    pub fn new(content_dirs: Vec<PathBuf>) -> Self {
        let last = snapshot(&content_dirs);
        SubscriptionWatcher {
            dirs: content_dirs,
            last,
        }
    }

    /// Watches the installed Steam's Wallpaper Engine workshop folders.
    pub fn installed() -> Self {
        Self::new(wf_library::installed_workshop_dirs())
    }

    /// Changes since the previous poll (or since creation).
    pub fn poll(&mut self) -> Changes {
        let now = snapshot(&self.dirs);
        let changes = diff(&self.last, &now);
        self.last = now;
        changes
    }

    /// Ids known right now.
    pub fn current(&self) -> &Snapshot {
        &self.last
    }

    /// Polls every `interval` on a background thread and calls `on_change` with non-empty
    /// changes. The thread ends (using no CPU) when the returned handle is stopped or dropped.
    pub fn spawn(
        mut self,
        interval: Duration,
        mut on_change: impl FnMut(Changes) + Send + 'static,
    ) -> WatchHandle {
        let (stop, rx) = mpsc::channel::<()>();
        let thread = std::thread::spawn(move || {
            while let Err(RecvTimeoutError::Timeout) = rx.recv_timeout(interval) {
                let c = self.poll();
                if !c.is_empty() {
                    on_change(c);
                }
            }
        });
        WatchHandle {
            stop: Some(stop),
            thread: Some(thread),
        }
    }
}

/// Running background watcher; stops on drop.
pub struct WatchHandle {
    stop: Option<Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl WatchHandle {
    /// Stops the watcher and waits for its thread.
    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        drop(self.stop.take());
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for WatchHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn acf(items: &[(&str, &str, &str)]) -> String {
        let mut s = String::from(
            "\"AppWorkshop\"\n{\n\t\"appid\"\t\t\"431960\"\n\t\"WorkshopItemDetails\"\n\t{\n",
        );
        for (id, updated, manifest) in items {
            s.push_str(&format!(
                "\t\t\"{id}\"\n\t\t{{\n\t\t\t\"manifest\"\t\t\"{manifest}\"\n\t\t\t\"timeupdated\"\t\t\"{updated}\"\n\t\t}}\n"
            ));
        }
        s.push_str("\t}\n}\n");
        s
    }

    #[test]
    fn parses_nested_keyvalues_with_comments_and_escapes() {
        let kv = parse_keyvalues(
            "// header\n\"Root\" { \"a\" \"1\" plain value \"q\" \"say \\\"hi\\\"\" \"inner\" { \"x\" \"y\" [$WIN32] } }",
        );
        let root = kv.get("root").unwrap();
        assert_eq!(root.get("a").unwrap().text(), Some("1"));
        assert_eq!(root.get("plain").unwrap().text(), Some("value"));
        assert_eq!(root.get("q").unwrap().text(), Some("say \"hi\""));
        assert_eq!(
            root.get("inner").unwrap().get("x").unwrap().text(),
            Some("y")
        );
    }

    #[test]
    fn tolerates_truncated_and_unbalanced_files() {
        let kv = parse_keyvalues("\"A\" { \"B\" { \"c\" \"d\"");
        assert_eq!(
            kv.get("A")
                .unwrap()
                .get("B")
                .unwrap()
                .get("c")
                .unwrap()
                .text(),
            Some("d")
        );
        let kv = parse_keyvalues("} } \"k\" \"v\" \"dangling\"");
        assert!(kv.children().iter().any(|(k, _)| k == "dangling"));
        assert_eq!(parse_keyvalues(""), KeyValue::Block(vec![]));
    }

    #[test]
    fn reads_subscriptions_from_both_sections() {
        let text = "\"AppWorkshop\" { \"WorkshopItemsInstalled\" { \"111\" { \"timeupdated\" \"5\" \"manifest\" \"9\" } \"bogus\" { } } \"WorkshopItemDetails\" { \"222\" { \"timeupdated\" \"7\" \"manifest\" \"3\" } } }";
        let s = subscriptions_from_acf(text);
        assert_eq!(s.len(), 2);
        assert_eq!(s["111"], "5:9");
        assert_eq!(s["222"], "7:3");
    }

    #[test]
    fn diff_reports_added_updated_removed() {
        let old = subscriptions_from_acf(&acf(&[
            ("100", "1", "a"),
            ("200", "1", "b"),
            ("300", "1", "c"),
        ]));
        let new = subscriptions_from_acf(&acf(&[
            ("100", "1", "a"),
            ("200", "2", "b2"),
            ("400", "1", "d"),
        ]));
        let c = diff(&old, &new);
        assert_eq!(c.added, vec!["400"]);
        assert_eq!(c.updated, vec!["200"]);
        assert_eq!(c.removed, vec!["300"]);
        assert!(diff(&new, &new).is_empty());
        // A folder seen before the acf mentions it is not an "update".
        let mut folder_only = Snapshot::new();
        folder_only.insert("400".into(), String::new());
        assert!(diff(&folder_only, &new).updated.is_empty());
    }

    #[test]
    fn watcher_sees_new_updated_and_removed_items_on_disk() {
        let base = std::env::temp_dir().join(format!("wf-workshop-watch-{}", std::process::id()));
        let content = base
            .join("steamapps")
            .join("workshop")
            .join("content")
            .join("431960");
        let acf_file = base
            .join("steamapps")
            .join("workshop")
            .join("appworkshop_431960.acf");
        std::fs::create_dir_all(content.join("100")).unwrap();
        std::fs::write(&acf_file, acf(&[("100", "1", "a")])).unwrap();
        assert_eq!(acf_path_for(&content).unwrap(), acf_file);

        let mut w = SubscriptionWatcher::new(vec![content.clone()]);
        assert!(w.poll().is_empty());
        assert!(w.current().contains_key("100"));

        std::fs::write(&acf_file, acf(&[("100", "2", "b"), ("555", "1", "x")])).unwrap();
        let c = w.poll();
        assert_eq!(
            (c.added.clone(), c.updated.clone()),
            (vec!["555".to_string()], vec!["100".to_string()])
        );
        assert!(w.poll().is_empty());

        std::fs::remove_dir_all(content.join("100")).unwrap();
        std::fs::write(&acf_file, acf(&[("555", "1", "x")])).unwrap();
        assert_eq!(w.poll().removed, vec!["100"]);

        // Background polling reports through the callback and stops cleanly.
        let (tx, rx) = mpsc::channel();
        let handle = w.spawn(Duration::from_millis(20), move |c| {
            let _ = tx.send(c);
        });
        std::fs::create_dir_all(content.join("777")).unwrap();
        let got = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(got.added, vec!["777"]);
        handle.stop();
        let _ = std::fs::remove_dir_all(&base);
    }
}

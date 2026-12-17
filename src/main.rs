//! Skwd wallpaper in Mochi: what each screen shows, the library to pick from,
//! and the controls, from skwd-walld through `skwd-helm`.
//!
//! The backend keeps `skwd-helm watch` running and refreshes its state when
//! skwd-walld says something changed, so the card, the page and the
//! launcher follow wallpapers applied from anywhere: the picker, a playlist,
//! a schedule or `mochi ipc skwd`.

use std::collections::HashSet;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use mochi_sdk::{ActivitySpec, ModuleCommand, ModuleCtx, ModuleEvent, Value, json};
use serde::Deserialize;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;

/// How long skwd-walld's events wait before a refresh, so a burst of them
/// (an apply sends several) costs one.
const SETTLE: Duration = Duration::from_millis(250);
/// A refresh every so often, in case an event was missed.
const POLL: Duration = Duration::from_secs(60);
/// Before `skwd-helm watch` runs again after it stopped.
const RETRY: Duration = Duration::from_secs(3);
/// The most results the launcher gets.
const RESULTS: usize = 40;
/// Outputs that aren't screens: Mochi's own screen-share output.
const VIRTUAL: &[&str] = &["MOCHI-SHARE"];

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Settings {
    /// The island says which wallpaper a screen got.
    notify: bool,
    /// How long that notice stays, in seconds.
    notice_seconds: u64,
    /// Copy the wallpaper's picture where Mochi's theme can read it, then
    /// reload Mochi, so `preset = "wallpaper"` follows skwd.
    theme: bool,
    /// Where that picture goes.
    theme_file: String,
    /// The program that drives skwd-walld.
    helm: String,
    /// The picker, started when it isn't running.
    picker: String,
    /// Workshop wallpapers rated Mature or Questionable: "show", "blur" (the
    /// page pixelates them until hovered, the launcher leaves out their
    /// picture) or "hide" (the page and the launcher leave them out).
    mature: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            notify: true,
            notice_seconds: 4,
            theme: false,
            theme_file: "~/.cache/mochi/skwd-wallpaper.webp".into(),
            helm: "skwd-helm".into(),
            picker: "skwd-wall-v2".into(),
            mature: "blur".into(),
        }
    }
}

/// A wallpaper in skwd's library.
#[derive(Clone, Debug, Deserialize)]
struct Item {
    key: String,
    #[serde(default)]
    name: String,
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    path: String,
    #[serde(default)]
    thumb: Option<String>,
    #[serde(default)]
    thumb_sm: Option<String>,
    #[serde(default)]
    favourite: i64,
    #[serde(default)]
    hidden: bool,
    #[serde(default)]
    width: i64,
    #[serde(default)]
    height: i64,
    /// Rated Mature or Questionable on the Workshop.
    #[serde(skip)]
    mature: bool,
}

impl Item {
    fn small(&self) -> String {
        self.thumb_sm.clone().or_else(|| self.thumb.clone()).unwrap_or_default()
    }

    fn large(&self) -> String {
        self.thumb.clone().or_else(|| self.thumb_sm.clone()).unwrap_or_default()
    }

    fn json(&self) -> Value {
        json!({
            "key": self.key,
            "name": title(self),
            "type": self.kind,
            "label": label(&self.kind),
            "thumb": self.small(),
            "favourite": self.favourite != 0,
            "mature": self.mature,
        })
    }

    /// Reads the Workshop rating from the wallpaper's project.json.
    fn rate(&mut self) {
        #[derive(Deserialize)]
        struct Project {
            #[serde(default)]
            contentrating: String,
        }
        let project = std::path::Path::new(&self.path).join("project.json");
        self.mature = std::fs::read(project)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Project>(&bytes).ok())
            .is_some_and(|project| matches!(project.contentrating.as_str(), "Mature" | "Questionable"));
    }
}

/// What a screen shows, from `skwd-helm current --json`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
struct Output {
    name: String,
    connected: bool,
    #[serde(rename = "type")]
    kind: String,
    path: String,
    we_id: String,
    paused: bool,
    manual_paused: bool,
    mute: bool,
    volume: i64,
}

impl Output {
    /// The library key of what it shows, as `skwd-helm list` names it.
    fn key(&self, library: &[Item]) -> String {
        if !self.we_id.is_empty() {
            return format!("we:{}", self.we_id);
        }
        library
            .iter()
            .find(|item| !self.path.is_empty() && item.path == self.path)
            .map(|item| item.key.clone())
            .unwrap_or_else(|| self.path.clone())
    }

    fn real(&self) -> bool {
        self.connected && !VIRTUAL.contains(&self.name.as_str())
    }
}

#[derive(Default)]
struct Wall {
    settings: Settings,
    available: bool,
    problem: String,
    library: Vec<Item>,
    outputs: Vec<Output>,
    recent: Vec<String>,
    /// What each screen showed at the last refresh, to notice changes.
    shown: Vec<(String, String)>,
    loaded: bool,
    /// The state last published, to publish only changes: each new state
    /// sends the whole library to the views, and the page's grid goes back
    /// to the top when its list is replaced.
    published: Option<Value>,
}

fn main() -> std::process::ExitCode {
    mochi_sdk::run(run)
}

async fn run(mut ctx: ModuleCtx) -> Result<(), mochi_sdk::Error> {
    let mut wall = Wall { settings: ctx.settings()?, ..Wall::default() };
    let (events, mut changes) = mpsc::unbounded_channel();
    tokio::spawn(watch(wall.settings.helm.clone(), events));

    wall.refresh(&ctx, true).await;
    let mut poll = tokio::time::interval(POLL);
    poll.tick().await;
    // When a refresh is due, and whether the library needs one too.
    let mut due: Option<tokio::time::Instant> = None;
    let mut library_due = false;
    // The card speaks for the focused screen: follow the focus.
    let mut compositor = ctx.compositor_changes();
    let mut focused = ctx.compositor().focused_output;
    loop {
        let settle = async {
            match due {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            event = ctx.next_event() => match event {
                None => return Ok(()),
                Some(ModuleEvent::Command(command)) => {
                    if wall.command(&ctx, command).await {
                        due.get_or_insert_with(|| tokio::time::Instant::now() + SETTLE);
                    }
                }
                Some(_) => {}
            },
            // Disabled once the watcher is gone, instead of returning None
            // in a loop.
            Some(change) = changes.recv() => match change {
                Change::Library => {
                    library_due = true;
                    due.get_or_insert_with(|| tokio::time::Instant::now() + SETTLE);
                }
                Change::Outputs => {
                    due.get_or_insert_with(|| tokio::time::Instant::now() + SETTLE);
                }
                Change::Gone => {
                    wall.available = false;
                    wall.problem = "skwd-walld isn't running".into();
                    wall.publish(&ctx);
                }
                Change::Back => {
                    library_due = true;
                    due.get_or_insert_with(|| tokio::time::Instant::now() + SETTLE);
                }
            },
            // Workspaces and windows change far more often than the focused
            // screen.
            Ok(()) = compositor.changed() => {
                let now = compositor.borrow_and_update().focused_output.clone();
                if now != focused {
                    focused = now;
                    wall.publish(&ctx);
                }
            }
            () = settle => {
                due = None;
                wall.refresh(&ctx, std::mem::take(&mut library_due)).await;
            }
            _ = poll.tick() => wall.refresh(&ctx, false).await,
        }
    }
}

enum Change {
    /// Something a screen shows changed.
    Outputs,
    /// The library changed: a scan, a removal, a new thumbnail.
    Library,
    /// `skwd-helm watch` lost skwd-walld.
    Gone,
    /// It reached skwd-walld again.
    Back,
}

/// Runs `skwd-helm watch` for as long as the plugin runs, starting it again
/// when skwd-walld goes away and comes back.
async fn watch(helm: String, changes: mpsc::UnboundedSender<Change>) {
    let mut first = true;
    loop {
        let child = Command::new(&helm)
            .arg("watch")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn();
        if let Ok(mut child) = child
            && let Some(stdout) = child.stdout.take()
        {
            if !first && changes.send(Change::Back).is_err() {
                return;
            }
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let Ok(message) = serde_json::from_str::<Value>(&line) else { continue };
                let event = message
                    .get("event")
                    .or_else(|| message.get("method"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let change = match event.trim_start_matches("skwd.wall.") {
                    "applied" | "apply_result" | "outputs_changed" | "playback" | "config_changed" => {
                        Change::Outputs
                    }
                    "scan_done" | "cached" | "cleared" | "removed" | "file_removed" | "file_renamed"
                    | "folder_removed" | "thumbnail_updated" => Change::Library,
                    _ => continue,
                };
                if changes.send(change).is_err() {
                    return;
                }
            }
            let _ = child.wait().await;
        }
        first = false;
        if changes.send(Change::Gone).is_err() {
            return;
        }
        tokio::time::sleep(RETRY).await;
    }
}

impl Wall {
    async fn helm(&self, args: &[&str]) -> Result<String, String> {
        helm(&self.settings.helm, args).await
    }

    async fn refresh(&mut self, ctx: &ModuleCtx, library: bool) {
        if library || !self.loaded {
            match self.helm(&["list", "--json"]).await.and_then(|text| parse_library(&text)) {
                Ok(mut items) => {
                    for item in &mut items {
                        item.rate();
                    }
                    self.library = items;
                    self.loaded = true;
                }
                Err(error) => return self.fail(ctx, error),
            }
        }
        let outputs = self.helm(&["current", "--json"]).await.and_then(|text| {
            #[derive(Deserialize)]
            struct Current {
                outputs: Vec<Output>,
            }
            serde_json::from_str::<Current>(&text)
                .map(|current| current.outputs)
                .map_err(|error| format!("skwd-helm current: {error}"))
        });
        match outputs {
            Ok(outputs) => self.outputs = outputs,
            Err(error) => return self.fail(ctx, error),
        }
        if let Ok(text) = self.helm(&["history", "--json"]).await {
            self.recent = parse_history(&text);
        }
        self.available = true;
        self.problem.clear();

        let shown: Vec<(String, String)> = self
            .outputs
            .iter()
            .filter(|output| output.real())
            .map(|output| (output.name.clone(), output.key(&self.library)))
            .collect();
        let before = std::mem::replace(&mut self.shown, shown.clone());
        let changed: Vec<&(String, String)> =
            shown.iter().filter(|pair| !before.contains(pair)).collect();
        if !before.is_empty() && !changed.is_empty() {
            self.changed(ctx, &changed);
        }
        self.publish(ctx);
    }

    fn fail(&mut self, ctx: &ModuleCtx, error: String) {
        self.available = false;
        self.problem = error;
        self.publish(ctx);
    }

    /// Whether the page and the launcher offer it.
    fn listed(&self, item: &Item) -> bool {
        !item.hidden && !(item.mature && self.settings.mature == "hide")
    }

    fn item(&self, key: &str) -> Option<&Item> {
        self.library.iter().find(|item| item.key == key)
    }

    /// The screen the card speaks for: the focused one, or the first.
    fn main_output(&self, ctx: &ModuleCtx) -> Option<&Output> {
        let focused = ctx.compositor().focused_output;
        self.outputs
            .iter()
            .filter(|output| output.real())
            .find(|output| Some(&output.name) == focused.as_ref())
            .or_else(|| self.outputs.iter().find(|output| output.real()))
    }

    /// Something new shows: tell the island, and the theme.
    fn changed(&self, ctx: &ModuleCtx, changed: &[&(String, String)]) {
        let keys: HashSet<&str> = changed.iter().map(|(_, key)| key.as_str()).collect();
        let Some(key) = keys.iter().next() else { return };
        let item = self.item(key);
        let screens: Vec<&str> = changed.iter().map(|(name, _)| name.as_str()).collect();
        let all = screens.len() == self.shown.len();
        if self.settings.notify {
            let payload = json!({
                "name": item.map(title).unwrap_or_else(|| short(key)),
                "label": item.map(|item| label(&item.kind)).unwrap_or(""),
                "thumb": item.map(Item::large).unwrap_or_default(),
                "screens": if all || keys.len() > 1 { String::new() } else { screens.join(", ") },
            });
            ctx.present(
                ActivitySpec::new("Applied")
                    .key("applied")
                    .payload(payload)
                    .timeout(Duration::from_secs(self.settings.notice_seconds.max(1))),
            );
        }
        if self.settings.theme
            && let Some(item) = item
        {
            let from = item.large();
            let to = expand(&self.settings.theme_file);
            tokio::spawn(async move {
                if from.is_empty() {
                    return;
                }
                if let Some(parent) = to.parent() {
                    let _ = tokio::fs::create_dir_all(parent).await;
                }
                if let Err(error) = tokio::fs::copy(&from, &to).await {
                    eprintln!("theme picture {from}: {error}");
                    return;
                }
                let _ = Command::new("mochi").arg("reload").stdout(Stdio::null()).status().await;
            });
        }
    }

    fn publish(&mut self, ctx: &ModuleCtx) {
        let state = self.state(ctx);
        if self.published.as_ref() != Some(&state) {
            ctx.publish_state(state.clone());
            self.published = Some(state);
        }
    }

    /// The state the views read.
    fn state(&self, ctx: &ModuleCtx) -> Value {
        let main = self.main_output(ctx);
        let current = main.map(|output| {
            let key = output.key(&self.library);
            let item = self.item(&key);
            json!({
                "key": key,
                "name": item.map(title).unwrap_or_else(|| short(&key)),
                "type": item.map(|item| item.kind.as_str()).unwrap_or(output.kind.as_str()),
                "label": label(item.map(|item| item.kind.as_str()).unwrap_or(output.kind.as_str())),
                "thumb": item.map(Item::large).unwrap_or_default(),
                "favourite": item.is_some_and(|item| item.favourite != 0),
                "size": item.filter(|item| item.width > 0).map(|item| format!("{}×{}", item.width, item.height)).unwrap_or_default(),
                "output": output.name,
            })
        });
        let real: Vec<&Output> = self.outputs.iter().filter(|output| output.real()).collect();
        let outputs: Vec<Value> = real
            .iter()
            .map(|output| {
                let key = output.key(&self.library);
                let item = self.item(&key);
                json!({
                    "name": output.name,
                    "key": key,
                    "title": item.map(title).unwrap_or_else(|| short(&key)),
                    "thumb": item.map(Item::small).unwrap_or_default(),
                    "paused": output.paused || output.manual_paused,
                    "mute": output.mute,
                    "volume": output.volume,
                })
            })
            .collect();
        let animated = real.iter().any(|output| output.kind != "static" && !output.kind.is_empty());
        let library: Vec<Value> =
            self.library.iter().filter(|item| self.listed(item)).map(Item::json).collect();
        let count = |kind: &str| self.library.iter().filter(|item| self.listed(item) && item.kind == kind).count();
        json!({
            "available": self.available,
            "problem": self.problem,
            "current": current,
            "outputs": outputs,
            "same": real.windows(2).all(|pair| pair[0].key(&self.library) == pair[1].key(&self.library)),
            "animated": animated,
            "paused": !real.is_empty() && real.iter().all(|output| output.manual_paused),
            "muted": real.iter().all(|output| output.mute),
            "library": library,
            "recent": self.recent,
            "blur": self.settings.mature == "blur",
            "counts": {
                "all": self.library.iter().filter(|item| self.listed(item)).count(),
                "we": count("we"),
                "video": count("video"),
                "static": count("static"),
                "favourites": self.library.iter().filter(|item| self.listed(item) && item.favourite != 0).count(),
            },
        })
    }

    /// Runs an action. Says whether the state may have changed.
    async fn command(&mut self, ctx: &ModuleCtx, command: ModuleCommand) -> bool {
        let output: Option<String> = command.args.str("output").map(str::to_owned);
        let with_output = |mut args: Vec<String>| {
            if let Some(output) = &output {
                args.extend(["-o".to_owned(), output.clone()]);
            }
            args
        };
        let action = command.action.clone();
        let args: Vec<String> = match action.as_str() {
            "status" => {
                command.answer(Ok(self.status()));
                return false;
            }
            "search" => {
                let query = command.args.str("query").unwrap_or("").to_owned();
                command.answer(Ok(self.search(&query)));
                return false;
            }
            "picker" => {
                let toggled = self.helm(&["ui", "toggle"]).await;
                if toggled.is_err() {
                    let started = std::process::Command::new("setsid")
                        .args(["-f", &self.settings.picker])
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status();
                    if let Err(error) = started {
                        command.reply(Err(format!("{}: {error}", self.settings.picker)));
                        return false;
                    }
                }
                command.reply(Ok(()));
                return false;
            }
            "refresh" => {
                self.refresh(ctx, true).await;
                command.reply(Ok(()));
                return false;
            }
            "apply" | "pick" => {
                let key = command.args.str("key").or(command.args.str("id")).unwrap_or("").to_owned();
                with_output(vec!["apply".into(), key])
            }
            "random" => {
                let mut args = vec!["random".to_owned()];
                if let Some(kind) = command.args.str("kind").filter(|kind| *kind != "any") {
                    args.extend(["--type".to_owned(), kind.to_owned()]);
                }
                if command.args.bool("favourites") == Some(true) {
                    args.push("--favourites".into());
                }
                with_output(args)
            }
            "back" | "forward" | "next" | "prev" | "mute" | "unmute" => {
                with_output(vec![action.clone()])
            }
            "pause" | "resume" => vec![action.clone()],
            "toggle" => {
                let paused = self.main_output(ctx).is_some_and(|output| output.manual_paused);
                vec![if paused { "resume" } else { "pause" }.into()]
            }
            "toggle-mute" => {
                let main = self.main_output(ctx).cloned();
                let muted = match &output {
                    Some(name) => self.outputs.iter().find(|o| &o.name == name).is_some_and(|o| o.mute),
                    None => main.is_some_and(|output| output.mute),
                };
                with_output(vec![if muted { "unmute" } else { "mute" }.into()])
            }
            "volume" => {
                let level = command.args.int("level").unwrap_or(100).clamp(0, 100);
                with_output(vec!["volume".into(), level.to_string()])
            }
            "favourite" => {
                let key = match command.args.str("key") {
                    Some(key) => key.to_owned(),
                    None => match self.main_output(ctx) {
                        Some(output) => output.key(&self.library),
                        None => {
                            command.reply(Err("no wallpaper shows".into()));
                            return false;
                        }
                    },
                };
                let on = self.item(&key).is_none_or(|item| item.favourite == 0);
                let mut args = vec!["favourite".to_owned(), key];
                if !on {
                    args.push("--off".into());
                }
                let refs: Vec<&str> = args.iter().map(String::as_str).collect();
                let result = self.helm(&refs).await;
                // The library holds favourites: read it again.
                self.refresh(ctx, true).await;
                command.reply(result.map(|_| ()));
                return false;
            }
            other => {
                command.reply(Err(format!("no action {other}")));
                return false;
            }
        };
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let result = self.helm(&refs).await;
        command.reply(result.map(|_| ()));
        true
    }

    fn status(&self) -> String {
        if !self.available {
            return format!("unavailable: {}", self.problem);
        }
        self.outputs
            .iter()
            .filter(|output| output.real())
            .map(|output| {
                let key = output.key(&self.library);
                let name = self.item(&key).map(title).unwrap_or_else(|| short(&key));
                let mut flags = Vec::new();
                if output.manual_paused || output.paused {
                    flags.push("paused".to_owned());
                }
                if output.mute {
                    flags.push("muted".to_owned());
                } else if output.kind != "static" {
                    flags.push(format!("volume {}", output.volume));
                }
                let flags = if flags.is_empty() { String::new() } else { format!(" ({})", flags.join(", ")) };
                format!("{}: {name} [{key}]{flags}", output.name)
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The launcher's results: every word in the name, or with nothing typed,
    /// the recent ones then the favourites.
    fn search(&self, query: &str) -> String {
        let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
        let visible = self.library.iter().filter(|item| self.listed(item));
        let found: Vec<&Item> = if words.is_empty() {
            let mut seen = HashSet::new();
            self.recent
                .iter()
                .filter_map(|key| self.item(key))
                .filter(|item| self.listed(item))
                .chain(visible.filter(|item| item.favourite != 0))
                .filter(|item| seen.insert(item.key.clone()))
                .collect()
        } else {
            let mut found: Vec<&Item> = visible
                .filter(|item| {
                    let haystack = format!("{} {} {}", title(item), item.key, label(&item.kind)).to_lowercase();
                    words.iter().all(|word| haystack.contains(word))
                })
                .collect();
            // Favourites first, then by name.
            found.sort_by_key(|item| (item.favourite == 0, title(item).to_lowercase()));
            found
        };
        found
            .into_iter()
            .take(RESULTS)
            .map(|item| {
                let mut subtitle = label(&item.kind).to_owned();
                if item.favourite != 0 {
                    subtitle.push_str(" · Favourite");
                }
                if self.shown.iter().any(|(_, key)| *key == item.key) {
                    subtitle.push_str(" · Showing");
                }
                json!({
                    "title": title(item),
                    "subtitle": subtitle,
                    "icon": if item.mature && self.settings.mature != "show" {
                        "preferences-desktop-wallpaper".to_owned()
                    } else {
                        item.small()
                    },
                    "id": item.key,
                })
                .to_string()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

async fn helm(program: &str, args: &[&str]) -> Result<String, String> {
    let output = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output();
    let output = tokio::time::timeout(Duration::from_secs(20), output)
        .await
        .map_err(|_| format!("{program} {} took too long", args.join(" ")))?
        .map_err(|error| format!("{program}: {error}"))?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
    }
    let said = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    Err(match output.status.code() {
        Some(3) => "skwd-walld isn't running".into(),
        Some(2) => format!("not found: {}", args.get(1).copied().unwrap_or_default()),
        _ if !said.is_empty() => said,
        code => format!("{program} {} failed ({code:?})", args.join(" ")),
    })
}

fn parse_library(text: &str) -> Result<Vec<Item>, String> {
    #[derive(Deserialize)]
    struct List {
        wallpapers: Vec<Item>,
    }
    serde_json::from_str::<List>(text)
        .map(|list| list.wallpapers)
        .map_err(|error| format!("skwd-helm list: {error}"))
}

/// The wallpapers applied lately, newest first, from every screen's history.
fn parse_history(text: &str) -> Vec<String> {
    let Ok(history) = serde_json::from_str::<Value>(text) else { return Vec::new() };
    let mut keys: Vec<String> = Vec::new();
    let Some(outputs) = history.get("outputs").and_then(Value::as_object) else { return keys };
    for (name, output) in outputs {
        if VIRTUAL.contains(&name.as_str()) {
            continue;
        }
        let entries = output.get("entries").and_then(Value::as_array).cloned().unwrap_or_default();
        let pos = output.get("pos").and_then(Value::as_u64).unwrap_or(entries.len() as u64) as usize;
        for entry in entries.iter().take(pos + 1).rev() {
            let we = entry.get("we_id").and_then(Value::as_str).unwrap_or("");
            let key = if we.is_empty() {
                let path = entry.get("path").and_then(Value::as_str).unwrap_or("");
                let ty = entry.get("ty").and_then(Value::as_str).unwrap_or("static");
                let name = path.rsplit('/').next().unwrap_or(path);
                format!("{ty}:{name}")
            } else {
                format!("we:{we}")
            };
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
    }
    keys
}

/// A name to show: Workshop titles can be long and shouty.
fn title(item: &Item) -> String {
    let name = item.name.trim();
    if name.is_empty() { short(&item.key) } else { name.to_owned() }
}

fn short(key: &str) -> String {
    key.split_once(':').map_or(key, |(_, rest)| rest).rsplit('/').next().unwrap_or(key).to_owned()
}

fn label(kind: &str) -> &'static str {
    match kind {
        "we" => "Scene",
        "video" => "Video",
        "static" => "Image",
        _ => "Wallpaper",
    }
}

fn expand(path: &str) -> PathBuf {
    match path.strip_prefix("~/") {
        Some(rest) => std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default().join(rest),
        None => PathBuf::from(path),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_lists_newest_first_without_repeats() {
        let text = r#"{"outputs":{"DP-2":{"entries":[{"we_id":"1","path":"","ty":"we"},{"we_id":"2","path":"","ty":"we"},{"we_id":"","path":"/p/cat.png","ty":"static"}],"pos":2},"MOCHI-SHARE":{"entries":[{"we_id":"9"}],"pos":0}}}"#;
        assert_eq!(parse_history(text), vec!["static:cat.png", "we:2", "we:1"]);
    }

    #[test]
    fn short_names_drop_the_kind_and_folders() {
        assert_eq!(short("we:2964987686"), "2964987686");
        assert_eq!(short("static:cat.png"), "cat.png");
    }
}

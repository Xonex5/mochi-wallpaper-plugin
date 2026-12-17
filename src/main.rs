//! Skwd wallpaper in Mochi: what each screen shows, the library to pick from,
//! and the controls, from skwd-walld through `skwd-helm`.
//!
//! The backend keeps `skwd-helm watch` running and refreshes its state when
//! skwd-walld says something changed, so the card, the page and the
//! launcher follow wallpapers applied from anywhere: the picker, a playlist,
//! a schedule or `mochi ipc skwd`.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use mochi_sdk::{ActivitySpec, ModuleCommand, ModuleCtx, ModuleEvent, Value, json};
use serde::Deserialize;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;
use tokio::time::Instant;

/// How long skwd-walld goes quiet before a refresh, so a burst of events
/// (an apply sends several) costs one.
const SETTLE: Duration = Duration::from_millis(250);
/// The longest a refresh waits for the events to stop, from the first one:
/// a scan sends `thumbnail_updated` for minutes, and the library refresh
/// is the costly one.
const SETTLE_MAX: Duration = Duration::from_secs(1);
const SETTLE_MAX_LIBRARY: Duration = Duration::from_secs(2);
/// A refresh every so often, in case an event was missed.
const POLL: Duration = Duration::from_secs(60);
/// Before `skwd-helm watch` runs again after it stopped. Each time it
/// stops soon after starting, the wait doubles, up to `RETRY_MAX`.
const RETRY: Duration = Duration::from_secs(3);
const RETRY_MAX: Duration = Duration::from_secs(60);
/// A watch that ran this long counts as having reached skwd-walld: the
/// next wait goes back to `RETRY`.
const STEADY: Duration = Duration::from_secs(60);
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

}

/// Whether the Workshop rates the wallpaper in folder `path` Mature or
/// Questionable, from its project.json. Reads the disk.
fn mature(path: &str) -> bool {
    #[derive(Deserialize)]
    struct Project {
        #[serde(default)]
        contentrating: String,
    }
    let project = std::path::Path::new(path).join("project.json");
    std::fs::read(project)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Project>(&bytes).ok())
        .is_some_and(|project| matches!(project.contentrating.as_str(), "Mature" | "Questionable"))
}

/// A refresh waiting for skwd-walld's events to stop: due `SETTLE` after the
/// last one, and at most `SETTLE_MAX` after the first.
#[derive(Default)]
struct Pending {
    /// The first and the last event since the last refresh.
    events: Option<(Instant, Instant)>,
    /// Whether the library needs reading again too.
    library: bool,
}

impl Pending {
    fn poke(&mut self, now: Instant, library: bool) {
        let (first, _) = self.events.unwrap_or((now, now));
        self.events = Some((first, now));
        self.library |= library;
    }

    fn due(&self) -> Option<Instant> {
        let max = if self.library { SETTLE_MAX_LIBRARY } else { SETTLE_MAX };
        self.events.map(|(first, last)| (last + SETTLE).min(first + max))
    }

    /// Empties it; says whether the library needs reading.
    fn take(&mut self) -> bool {
        std::mem::take(self).library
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

    /// What skwd says it shows, whatever the library calls it: the Workshop
    /// id or the file.
    fn source(&self) -> String {
        if self.we_id.is_empty() { self.path.clone() } else { format!("we:{}", self.we_id) }
    }
}

/// What a screen showed at a refresh.
#[derive(Clone, Debug, PartialEq)]
struct Showing {
    output: String,
    /// [`Output::source`], to notice a new wallpaper.
    source: String,
    /// Its library key, to name it.
    key: String,
}

/// The screens that show something else than at the last refresh. A screen
/// that wasn't there then, just plugged in, doesn't count.
fn newly_shown<'a>(before: &[Showing], now: &'a [Showing]) -> Vec<&'a Showing> {
    now.iter()
        .filter(|showing| {
            before
                .iter()
                .any(|was| was.output == showing.output && was.source != showing.source)
        })
        .collect()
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
    shown: Vec<Showing>,
    loaded: bool,
    /// `skwd-helm list --json` as last read, to skip the work when it's the
    /// same.
    list_text: String,
    /// Each wallpaper folder's rating, read once: project.json doesn't
    /// change once downloaded.
    ratings: HashMap<String, bool>,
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
    let mut pending = Pending::default();
    // The card speaks for the focused screen: follow the focus.
    let mut compositor = ctx.compositor_changes();
    let mut focused = ctx.compositor().focused_output;
    loop {
        let due = pending.due();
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
                        pending.poke(Instant::now(), false);
                    }
                }
                Some(_) => {}
            },
            // Disabled once the watcher is gone, instead of returning None
            // in a loop.
            Some(change) = changes.recv() => match change {
                Change::Library => pending.poke(Instant::now(), true),
                Change::Outputs => pending.poke(Instant::now(), false),
                // Sent at each failed try while skwd-walld is down: only the
                // first one is news.
                Change::Gone if wall.available => {
                    wall.available = false;
                    wall.problem = "skwd-walld isn't running".into();
                    wall.publish(&ctx);
                }
                Change::Gone => {}
                Change::Back => pending.poke(Instant::now(), true),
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
                let library = pending.take();
                wall.refresh(&ctx, library).await;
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
    let mut wait = RETRY;
    loop {
        let started = Instant::now();
        let mut command = Command::new(&helm);
        command
            .arg("watch")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        die_with_parent(&mut command);
        let child = command.spawn();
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
        tokio::time::sleep(backoff(&mut wait, started.elapsed())).await;
    }
}

/// Has the child get SIGTERM when this process dies, even killed, when
/// `kill_on_drop` can't run: mochid sends its backends SIGTERM when it
/// dies, and SIGKILL to one that doesn't stop. The signal comes when the
/// thread that spawned the child ends, here the runtime's only thread.
fn die_with_parent(command: &mut Command) {
    // SAFETY: the closure runs in the forked child before exec, where only
    // async-signal-safe calls are allowed: prctl and getppid are. It reads
    // `parent`, a plain integer copied in.
    let parent = std::process::id();
    unsafe {
        command.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            // The parent died before prctl: nobody will send the signal.
            if libc::getppid() as u32 != parent {
                // No allocation here: other threads may hold malloc's lock.
                return Err(std::io::Error::from_raw_os_error(libc::ESRCH));
            }
            Ok(())
        });
    }
}

/// How long to wait before the next try, after one that ran for `ran`.
/// `next` holds the wait for a quick failure, and doubles with each.
fn backoff(next: &mut Duration, ran: Duration) -> Duration {
    if ran >= STEADY {
        *next = RETRY;
    }
    let wait = *next;
    *next = (wait * 2).min(RETRY_MAX);
    wait
}

impl Wall {
    async fn helm(&self, args: &[&str]) -> Result<String, String> {
        helm(&self.settings.helm, args).await
    }

    async fn refresh(&mut self, ctx: &ModuleCtx, library: bool) {
        if library || !self.loaded {
            let listed = match self.helm(&["list", "--json"]).await {
                Ok(text) => text,
                Err(error) => return self.fail(ctx, error),
            };
            // A new thumbnail often leaves the list as it was.
            if !self.loaded || listed != self.list_text {
                match parse_library(&listed) {
                    Ok(items) => {
                        self.library = self.rated(items).await;
                        self.list_text = listed;
                        self.loaded = true;
                    }
                    Err(error) => return self.fail(ctx, error),
                }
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

        let shown: Vec<Showing> = self
            .outputs
            .iter()
            .filter(|output| output.real())
            .map(|output| Showing {
                output: output.name.clone(),
                source: output.source(),
                key: output.key(&self.library),
            })
            .collect();
        let before = std::mem::replace(&mut self.shown, shown.clone());
        let changed = newly_shown(&before, &shown);
        if !changed.is_empty() {
            self.changed(ctx, &changed);
        }
        self.publish(ctx);
    }

    /// Marks the mature wallpapers, reading the ratings not known yet on a
    /// blocking thread.
    async fn rated(&mut self, mut items: Vec<Item>) -> Vec<Item> {
        let unknown: Vec<String> = items
            .iter()
            .filter(|item| !self.ratings.contains_key(&item.path))
            .map(|item| item.path.clone())
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        if !unknown.is_empty() {
            let read = tokio::task::spawn_blocking(move || {
                unknown.into_iter().map(|path| (mature(&path), path)).collect::<Vec<_>>()
            })
            .await
            .unwrap_or_default();
            for (mature, path) in read {
                self.ratings.insert(path, mature);
            }
        }
        // Forget the wallpapers that left the library.
        let paths: HashSet<&str> = items.iter().map(|item| item.path.as_str()).collect();
        self.ratings.retain(|path, _| paths.contains(path.as_str()));
        for item in &mut items {
            item.mature = self.ratings.get(&item.path).copied().unwrap_or(false);
        }
        items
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
    fn changed(&self, ctx: &ModuleCtx, changed: &[&Showing]) {
        // The focused screen's wallpaper, when it got a new one, else the
        // first screen's in skwd's order.
        let focused = ctx.compositor().focused_output;
        let Some(lead) = changed
            .iter()
            .find(|showing| Some(&showing.output) == focused.as_ref())
            .or_else(|| changed.first())
        else {
            return;
        };
        let key = lead.key.as_str();
        let keys: HashSet<&str> = changed.iter().map(|showing| showing.key.as_str()).collect();
        let item = self.item(key);
        let screens: Vec<&str> = changed.iter().map(|showing| showing.output.as_str()).collect();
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
                // Read everything again, ratings too.
                self.ratings.clear();
                self.list_text.clear();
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
                if self.shown.iter().any(|showing| showing.key == item.key) {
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
    fn a_burst_of_events_refreshes_once_after_it_stops() {
        let start = Instant::now();
        let ms = Duration::from_millis;
        let mut pending = Pending::default();
        assert_eq!(pending.due(), None);
        pending.poke(start, false);
        assert_eq!(pending.due(), Some(start + SETTLE));
        // Each event pushes it back.
        pending.poke(start + ms(200), false);
        assert_eq!(pending.due(), Some(start + ms(200) + SETTLE));
        // Up to SETTLE_MAX after the first.
        pending.poke(start + ms(900), false);
        assert_eq!(pending.due(), Some(start + SETTLE_MAX));
        // The library waits longer.
        pending.poke(start + ms(900), true);
        assert_eq!(pending.due(), Some(start + ms(900) + SETTLE));
        pending.poke(start + ms(1900), true);
        assert_eq!(pending.due(), Some(start + SETTLE_MAX_LIBRARY));
        assert!(pending.take());
        assert_eq!(pending.due(), None);
        assert!(!pending.take());
    }

    #[test]
    fn the_watch_waits_longer_after_each_quick_failure() {
        let quick = Duration::from_millis(10);
        let mut next = RETRY;
        let waits: Vec<u64> = (0..7).map(|_| backoff(&mut next, quick).as_secs()).collect();
        assert_eq!(waits, [3, 6, 12, 24, 48, 60, 60]);
        // A watch that ran a while starts over.
        assert_eq!(backoff(&mut next, STEADY), RETRY);
        assert_eq!(backoff(&mut next, quick).as_secs(), 6);
    }

    #[test]
    fn only_a_new_wallpaper_on_a_known_screen_is_news() {
        let showing = |output: &str, source: &str, key: &str| Showing {
            output: output.into(),
            source: source.into(),
            key: key.into(),
        };
        let before = [showing("DP-2", "we:1", "we:1"), showing("HDMI-A-1", "/p/cat.png", "/p/cat.png")];
        // The library now names the file, and a screen was plugged in.
        let now = [
            showing("DP-2", "we:1", "we:1"),
            showing("HDMI-A-1", "/p/cat.png", "static:cat.png"),
            showing("DP-3", "we:2", "we:2"),
        ];
        assert!(newly_shown(&before, &now).is_empty());
        assert!(newly_shown(&[], &now).is_empty());
        let now = [showing("DP-2", "we:2", "we:2"), showing("HDMI-A-1", "/p/cat.png", "static:cat.png")];
        assert_eq!(newly_shown(&before, &now), [&now[0]]);
    }

    #[test]
    fn the_watch_dies_with_the_thread_that_started_it() {
        let pid = std::thread::spawn(|| {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            runtime.block_on(async {
                let mut command = Command::new("sleep");
                command.arg("30");
                die_with_parent(&mut command);
                let child = command.spawn().unwrap();
                let pid = child.id().unwrap();
                // No kill_on_drop: only the signal can end it.
                std::mem::forget(child);
                pid
            })
        })
        .join()
        .unwrap();
        let state = || {
            std::fs::read_to_string(format!("/proc/{pid}/stat"))
                .ok()
                .and_then(|stat| stat.rsplit_once(") ").map(|(_, rest)| rest.chars().next().unwrap_or('?')))
        };
        for _ in 0..100 {
            if matches!(state(), None | Some('Z')) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        unsafe { libc::kill(pid as i32, libc::SIGKILL) };
        panic!("sleep {pid} outlived the thread that started it");
    }

    #[test]
    fn short_names_drop_the_kind_and_folders() {
        assert_eq!(short("we:2964987686"), "2964987686");
        assert_eq!(short("static:cat.png"), "cat.png");
    }
}

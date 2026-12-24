//! Tells the player on Discord what the macro does, through a webhook. Everything is sent
//! from its own thread, so a slow connection never holds up the macro.

use crate::banner::with_commas;
use crate::bot::{Event, Level, Stats, Stock, Task};
use crate::config::{Alert, DiscordConfig, PING_EVERYONE_LEAST, PING_ME_LEAST};
use crate::watch::Picture;
use crate::web;
use crate::window::GameWindow;
use anyhow::{Context, Result, anyhow};
use image::codecs::jpeg::JpegEncoder;
use image::{ImageFormat, imageops::FilterType};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, LazyLock};
use std::thread::{self, JoinHandle, sleep};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use ureq::Agent;
use ureq::http::{Request, Response};

// The colors of the app. Lavender is for everything that the macro got or is busy with. The
// status is white while it waits and gray once it stopped, like the app's icon.
const LAVENDER: u32 = 0xBCBBFF;
const WHITE: u32 = 0xF2F2F2;
const GRAY: u32 = 0x969696;
/// Problems
const CORAL: u32 = 0xFF9A8A;

/// The app's icon. Discord cannot show .ico files.
static ICON: LazyLock<Vec<u8>> = LazyLock::new(|| {
    let ico = include_bytes!("../app/icons/icon.ico");
    let mut png = Cursor::new(Vec::new());
    image::load_from_memory_with_format(ico, ImageFormat::Ico)
        .and_then(|icon| {
            let small = icon.resize(128, 128, FilterType::Lanczos3);
            small.write_to(&mut png, ImageFormat::Png)
        })
        .expect("the icon is part of the app and always the same");
    png.into_inner()
});

/// Discord allows about 30 messages a minute, and every new one also marks the channel as
/// unread. So a new status waits for this long after the last one.
const STATUS_EVERY: Duration = Duration::from_secs(60);
/// The same if only the money and gems changed.
const AMOUNTS_EVERY: Duration = Duration::from_secs(300);
/// The same for crates and upgrades. Several bought at once then share one message.
const BOUGHT_EVERY: Duration = Duration::from_secs(10);
/// How many of the latest purchases a message lists.
const LISTED: usize = 10;
/// The same problem is not reported again for this long.
const PROBLEM_AGAIN: Duration = Duration::from_secs(600);
const TRIES: u32 = 5;
/// Discord tells how long to wait. Longer than this is not worth it.
const LONGEST_WAIT: Duration = Duration::from_secs(60);

/// The link without spaces around it, if it is a Discord webhook. Same rule as in main.js.
pub fn webhook_url(text: &str) -> Option<&str> {
    let url = text.trim();
    let (host, path) = url.strip_prefix("https://")?.split_once('/')?;
    let host = host
        .strip_prefix("ptb.")
        .or(host.strip_prefix("canary."))
        .unwrap_or(host);
    let mut parts = path.strip_prefix("api/")?.split('/').peekable();
    let is_number = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    parts.next_if(|part| part.strip_prefix('v').is_some_and(is_number));
    let known =
        matches!(host, "discord.com" | "discordapp.com") && parts.next() == Some("webhooks");
    let id = parts.next().is_some_and(is_number);
    let token = parts.next().is_some_and(|token| {
        let allowed = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'_';
        !token.is_empty() && token.bytes().all(allowed)
    });
    (known && id && token && parts.next().is_none()).then_some(url)
}

/// Discord's ids are 17 to 20 digits long.
pub fn is_user_id(text: &str) -> bool {
    (17..=20).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit())
}

/// One message with a colored box, and what it may ping.
#[derive(Debug, Clone, Default, PartialEq)]
struct Message {
    title: String,
    text: String,
    color: u32,
    fields: Vec<(&'static str, String)>,
    picture: Option<Picture>,
    ping_user: Option<String>,
    ping_everyone: bool,
}

impl Message {
    fn new(color: u32, title: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            text: text.into(),
            color,
            ..Self::default()
        }
    }

    fn payload(&self) -> Value {
        let fields = self.fields.iter();
        let fields =
            fields.map(|(name, value)| json!({ "name": name, "value": value, "inline": true }));
        let mut embed = json!({
            "author": { "name": "Rust Mayhem", "icon_url": "attachment://icon.png" },
            "title": shorten(&self.title, 256),
            "description": shorten(&self.text, 4000),
            "color": self.color,
            "fields": fields.collect::<Vec<_>>(),
        });
        if self.picture.is_some() {
            embed["image"] = json!({ "url": "attachment://screenshot.jpg" });
        }
        let user = self.ping_user.as_ref().map(|id| format!("<@{id}>"));
        let everyone = self.ping_everyone.then(|| "@everyone".to_string());
        let pings: Vec<String> = user.into_iter().chain(everyone).collect();
        json!({
            // Discord only pings for mentions outside of the box.
            "content": pings.join(" "),
            "embeds": [embed],
            // Nothing else may ping, whatever a text from the game says.
            "allowed_mentions": {
                "parse": if self.ping_everyone { vec!["everyone"] } else { vec![] },
                "users": self.ping_user.iter().collect::<Vec<_>>(),
            },
        })
    }
}

fn shorten(text: &str, most: usize) -> String {
    text.chars().take(most).collect()
}

/// 9220000 -> "9.22M", like the game writes it.
fn short_number(value: f64) -> String {
    let units = [(1e12, "T"), (1e9, "B"), (1e6, "M"), (1e3, "K")];
    let (size, unit) = *units
        .iter()
        .find(|(size, _)| value >= *size)
        .unwrap_or(&(1.0, ""));
    format!("{}{unit}", (value / size * 100.0 + 1e-6).floor() / 100.0)
}

/// The crates from common to rare, with how to show them.
const CRATE_LABELS: [(&str, &str); 7] = [
    ("Common Crate", "🟤 Common"),
    ("Uncommon Crate", "🟢 Uncommon"),
    ("Rare Crate", "🔵 Rare"),
    ("Epic Crate", "🟣 Epic"),
    ("Legendary Crate", "🟡 Legendary"),
    ("Mythical Crate", "❤️ Mythic"),
    ("Pandora's Crate", "💚 Pandora's"),
];

/// "Rare Crate" -> "🔵 Rare". Crates that are new to me get a box.
fn crate_label(name: &str) -> String {
    let known = CRATE_LABELS.iter().find(|(known, _)| *known == name);
    known.map_or_else(|| format!("📦 {name}"), |(_, label)| label.to_string())
}

/// One line for each kind of crate that is for sale, from common to rare.
fn stock_list(stock: &Stock) -> String {
    let mut kinds: Vec<(&str, Option<f64>, u32)> = Vec::new();
    for item in &stock.crates {
        match kinds.iter_mut().find(|(name, ..)| *name == item.name) {
            Some((_, price, count)) => {
                *price = price.or(item.price);
                *count += 1;
            }
            None => kinds.push((&item.name, item.price, 1)),
        }
    }
    let rank = |name: &str| CRATE_LABELS.iter().position(|(known, _)| *known == name);
    kinds.sort_by_key(|(name, ..)| rank(name).unwrap_or(CRATE_LABELS.len()));
    let mut lines: Vec<String> = kinds
        .into_iter()
        .map(|(name, price, count)| {
            let count = if count > 1 {
                format!(" ×{count}")
            } else {
                String::new()
            };
            let price = price.map_or(String::new(), |p| format!(" ({} gems)", short_number(p)));
            format!("{}{count}{price}", crate_label(name))
        })
        .collect();
    if stock.incomplete {
        lines.push("Not every slot could be read, so there may be more.".into());
    } else if lines.is_empty() {
        lines.push("Nothing is for sale right now.".into());
    }
    lines.join("\n")
}

/// The player's id, if there is a real one.
fn user_id(config: &DiscordConfig) -> Option<String> {
    let id = Some(config.user_id.trim()).filter(|id| is_user_id(id));
    id.map(str::to_string)
}

impl Message {
    /// Adds what an alert has on top of a normal message.
    fn with_alert(self, config: &DiscordConfig, alert: Alert, picture: &Option<Picture>) -> Self {
        Self {
            picture: picture.clone(),
            ping_user: user_id(config).filter(|_| alert == Alert::Me),
            ping_everyone: alert == Alert::Everyone,
            ..self
        }
    }
}

/// The alert that the player set for exactly this crate or upgrade.
fn alert_of(event: &Event) -> Alert {
    match event {
        Event::CrateInStock { alert, .. }
        | Event::CrateBought { alert, .. }
        | Event::UpgradeBought { alert, .. } => *alert,
        _ => Alert::Off,
    }
}

/// What to send for an event, if the player wants to know about it.
fn message_for(config: &DiscordConfig, event: &Event) -> Option<Message> {
    match event {
        Event::Log {
            level: Level::Warning | Level::Error,
            text,
        } if config.problems => Some(Message::new(CORAL, "Something went wrong", text)),
        // An alert is sent even if the messages about everything else are switched off.
        Event::UpgradeBought {
            name,
            alert,
            picture,
        } if config.upgrades || *alert != Alert::Off => {
            let message = Message::new(LAVENDER, "Upgrade bought", name);
            Some(message.with_alert(config, *alert, picture))
        }
        Event::CrateBought {
            name,
            alert,
            picture,
        } if config.crates || *alert != Alert::Off => {
            let message = Message::new(LAVENDER, "Crate bought", crate_label(name));
            Some(message.with_alert(config, *alert, picture))
        }
        Event::CrateInStock {
            name,
            price,
            alert,
            picture,
        } if *alert != Alert::Off => {
            let price = price.map_or(String::new(), |p| format!(" for {} gems", short_number(p)));
            let text = format!("{}{price}", crate_label(name));
            let message = Message::new(LAVENDER, format!("{name} is in stock"), text);
            Some(message.with_alert(config, *alert, picture))
        }
        Event::Unboxed {
            crate_name,
            worker,
            picture,
        } if config.unboxings => {
            let mut message = match worker {
                Some(worker) => {
                    let mut text = format!("1 in {}", with_commas(worker.chance));
                    if let Some(tier) = &worker.tier {
                        text = format!("{tier}, {text}");
                    }
                    let text = format!("{text}\nFrom {crate_name}");
                    Message::new(LAVENDER, format!("Unboxed {}", worker.name), text)
                }
                None => {
                    let text = format!("From {crate_name}. The screen did not show which one.");
                    Message::new(LAVENDER, "Unboxed a worker", text)
                }
            };
            message.picture = picture.clone();
            Some(message)
        }
        Event::Cutscene {
            block,
            rarity,
            picture,
        } if config.cutscenes => {
            let title = match block {
                Some(block) => format!("{block} just spawned!"),
                None => "A cutscene played".into(),
            };
            let text = match rarity {
                Some(rarity) => format!("1 in {}", with_commas(*rarity)),
                None => "The rarity could not be read.".into(),
            };
            // The minimum holds even if someone changes config.json by hand.
            let reaches = |from: Option<u64>, least: u64| matches!((from, rarity), (Some(from), Some(r)) if *r >= from.max(least));
            Some(Message {
                picture: picture.clone(),
                ping_user: user_id(config).filter(|_| reaches(config.ping_me_from, PING_ME_LEAST)),
                ping_everyone: reaches(config.ping_everyone_from, PING_EVERYONE_LEAST),
                ..Message::new(LAVENDER, title, text)
            })
        }
        _ => None,
    }
}

/// Why something could not be sent.
#[derive(Debug)]
enum Failure {
    /// The webhook does not exist anymore, so nothing else will work either.
    WebhookGone,
    /// The message to delete is already gone.
    MessageGone,
    Other(anyhow::Error),
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Failure::WebhookGone => {
                f.write_str("Discord does not know this webhook, so the link is wrong or deleted")
            }
            Failure::MessageGone => f.write_str("the message was deleted"),
            Failure::Other(error) => write!(f, "{error:#}"),
        }
    }
}

/// What Discord says about a new message.
struct Sent {
    id: String,
    /// The ids of the users that it mentions. `None` if the answer does not have them.
    mentions: Option<Vec<String>>,
}

impl Sent {
    /// Whether Discord left out this user, for example because the id is not a real one.
    fn missed(&self, user: &str) -> bool {
        let mentions = self.mentions.as_ref();
        mentions.is_some_and(|ids| ids.iter().all(|id| id != user))
    }
}

struct Webhook {
    agent: Agent,
    url: String,
}

impl Webhook {
    fn new(url: &str) -> Self {
        let agent = Agent::config_builder()
            .tls_config(web::tls())
            .http_status_as_error(false)
            .max_redirects(0)
            .max_redirects_will_error(false)
            .timeout_global(Some(Duration::from_secs(30)))
            .build()
            .into();
        Self {
            agent,
            url: url.into(),
        }
    }

    fn post(&self, payload: &Value, picture: Option<&Picture>) -> Result<Sent, Failure> {
        let url = format!("{}?wait=true", self.url);
        let (kind, body) = form(payload, picture).map_err(Failure::Other)?;
        let answer = self.send("POST", &url, &kind, &body)?;
        let id_of = |value: &Value| value["id"].as_str().map(str::to_string);
        let mentions = answer["mentions"].as_array();
        Ok(Sent {
            id: id_of(&answer).ok_or_else(|| {
                Failure::Other(anyhow!("Discord did not say which message it sent"))
            })?,
            mentions: mentions.map(|users| users.iter().filter_map(id_of).collect()),
        })
    }

    fn delete(&self, id: &str) -> Result<(), Failure> {
        let url = format!("{}/messages/{id}", self.url);
        self.send("DELETE", &url, "", &[]).map(drop)
    }

    /// Tries again when Discord is busy or not reachable for a moment.
    fn send(&self, method: &str, url: &str, kind: &str, body: &[u8]) -> Result<Value, Failure> {
        let mut last = anyhow!("nothing was sent");
        for attempt in 0..TRIES {
            let mut wait = Duration::from_secs(1 << attempt);
            match self.send_once(method, url, kind, body) {
                Err(error) => last = error,
                Ok((status, _, answer)) if (200..300).contains(&status) => return Ok(answer),
                Ok((429, header_wait, answer)) => {
                    let seconds = answer["retry_after"]
                        .as_f64()
                        .or(header_wait)
                        .unwrap_or(1.0);
                    wait = Duration::try_from_secs_f64(seconds + 0.1).unwrap_or(LONGEST_WAIT);
                    last = anyhow!("Discord says that there are too many messages");
                    if wait > LONGEST_WAIT {
                        break;
                    }
                }
                Ok((500.., ..)) => last = anyhow!("Discord has a problem right now"),
                // 10008 means "Unknown Message".
                Ok((404, _, answer)) if answer["code"] == 10008 => {
                    return Err(Failure::MessageGone);
                }
                Ok((401 | 403 | 404, ..)) => return Err(Failure::WebhookGone),
                Ok((status, _, answer)) => {
                    let reason = answer["message"].as_str().unwrap_or("no reason given");
                    let error = anyhow!("Discord refused the message ({status}: {reason})");
                    return Err(Failure::Other(error));
                }
            }
            if attempt + 1 < TRIES {
                sleep(wait);
            }
        }
        Err(Failure::Other(last))
    }

    /// Returns the status, the seconds to wait if the header has them, and the answer.
    fn send_once(
        &self,
        method: &str,
        url: &str,
        kind: &str,
        body: &[u8],
    ) -> Result<(u16, Option<f64>, Value)> {
        let request = Request::builder().method(method).uri(url);
        let damaged = |_| anyhow!("the webhook link is damaged");
        let result = if body.is_empty() {
            self.agent.run(request.body(()).map_err(damaged)?)
        } else {
            let request = request.header("Content-Type", kind);
            self.agent.run(request.body(body).map_err(damaged)?)
        };
        let mut response: Response<ureq::Body> = result.map_err(|error| {
            // Whoever has the link can post, so it must never show up in a log.
            let text = error.to_string().replace(&self.url, "the webhook");
            anyhow!("Discord could not be reached: {text}")
        })?;
        let wait = response.headers().get("retry-after");
        let wait = wait.and_then(|v| v.to_str().ok()?.parse().ok());
        let text = response.body_mut().read_to_string().unwrap_or_default();
        let answer = serde_json::from_str(&text).unwrap_or(Value::Null);
        Ok((response.status().as_u16(), wait, answer))
    }
}

/// A form with the message, the icon and the picture. Returns its content type and body.
fn form(payload: &Value, picture: Option<&Picture>) -> Result<(String, Vec<u8>)> {
    // Random bytes of a picture will not contain this.
    const BOUNDARY: &str = "----mayhem-7c1f0b9e4d2a4c55b0a6e3f18d97";
    let mut body = Vec::new();
    let mut add = |disposition: &str, kind: &str, content: &[u8]| {
        let head = format!(
            "--{BOUNDARY}\r\n\
             Content-Disposition: form-data; {disposition}\r\n\
             Content-Type: {kind}\r\n\r\n"
        );
        body.extend(head.bytes());
        body.extend(content);
        body.extend(b"\r\n");
    };
    let message = payload.to_string();
    add(
        "name=\"payload_json\"",
        "application/json",
        message.as_bytes(),
    );
    add(
        "name=\"files[0]\"; filename=\"icon.png\"",
        "image/png",
        &ICON,
    );
    if let Some(picture) = picture {
        // A PNG of a whole game window can be too big for Discord.
        let mut jpeg = Vec::new();
        JpegEncoder::new_with_quality(&mut jpeg, 88)
            .encode_image(&*picture.0)
            .context("the screenshot could not be saved")?;
        let disposition = "name=\"files[1]\"; filename=\"screenshot.jpg\"";
        add(disposition, "image/jpeg", &jpeg);
    }
    body.extend(format!("--{BOUNDARY}--\r\n").bytes());
    Ok((format!("multipart/form-data; boundary={BOUNDARY}"), body))
}

/// Sends one message right now, to see whether the settings work. Returns how it went.
pub fn test(config: &DiscordConfig) -> Result<String> {
    let message = Message::new(LAVENDER, "Test message", "The connection works.");
    send_test(config, message)
}

/// Sends what is on screen in Roblox right now, in a message like the one for a cutscene.
pub fn test_screenshot(config: &DiscordConfig) -> Result<String> {
    let picture = Picture(Arc::new(GameWindow::find()?.capture()?.image));
    send_test(config, example(picture))
}

/// Looks like the message for a very rare block.
fn example(picture: Picture) -> Message {
    let event = Event::Cutscene {
        block: Some("Example Block".into()),
        rarity: Some(1_000_000_000),
        picture: Some(picture),
    };
    // The defaults ping nobody.
    message_for(&DiscordConfig::default(), &event).unwrap_or_default()
}

/// Really pings the player, whatever the rarities are set to, but never @everyone.
fn send_test(config: &DiscordConfig, message: Message) -> Result<String> {
    let url = webhook_url(&config.webhook).context("this is not a Discord webhook link")?;
    send_test_to(url, config, message)
}

fn send_test_to(url: &str, config: &DiscordConfig, mut message: Message) -> Result<String> {
    let user = Some(config.user_id.trim()).filter(|id| is_user_id(id));
    message.ping_user = user.map(str::to_string);
    message.ping_everyone = false;
    message.text += "\nThis is a test.";
    let sent = Webhook::new(url).post(&message.payload(), message.picture.as_ref());
    let sent = sent.map_err(|failure| anyhow!("{failure}"))?;
    Ok(match user {
        None => "Sent without a ping, because there is no user ID.",
        Some(id) if sent.missed(id) => {
            "Sent, but Discord did not ping you. Check that the user ID is yours."
        }
        Some(_) => "Sent, with a ping for you.",
    }
    .into())
}

enum Job {
    Event(Event),
    Finish(Option<String>),
}

/// The connection for one run of the macro.
pub struct Discord {
    jobs: Sender<Job>,
    worker: JoinHandle<()>,
}

impl Discord {
    /// `messages` is the file that remembers the three current messages between runs.
    /// `report` gets the problems with Discord itself. They cannot be sent, after all.
    pub fn start(
        config: &DiscordConfig,
        messages: &Path,
        report: impl Fn(String) + Send + 'static,
    ) -> Result<Option<Self>> {
        if !config.enabled {
            return Ok(None);
        }
        let url = webhook_url(&config.webhook).context("the webhook link is missing or wrong")?;
        Ok(Some(Self::start_at(url, config, messages, report)))
    }

    fn start_at(
        url: &str,
        config: &DiscordConfig,
        messages: &Path,
        report: impl Fn(String) + Send + 'static,
    ) -> Self {
        let (jobs, received) = channel();
        let current = Current::load(messages, url);
        let board = |id: &Option<String>| Board {
            id: id.clone(),
            ..Board::default()
        };
        let mut courier = Courier {
            config: config.clone(),
            webhook: Webhook::new(url),
            report: Box::new(report),
            dead: false,
            problems: HashMap::new(),
            stats: None,
            next_visit: None,
            boards: [
                board(&current.crates),
                board(&current.upgrades),
                board(&current.status),
            ],
            messages: messages.into(),
        };
        let worker = thread::spawn(move || courier.work(&received));
        Self { jobs, worker }
    }

    /// Queues an event. Returns at once.
    pub fn event(&self, event: &Event) {
        let useful = !matches!(
            event,
            Event::Pins(_)
                | Event::GoalsChanged(_)
                | Event::CrateSeen(_)
                | Event::Biome { .. }
                | Event::Log {
                    level: Level::Info | Level::Success,
                    ..
                }
        );
        if useful {
            let _ = self.jobs.send(Job::Event(event.clone()));
        }
    }

    /// Reports the end of the run, and waits until everything is sent.
    pub fn finish(self, error: Option<String>) {
        let _ = self.jobs.send(Job::Finish(error));
        let _ = self.worker.join();
    }
}

/// The ids of the three current messages, saved so that the next run can replace them.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Current {
    /// Only the number of the webhook. The rest of the link is secret.
    webhook: String,
    crates: Option<String>,
    upgrades: Option<String>,
    status: Option<String>,
}

impl Current {
    fn webhook_number(url: &str) -> &str {
        url.rsplit('/').nth(1).unwrap_or_default()
    }

    /// Empty if there are none, or if they were sent with another webhook.
    fn load(file: &Path, url: &str) -> Self {
        let text = std::fs::read_to_string(file).unwrap_or_default();
        let saved: Self = serde_json::from_str(&text).unwrap_or_default();
        if saved.webhook == Self::webhook_number(url) {
            saved
        } else {
            Self::default()
        }
    }
}

/// The three messages that are always there. Each is replaced by a new one when it changes.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Topic {
    Crates,
    Upgrades,
    Status,
}

const TOPICS: [Topic; 3] = [Topic::Crates, Topic::Upgrades, Topic::Status];

/// The current message about one topic.
#[derive(Default)]
struct Board {
    /// Possibly still from the last run.
    id: Option<String>,
    /// The part of the message that matters. Other changes are no reason for a new one.
    shown: Option<String>,
    sent: Option<Instant>,
    /// What was bought in this run, the latest first.
    bought: VecDeque<String>,
    /// Whether the next message may make a sound.
    loud: bool,
}

/// How the run ended.
struct End {
    error: Option<String>,
}

/// Lives on the thread that sends everything.
struct Courier {
    config: DiscordConfig,
    webhook: Webhook,
    report: Box<dyn Fn(String) + Send>,
    /// Set when the webhook is gone. Nothing is sent after that.
    dead: bool,
    /// When each problem was last reported.
    problems: HashMap<String, Instant>,
    stats: Option<Stats>,
    /// When the next crate visit is, in Unix time.
    next_visit: Option<u64>,
    /// In the order of `TOPICS`.
    boards: [Board; 3],
    messages: PathBuf,
}

impl Courier {
    fn work(&mut self, jobs: &Receiver<Job>) {
        if self.config.live_status {
            self.boards[Topic::Status as usize].loud = self.config.starts;
        } else if self.config.starts {
            self.send(&Message::new(WHITE, "Macro started", ""));
        }
        loop {
            match jobs.recv_timeout(Duration::from_secs(1)) {
                Ok(Job::Event(Event::Stats(stats))) => self.take_stats(stats),
                Ok(Job::Event(event)) => self.tell(&event),
                Ok(Job::Finish(error)) => return self.say_goodbye(error),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            for topic in TOPICS {
                self.refresh(topic, None);
            }
        }
    }

    fn tell(&mut self, event: &Event) {
        if let Event::Log { text, .. } = event {
            self.problems
                .retain(|_, time| time.elapsed() < PROBLEM_AGAIN);
            if self.problems.contains_key(text) {
                return;
            }
            self.problems.insert(text.clone(), Instant::now());
        }
        let bought = match event {
            Event::CrateBought { name, .. } => Some((Topic::Crates, name)),
            Event::UpgradeBought { name, .. } => Some((Topic::Upgrades, name)),
            _ => None,
        };
        let alert = alert_of(event) != Alert::Off;
        let listed = bought.filter(|_| self.config.live_status);
        if let Some((topic, name)) = listed {
            let name = match topic {
                Topic::Crates => crate_label(name),
                _ => name.clone(),
            };
            let board = &mut self.boards[topic as usize];
            board
                .bought
                .push_front(format!("{name} <t:{}:R>", unix_time()));
            board.bought.truncate(LISTED);
            // One sound is enough, and the alert already makes it.
            board.loud |= !alert;
        }
        if (listed.is_none() || alert)
            && let Some(message) = message_for(&self.config, event)
        {
            self.send(&message);
        }
    }

    fn send(&mut self, message: &Message) {
        if self.dead {
            return;
        }
        let sent = self
            .webhook
            .post(&message.payload(), message.picture.as_ref());
        match (sent, &message.ping_user) {
            (Err(failure), _) => self.failed(&failure),
            (Ok(sent), Some(id)) if sent.missed(id) => {
                (self.report)("Discord did not ping you. Is the user ID right?".into());
            }
            _ => {}
        }
    }

    fn failed(&mut self, failure: &Failure) {
        self.dead |= matches!(failure, Failure::WebhookGone);
        (self.report)(format!("Discord message not sent: {failure}"));
    }

    fn take_stats(&mut self, stats: Stats) {
        match stats.next_crate_visit {
            None => self.next_visit = None,
            // The visit is due or going on. The next one is only known after it.
            Some(seconds) if seconds < 1.0 => {}
            Some(seconds) => {
                let visit = unix_time() + seconds.round() as u64;
                // A bit different every time, which is no reason for a new message.
                if self.next_visit.is_none_or(|old| old.abs_diff(visit) > 5) {
                    self.next_visit = Some(visit);
                }
            }
        }
        self.stats = Some(stats);
    }

    /// Replaces the message about a topic, if there is something new and enough time passed.
    fn refresh(&mut self, topic: Topic, end: Option<&End>) {
        let wanted = match topic {
            Topic::Crates => self.config.crates,
            Topic::Upgrades => self.config.upgrades,
            Topic::Status => true,
        };
        // A run can end before there are any stats. Only the status can tell why.
        let ready = self.stats.is_some() || (topic == Topic::Status && end.is_some());
        if self.dead || !self.config.live_status || !wanted || !ready {
            return;
        }
        let stats = self.stats.clone().unwrap_or_default();
        let board = &self.boards[topic as usize];
        let (shown, message) = match topic {
            Topic::Status => status(&stats, end),
            Topic::Crates => {
                let visit = self.next_visit.filter(|_| end.is_none());
                crates(&stats, &board.bought, visit)
            }
            Topic::Upgrades => upgrades(&stats, &board.bought),
        };
        let changed = board.shown.as_ref() != Some(&shown);
        let waited = |time| board.sent.is_none_or(|sent| sent.elapsed() >= time);
        let due = match topic {
            _ if end.is_some() => changed,
            // One message for the whole visit, because the stock is only known at its end.
            Topic::Crates if stats.task == Task::Crates => false,
            Topic::Status => (changed && waited(STATUS_EVERY)) || waited(AMOUNTS_EVERY),
            _ => changed && waited(BOUGHT_EVERY),
        };
        if !due {
            return;
        }

        let mut payload = message.payload();
        if !board.loud {
            payload["flags"] = json!(4096); // Does not make a sound.
        }
        let result = self.webhook.post(&payload, None);
        let board = &mut self.boards[topic as usize];
        board.sent = Some(Instant::now());
        match result {
            Ok(Sent { id, .. }) => {
                board.shown = Some(shown);
                board.loud = false;
                // Only deleted now, so that there is always one.
                let old = board.id.replace(id);
                self.save_current();
                if let Some(old) = old {
                    self.delete(&old);
                }
            }
            Err(failure) => self.failed(&failure),
        }
    }

    fn delete(&mut self, id: &str) {
        match self.webhook.delete(id) {
            // The player may have deleted it already.
            Ok(()) | Err(Failure::MessageGone) => {}
            Err(failure) => {
                self.dead |= matches!(failure, Failure::WebhookGone);
                (self.report)(format!("Old Discord message not deleted: {failure}"));
            }
        }
    }

    fn save_current(&self) {
        let [crates, upgrades, status] = self.boards.each_ref().map(|board| board.id.clone());
        let current = Current {
            webhook: Current::webhook_number(&self.webhook.url).into(),
            crates,
            upgrades,
            status,
        };
        let saved = serde_json::to_string_pretty(&current)
            .map_err(anyhow::Error::from)
            .and_then(|text| Ok(std::fs::write(&self.messages, text)?));
        if let Err(error) = saved {
            let file = self.messages.display();
            (self.report)(format!("{file} could not be saved: {error}"));
        }
    }

    fn say_goodbye(&mut self, error: Option<String>) {
        let wanted = self.config.starts || (error.is_some() && self.config.problems);
        if self.config.live_status {
            self.boards[Topic::Status as usize].loud = wanted;
            let end = End { error };
            for topic in TOPICS {
                self.refresh(topic, Some(&end));
            }
        } else if wanted {
            let stats = self.stats.clone().unwrap_or_default();
            self.send(&status(&stats, Some(&End { error })).1);
        }
    }
}

fn unix_time() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.map_or(0, |time| time.as_secs())
}

fn bought_list(bought: &VecDeque<String>) -> String {
    if bought.is_empty() {
        return "Nothing yet".into();
    }
    Vec::from_iter(bought.iter().map(String::as_str)).join("\n")
}

/// The message about crates, and the part of it that matters. Discord counts the times in it
/// up or down by itself.
fn crates(stats: &Stats, bought: &VecDeque<String>, visit: Option<u64>) -> (String, Message) {
    let mut text = match &stats.stock {
        Some(stock) => format!(
            "**In stock**, checked <t:{}:R>\n{}",
            stock.checked,
            stock_list(stock)
        ),
        None => "The shop was not checked in this run yet.".into(),
    };
    if let Some(time) = visit {
        text += &format!("\n\nNext visit <t:{time}:R>");
    }
    let bought = bought_list(bought);
    let shown = format!("{text}\n{bought}");
    let mut message = Message::new(LAVENDER, "Crates", text);
    message.fields = vec![
        ("Bought in this run", stats.crates_bought.to_string()),
        ("Latest", bought),
    ];
    (shown, message)
}

/// The same for upgrades.
fn upgrades(stats: &Stats, bought: &VecDeque<String>) -> (String, Message) {
    let text = bought_list(bought);
    let mut message = Message::new(LAVENDER, "Upgrades", text.clone());
    message.fields = vec![("Bought in this run", stats.upgrades_bought.to_string())];
    (text, message)
}

/// The message about the run in general, and the part of it that matters.
fn status(stats: &Stats, end: Option<&End>) -> (String, Message) {
    let activity = match stats.activity.as_str() {
        "" => "Running",
        activity => activity,
    };
    let mut message = match end {
        None if stats.task == Task::Idle => Message::new(WHITE, "Running", activity),
        None => Message::new(LAVENDER, "Running", activity),
        Some(End { error: None }) => Message::new(GRAY, "Stopped", ""),
        Some(End { error: Some(error) }) => Message::new(CORAL, "Stopped by a problem", error),
    };
    let amount = |value: Option<f64>| value.map_or("Unknown".into(), short_number);
    // Discord puts three fields in a row. An invisible third one makes it two rows of two.
    let spacer = || ("\u{200b}", "\u{200b}".to_string());
    message.fields = vec![
        ("Money", amount(stats.money)),
        ("Gems", amount(stats.gems)),
        spacer(),
        ("Upgrades bought", stats.upgrades_bought.to_string()),
        ("Crates bought", stats.crates_bought.to_string()),
        spacer(),
    ];
    (format!("{}\n{}", message.title, message.text), message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::banner::Worker;
    use crate::bot::StockedCrate;
    use crate::config::{CRATES, ROBUX_CRATES};
    use image::RgbImage;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::Mutex;

    /// The head and the body of each request.
    type Requests = Vec<(String, Vec<u8>)>;

    /// Answers each request with the next of `answers`, and returns what was sent.
    fn fake_discord(answers: Vec<(u16, &'static str)>) -> (String, JoinHandle<Requests>) {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!(
            "http://{}/api/webhooks/1/secret",
            server.local_addr().unwrap()
        );
        let requests = thread::spawn(move || {
            let serve = |(status, answer): (u16, &str)| {
                let (mut stream, _) = server.accept().unwrap();
                let (mut data, mut part) = (Vec::new(), [0; 65536]);
                let (head, start) = loop {
                    let n = stream.read(&mut part).unwrap();
                    data.extend(&part[..n]);
                    if let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                        break (String::from_utf8(data[..end].to_vec()).unwrap(), end + 4);
                    }
                };
                let length = head.to_lowercase();
                let length = length.split("content-length: ").nth(1);
                let length = length.map_or("0", |rest| rest.lines().next().unwrap());
                let length: usize = length.parse().unwrap();
                while data.len() < start + length {
                    let n = stream.read(&mut part).unwrap();
                    data.extend(&part[..n]);
                }
                let size = answer.len();
                write!(stream, "HTTP/1.1 {status} X\r\nContent-Length: {size}\r\nConnection: close\r\n\r\n{answer}").unwrap();
                (head, data[start..].to_vec())
            };
            answers.into_iter().map(serve).collect()
        });
        (url, requests)
    }

    const SENT: (u16, &str) = (200, r#"{"id":"77"}"#);

    fn json_of(body: &[u8]) -> Value {
        // The message is the first part of the form.
        let start = body.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
        let mut values = serde_json::Deserializer::from_slice(&body[start..]).into_iter();
        values.next().unwrap().unwrap()
    }

    fn quiet() -> DiscordConfig {
        DiscordConfig {
            enabled: true,
            starts: false,
            live_status: false,
            ..DiscordConfig::default()
        }
    }

    fn cutscene(rarity: Option<u64>) -> Event {
        Event::Cutscene {
            block: Some("Voidrinyx".into()),
            rarity,
            picture: Some(Picture(Arc::new(RgbImage::new(64, 32)))),
        }
    }

    fn crate_bought(name: &str) -> Event {
        Event::CrateBought {
            name: name.into(),
            alert: Alert::Off,
            picture: None,
        }
    }

    fn in_stock(alert: Alert) -> Event {
        Event::CrateInStock {
            name: "Pandora's Crate".into(),
            price: Some(2_500_000.0),
            alert,
            picture: Some(Picture(Arc::new(RgbImage::new(64, 32)))),
        }
    }

    #[test]
    fn an_alert_pings_whom_it_should() {
        const ME: &str = "123456789012345678";
        let config = DiscordConfig {
            user_id: ME.into(),
            crates: false,
            ..quiet()
        };
        assert_eq!(message_for(&config, &in_stock(Alert::Off)), None);
        for (alert, content, parse) in [
            (Alert::Message, String::new(), json!([])),
            (Alert::Me, format!("<@{ME}>"), json!([])),
            (Alert::Everyone, "@everyone".into(), json!(["everyone"])),
        ] {
            let sent = message_for(&config, &in_stock(alert)).unwrap().payload();
            assert_eq!(sent["content"], content);
            assert_eq!(sent["allowed_mentions"]["parse"], parse);
            let embed = &sent["embeds"][0];
            assert_eq!(embed["title"], "Pandora's Crate is in stock");
            assert_eq!(embed["description"], "💚 Pandora's for 2.5M gems");
            assert_eq!(embed["image"]["url"], "attachment://screenshot.jpg");
        }
        // Without an id it is still sent.
        let sent = message_for(&quiet(), &in_stock(Alert::Me)).unwrap();
        assert_eq!(sent.payload()["content"], "");
    }

    #[test]
    fn sends_an_alert_next_to_the_current_messages() {
        let memory = Memory::new("alert");
        let (url, requests) = fake_discord(vec![SENT; 4]);
        let config = DiscordConfig {
            live_status: true,
            ..quiet()
        };
        let discord = Discord::start_at(&url, &config, &memory.0, |p| panic!("{p}"));
        discord.event(&Event::CrateBought {
            name: "Rare Crate".into(),
            alert: Alert::Message,
            picture: None,
        });
        discord.event(&Event::Stats(Stats::default()));
        // Gives the end of the run nothing new to say about crates and upgrades.
        discord.finish(None);
        let requests = requests.join().unwrap();
        let titles = requests_of(&requests);
        assert_eq!(titles, ["Crate bought", "Crates", "Upgrades", "Running"]);
        let list = json_of(&requests[1].1);
        assert!(list.to_string().contains("🔵 Rare <t:"), "{list}");
        assert_eq!(list["flags"], 4096, "the alert already made a sound");
    }

    #[test]
    fn knows_webhook_links() {
        for good in [
            "https://discord.com/api/webhooks/123/abc-D_9",
            " https://discordapp.com/api/webhooks/123/abc ",
            "https://ptb.discord.com/api/v10/webhooks/123/abc",
            "https://canary.discord.com/api/webhooks/123/abc",
        ] {
            assert_eq!(webhook_url(good), Some(good.trim()));
        }
        for bad in [
            "",
            "http://discord.com/api/webhooks/123/abc",
            "https://discord.com.evil.example/api/webhooks/123/abc",
            "https://evil.example/api/webhooks/123/abc",
            "https://discord.com@evil.example/api/webhooks/123/abc",
            "https://discord.com/api/webhooks/123",
            "https://discord.com/api/webhooks/123/",
            "https://discord.com/api/webhooks/12a/abc",
            "https://discord.com/api/webhooks/123/abc/slack",
            "https://discord.com/api/webhooks/123/abc?wait=true",
        ] {
            assert_eq!(webhook_url(bad), None, "{bad}");
        }
    }

    #[test]
    fn pings_from_the_chosen_rarity() {
        let config = DiscordConfig {
            user_id: "123456789012345678".into(),
            ping_me_from: Some(1_000_000),
            ping_everyone_from: Some(1_000_000_000),
            ..quiet()
        };
        let pings = |config: &DiscordConfig, rarity| {
            let payload = message_for(config, &cutscene(rarity)).unwrap().payload();
            (
                payload["content"].clone(),
                payload["allowed_mentions"].clone(),
            )
        };
        let me = json!(["123456789012345678"]);
        let none = (json!(""), json!({ "parse": [], "users": [] }));
        assert_eq!(pings(&config, Some(999_999)), none);
        assert_eq!(pings(&config, None), none);
        let only_me = (
            json!("<@123456789012345678>"),
            json!({ "parse": [], "users": me }),
        );
        assert_eq!(pings(&config, Some(1_000_000)), only_me);
        let both = (
            json!("<@123456789012345678> @everyone"),
            json!({ "parse": ["everyone"], "users": me }),
        );
        assert_eq!(pings(&config, Some(1_000_000_000)), both);
        // Nobody is pinged without the settings for it, or with a damaged id.
        assert_eq!(pings(&quiet(), Some(u64::MAX)), none);
        // Too low minimums are raised.
        let low = DiscordConfig {
            ping_me_from: Some(5),
            ping_everyone_from: Some(5),
            ..config.clone()
        };
        assert_eq!(pings(&low, Some(999_999)), none);
        assert_eq!(pings(&low, Some(99_999_999)), only_me);
        assert_eq!(pings(&low, Some(100_000_000)), both);
        let damaged = DiscordConfig {
            user_id: "123> @everyone".into(),
            ping_everyone_from: None,
            ..config
        };
        assert_eq!(pings(&damaged, Some(u64::MAX)), none);
    }

    #[test]
    fn sends_only_what_is_switched_on() {
        let bought = crate_bought("Rare Crate");
        assert!(message_for(&quiet(), &bought).is_some());
        let off = DiscordConfig {
            crates: false,
            ..quiet()
        };
        assert!(message_for(&off, &bought).is_none());
        let info = Event::Log {
            level: Level::Info,
            text: "Paused".into(),
        };
        assert!(message_for(&quiet(), &info).is_none());
    }

    #[test]
    fn sends_a_picture_after_waiting_for_the_rate_limit() {
        let (url, requests) = fake_discord(vec![(429, r#"{"retry_after":0.2}"#), SENT]);
        let discord = Discord::start_at(&url, &quiet(), Path::new("unused"), |problem| {
            panic!("{problem}")
        });
        discord.event(&Event::Unboxed {
            crate_name: "Rare Crate".into(),
            worker: Some(Worker {
                name: "Camper".into(),
                tier: Some("Rare".into()),
                chance: 6,
            }),
            picture: Some(Picture(Arc::new(RgbImage::new(64, 32)))),
        });
        discord.finish(None);
        let requests = requests.join().unwrap();
        assert_eq!(requests[0], requests[1], "the same message again");
        let (head, body) = &requests[1];
        assert!(
            head.starts_with("POST /api/webhooks/1/secret?wait=true "),
            "{head}"
        );
        let text = String::from_utf8_lossy(body);
        assert!(text.contains("name=\"payload_json\"") && text.contains("Unboxed Camper"));
        assert!(text.contains("Rare, 1 in 6") && text.contains("attachment://screenshot.jpg"));
        let start = body
            .windows(3)
            .position(|w| w == [0xFF, 0xD8, 0xFF])
            .unwrap();
        let picture = image::load_from_memory(&body[start..]).unwrap();
        assert_eq!((picture.width(), picture.height()), (64, 32));
    }

    fn stocked(name: &str, price: f64) -> StockedCrate {
        StockedCrate {
            name: name.into(),
            price: Some(price),
        }
    }

    #[test]
    fn lists_the_stock_from_common_to_rare() {
        let mut stock = Stock {
            crates: vec![
                stocked("Pandora's Crate", 2_500_000.0),
                stocked("Rare Crate", 2500.0),
                stocked("Brand New Crate", 1.0),
                stocked("Common Crate", 250.0),
                stocked("Rare Crate", 2500.0),
                StockedCrate {
                    name: "Mythical Crate".into(),
                    price: None,
                },
            ],
            incomplete: false,
            checked: 0,
        };
        let list = "🟤 Common (250 gems)\n🔵 Rare ×2 (2.5K gems)\n❤️ Mythic\n\
                    💚 Pandora's (2.5M gems)\n📦 Brand New Crate (1 gems)";
        assert_eq!(stock_list(&stock), list);
        stock.crates.clear();
        assert_eq!(stock_list(&stock), "Nothing is for sale right now.");
        stock.incomplete = true;
        assert!(stock_list(&stock).starts_with("Not every slot"));
    }

    #[test]
    fn every_known_crate_has_a_label() {
        for name in CRATES.iter().filter(|name| !ROBUX_CRATES.contains(name)) {
            assert!(!crate_label(name).starts_with('📦'), "{name}");
        }
    }

    #[test]
    fn sends_one_crate_message_for_a_whole_visit() {
        let memory = Memory::new("visit");
        // Any crate message during the visit would be one too many for this.
        let (url, requests) = fake_discord(vec![SENT, SENT, SENT, SENT, (204, "")]);
        let config = DiscordConfig {
            live_status: true,
            ..quiet()
        };
        let discord = Discord::start_at(&url, &config, &memory.0, |p| panic!("{p}"));
        let mut stats = Stats {
            task: Task::Crates,
            ..Stats::default()
        };
        discord.event(&Event::Stats(stats.clone()));
        for name in ["Rare Crate", "Epic Crate"] {
            discord.event(&crate_bought(name));
        }
        stats.task = Task::Idle;
        discord.event(&Event::Stats(stats));
        discord.finish(None);
        assert_eq!(
            requests_of(&requests.join().unwrap()),
            [
                "Upgrades",
                "Running",
                "Crates",
                "Stopped",
                "DELETE /messages/77"
            ]
        );
    }

    /// A file for the ids of the current messages that is gone after the test.
    struct Memory(PathBuf);

    impl Memory {
        fn new(name: &str) -> Self {
            let file = format!("rust-mayhem-{name}-{}.json", std::process::id());
            Self(std::env::temp_dir().join(file))
        }
    }

    impl Drop for Memory {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    fn requests_of(requests: &Requests) -> Vec<String> {
        let short = |head: &str| {
            head.split(" HTTP")
                .next()
                .unwrap()
                .replace("/api/webhooks/1/secret", "")
        };
        requests
            .iter()
            .map(|(head, body)| match head.starts_with("POST") {
                true => json_of(body)["embeds"][0]["title"]
                    .as_str()
                    .unwrap()
                    .to_string(),
                false => short(head),
            })
            .collect()
    }

    #[test]
    fn keeps_three_current_messages() {
        let memory = Memory::new("three");
        let config = DiscordConfig {
            live_status: true,
            ..quiet()
        };
        let sent = [r#"{"id":"1"}"#, r#"{"id":"2"}"#, r#"{"id":"3"}"#];
        let again = [r#"{"id":"4"}"#, r#"{"id":"5"}"#];
        let (url, requests) = fake_discord(vec![
            (200, sent[0]),
            (200, sent[1]),
            (200, sent[2]),
            (200, again[0]),
            (204, ""),
            (200, again[1]),
            // Already deleted by hand, which is fine.
            (404, r#"{"code":10008}"#),
        ]);
        let discord = Discord::start_at(&url, &config, &memory.0, |p| panic!("{p}"));
        let stats = Stats {
            activity: "Checking crates".into(),
            money: Some(9_220_000.0),
            next_crate_visit: Some(600.0),
            ..Stats::default()
        };
        discord.event(&Event::Stats(stats.clone()));
        discord.event(&crate_bought("Rare Crate"));
        // The countdown and the money alone are no reason for a new message.
        discord.event(&Event::Stats(Stats {
            money: Some(9_230_000.0),
            next_crate_visit: Some(599.0),
            crates_bought: 1,
            stock: Some(Stock {
                crates: vec![stocked("Epic Crate", 5000.0)],
                incomplete: false,
                checked: 1_800_000_000,
            }),
            ..stats
        }));
        discord.finish(None);
        let requests = requests.join().unwrap();
        assert_eq!(
            requests_of(&requests),
            [
                "Crates",
                "Upgrades",
                "Running",
                "Crates",
                "DELETE /messages/1",
                "Stopped",
                "DELETE /messages/3",
            ]
        );
        let embed = |i: usize| json_of(&requests[i].1)["embeds"][0].clone();
        assert_eq!(embed(2)["description"], "Checking crates");
        assert_eq!(embed(2)["fields"][0]["value"], "9.22M");
        let names = [0, 1, 2, 3, 4, 5].map(|i| embed(2)["fields"][i]["name"].clone());
        let rows = [
            ["Money", "Gems", "\u{200b}"],
            ["Upgrades bought", "Crates bought", "\u{200b}"],
        ];
        assert_eq!(names[..], rows.concat()[..]);
        assert!(
            embed(0)["description"]
                .as_str()
                .unwrap()
                .contains("Next visit <t:")
        );
        assert_eq!(
            embed(3)["description"],
            "**In stock**, checked <t:1800000000:R>\n🟣 Epic (5K gems)"
        );
        let bought = embed(3)["fields"][1]["value"].as_str().unwrap().to_string();
        assert!(bought.starts_with("🔵 Rare <t:"), "{bought}");
        let colors = [0, 1, 2, 5].map(|i| embed(i)["color"].clone());
        assert_eq!(colors, [LAVENDER, LAVENDER, WHITE, GRAY]);
        // Only the purchase makes a sound.
        assert_eq!(json_of(&requests[0].1)["flags"], 4096);
        assert_eq!(json_of(&requests[3].1)["flags"], Value::Null);

        // The next run replaces the messages of this one, but not those of another webhook.
        let ids = |crates: &str| Current {
            webhook: "1".into(),
            crates: Some(crates.into()),
            upgrades: Some("2".into()),
            status: Some("5".into()),
        };
        assert_eq!(Current::load(&memory.0, &url), ids("4"));
        let other = "https://discord.com/api/webhooks/9/secret";
        assert_eq!(Current::load(&memory.0, other), Current::default());
        assert!(
            !std::fs::read_to_string(&memory.0)
                .unwrap()
                .contains("secret")
        );

        let (url, requests) = fake_discord(vec![(200, r#"{"id":"6"}"#), (204, "")]);
        let discord = Discord::start_at(&url, &config, &memory.0, |p| panic!("{p}"));
        discord.finish(Some("Roblox is not running".into()));
        let requests = requests.join().unwrap();
        assert_eq!(
            requests_of(&requests),
            ["Stopped by a problem", "DELETE /messages/5"]
        );
        assert_eq!(
            json_of(&requests[0].1)["embeds"][0]["description"],
            "Roblox is not running"
        );
    }

    #[test]
    fn the_status_has_the_color_of_the_app_icon() {
        let color = |task: Task, end: Option<&End>| {
            let stats = Stats {
                task,
                ..Stats::default()
            };
            status(&stats, end).1.color
        };
        assert_eq!(color(Task::Idle, None), WHITE);
        assert_eq!(color(Task::Crates, None), LAVENDER);
        assert_eq!(color(Task::Upgrades, None), LAVENDER);
        let problem = End {
            error: Some("Roblox is not running".into()),
        };
        assert_eq!(color(Task::Crates, Some(&End { error: None })), GRAY);
        assert_eq!(color(Task::Idle, Some(&problem)), CORAL);
    }

    #[test]
    fn keeps_every_message_if_that_is_wanted() {
        let memory = Memory::new("every");
        let (url, requests) = fake_discord(vec![SENT; 4]);
        let config = DiscordConfig {
            starts: true,
            ..quiet()
        };
        let discord = Discord::start_at(&url, &config, &memory.0, |p| panic!("{p}"));
        discord.event(&Event::Stats(Stats::default()));
        for name in ["Rare Crate", "Epic Crate"] {
            discord.event(&crate_bought(name));
        }
        discord.finish(None);
        assert_eq!(
            requests_of(&requests.join().unwrap()),
            ["Macro started", "Crate bought", "Crate bought", "Stopped"]
        );
    }

    #[test]
    fn every_message_has_the_name_and_the_icon() {
        let payload = message_for(&quiet(), &cutscene(None)).unwrap().payload();
        let author = json!({ "name": "Rust Mayhem", "icon_url": "attachment://icon.png" });
        assert_eq!(payload["embeds"][0]["author"], author);
        let icon = image::load_from_memory(&ICON).unwrap();
        assert_eq!((icon.width(), icon.height()), (128, 128));
    }

    #[test]
    fn tests_ping_the_player_but_never_everyone() {
        const ME: &str = "123456789012345678";
        let me = DiscordConfig {
            user_id: ME.into(),
            // The test pings even if no cutscene would.
            ping_me_from: None,
            ping_everyone_from: Some(100_000_000),
            ..quiet()
        };
        let picture = Picture(Arc::new(RgbImage::new(64, 32)));
        for (config, answer, result) in [
            (
                &me,
                r#"{"id":"1","mentions":[{"id":"123456789012345678"}]}"#,
                "with a ping",
            ),
            (&me, r#"{"id":"1","mentions":[]}"#, "did not ping you"),
            (&quiet(), r#"{"id":"1","mentions":[]}"#, "without a ping"),
        ] {
            let (url, requests) = fake_discord(vec![(200, answer)]);
            let text = send_test_to(&url, config, example(picture.clone())).unwrap();
            assert!(text.contains(result), "{text}");
            let sent = json_of(&requests.join().unwrap()[0].1);
            assert!(!sent.to_string().contains("everyone"), "{sent}");
            assert_eq!(
                sent["embeds"][0]["image"]["url"],
                "attachment://screenshot.jpg"
            );
            let pinged = config.user_id == ME;
            assert_eq!(sent["content"] == format!("<@{ME}>"), pinged);
            assert_eq!(sent["allowed_mentions"]["users"] == json!([ME]), pinged);
            assert_eq!(sent["flags"], Value::Null, "a silent ping is easy to miss");
        }
    }

    #[test]
    fn says_so_if_a_cutscene_did_not_ping() {
        let (url, requests) = fake_discord(vec![(200, r#"{"id":"1","mentions":[]}"#)]);
        let config = DiscordConfig {
            user_id: "123456789012345678".into(),
            ping_me_from: Some(1_000_000),
            ..quiet()
        };
        let problems = Arc::new(Mutex::new(Vec::new()));
        let reported = problems.clone();
        let report = move |p| reported.lock().unwrap().push(p);
        let discord = Discord::start_at(&url, &config, Path::new("unused"), report);
        discord.event(&cutscene(Some(6_666_666)));
        discord.finish(None);
        requests.join().unwrap();
        assert!(problems.lock().unwrap()[0].contains("did not ping you"));
    }

    #[test]
    fn gives_up_on_a_deleted_webhook_and_keeps_the_link_secret() {
        // A second request would wait forever for an answer, and fail this test.
        let (url, requests) = fake_discord(vec![(404, r#"{"code":10015}"#)]);
        let problems = Arc::new(Mutex::new(Vec::new()));
        let reported = problems.clone();
        let discord = Discord::start_at(&url, &quiet(), Path::new("unused"), move |p| {
            reported.lock().unwrap().push(p)
        });
        discord.event(&cutscene(None));
        discord.event(&cutscene(None));
        discord.finish(Some("a problem".into()));
        assert_eq!(requests.join().unwrap().len(), 1);
        let problems = problems.lock().unwrap();
        assert_eq!(problems.len(), 1);
        assert!(!problems[0].contains("secret"), "{problems:?}");
    }

    #[test]
    fn does_not_repeat_a_problem() {
        let (url, requests) = fake_discord(vec![SENT, SENT]);
        let discord = Discord::start_at(&url, &quiet(), Path::new("unused"), |problem| {
            panic!("{problem}")
        });
        for text in ["missed", "missed", "other"] {
            discord.event(&Event::Log {
                level: Level::Warning,
                text: text.into(),
            });
        }
        discord.finish(None);
        let texts: Vec<_> = requests
            .join()
            .unwrap()
            .iter()
            .map(|r| json_of(&r.1))
            .collect();
        assert_eq!(texts[0]["embeds"][0]["description"], "missed");
        assert_eq!(texts[1]["embeds"][0]["description"], "other");
    }

    #[test]
    fn short_numbers() {
        assert_eq!(short_number(9_220_000.0), "9.22M");
        assert_eq!(short_number(152_740.0), "152.74K");
        assert_eq!(short_number(12.0), "12");
    }
}

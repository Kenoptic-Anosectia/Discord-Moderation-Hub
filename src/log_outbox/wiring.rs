//! Production bridge between the legacy logger, AL1b, and the shared job runner.
use std::future::Future;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use poise::serenity_prelude as s;
use rusqlite::{OpenFlags, OptionalExtension};

use super::config::LogOutboxSettings;
use super::discord::{self, SerenityLogSender};
use super::policy::{EnqueueScope, SendFailure, MAX_PAYLOAD_BYTES};
use super::runtime::{
    corrupt_row_summary, Clock, EnqueueOutcome, EnqueueRequest, JobScheduler, LogPayload,
    LogSender, Runtime, RuntimeError, StaffAlerter, WakeOutcome, WakeRequest, KIND,
};
use super::store::{Store, StoreError};
use crate::features::{self, Feature, JobSignal, LogExclusion};
use crate::jobs::queue::{self, ClaimedJob, NewJob};
use crate::jobs::runner::{BoxFuture, HandlerError, HandlerResult, Registry, RunnerError};
use crate::preflight_wiring::FactSource;
use crate::privacy_scope::{self, LogDecision, ParentResolution};
use crate::safeword::discord::StoreSpec;
use crate::settings::Mode;
use crate::tickets::privacy::{ChannelLookup, Lookup};
use crate::welcome::discord::{
    AlertPost, FloodControlledAlerter, SerenityAlertPost, SystemUnixClock, UnixClock,
};
use crate::welcome::runtime::StaffAlerter as WelcomeAlerter;

pub const NAME: &str = "log_outbox";
const UNKNOWN: &str = "permissions_unknown";
const WOULD_ENQUEUE: &str = "log_outbox_would_enqueue";
const SHADOW_WINDOW: i64 = 3600;

#[derive(Clone)]
pub struct Plan {
    pub settings: LogOutboxSettings,
    pub guild: u64,
    pub destination: u64,
    pub ticket_path: Option<String>,
    pub staff_channel: Option<u64>,
    pub exclusion: LogExclusion,
}

impl std::fmt::Debug for Plan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LogOutboxPlan")
            .field("settings", &self.settings)
            .finish_non_exhaustive()
    }
}

#[derive(Clone)]
struct TicketIndex(tokio_rusqlite::Connection);

impl TicketIndex {
    async fn open(path: Option<&str>) -> Result<Self, &'static str> {
        let path = path.filter(|path| !path.trim().is_empty()).ok_or(UNKNOWN)?;
        // A disabled ticket feature does not mean the database is empty. Never create or
        // migrate it here; a missing file, absent table, or unreadable row is unknown.
        let conn =
            tokio_rusqlite::Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
                .await
                .map_err(|_| UNKNOWN)?;
        Ok(Self(conn))
    }

    async fn known(&self, channel: u64) -> Result<bool, &'static str> {
        self.0
            .call(move |conn| -> rusqlite::Result<bool> {
                // Same durable linkage as Repository::channel_known, without its write-capable open.
                conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM tickets WHERE channel=?1)",
                    [channel.to_string()],
                    |row| row.get(0),
                )
            })
            .await
            .map_err(|_| UNKNOWN)
    }
}

async fn preflight(
    plan: &Plan,
    bot: u64,
    facts: &dyn FactSource,
) -> Result<TicketIndex, &'static str> {
    let tickets = TicketIndex::open(plan.ticket_path.as_deref()).await?;
    if tickets.known(plan.destination).await? {
        return Err("log_channel_is_ticket");
    }
    let bits = facts
        .channel_permissions(plan.guild, bot, plan.destination)
        .await
        .ok_or(UNKNOWN)?;
    for (required, code) in [
        (s::Permissions::VIEW_CHANNEL, "missing_view_channel"),
        (s::Permissions::SEND_MESSAGES, "missing_send_messages"),
    ] {
        if bits & required.bits() == 0 {
            return Err(code);
        }
    }
    Ok(tickets)
}

#[derive(Clone, Copy)]
pub enum Route {
    Metadata(Option<u64>),
    Message { guild: Option<u64>, channel: u64 },
}

/// Same first send and result whether or not a retry is available. Only a failed send invokes
/// the fallback; an all-off or best-effort send does not clone the embed.
pub async fn send_with_fallback<E, F, Fut, R, Retry>(
    embed: s::CreateEmbed,
    send: F,
    retry: Option<R>,
) -> Result<(), E>
where
    F: FnOnce(s::CreateEmbed) -> Fut,
    Fut: Future<Output = Result<(), E>>,
    R: FnOnce(s::CreateEmbed) -> Retry,
    Retry: Future<Output = ()>,
{
    let copy = retry.as_ref().map(|_| embed.clone());
    let result = send(embed).await;
    if result.is_err() {
        if let (Some(retry), Some(copy)) = (retry, copy) {
            retry(copy).await;
        }
    }
    result
}

struct HomeLookup<'a> {
    ctx: &'a s::Context,
    guild: u64,
}

impl ChannelLookup for HomeLookup<'_> {
    async fn lookup(&self, channel: s::ChannelId) -> Lookup {
        home_channel_facts(self.guild, self.ctx.http.get_channel(channel).await)
    }
}

pub(crate) fn home_channel_facts(guild: u64, result: s::Result<s::Channel>) -> Lookup {
    match result {
        Ok(s::Channel::Guild(found)) if found.guild_id.get() == guild => Lookup::Guild {
            parent: found.parent_id.map(|id| id.get()),
        },
        Ok(s::Channel::Private(_)) => Lookup::NotGuild,
        _ => Lookup::Unknown,
    }
}

fn serialize(embed: s::CreateEmbed, had_files: bool) -> Result<String, &'static str> {
    let value = serde_json::to_value(embed).map_err(|_| discord::CODE_PAYLOAD_INVALID)?;
    let mut embed = serde_json::Map::new();
    for key in ["title", "description", "url", "color", "fields"] {
        if let Some(field) = value.get(key) {
            embed.insert(key.into(), field.clone());
        }
    }
    // The Serenity builder serializes these as objects; AL1b accepts just their text.
    for (key, text_key) in [("author", "name"), ("footer", "text")] {
        if let Some(text) = value.get(key).and_then(|field| field.get(text_key)) {
            embed.insert(key.into(), text.clone());
        }
    }
    let mut payload = serde_json::json!({ "embed": embed });
    if had_files {
        payload["content"] = discord::CODE_ATTACHMENTS_DROPPED.into();
    }
    let serialized = payload.to_string();
    // Blind truncation of a serialized object would leave it unparseable. Reject oversize JSON
    // instead; AL1b still owns validation and the byte limit for stored rows.
    let _ = discord::build_message(&serialized).map_err(|error| error.code())?;
    Ok(serialized)
}

struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> i64 {
        SystemUnixClock.now_secs()
    }
}

struct ClockPort(Arc<dyn Clock>);
impl Clock for ClockPort {
    fn now(&self) -> i64 {
        self.0.now()
    }
}
impl UnixClock for ClockPort {
    fn now_secs(&self) -> i64 {
        self.now()
    }
}

struct Sender {
    destination: u64,
    port: Arc<dyn LogSender>,
}
impl LogSender for Sender {
    fn send(&self, payload: &LogPayload) -> BoxFuture<'_, Result<(), SendFailure>> {
        if payload.channel != self.destination {
            return Box::pin(async { Err(SendFailure::NotFound) });
        }
        self.port.send(payload)
    }
}

struct Alerts(Arc<dyn AlertPost>);
impl StaffAlerter for Alerts {
    fn alert(&mut self, channel: u64, code: &str) {
        self.0.post(channel, code);
    }
}
struct ShadowPost(Arc<dyn AlertPost>);
impl AlertPost for ShadowPost {
    fn post(&self, channel_id: u64, _welcome_text: &str) {
        self.0.post(channel_id, WOULD_ENQUEUE);
    }
}
struct ShadowAlerts {
    flood: FloodControlledAlerter<ClockPort, ShadowPost>,
    next_at: Option<i64>,
}

struct Queue {
    conn: Mutex<rusqlite::Connection>,
    clock: Arc<dyn Clock>,
    wake: OnceLock<JobSignal>,
}

impl JobScheduler for Queue {
    fn arm(&self, request: &WakeRequest) -> Result<(), RuntimeError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| RuntimeError::SchedulerRefused)?;
        let prefix = format!(
            "{KIND}:{}:{}:{}:",
            request.guild, request.row_id, request.due_at
        );
        // A terminal job's dedupe key is burnt. Find the most recent generation and use
        // its ID as the successor suffix. Repeated reconcile finds the pending successor.
        let latest: Option<(i64, String)> = conn
            .query_row(
                "SELECT id, state FROM jobs WHERE dedupe_key GLOB ?1 ORDER BY id DESC LIMIT 1",
                [format!("{prefix}*")],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(|_| RuntimeError::SchedulerRefused)?;
        let generation = match latest {
            Some((_, state)) if matches!(state.as_str(), "pending" | "running") => return Ok(()),
            Some((id, _)) => id,
            None => 0,
        };
        let key = format!("{prefix}{generation}");
        let payload =
            serde_json::json!({ "guild": request.guild, "row": request.row_id }).to_string();
        queue::schedule(
            &conn,
            &NewJob {
                kind: KIND,
                dedupe_key: &key,
                payload_json: &payload,
                due_at: request.due_at,
            },
            self.clock.now(),
        )
        .map_err(|_| RuntimeError::SchedulerRefused)?;
        drop(conn);
        if let Some(wake) = self.wake.get() {
            wake();
        }
        Ok(())
    }
}

struct Live {
    store: Mutex<Store>,
    queue: Queue,
}

type OutboxRuntime<'a> = Runtime<'a, Sender, Alerts, ClockPort, Queue>;

pub struct Handle {
    plan: Plan,
    tickets: TicketIndex,
    sender: Sender,
    clock: ClockPort,
    post: Arc<dyn AlertPost>,
    shadow: Mutex<ShadowAlerts>,
    live: OnceLock<Live>,
    ready: AtomicBool,
}

impl Handle {
    fn new(
        plan: Plan,
        tickets: TicketIndex,
        sender: Arc<dyn LogSender>,
        clock: Arc<dyn Clock>,
        post: Arc<dyn AlertPost>,
    ) -> Self {
        Self {
            sender: Sender {
                destination: plan.destination,
                port: sender,
            },
            shadow: Mutex::new(ShadowAlerts {
                flood: FloodControlledAlerter::new(
                    ClockPort(clock.clone()),
                    ShadowPost(post.clone()),
                ),
                next_at: None,
            }),
            plan,
            tickets,
            clock: ClockPort(clock),
            post,
            live: OnceLock::new(),
            ready: AtomicBool::new(false),
        }
    }

    fn runtime<'a>(
        &'a self,
        live: &'a Live,
        store: &'a mut Store,
        alerts: &'a mut Alerts,
    ) -> OutboxRuntime<'a> {
        Runtime {
            store,
            sender: &self.sender,
            alerter: alerts,
            clock: &self.clock,
            scheduler: &live.queue,
            guild: Some(self.plan.guild),
            staff_channel: self.plan.staff_channel,
            max_age_days: self.plan.settings.max_age_days,
            max_rows: self.plan.settings.max_rows,
            max_payload_bytes: MAX_PAYLOAD_BYTES,
        }
    }

    async fn permit(
        &self,
        destination: u64,
        route: Route,
        lookup: &impl ChannelLookup,
    ) -> Result<(), &'static str> {
        if destination != self.plan.destination {
            return Err("destination_not_log_channel");
        }
        let guild = match route {
            Route::Metadata(guild) | Route::Message { guild, .. } => {
                guild.ok_or("no_source_guild")?
            }
        };
        if guild != self.plan.guild {
            return Err("wrong_guild");
        }
        if let Route::Message { channel, .. } = route {
            let id = std::num::NonZeroU64::new(channel).ok_or(UNKNOWN)?;
            if self.tickets.known(channel).await? {
                return Err("source_is_ticket");
            }
            let found = lookup.lookup(s::ChannelId::new(id.get())).await;
            let Lookup::Guild { parent } = found else {
                return Err(UNKNOWN);
            };
            let parent = if let Some(parent) = parent {
                let parent = std::num::NonZeroU64::new(parent).ok_or(UNKNOWN)?;
                if self.tickets.known(parent.get()).await? {
                    return Err("source_is_ticket");
                }
                Some(lookup.lookup(s::ChannelId::new(parent.get())).await)
            } else {
                None
            };
            let facts = features::build_facts(guild, channel, found, parent);
            if matches!(facts.parent_id, ParentResolution::Unknown)
                || matches!(facts.category_id, ParentResolution::Unknown)
            {
                return Err(UNKNOWN);
            }
            match &self.plan.exclusion {
                LogExclusion::Off => (),
                LogExclusion::Scope(scope)
                    if privacy_scope::may_log(scope, &facts) == LogDecision::Allow => {}
                _ => return Err("source_excluded"),
            }
        }
        Ok(())
    }

    /// Called only by the failure fallback. Returns a code, never a payload or a raw error.
    pub async fn record_failure(
        self: &Arc<Self>,
        destination: u64,
        route: Route,
        embed: s::CreateEmbed,
        had_files: bool,
        lookup: &impl ChannelLookup,
    ) -> Result<(), &'static str> {
        let mode = self.plan.settings.effective_mode();
        if mode == Mode::Off || (mode == Mode::Live && !self.ready.load(Ordering::Acquire)) {
            return Err("outbox_unavailable");
        }
        self.permit(destination, route, lookup).await?;
        let payload = serialize(embed, had_files)?;
        if mode == Mode::Shadow {
            if let Some(channel) = self.plan.staff_channel {
                let mut shadow = self.shadow.lock().map_err(|_| "outbox_unavailable")?;
                let now = self.clock.now();
                if shadow.next_at.is_none_or(|next| now >= next) {
                    shadow.flood.alert(channel, WOULD_ENQUEUE);
                    shadow.next_at = Some(now.saturating_add(SHADOW_WINDOW));
                }
            }
            return Ok(());
        }
        let this = self.clone();
        let runtime = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || {
            let live = this.live.get().ok_or("outbox_unavailable")?;
            let mut store = live.store.lock().map_err(|_| "outbox_unavailable")?;
            let mut alerts = Alerts(this.post.clone());
            match runtime
                .block_on(
                    this.runtime(live, &mut store, &mut alerts)
                        .enqueue(&EnqueueRequest {
                            guild: this.plan.guild,
                            channel: destination,
                            payload: &payload,
                            scope: EnqueueScope::Guild,
                            excluded: false,
                        }),
                )
                .map_err(|error| error.code())?
            {
                EnqueueOutcome::Stored { .. } => Ok(()),
                EnqueueOutcome::Refused { code } => Err(code),
            }
        })
        .await
        .map_err(|_| "outbox_unavailable")?
    }

    /// No gateway handler waits for extra lookups or SQLite after its original send fails.
    pub fn defer_failure(
        self: Arc<Self>,
        ctx: s::Context,
        destination: u64,
        route: Route,
        embed: s::CreateEmbed,
        had_files: bool,
    ) {
        tokio::spawn(async move {
            let lookup = HomeLookup {
                guild: self.plan.guild,
                ctx: &ctx,
            };
            self.record_and_report_failure(destination, route, embed, had_files, &lookup, |code| {
                let _ = writeln!(std::io::stderr().lock(), "Audit-log outbox: {code}");
            })
            .await;
        });
    }

    pub(crate) async fn record_and_report_failure(
        self: &Arc<Self>,
        destination: u64,
        route: Route,
        embed: s::CreateEmbed,
        had_files: bool,
        lookup: &impl ChannelLookup,
        report: impl FnOnce(&'static str) + Send,
    ) {
        if let Err(code) = self
            .record_failure(destination, route, embed, had_files, lookup)
            .await
        {
            report(code);
        }
    }

    fn initialize(&self, spec: &StoreSpec) -> Result<(), &'static str> {
        let path = spec.path.as_deref().ok_or("outbox_unavailable")?;
        let store = Store::open(path, &spec.reserved).map_err(|error| error.code())?;
        let conn = crate::storage::open(path, &spec.reserved).map_err(|_| "outbox_unavailable")?;
        let live = Live {
            store: Mutex::new(store),
            queue: Queue {
                conn: Mutex::new(conn),
                clock: self.clock.0.clone(),
                wake: OnceLock::new(),
            },
        };
        let _ = self.live.set(live);
        Ok(())
    }

    fn reconcile(&self) -> Result<(), RuntimeError> {
        let live = self.live.get().ok_or(RuntimeError::SchedulerRefused)?;
        let mut store = live.store.lock().map_err(|_| StoreError::Sqlite)?;
        let mut alerts = Alerts(self.post.clone());
        let report = self
            .runtime(live, &mut store, &mut alerts)
            .reconcile(self.clock.now())?;
        if report.corrupt_rows != 0 && self.plan.staff_channel.is_none() {
            eprintln!(
                "Audit-log outbox: {}",
                corrupt_row_summary(report.corrupt_rows)
            );
        }
        self.ready.store(true, Ordering::Release);
        Ok(())
    }

    fn dispatch(
        &self,
        req: &WakeRequest,
        handle: &tokio::runtime::Handle,
    ) -> Result<(), RuntimeError> {
        let live = self.live.get().ok_or(RuntimeError::SchedulerRefused)?;
        let mut store = live.store.lock().map_err(|_| StoreError::Sqlite)?;
        let mut alerts = Alerts(self.post.clone());
        let outcome = handle.block_on(
            self.runtime(live, &mut store, &mut alerts)
                .handle_wakeup(req),
        )?;
        // A stale wake can be the only one left if an earlier re-arm failed, or a crash
        // left the row leased. Read the row's actual due time before acknowledging.
        if matches!(outcome, WakeOutcome::NotDue | WakeOutcome::AlreadyClaimed) {
            if let Some(row) = store.get(req.guild, req.row_id)? {
                live.queue.arm(&WakeRequest {
                    due_at: row.next_at,
                    ..*req
                })?;
            }
        }
        if let WakeOutcome::Terminal { code } = outcome {
            if self.plan.staff_channel.is_none() {
                eprintln!("Audit-log outbox: {code}");
            }
        }
        Ok(())
    }

    async fn job(self: Arc<Self>, job: ClaimedJob) -> HandlerResult {
        #[derive(serde::Deserialize)]
        struct Payload {
            guild: u64,
            row: i64,
        }
        let job: Payload = serde_json::from_str(&job.payload_json)
            .map_err(|_| HandlerError::terminal("invalid_log_wakeup"))?;
        if !self.ready.load(Ordering::Acquire) {
            return Err(HandlerError::new("outbox_unavailable"));
        }
        let runtime = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || {
            self.dispatch(
                &WakeRequest {
                    guild: job.guild,
                    row_id: job.row,
                    due_at: 0,
                },
                &runtime,
            )
        })
        .await
        .map_err(|_| HandlerError::new("outbox_unavailable"))?
        .map_err(|error| HandlerError::new(error.code()))
    }
}

pub struct Hook {
    pub handle: Arc<Handle>,
    pub store: StoreSpec,
}

impl<X, D> Feature<X, D> for Hook {
    fn name(&self) -> &'static str {
        NAME
    }
    fn enabled(&self) -> bool {
        self.handle.plan.settings.effective_mode() != Mode::Off
    }
    fn needs_core_db(&self) -> bool {
        self.handle.plan.settings.effective_mode() == Mode::Live
    }
    fn register_jobs(&self, registry: &mut Registry) -> Result<(), RunnerError> {
        for (kind, policy) in super::JOB_KINDS {
            let handle = self.handle.clone();
            registry.register(kind, policy, move |job| handle.clone().job(job))?;
        }
        Ok(())
    }
    fn core_db_ready<'a>(
        &'a self,
        _db: &'a tokio_rusqlite::Connection,
    ) -> BoxFuture<'a, Result<(), &'static str>> {
        let handle = self.handle.clone();
        let spec = self.store.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || handle.initialize(&spec))
                .await
                .map_err(|_| "outbox_unavailable")?
        })
    }
    fn before_claims(&self) -> BoxFuture<'_, ()> {
        let handle = self.handle.clone();
        Box::pin(async move {
            if handle.plan.settings.effective_mode() != Mode::Live {
                return;
            }
            let result = tokio::task::spawn_blocking(move || handle.reconcile()).await;
            match result {
                Ok(Ok(())) => (),
                Ok(Err(error)) => {
                    eprintln!("Audit-log outbox reconcile failed ({}).", error.code())
                }
                Err(_) => eprintln!("Audit-log outbox reconcile failed (outbox_unavailable)."),
            }
        })
    }
    fn jobs_started(&self, wake: JobSignal) {
        if let Some(live) = self.handle.live.get() {
            let _ = live.queue.wake.set(wake);
        }
    }
    fn jobs_stopping(&self) {
        self.handle.ready.store(false, Ordering::Release);
    }
}

pub async fn build(
    plan: Plan,
    bot: u64,
    facts: &dyn FactSource,
    http: Arc<s::Http>,
) -> Result<Arc<Handle>, &'static str> {
    let sender = SerenityLogSender {
        http: http.clone(),
        handle: tokio::runtime::Handle::current(),
    };
    build_with_ports(
        plan,
        bot,
        facts,
        Ports {
            sender: Arc::new(sender),
            clock: Arc::new(SystemClock),
            post: Arc::new(SerenityAlertPost { http }),
        },
    )
    .await
}

pub(crate) struct Ports {
    pub sender: Arc<dyn LogSender>,
    pub clock: Arc<dyn Clock>,
    pub post: Arc<dyn AlertPost>,
}

pub(crate) async fn build_with_ports(
    plan: Plan,
    bot: u64,
    facts: &dyn FactSource,
    ports: Ports,
) -> Result<Arc<Handle>, &'static str> {
    let tickets = preflight(&plan, bot, facts).await?;
    Ok(Arc::new(Handle::new(
        plan,
        tickets,
        ports.sender,
        ports.clock,
        ports.post,
    )))
}

use self::serenity::{CreateEmbed, Permissions};
use super::*;
use crate::log_outbox::policy::EnqueueScope;
use crate::log_outbox::runtime::{EnqueueRequest, LogPayload};
use crate::log_outbox::store::{LogRow, NewLogRow};
use crate::log_outbox::{
    policy::SendFailure,
    runtime::{Clock as LogClock, LogSender},
    wiring::{build_with_ports, send_with_fallback, Handle, Hook, Ports, Route, NAME},
};
use crate::welcome::discord::AlertPost;
use rusqlite::Connection;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};

const GUILD: u64 = 910_921_932;
const CHANNEL: u64 = 940_951_962;
const TEXT: &str = "al2-private-sentinel";

fn assert_redacted(value: impl std::fmt::Debug) {
    for rendered in [format!("{value:?}"), format!("{value:#?}")] {
        assert!(!rendered.contains(&GUILD.to_string()), "guild leaked");
        assert!(!rendered.contains(&CHANNEL.to_string()), "channel leaked");
        assert!(!rendered.contains(TEXT), "text leaked");
    }
}

#[test]
fn enqueue_request_debug_redacts() {
    assert_redacted(EnqueueRequest {
        guild: GUILD,
        channel: CHANNEL,
        payload: TEXT,
        scope: EnqueueScope::Guild,
        excluded: false,
    });
}

#[test]
fn new_log_row_debug_redacts() {
    assert_redacted(NewLogRow {
        guild: GUILD,
        channel: CHANNEL,
        payload: TEXT,
        created_at: 0,
        next_at: 0,
        scope: EnqueueScope::Guild,
        excluded: false,
        max_rows: 10,
        max_payload_bytes: 100,
    });
}

#[test]
fn log_payload_debug_redacts() {
    assert_redacted(LogPayload {
        channel: CHANNEL,
        text: TEXT.into(),
    });
}

#[test]
fn log_row_debug_redacts() {
    assert_redacted(LogRow {
        id: 1,
        guild: GUILD,
        channel: CHANNEL,
        payload: TEXT.into(),
        created_at: 0,
        attempts: 0,
        next_at: 0,
        state: "pending".into(),
    });
}

fn config() -> Config {
    Config {
        discord_token: String::new(),
        log_channel_id: CHANNEL,
        age_role_1: 1,
        age_role_2: 2,
        reaction_role_db_path: "unused-reactions.sqlite".into(),
        staff_role_id: None,
        tickets: None,
        ticket_archive_retention: crate::tickets::retention::RetentionPolicy::Disabled,
        ticket_privacy_lockdown: false,
        core_db_path: None,
        guild_id: Some(GUILD),
        staff_alert_channel_id: None,
        log_excluded_channel_ids: vec![],
        log_excluded_category_ids: vec![],
        protected_role_ids: vec![],
        invalid_core_keys: vec![],
    }
}

fn from_keys(config: &Config, keys: &[(&str, &str)]) -> FeaturePlan {
    plan_features(
        &|key| {
            keys.iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| (*v).into())
        },
        config,
    )
}

#[test]
fn outbox_mode_on_requires_home_guild() {
    for home in [None, Some(0)] {
        let mut config = config();
        config.guild_id = home;
        assert!(from_keys(&config, &[("LOG_OUTBOX_MODE", "live")])
            .lines
            .join("\n")
            .contains("home_guild_missing"));
    }
}

#[test]
fn outbox_bad_keys_report_codes_and_never_values() {
    for key in [
        "LOG_OUTBOX_MODE",
        "LOG_OUTBOX_MAX_ROWS",
        "LOG_OUTBOX_MAX_AGE_DAYS",
    ] {
        let plan = from_keys(&config(), &[(key, TEXT), ("LOG_OUTBOX_MODE", "live")]);
        let lines = plan.lines.join("\n");
        assert!(lines.contains(&format!("{key}: invalid_setting")));
        for sentinel in [TEXT.to_string(), GUILD.to_string(), CHANNEL.to_string()] {
            assert!(!lines.contains(&sentinel));
        }
    }
}

const SOURCE: u64 = 950_001;
const TICKET: u64 = 950_002;
const EXCLUDED: u64 = 950_003;
const THREAD: u64 = 950_004;
const STAFF: u64 = 950_005;
const BOT: u64 = 950_006;
const METADATA: Route = Route::Metadata(Some(GUILD));

struct Disk {
    dir: PathBuf,
    core: String,
    tickets: String,
}

impl Disk {
    fn new() -> Self {
        static ID: AtomicUsize = AtomicUsize::new(0);
        let dir = PathBuf::from("target/al2-tests").join(format!(
            "{}-{}",
            std::process::id(),
            ID.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let core = dir.join("core.sqlite").to_string_lossy().into_owned();
        let tickets = dir.join("tickets.sqlite").to_string_lossy().into_owned();
        let conn = Connection::open(&tickets).unwrap();
        conn.execute_batch("CREATE TABLE tickets(channel TEXT)")
            .unwrap();
        conn.execute("INSERT INTO tickets VALUES (?1)", [TICKET.to_string()])
            .unwrap();
        Self { dir, core, tickets }
    }

    fn core(&self) -> Connection {
        Connection::open_with_flags(&self.core, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap()
    }

    fn spec(&self) -> StoreSpec {
        StoreSpec {
            path: Some(self.core.clone()),
            reserved: vec![PathBuf::from(&self.tickets)],
        }
    }

    fn plan(&self, mode: &str) -> FeaturePlan {
        let mut cfg = config();
        cfg.log_excluded_channel_ids = vec![EXCLUDED];
        cfg.staff_alert_channel_id = Some(STAFF);
        from_keys(
            &cfg,
            &[("LOG_OUTBOX_MODE", mode), ("TICKET_DB_PATH", &self.tickets)],
        )
    }

    fn count(&self, table: &str) -> i64 {
        self.core()
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap()
    }

    async fn start(&self, handle: Arc<Handle>, starter: &impl JobStarter) -> Features<(), ()> {
        let settings = Settings {
            core_db_path: Some(self.core.clone()),
            ..Settings::from_config(&config())
        };
        Features::start(
            StartRequest {
                features: vec![Box::new(Hook {
                    handle,
                    store: self.spec(),
                })],
                settings: &settings,
            },
            starter,
        )
        .await
    }
}

impl Drop for Disk {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

struct PermissionFacts(Option<u64>);
#[::serenity::async_trait]
impl FactSource for PermissionFacts {
    async fn guild_permissions(&self, _: u64, _: u64) -> Option<u64> {
        panic!("unexpected guild lookup")
    }
    async fn channel_permissions(&self, guild: u64, bot: u64, channel: u64) -> Option<u64> {
        assert_eq!((guild, bot, channel), (GUILD, BOT, CHANNEL));
        self.0
    }
}

fn allowed() -> PermissionFacts {
    PermissionFacts(Some(
        (Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES).bits(),
    ))
}

struct LookupFacts;
impl ChannelLookup for LookupFacts {
    async fn lookup(&self, channel: serenity::ChannelId) -> Lookup {
        match channel.get() {
            SOURCE | TICKET | EXCLUDED => Lookup::Guild { parent: None },
            THREAD => Lookup::Guild {
                parent: Some(TICKET),
            },
            _ => Lookup::Unknown,
        }
    }
}

#[derive(Default)]
struct Time(AtomicI64);
impl LogClock for Time {
    fn now(&self) -> i64 {
        self.0.load(Ordering::Relaxed)
    }
}
impl crate::jobs::runner::Clock for Time {
    fn now(&self) -> i64 {
        LogClock::now(self)
    }
    fn sleep(&self, d: std::time::Duration) -> BoxFuture<'_, ()> {
        Box::pin(tokio::time::sleep(d))
    }
    fn sleep_until(&self, deadline: i64) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            while LogClock::now(self) < deadline {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
    }
}

#[derive(Default)]
struct Effects {
    sends: Mutex<Vec<LogPayload>>,
    script: Mutex<VecDeque<Result<(), SendFailure>>>,
    alerts: Mutex<Vec<String>>,
    delivered: AtomicUsize,
}
impl LogSender for Effects {
    fn send(&self, payload: &LogPayload) -> BoxFuture<'_, Result<(), SendFailure>> {
        self.sends.lock().unwrap().push(payload.clone());
        let result = self.script.lock().unwrap().pop_front().unwrap_or(Ok(()));
        if result.is_ok() {
            self.delivered.fetch_add(1, Ordering::Relaxed);
        }
        Box::pin(std::future::ready(result))
    }
}
impl AlertPost for Effects {
    fn post(&self, channel: u64, text: &str) {
        assert_eq!(channel, STAFF);
        self.alerts.lock().unwrap().push(text.into());
    }
}

async fn make_handle(
    disk: &Disk,
    mode: &str,
    time: &Arc<Time>,
    effects: &Arc<Effects>,
) -> Arc<Handle> {
    build_with_ports(
        disk.plan(mode).log_outbox.unwrap(),
        BOT,
        &allowed(),
        Ports {
            sender: effects.clone(),
            clock: time.clone(),
            post: effects.clone(),
        },
    )
    .await
    .unwrap()
}

struct Starter {
    time: Arc<Time>,
    claims: bool,
}
impl JobStarter for Starter {
    fn start(
        &self,
        db: tokio_rusqlite::Connection,
        registry: Registry,
    ) -> BoxFuture<'_, Result<StartedJobs, RunnerError>> {
        self.start_with_hook(db, registry, Box::pin(async {}))
    }

    fn start_with_hook<'a>(
        &'a self,
        db: tokio_rusqlite::Connection,
        registry: Registry,
        before_claims: BoxFuture<'a, ()>,
    ) -> BoxFuture<'a, Result<StartedJobs, RunnerError>> {
        Box::pin(async move {
            let runner = Runner::new(db, self.time.clone(), registry, RunnerConfig::DEFAULT)?;
            let wake = runner.wake_handle();
            let shutdown = runner.shutdown_handle();
            let started = runner.start().await?;
            let counts = report_counts(started.report());
            before_claims.await;
            let task = self.claims.then(|| tokio::spawn(started.run()));
            Ok(StartedJobs {
                counts,
                wake: Arc::new(move || wake.wake()),
                shutdown: Arc::new(move || shutdown.trigger()),
                finished: Box::pin(async {
                    if let Some(task) = task {
                        task.await.unwrap().unwrap();
                    }
                }),
            })
        })
    }
}

async fn attempt(
    handle: &Arc<Handle>,
    route: Route,
    dest: u64,
    title: &str,
    files: bool,
    original: Result<(), &'static str>,
) -> Option<Result<(), &'static str>> {
    let outcome = std::cell::Cell::new(None);
    let sent = send_with_fallback(
        CreateEmbed::new()
            .title(title)
            .description(TEXT)
            .footer(serenity::CreateEmbedFooter::new("footer")),
        |_| std::future::ready(original),
        Some(|embed| async {
            outcome.set(Some(
                handle
                    .record_failure(dest, route, embed, files, &LookupFacts)
                    .await,
            ));
        }),
    )
    .await;
    assert_eq!(sent, original);
    outcome.get()
}

async fn until(mut predicate: impl FnMut() -> bool) {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !predicate() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("queue did not reach the expected state");
}

#[tokio::test]
async fn outbox_off_has_no_db_runner_line_or_command() {
    let disk = Disk::new();
    let before = disk.plan("off");
    let after = disk.plan("");
    assert!(before.log_outbox.is_none() && after.log_outbox.is_none());
    assert!(before.lines.is_empty() && after.lines.is_empty());
    for tickets in [false, true] {
        let names = |plan: &FeaturePlan| {
            crate::framework_commands(tickets, plan)
                .into_iter()
                .map(|cmd| cmd.name)
                .collect::<Vec<_>>()
        };
        assert_eq!(names(&before), names(&after));
        assert_eq!(
            names(&before),
            crate::configured_commands(tickets)
                .into_iter()
                .map(|cmd| cmd.name)
                .collect::<Vec<_>>()
        );
    }
    let http = Arc::new(serenity::Http::new("not-used"));
    let cache = Arc::new(serenity::Cache::new());
    let roles = crate::preflight_wiring::fakes::FakeRoles::new(vec![], vec![]);
    let reaction = |_| {
        Arc::new(crate::role_menus::reactions::SerenityReactionServices::new(
            http.clone(),
            cache.clone(),
            Arc::new(tokio_rusqlite::Connection::from(
                Connection::open_in_memory().unwrap(),
            )),
            None,
            None,
        )) as Arc<dyn ReactionServices>
    };
    let composed = start_gated::<(), ()>(GatedStart {
        plan: &before,
        bot_user_id: BOT,
        http: http.clone(),
        cache: cache.clone(),
        facts: &PermissionFacts(None),
        roles: &roles,
        store: disk.spec(),
        protected_role_ids: vec![],
        reaction: &reaction,
        read_template: &|_| None,
    })
    .await;
    assert!(composed.lines.is_empty());
    assert!(composed.log_outbox.is_none());
    let running = Features::start(
        StartRequest {
            features: composed.features,
            settings: &Settings {
                core_db_path: Some(disk.core.clone()),
                ..Settings::from_config(&config())
            },
        },
        &TokioJobStarter,
    )
    .await;
    assert!(running.lines().is_empty());
    assert!(!running.is_active(NAME));
    assert!(running.jobs.lock().unwrap().is_none());
    assert!(!std::path::Path::new(&disk.core).exists());
}

#[tokio::test]
async fn outbox_preflight_requires_non_ticket_channel_and_effective_permissions() {
    let disk = Disk::new();
    let plan = disk.plan("live").log_outbox.unwrap();
    assert_redacted(&plan);
    let build = |plan, permissions| async move {
        let http = Arc::new(serenity::Http::new("not-used"));
        crate::log_outbox::wiring::build(plan, BOT, &PermissionFacts(permissions), http)
            .await
            .map(|_| ())
    };
    assert_eq!(build(plan.clone(), allowed().0).await, Ok(()));
    assert_eq!(build(plan.clone(), None).await, Err("permissions_unknown"));
    assert_eq!(
        build(plan.clone(), Some(0)).await,
        Err("missing_view_channel")
    );
    assert_eq!(
        build(plan.clone(), Some(Permissions::VIEW_CHANNEL.bits())).await,
        Err("missing_send_messages")
    );
    let db = Connection::open(&disk.tickets).unwrap();
    db.execute("INSERT INTO tickets VALUES (?1)", [CHANNEL.to_string()])
        .unwrap();
    assert_eq!(
        build(plan.clone(), allowed().0).await,
        Err("log_channel_is_ticket")
    );
    db.execute_batch("DROP TABLE tickets").unwrap();
    assert_eq!(build(plan, allowed().0).await, Err("permissions_unknown"));
}

#[tokio::test]
async fn outbox_failed_message_hook_requires_proven_home_origin_and_ticket_absence() {
    let disk = Disk::new();
    let time = Arc::new(Time::default());
    let effects = Arc::new(Effects::default());
    let handle = make_handle(&disk, "live", &time, &effects).await;
    let features = disk
        .start(
            handle.clone(),
            &Starter {
                time,
                claims: false,
            },
        )
        .await;
    assert!(features.is_active(NAME));
    for (site, files) in [
        ("cached delete", false),
        ("uncached delete", false),
        ("bulk delete", false),
        ("edit with files", true),
        ("edit without files", false),
    ] {
        for (guild, channel, code) in [
            (Some(GUILD), TICKET, "source_is_ticket"),
            (Some(GUILD), THREAD, "source_is_ticket"),
            (Some(GUILD), EXCLUDED, "source_excluded"),
            (Some(GUILD + 1), SOURCE, "wrong_guild"),
            (Some(GUILD), SOURCE - 1, "permissions_unknown"),
            (None, SOURCE, "no_source_guild"),
        ] {
            assert_eq!(
                attempt(
                    &handle,
                    Route::Message { guild, channel },
                    CHANNEL,
                    site,
                    files,
                    Err("original_failure")
                )
                .await,
                Some(Err(code))
            );
            assert_eq!(disk.count("log_outbox"), 0, "{site}");
            assert_eq!(disk.count("jobs"), 0, "{site}");
        }
        let route = Route::Message {
            guild: Some(GUILD),
            channel: SOURCE,
        };
        assert_eq!(
            attempt(&handle, route, CHANNEL, site, files, Ok(())).await,
            None
        );
        assert_eq!(disk.count("log_outbox"), 0);
        assert_eq!(
            attempt(
                &handle,
                route,
                CHANNEL,
                site,
                files,
                Err("original_failure")
            )
            .await,
            Some(Ok(()))
        );
        assert_eq!(disk.count("log_outbox"), 1);
        assert_eq!(disk.count("jobs"), 1);
        let payload: String = disk
            .core()
            .query_row("SELECT payload FROM log_outbox", [], |row| row.get(0))
            .unwrap();
        let value: serde_json::Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(value["embed"]["title"], site);
        assert_eq!(
            value.get("content").and_then(serde_json::Value::as_str),
            files.then_some("log_attachments_dropped")
        );
        Connection::open(&disk.core)
            .unwrap()
            .execute_batch("DELETE FROM log_outbox; DELETE FROM jobs")
            .unwrap();
    }
    Connection::open(&disk.tickets)
        .unwrap()
        .execute_batch("DROP TABLE tickets")
        .unwrap();
    let ordinary = Route::Message {
        guild: Some(GUILD),
        channel: SOURCE,
    };
    assert_eq!(
        attempt(
            &handle,
            ordinary,
            CHANNEL,
            "unknown linkage",
            false,
            Err("original_failure")
        )
        .await,
        Some(Err("permissions_unknown"))
    );
    assert_eq!(disk.count("log_outbox"), 0);
}

#[tokio::test]
async fn outbox_metadata_checks_destination_and_guild() {
    let disk = Disk::new();
    let time = Arc::new(Time::default());
    let effects = Arc::new(Effects::default());
    let handle = make_handle(&disk, "live", &time, &effects).await;
    let _features = disk
        .start(
            handle.clone(),
            &Starter {
                time,
                claims: false,
            },
        )
        .await;
    for (route, dest, code) in [
        (METADATA, CHANNEL + 1, "destination_not_log_channel"),
        (Route::Metadata(Some(GUILD + 1)), CHANNEL, "wrong_guild"),
    ] {
        assert_eq!(
            attempt(
                &handle,
                route,
                dest,
                "metadata",
                false,
                Err("original_failure")
            )
            .await,
            Some(Err(code))
        );
        assert_eq!(disk.count("log_outbox"), 0);
    }
    assert_eq!(
        attempt(
            &handle,
            METADATA,
            CHANNEL,
            "metadata",
            false,
            Err("original_failure")
        )
        .await,
        Some(Ok(()))
    );
    assert_eq!(disk.count("log_outbox"), 1);
}

#[tokio::test]
async fn outbox_shadow_has_no_retry_no_store_and_one_code_per_hour() {
    let disk = Disk::new();
    let time = Arc::new(Time::default());
    let effects = Arc::new(Effects::default());
    let shadow = make_handle(&disk, "shadow", &time, &effects).await;
    let features = disk
        .start(
            shadow.clone(),
            &Starter {
                time: time.clone(),
                claims: false,
            },
        )
        .await;
    assert!(features.is_active(NAME));
    for (now, count) in [(0, 1), (299, 1), (3599, 1), (3600, 2), (4000, 2)] {
        time.0.store(now, Ordering::Relaxed);
        assert_eq!(
            attempt(
                &shadow,
                METADATA,
                CHANNEL,
                "shadow",
                false,
                Err("original_failure")
            )
            .await,
            Some(Ok(()))
        );
        assert_eq!(
            *effects.alerts.lock().unwrap(),
            vec!["log_outbox_would_enqueue"; count]
        );
    }
    assert!(effects.sends.lock().unwrap().is_empty());
    assert!(features.jobs.lock().unwrap().is_none());
    assert!(!std::path::Path::new(&disk.core).exists());
}

#[tokio::test]
async fn outbox_restart_reconciles_kinds_then_rearms_rows_before_first_claim() {
    let disk = Disk::new();
    let time = Arc::new(Time(AtomicI64::new(crate::jobs::runner::Clock::now(
        &SystemClock,
    ))));
    let effects = Arc::new(Effects::default());
    let handle = make_handle(&disk, "live", &time, &effects).await;
    let features = disk
        .start(
            handle.clone(),
            &Starter {
                time: time.clone(),
                claims: false,
            },
        )
        .await;
    for _ in 0..2 {
        assert_eq!(
            attempt(
                &handle,
                METADATA,
                CHANNEL,
                "restart",
                false,
                Err("original_failure")
            )
            .await,
            Some(Ok(()))
        );
    }
    features.stop().await;
    drop(features);
    drop(handle);
    let conn = Connection::open(&disk.core).unwrap();
    conn.execute_batch(
        "DELETE FROM jobs WHERE id = 2; UPDATE jobs SET state='running', attempts=1 WHERE id=1;
        CREATE TRIGGER rearm_after_kind_reconcile BEFORE INSERT ON jobs
        WHEN (SELECT state FROM jobs WHERE id=1) <> 'pending'
        BEGIN SELECT RAISE(ABORT, 'kind reconcile must precede rearm'); END;
        CREATE TRIGGER rearm_before_claim BEFORE UPDATE ON jobs
        WHEN new.state = 'running' AND (SELECT COUNT(*) FROM jobs) <> 2
        BEGIN SELECT RAISE(ABORT, 'all owed rows must be armed before claim'); END;",
    )
    .unwrap();
    drop(conn);
    let handle = make_handle(&disk, "live", &time, &effects).await;
    let restarted = disk.start(handle, &TokioJobStarter).await;
    until(|| disk.count("log_outbox") == 0).await;
    assert_eq!(effects.sends.lock().unwrap().len(), 2);
    assert!(effects.alerts.lock().unwrap().is_empty());
    restarted.stop().await;
}

#[tokio::test]
async fn outbox_real_queue_observes_429_delay_then_one_terminal_403_alert() {
    let disk = Disk::new();
    let time = Arc::new(Time(AtomicI64::new(10)));
    let effects = Arc::new(Effects::default());
    effects.script.lock().unwrap().extend([
        Err(SendFailure::RateLimited {
            retry_after_secs: Some(30),
        }),
        Err(SendFailure::Forbidden),
    ]);
    let handle = make_handle(&disk, "live", &time, &effects).await;
    let features = disk
        .start(
            handle.clone(),
            &Starter {
                time: time.clone(),
                claims: true,
            },
        )
        .await;
    assert_eq!(
        attempt(
            &handle,
            METADATA,
            CHANNEL,
            "rate limited",
            false,
            Err("original_failure")
        )
        .await,
        Some(Ok(()))
    );
    until(|| disk.count("jobs") == 2).await;
    let due: i64 = disk
        .core()
        .query_row("SELECT due_at FROM jobs WHERE state='pending'", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(due, 40);
    time.0.store(39, Ordering::Relaxed);
    assert_eq!(effects.sends.lock().unwrap().len(), 1);
    assert!(effects.alerts.lock().unwrap().is_empty());
    time.0.store(40, Ordering::Relaxed);
    until(|| !effects.alerts.lock().unwrap().is_empty()).await;
    assert_eq!(disk.count("log_outbox"), 0);
    assert_eq!(effects.sends.lock().unwrap().len(), 2);
    assert_eq!(*effects.alerts.lock().unwrap(), ["log_forbidden"]);
    features.stop().await;
}

#[tokio::test]
async fn outbox_best_effort_helper_never_stores_any_of_the_eight_excluded_shapes() {
    struct Broken(AtomicUsize);
    impl crate::AuditPost for Broken {
        async fn post_audit(
            &self,
            id: u64,
            _: serenity::CreateMessage,
        ) -> Result<(), Box<serenity::Error>> {
            assert_eq!(id, CHANNEL);
            self.0.fetch_add(1, Ordering::Relaxed);
            Err(Box::new(serenity::Error::Other("original_failure")))
        }
    }
    let disk = Disk::new();
    let time = Arc::new(Time::default());
    let effects = Arc::new(Effects::default());
    let handle = make_handle(&disk, "live", &time, &effects).await;
    let _features = disk
        .start(
            handle.clone(),
            &Starter {
                time,
                claims: false,
            },
        )
        .await;
    let broken = Broken(AtomicUsize::new(0));
    crate::AUDIT_OUTBOX
        .scope((handle, Some(GUILD)), async {
            for title in [
                "Channel Created",
                "Channel Updated",
                "Channel Deleted",
                "Invite Created",
                "Invite Deleted",
                "AutoMod Rule Created",
                "AutoMod Rule Updated",
                "AutoMod Rule Deleted",
            ] {
                let result = crate::log_to_channel_best_effort(
                    &broken,
                    CHANNEL,
                    CreateEmbed::new().title(title).description(TEXT),
                )
                .await;
                assert!(result.is_err_and(|error| matches!(
                    *error,
                    serenity::Error::Other("original_failure")
                )));
                assert_eq!(disk.count("log_outbox"), 0, "{title}");
                assert_eq!(disk.count("jobs"), 0, "{title}");
            }
        })
        .await;
    assert_eq!(broken.0.load(Ordering::Relaxed), 8);
}

#[derive(Default)]
struct AuditIo {
    posts: AtomicUsize,
    succeeds: bool,
    outcomes: Mutex<Vec<Result<(), &'static str>>>,
}

impl crate::AuditPost for AuditIo {
    async fn post_audit(
        &self,
        _: u64,
        _: serenity::CreateMessage,
    ) -> Result<(), Box<serenity::Error>> {
        self.posts.fetch_add(1, Ordering::Relaxed);
        if self.succeeds {
            Ok(())
        } else {
            Err(Box::new(serenity::Error::Other("original_failure")))
        }
    }
}

impl crate::AuditDefer for AuditIo {
    async fn defer_audit(
        &self,
        handle: Arc<Handle>,
        destination: u64,
        route: Route,
        embed: CreateEmbed,
        had_files: bool,
    ) {
        let result = handle
            .record_failure(destination, route, embed, had_files, &LookupFacts)
            .await;
        self.outcomes.lock().unwrap().push(result);
    }
}

fn assert_original_failure(result: Result<(), Box<serenity::Error>>) {
    assert!(result.is_err_and(|error| matches!(*error, serenity::Error::Other("original_failure"))));
}

#[tokio::test]
async fn main_message_helper_persists_only_proven_origins_after_failure() {
    let disk = Disk::new();
    let time = Arc::new(Time::default());
    let effects = Arc::new(Effects::default());
    let handle = make_handle(&disk, "live", &time, &effects).await;
    let _features = disk
        .start(
            handle.clone(),
            &Starter {
                time,
                claims: false,
            },
        )
        .await;
    for (site, with_files) in [
        ("cached delete", false),
        ("uncached delete", false),
        ("bulk delete", false),
        ("edit with files", true),
        ("edit without files", false),
    ] {
        let send = |io, guild: Option<u64>, channel, outbox| {
            crate::log_message_event_to_channel(
                io,
                CHANNEL,
                CreateEmbed::new().title(site).description(TEXT),
                if with_files {
                    vec![serenity::CreateAttachment::bytes(vec![1], "synthetic.txt")]
                } else {
                    vec![]
                },
                (
                    guild.map(serenity::GuildId::new),
                    serenity::ChannelId::new(channel),
                ),
                outbox,
            )
        };
        let broken = AuditIo::default();
        for (guild, channel, code) in [
            (Some(GUILD), TICKET, "source_is_ticket"),
            (Some(GUILD), THREAD, "source_is_ticket"),
            (Some(GUILD), EXCLUDED, "source_excluded"),
            (Some(GUILD + 1), SOURCE, "wrong_guild"),
            (None, SOURCE, "no_source_guild"),
            (Some(GUILD), SOURCE - 1, "permissions_unknown"),
        ] {
            assert_original_failure(send(&broken, guild, channel, Some(handle.clone())).await);
            assert_eq!(disk.count("log_outbox"), 0, "{site}: {code}");
            assert_eq!(disk.count("jobs"), 0, "{site}: {code}");
            assert_eq!(broken.outcomes.lock().unwrap().pop(), Some(Err(code)));
        }
        assert_original_failure(send(&broken, Some(GUILD), SOURCE, None).await);
        let working = AuditIo {
            succeeds: true,
            ..AuditIo::default()
        };
        assert!(send(&working, Some(GUILD), SOURCE, Some(handle.clone()))
            .await
            .is_ok());
        assert_eq!(working.posts.load(Ordering::Relaxed), 1);
        assert!(working.outcomes.lock().unwrap().is_empty());
        assert!(broken.outcomes.lock().unwrap().is_empty());
        assert_eq!(disk.count("log_outbox"), 0);

        assert_original_failure(send(&broken, Some(GUILD), SOURCE, Some(handle.clone())).await);
        assert_eq!(broken.posts.load(Ordering::Relaxed), 8);
        assert_eq!(*broken.outcomes.lock().unwrap(), [Ok(())]);
        assert_eq!(disk.count("log_outbox"), 1, "{site}");
        assert_eq!(disk.count("jobs"), 1, "{site}");
        let payload: String = disk
            .core()
            .query_row("SELECT payload FROM log_outbox", [], |r| r.get(0))
            .unwrap();
        let value: serde_json::Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(value["embed"]["title"], site);
        assert_eq!(value["embed"]["description"], TEXT);
        assert_eq!(
            value.get("content").and_then(serde_json::Value::as_str),
            with_files.then_some("log_attachments_dropped")
        );
        Connection::open(&disk.core)
            .unwrap()
            .execute_batch("DELETE FROM log_outbox; DELETE FROM jobs")
            .unwrap();
    }
}

#[tokio::test]
async fn main_wiring_installs_only_the_started_outbox() {
    let disk = Disk::new();
    let time = Arc::new(Time::default());
    let effects = Arc::new(Effects::default());
    let handle = make_handle(&disk, "live", &time, &effects).await;
    let running = disk
        .start(
            handle.clone(),
            &Starter {
                time,
                claims: false,
            },
        )
        .await;
    let plan = disk.plan("live");
    let started = |name: &str| running.is_active(name);
    let install = |active, candidate| {
        crate::app_wiring(&plan, active, None, None, None, candidate)
            .wired
            .log_outbox
    };
    let installed =
        install(&started, Some(handle.clone())).expect("active outbox must be installed");
    assert!(Arc::ptr_eq(&installed, &handle));
    assert!(install(&|_| false, Some(handle)).is_none());
    assert!(install(&started, None).is_none());
}

#[tokio::test]
async fn main_destination_helper_uses_the_production_event_scope() {
    let disk = Disk::new();
    let time = Arc::new(Time::default());
    let effects = Arc::new(Effects::default());
    let handle = make_handle(&disk, "live", &time, &effects).await;
    let _features = disk
        .start(
            handle.clone(),
            &Starter {
                time,
                claims: false,
            },
        )
        .await;
    let broken = AuditIo::default();
    let event = |guild| serenity::FullEvent::GuildEmojisUpdate {
        guild_id: serenity::GuildId::new(guild),
        current_state: Default::default(),
    };
    let send = |dest| crate::log_to_channel(&broken, dest, CreateEmbed::new().title("emoji"));
    assert_original_failure(
        crate::with_audit_scope(&event(GUILD), None, || send(CHANNEL))
            .await
            .unwrap(),
    );
    assert!(broken.outcomes.lock().unwrap().is_empty());
    for (guild, dest, code) in [
        (GUILD + 1, CHANNEL, "wrong_guild"),
        (GUILD, CHANNEL + 1, "destination_not_log_channel"),
    ] {
        assert_original_failure(
            crate::with_audit_scope(&event(guild), Some(&handle), || send(dest))
                .await
                .unwrap(),
        );
        assert_eq!(disk.count("log_outbox"), 0);
        assert_eq!(broken.outcomes.lock().unwrap().pop(), Some(Err(code)));
    }
    assert_original_failure(
        crate::with_audit_scope(&event(GUILD), Some(&handle), || send(CHANNEL))
            .await
            .unwrap(),
    );
    assert_eq!(disk.count("log_outbox"), 1);
    assert_eq!(disk.count("jobs"), 1);
    assert_eq!(*broken.outcomes.lock().unwrap(), [Ok(())]);

    let dm = serenity::FullEvent::MessageDelete {
        channel_id: serenity::ChannelId::new(SOURCE),
        deleted_message_id: serenity::MessageId::new(900_012),
        guild_id: None,
    };
    assert!(
        crate::with_audit_scope(&dm, Some(&handle), || send(CHANNEL))
            .await
            .is_none()
    );
    assert_original_failure(send(CHANNEL).await);
    assert_eq!(broken.posts.load(Ordering::Relaxed), 5);
    assert_eq!(disk.count("log_outbox"), 1);
    assert_eq!(*broken.outcomes.lock().unwrap(), [Ok(())]);
}

#[tokio::test]
async fn main_destination_helper_uses_guild_of_non_emoji_events() {
    let disk = Disk::new();
    let time = Arc::new(Time::default());
    let effects = Arc::new(Effects::default());
    let handle = make_handle(&disk, "live", &time, &effects).await;
    let _features = disk
        .start(
            handle.clone(),
            &Starter {
                time,
                claims: false,
            },
        )
        .await;
    let broken = AuditIo::default();

    let events = |guild: u64| {
        let guild_id = serenity::GuildId::new(guild);
        [
            (
                "ban",
                serenity::FullEvent::GuildBanAddition {
                    guild_id,
                    banned_user: serenity::User::default(),
                },
            ),
            (
                "member",
                serenity::FullEvent::GuildMemberRemoval {
                    guild_id,
                    user: serenity::User::default(),
                    member_data_if_available: None,
                },
            ),
            (
                "role",
                serenity::FullEvent::GuildRoleDelete {
                    guild_id,
                    removed_role_id: serenity::RoleId::new(900_013),
                    removed_role_data_if_available: None,
                },
            ),
            (
                "voice",
                serenity::FullEvent::VoiceStateUpdate {
                    old: None,
                    new: serde_json::from_value(serde_json::json!({
                        "guild_id": guild.to_string(), "user_id": "900014",
                        "session_id": "synthetic", "deaf": false, "mute": false,
                        "self_deaf": false, "self_mute": false, "self_video": false,
                        "suppress": false,
                    }))
                    .unwrap(),
                },
            ),
        ]
    };
    let send = |title| crate::log_to_channel(&broken, CHANNEL, CreateEmbed::new().title(title));
    // Include a foreign guild that would look like home if the scope shifted its ID by 7.
    for (title, event) in events(GUILD - 7) {
        assert_original_failure(
            crate::with_audit_scope(&event, Some(&handle), || send(title))
                .await
                .unwrap(),
        );
        assert_eq!(disk.count("log_outbox"), 0, "foreign {title}");
        assert_eq!(disk.count("jobs"), 0, "foreign {title}");
        assert_eq!(
            broken.outcomes.lock().unwrap().pop(),
            Some(Err("wrong_guild")),
            "foreign {title}"
        );
    }
    for (rows, (title, event)) in (1_i64..).zip(events(GUILD)) {
        assert_original_failure(
            crate::with_audit_scope(&event, Some(&handle), || send(title))
                .await
                .unwrap(),
        );
        assert_eq!(disk.count("log_outbox"), rows, "home {title}");
        assert_eq!(disk.count("jobs"), rows, "home {title}");
        assert_eq!(broken.outcomes.lock().unwrap().pop(), Some(Ok(())));
    }
}

#[test]
fn home_lookup_rejects_foreign_channel_facts() {
    let found = |guild| {
        let mut channel = serenity::GuildChannel::default();
        channel.id = serenity::ChannelId::new(THREAD);
        channel.guild_id = serenity::GuildId::new(guild);
        channel.parent_id = Some(serenity::ChannelId::new(SOURCE));
        serenity::Channel::Guild(channel)
    };
    let classify = crate::log_outbox::wiring::home_channel_facts;
    assert_eq!(
        classify(GUILD, Ok(found(GUILD))),
        Lookup::Guild {
            parent: Some(SOURCE)
        }
    );
    assert_eq!(classify(GUILD, Ok(found(GUILD + 1))), Lookup::Unknown);
    assert_eq!(
        classify(GUILD, Err(serenity::Error::Other(TEXT))),
        Lookup::Unknown
    );
}

#[tokio::test]
async fn retry_sender_drops_rows_for_a_stale_destination() {
    let disk = Disk::new();
    let time = Arc::new(Time::default());
    let effects = Arc::new(Effects::default());
    let mut starter = Starter {
        time: time.clone(),
        claims: false,
    };
    let handle = make_handle(&disk, "live", &time, &effects).await;
    let first = disk.start(handle.clone(), &starter).await;
    for title in ["stale destination", "current destination"] {
        assert_eq!(
            attempt(
                &handle,
                METADATA,
                CHANNEL,
                title,
                false,
                Err("original_failure")
            )
            .await,
            Some(Ok(()))
        );
    }
    first.stop().await;
    drop(first);
    drop(handle);
    // Model a row persisted under a previous LOG_CHANNEL_ID, before the config changed.
    assert_eq!(
        Connection::open(&disk.core)
            .unwrap()
            .execute(
                "UPDATE log_outbox SET channel=?1 WHERE id=(SELECT MIN(id) FROM log_outbox)",
                [(CHANNEL + 1).to_string()],
            )
            .unwrap(),
        1
    );
    starter.claims = true;
    let handle = make_handle(&disk, "live", &time, &effects).await;
    let running = disk.start(handle, &starter).await;
    until(|| disk.count("log_outbox") == 0).await;
    running.stop().await;
    let sends = effects.sends.lock().unwrap();
    assert_eq!(sends.len(), 1);
    assert_eq!(sends[0].channel, CHANNEL);
    assert_eq!(*effects.alerts.lock().unwrap(), ["log_channel_gone"]);
}

#[tokio::test]
async fn fallback_reports_each_row_cap_and_oversize_refusal_by_code() {
    let disk = Disk::new();
    let time = Arc::new(Time::default());
    let effects = Arc::new(Effects::default());
    let mut plan = disk.plan("live").log_outbox.unwrap();
    plan.settings.max_rows = 10;
    let handle = build_with_ports(
        plan,
        BOT,
        &allowed(),
        Ports {
            sender: effects.clone(),
            clock: time.clone(),
            post: effects.clone(),
        },
    )
    .await
    .unwrap();
    let _features = disk
        .start(
            handle.clone(),
            &Starter {
                time,
                claims: false,
            },
        )
        .await;
    let mut codes = vec![];
    for i in 0..13 {
        let text = if i == 0 {
            TEXT.repeat(1024)
        } else {
            TEXT.into()
        };
        handle
            .record_and_report_failure(
                CHANNEL,
                METADATA,
                CreateEmbed::new().description(text),
                false,
                &LookupFacts,
                |code| codes.push(code),
            )
            .await;
    }
    assert_eq!(disk.count("log_outbox"), 10);
    assert_eq!(disk.count("jobs"), 10);
    assert_eq!(
        codes,
        ["log_payload_invalid", "row_cap_reached", "row_cap_reached"]
    );
    assert!(effects.alerts.lock().unwrap().is_empty());
}

#[tokio::test]
async fn outbox_seeded_real_queue_keeps_owed_rows_armed_across_restarts() {
    let disk = Disk::new();
    let time = Arc::new(Time::default());
    let effects = Arc::new(Effects::default());
    let mut state = 347_u64;
    effects.script.lock().unwrap().extend((0..80).map(|_| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        match state >> 61 {
            0..=2 => Ok(()),
            3..=4 => Err(SendFailure::RateLimited {
                retry_after_secs: Some(30),
            }),
            5..=6 => Err(SendFailure::Transient),
            _ => Err(SendFailure::Forbidden),
        }
    }));
    let mut starter = Starter {
        time: time.clone(),
        claims: false,
    };
    let handle = make_handle(&disk, "live", &time, &effects).await;
    let features = disk.start(handle.clone(), &starter).await;
    const ROWS: usize = 24;
    for n in 0..ROWS {
        assert_eq!(
            attempt(
                &handle,
                METADATA,
                CHANNEL,
                &format!("seeded-{n}"),
                false,
                Err("original_failure")
            )
            .await,
            Some(Ok(()))
        );
    }
    features.stop().await;
    drop(features);
    drop(handle);
    // One terminal dedupe key, one interrupted claim, and one committed row with no job.
    Connection::open(&disk.core)
        .unwrap()
        .execute_batch(
            "UPDATE jobs SET state='done' WHERE id=1;
        UPDATE jobs SET state='running', attempts=1 WHERE id=2; DELETE FROM jobs WHERE id=3;",
        )
        .unwrap();
    starter.claims = true;
    for now in [0, 30, 60, 120, 720] {
        time.0.store(now, Ordering::Relaxed);
        let handle = make_handle(&disk, "live", &time, &effects).await;
        let features = disk.start(handle, &starter).await;
        until(|| disk.core().query_row("SELECT NOT EXISTS(SELECT 1 FROM jobs WHERE state='running' OR (state='pending' AND due_at<=?1))", [now], |r| r.get(0)).unwrap()).await;
        features.stop().await;
        let conn = disk.core();
        let orphans: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM log_outbox o WHERE NOT EXISTS (
            SELECT 1 FROM jobs j WHERE j.kind='log_send' AND j.state='pending'
            AND j.due_at=o.next_at AND json_extract(j.payload_json,'$.row')=o.id)",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(orphans, 0);
        let pending = disk.count("log_outbox") as usize;
        let terminal = effects.alerts.lock().unwrap().len();
        assert_eq!(
            pending + terminal + effects.delivered.load(Ordering::Relaxed),
            ROWS
        );
    }
    assert!(!effects.alerts.lock().unwrap().is_empty());
    assert!(effects.delivered.load(Ordering::Relaxed) > 0);
    assert!(effects.sends.lock().unwrap().len() > ROWS);
}

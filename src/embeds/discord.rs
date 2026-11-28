//! The serenity side of `/embed post|sync|list` (W3b, `docs/verification/WIRING-C2.md`).
//!
//! `command.rs` decides and reaches Discord, the store, the template files and the staff
//! channel through small traits. This file supplies what is missing around them: the template
//! reader that never builds a path from an unchecked key, the flood-controlled alert sink, the
//! runtime that owns one set of collaborators, the feature hook that opens the store once the
//! core database is up, and the thin poise shell. Nothing here has run against Discord.

use super::command::{
    AlertSink, DirTemplateSource, EmbedDiscord, Reply, SerenityDiscord, SourceError, TemplateSource,
};
use super::config::EmbedConfig;
use crate::features::{EmbedPlan, Feature};
use crate::welcome::discord::{AlertPost, FloodControlledAlerter, UnixClock};
use poise::serenity_prelude as s;
use std::sync::{Arc, Mutex};

/// Reads templates only for a plainly valid key (RED stub: no guard yet).
pub struct GuardedTemplates {
    inner: Arc<dyn TemplateSource>,
}

impl GuardedTemplates {
    pub fn new(inner: Arc<dyn TemplateSource>) -> Self {
        GuardedTemplates { inner }
    }
}

#[s::async_trait]
impl TemplateSource for GuardedTemplates {
    async fn read(&self, key: &str) -> Result<String, SourceError> {
        self.inner.read(key).await
    }
}

/// Puts the embeds name on an alert (RED stub: text passes through).
pub struct EmbedAlertPost<P>(pub P);

impl<P: AlertPost> AlertPost for EmbedAlertPost<P> {
    fn post(&self, channel_id: u64, text: &str) {
        self.0.post(channel_id, text);
    }
}

/// The alert sink: one alert per code per 300 s (RED stub: sends nothing).
pub struct FloodAlerts<C, P> {
    channel: Option<u64>,
    inner: Mutex<FloodControlledAlerter<C, EmbedAlertPost<P>>>,
}

impl<C: UnixClock, P: AlertPost> FloodAlerts<C, P> {
    pub fn new(channel: Option<u64>, clock: C, post: P) -> Self {
        FloodAlerts {
            channel,
            inner: Mutex::new(FloodControlledAlerter::new(clock, EmbedAlertPost(post))),
        }
    }
}

#[s::async_trait]
impl<C: UnixClock, P: AlertPost> AlertSink for FloodAlerts<C, P> {
    async fn alert(&self, _code: &'static str) {
        let _ = (&self.channel, &self.inner);
    }
}

/// The caller, in plain values the shell reads from the interaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    pub user: u64,
    pub guild: u64,
    /// The owner of the guild the command was used in.
    pub guild_owner: u64,
    pub role_ids: Vec<u64>,
}

/// One subcommand call, in plain values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Call {
    Post {
        key: String,
        channel: u64,
        recreate: bool,
    },
    Sync {
        key: Option<String>,
        recreate: bool,
    },
    List,
}

/// The collaborators that reach outside the process.
pub struct Backends {
    pub discord: Arc<dyn EmbedDiscord>,
    pub templates: Arc<dyn TemplateSource>,
    pub alerts: Arc<dyn AlertSink>,
}

/// Everything `/embed` runs on. One per process.
pub struct EmbedRuntime {
    config: EmbedConfig,
}

impl EmbedRuntime {
    /// A runtime for a plan and its collaborators. The store is not open yet.
    pub fn from_plan(plan: &EmbedPlan, _backends: Backends) -> Self {
        EmbedRuntime {
            config: plan.config.clone(),
        }
    }

    /// Opens the store on the shared core database and creates its table (RED stub).
    pub async fn open(&self, _db: &tokio_rusqlite::Connection) -> Result<(), &'static str> {
        let _ = &self.config;
        Ok(())
    }

    /// Runs one call (RED stub: always "disabled").
    pub async fn dispatch(&self, _caller: &Caller, _call: &Call, _now: i64) -> Reply {
        not_running()
    }
}

/// The reply when the feature is not running.
pub fn not_running() -> Reply {
    use super::command::{report_reply, Code, ItemReport, Outcome, Report};
    report_reply(&Report {
        shadow: false,
        items: vec![ItemReport {
            key: None,
            outcome: Outcome::new(Code::Disabled),
        }],
    })
}

/// The production runtime for a plan that has embeds; `None` otherwise (RED stub).
pub fn embed_runtime(
    plan: &crate::features::FeaturePlan,
    http: Arc<s::Http>,
) -> Option<Arc<EmbedRuntime>> {
    let _ = (
        plan,
        http,
        DirTemplateSource::new(std::path::PathBuf::new()),
    );
    let _ = SerenityDiscord {
        http: Arc::new(s::Http::new("x")),
    };
    None
}

/// The feature as the registry sees it.
pub struct EmbedHook {
    runtime: Arc<EmbedRuntime>,
}

impl EmbedHook {
    pub fn new(runtime: Arc<EmbedRuntime>) -> Self {
        EmbedHook { runtime }
    }
}

impl<X: Send + Sync + 'static, D: Send + Sync + 'static> Feature<X, D> for EmbedHook {
    fn name(&self) -> &'static str {
        let _ = &self.runtime;
        "embeds"
    }
    fn enabled(&self) -> bool {
        true
    }
    fn needs_core_db(&self) -> bool {
        true
    }
}

/// The poise shell (RED stub: `/embed` is not defined yet).
pub fn embed() -> poise::Command<crate::Data, crate::Error> {
    unimplemented!()
}

/// Fakes shared by the tests of this file and of `features.rs`.
#[cfg(test)]
pub(crate) mod fakes {
    use super::*;
    use crate::embeds::command::{AllowedMentions, DiscordError, MessageState, OutgoingEmbed};
    use std::collections::{BTreeMap, HashMap};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::Notify;

    #[derive(Default)]
    pub struct DiscordState {
        pub messages: BTreeMap<u64, (u64, String)>,
        pub next: u64,
        pub sends: usize,
        pub edits: usize,
        pub deletes: usize,
        pub lookups: usize,
        pub mention_violations: usize,
        pub fail_send: Option<DiscordError>,
        pub fail_edit: Option<DiscordError>,
        /// `(entered, release)`: an edit tells `entered` and then waits for `release`.
        pub gate: Option<(Arc<Notify>, Arc<Notify>)>,
    }

    pub struct FakeDiscord(Mutex<DiscordState>);

    impl FakeDiscord {
        pub fn new() -> Arc<Self> {
            Arc::new(FakeDiscord(Mutex::new(DiscordState {
                next: 9_000,
                ..DiscordState::default()
            })))
        }
        pub fn with<R>(&self, f: impl FnOnce(&mut DiscordState) -> R) -> R {
            f(&mut self.0.lock().unwrap())
        }
        pub fn writes(&self) -> usize {
            self.with(|s| s.sends + s.edits + s.deletes)
        }
        pub fn calls(&self) -> usize {
            self.with(|s| s.sends + s.edits + s.deletes + s.lookups)
        }
    }

    #[s::async_trait]
    impl EmbedDiscord for FakeDiscord {
        async fn message_state(
            &self,
            channel: u64,
            message: u64,
        ) -> Result<MessageState, DiscordError> {
            self.with(|s| {
                s.lookups += 1;
                Ok(match s.messages.get(&message) {
                    Some((c, _)) if *c == channel => MessageState::Present,
                    _ => MessageState::Missing,
                })
            })
        }
        async fn send(&self, out: &OutgoingEmbed<'_>) -> Result<u64, DiscordError> {
            self.with(|s| {
                s.sends += 1;
                if out.mentions != AllowedMentions::none() {
                    s.mention_violations += 1;
                }
                if let Some(err) = s.fail_send {
                    return Err(err);
                }
                s.next += 1;
                let id = s.next;
                let title = out.template.title.clone().unwrap_or_default();
                s.messages.insert(id, (out.channel, title));
                Ok(id)
            })
        }
        async fn edit(&self, message: u64, out: &OutgoingEmbed<'_>) -> Result<(), DiscordError> {
            let gate = self.with(|s| s.gate.clone());
            if let Some((entered, release)) = gate {
                entered.notify_one();
                release.notified().await;
            }
            self.with(|s| {
                s.edits += 1;
                if out.mentions != AllowedMentions::none() {
                    s.mention_violations += 1;
                }
                if let Some(err) = s.fail_edit {
                    return Err(err);
                }
                match s.messages.get_mut(&message) {
                    Some(entry) => {
                        entry.1 = out.template.title.clone().unwrap_or_default();
                        Ok(())
                    }
                    None => Err(DiscordError::NotFound),
                }
            })
        }
        async fn delete(&self, _channel: u64, message: u64) -> Result<(), DiscordError> {
            self.with(|s| {
                s.deletes += 1;
                s.messages.remove(&message);
                Ok(())
            })
        }
    }

    /// Templates held in memory; counts every read.
    #[derive(Default)]
    pub struct MapTemplates {
        files: Mutex<HashMap<String, String>>,
        pub reads: AtomicUsize,
    }

    impl MapTemplates {
        pub fn set(&self, key: &str, json: &str) {
            self.files
                .lock()
                .unwrap()
                .insert(key.to_string(), json.to_string());
        }
    }

    #[s::async_trait]
    impl TemplateSource for MapTemplates {
        async fn read(&self, key: &str) -> Result<String, SourceError> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            self.files
                .lock()
                .unwrap()
                .get(key)
                .cloned()
                .ok_or(SourceError::NotFound)
        }
    }

    /// Records every alert code it is given.
    #[derive(Default)]
    pub struct CountAlerts(Mutex<Vec<&'static str>>);

    impl CountAlerts {
        pub fn codes(&self) -> Vec<&'static str> {
            self.0.lock().unwrap().clone()
        }
    }

    #[s::async_trait]
    impl AlertSink for CountAlerts {
        async fn alert(&self, code: &'static str) {
            self.0.lock().unwrap().push(code);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::embeds::command::{
        AllowedMentions, DirTemplateSource, DiscordError, MessageState, OutgoingEmbed,
    };
    use crate::embeds::config::Publishers;
    use crate::embeds::{posts, template};
    use crate::settings::Mode;
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicI64, Ordering};
    use tokio::sync::Notify;

    // Clearly synthetic ids.
    const OWNER: u64 = 8_101;
    const STAFF_USER: u64 = 8_102;
    const RANDO: u64 = 8_103;
    const OTHER_OWNER: u64 = 8_104;
    const HOME: u64 = 8_201;
    const OTHER_GUILD: u64 = 8_202;
    const CHAN: u64 = 8_301;
    const ALERT_CH: u64 = 8_302;
    const STAFF_ROLE: u64 = 8_401;
    const NOW: i64 = 1_700_000_000_000;
    const SENTINEL_TEXT: &str = "SENTINEL-TEMPLATE-TEXT";
    const SENTINEL_DIR: &str = "SENTINEL-DIR-NEVER-PRINTED";

    use super::fakes::{CountAlerts, FakeDiscord, MapTemplates};

    fn tpl(title: &str) -> String {
        format!(r#"{{"title":"{title}"}}"#)
    }

    fn plan(mode: Mode, publishers: Publishers, home: u64) -> EmbedPlan {
        EmbedPlan {
            config: EmbedConfig {
                mode,
                template_dir: Some(PathBuf::from(SENTINEL_DIR)),
                publishers,
            },
            home_guild: home,
            staff_role_id: Some(STAFF_ROLE),
            staff_alert_channel: Some(ALERT_CH),
        }
    }

    struct Rig {
        rt: Arc<EmbedRuntime>,
        discord: Arc<FakeDiscord>,
        templates: Arc<MapTemplates>,
        alerts: Arc<CountAlerts>,
        db: tokio_rusqlite::Connection,
    }

    fn unopened(
        plan: &EmbedPlan,
    ) -> (
        EmbedRuntime,
        Arc<FakeDiscord>,
        Arc<MapTemplates>,
        Arc<CountAlerts>,
    ) {
        let discord = FakeDiscord::new();
        let templates = Arc::new(MapTemplates::default());
        let alerts = Arc::new(CountAlerts::default());
        let rt = EmbedRuntime::from_plan(
            plan,
            Backends {
                discord: discord.clone(),
                templates: templates.clone(),
                alerts: alerts.clone(),
            },
        );
        (rt, discord, templates, alerts)
    }

    async fn rig_on(plan: EmbedPlan, db: tokio_rusqlite::Connection) -> Rig {
        let (rt, discord, templates, alerts) = unopened(&plan);
        rt.open(&db).await.expect("the store opens");
        Rig {
            rt: Arc::new(rt),
            discord,
            templates,
            alerts,
            db,
        }
    }

    async fn rig(mode: Mode, publishers: Publishers, home: u64) -> Rig {
        let db = tokio_rusqlite::Connection::open_in_memory().await.unwrap();
        rig_on(plan(mode, publishers, home), db).await
    }

    async fn live() -> Rig {
        rig(Mode::Live, Publishers::OwnerOnly, HOME).await
    }

    fn owner() -> Caller {
        Caller {
            user: OWNER,
            guild: HOME,
            guild_owner: OWNER,
            role_ids: vec![],
        }
    }

    fn post_call(key: &str) -> Call {
        Call::Post {
            key: key.to_string(),
            channel: CHAN,
            recreate: false,
        }
    }

    fn sync_call(key: Option<&str>) -> Call {
        Call::Sync {
            key: key.map(str::to_string),
            recreate: false,
        }
    }

    async fn run(rig: &Rig, caller: &Caller, call: &Call) -> String {
        rig.rt.dispatch(caller, call, NOW).await.text().to_string()
    }

    async fn stored(db: &tokio_rusqlite::Connection) -> Vec<posts::StoredPost> {
        db.call(|c| posts::list(c)).await.unwrap()
    }

    async fn keys(rig: &Rig) -> Vec<String> {
        stored(&rig.db)
            .await
            .into_iter()
            .map(|row| row.record.key)
            .collect()
    }

    fn assert_clean(text: &str) {
        for forbidden in [SENTINEL_TEXT, SENTINEL_DIR] {
            assert!(!text.contains(forbidden), "{forbidden} leaked: {text}");
        }
        for id in [
            OWNER,
            STAFF_USER,
            RANDO,
            OTHER_OWNER,
            HOME,
            OTHER_GUILD,
            CHAN,
            ALERT_CH,
            STAFF_ROLE,
            9_001,
            9_002,
        ] {
            assert!(!text.contains(&id.to_string()), "id {id} leaked: {text}");
        }
    }

    // ---- /embed post, sync, list through the runtime ---------------------------------------

    #[tokio::test]
    async fn post_creates_then_is_a_no_op_then_edits_the_same_message() {
        let r = live().await;
        r.templates.set("rules", &tpl("v1"));
        let text = run(&r, &owner(), &post_call("rules")).await;
        assert!(
            text.contains("posted") && text.contains("key=rules"),
            "{text}"
        );
        assert_eq!(r.discord.with(|s| s.sends), 1);
        assert_eq!(keys(&r).await, vec!["rules"]);

        let text = run(&r, &owner(), &post_call("rules")).await;
        assert!(text.contains("unchanged"), "{text}");
        assert_eq!(r.discord.writes(), 1, "an unchanged post sends nothing");

        r.templates.set("rules", &tpl("v2"));
        let text = run(&r, &owner(), &post_call("rules")).await;
        assert!(text.contains("edited"), "{text}");
        assert_eq!(r.discord.with(|s| (s.sends, s.edits)), (1, 1));
        assert_eq!(r.discord.with(|s| s.mention_violations), 0);
        assert!(r.alerts.codes().is_empty());
    }

    #[tokio::test]
    async fn sync_edits_recorded_posts_and_never_creates() {
        let r = live().await;
        let text = run(&r, &owner(), &sync_call(Some("rules"))).await;
        assert!(text.contains("not_recorded"), "{text}");
        assert_eq!(r.discord.writes(), 0);

        r.templates.set("rules", &tpl("v1"));
        r.templates.set("faq", &tpl("f1"));
        run(&r, &owner(), &post_call("rules")).await;
        run(&r, &owner(), &post_call("faq")).await;
        r.templates.set("rules", &tpl("v2"));
        let text = run(&r, &owner(), &sync_call(None)).await;
        assert!(
            text.contains("edited=1") && text.contains("unchanged=1"),
            "{text}"
        );
        assert_eq!(r.discord.with(|s| (s.sends, s.edits)), (2, 1));
    }

    #[tokio::test]
    async fn list_names_keys_only_and_stays_within_the_reply_limit() {
        let r = live().await;
        let text = run(&r, &owner(), &Call::List).await;
        assert!(text.contains("0 posts"), "{text}");
        for index in 0..120 {
            let key = format!("key-{index:03}");
            r.templates.set(&key, &tpl("t"));
            run(&r, &owner(), &post_call(&key)).await;
        }
        let text = run(&r, &owner(), &Call::List).await;
        assert!(
            text.contains("120 posts") && text.contains("key-000"),
            "{text}"
        );
        assert!(
            text.contains("more"),
            "the long list is cut with a count: {text}"
        );
        assert!(text.chars().count() <= 2000, "{}", text.chars().count());
        assert!(
            !text.contains("<#") && !text.contains("hash"),
            "no channel, message or hash"
        );
        assert_clean(&text);
    }

    // ---- who may call, and from where --------------------------------------------------------

    #[tokio::test]
    async fn a_call_from_another_guild_reads_writes_and_sends_nothing() {
        let r = live().await;
        r.templates.set("rules", &tpl("v1"));
        let foreign = Caller {
            user: OTHER_OWNER,
            guild: OTHER_GUILD,
            guild_owner: OTHER_OWNER,
            role_ids: vec![],
        };
        for call in [
            post_call("rules"),
            sync_call(Some("rules")),
            sync_call(None),
            Call::List,
        ] {
            let text = run(&r, &foreign, &call).await;
            assert!(
                text.contains("denied") && text.contains("other_guild"),
                "{call:?}: {text}"
            );
            assert_clean(&text);
        }
        assert_eq!(
            r.templates.reads.load(Ordering::SeqCst),
            0,
            "no template read"
        );
        assert_eq!(r.discord.calls(), 0, "no Discord call");
        assert!(keys(&r).await.is_empty(), "no record");
        assert!(r.alerts.codes().is_empty(), "no alert");
        // The home guild still works afterwards.
        assert!(run(&r, &owner(), &post_call("rules"))
            .await
            .contains("posted"));
    }

    #[tokio::test]
    async fn an_unset_or_zero_home_guild_denies_everything() {
        for home in [0, HOME + 1] {
            let r = rig(Mode::Live, Publishers::OwnerOnly, home).await;
            r.templates.set("rules", &tpl("v1"));
            for call in [post_call("rules"), sync_call(None), Call::List] {
                let text = run(&r, &owner(), &call).await;
                assert!(text.contains("denied"), "home={home} {call:?}: {text}");
            }
            assert_eq!(r.templates.reads.load(Ordering::SeqCst), 0);
            assert_eq!(r.discord.calls(), 0);
            assert!(keys(&r).await.is_empty());
        }
        let r = rig(Mode::Live, Publishers::OwnerOnly, 0).await;
        assert!(run(&r, &owner(), &Call::List)
            .await
            .contains("no_home_guild"));
    }

    #[tokio::test]
    async fn owner_is_the_owner_of_the_calling_guild_and_staff_needs_the_widened_setting() {
        let r = live().await;
        r.templates.set("rules", &tpl("v1"));
        let rando = Caller {
            user: RANDO,
            guild: HOME,
            guild_owner: OWNER,
            role_ids: vec![],
        };
        let staff = Caller {
            user: STAFF_USER,
            guild: HOME,
            guild_owner: OWNER,
            role_ids: vec![STAFF_ROLE],
        };
        let unknown_owner = Caller {
            guild_owner: 0,
            ..owner()
        };
        for who in [rando.clone(), staff.clone(), unknown_owner] {
            let text = run(&r, &who, &post_call("rules")).await;
            assert!(text.contains("denied"), "{who:?}: {text}");
        }
        assert_eq!(r.discord.calls(), 0);

        let wide = rig(Mode::Live, Publishers::Staff, HOME).await;
        wide.templates.set("rules", &tpl("v1"));
        assert!(run(&wide, &rando, &post_call("rules"))
            .await
            .contains("denied"));
        assert!(run(&wide, &staff, &post_call("rules"))
            .await
            .contains("posted"));
        let wrong_role = Caller {
            role_ids: vec![STAFF_ROLE + 1],
            ..staff
        };
        assert!(run(&wide, &wrong_role, &sync_call(None))
            .await
            .contains("denied"));
    }

    // ---- shadow --------------------------------------------------------------------------

    #[tokio::test]
    async fn shadow_sends_edits_deletes_writes_and_alerts_nothing() {
        let db = tokio_rusqlite::Connection::open_in_memory().await.unwrap();
        let first = rig_on(plan(Mode::Live, Publishers::OwnerOnly, HOME), db.clone()).await;
        first.templates.set("rules", &tpl("v1"));
        run(&first, &owner(), &post_call("rules")).await;
        let before = stored(&db).await;
        assert_eq!(before.len(), 1);

        let r = rig_on(plan(Mode::Shadow, Publishers::OwnerOnly, HOME), db.clone()).await;
        // The same Discord messages as the live run, so the recorded post is found.
        let messages = first.discord.with(|s| s.messages.clone());
        r.discord.with(|s| s.messages = messages);
        r.templates.set("rules", &tpl("v2"));
        r.templates.set("new", &tpl("n1"));
        r.discord.with(|s| {
            s.fail_send = Some(DiscordError::Failed);
            s.fail_edit = Some(DiscordError::Failed);
        });
        let text = run(&r, &owner(), &post_call("new")).await;
        assert!(
            text.contains("[shadow]") && text.contains("would_post"),
            "{text}"
        );
        let text = run(&r, &owner(), &post_call("rules")).await;
        assert!(text.contains("would_edit"), "{text}");
        let text = run(&r, &owner(), &sync_call(None)).await;
        assert!(
            text.contains("[shadow]") && text.contains("would_edit=1"),
            "{text}"
        );
        assert_eq!(r.discord.writes(), 0, "no send, edit or delete");
        assert!(
            r.alerts.codes().is_empty(),
            "no alert, even where Discord would fail"
        );
        assert_eq!(
            before,
            stored(&db).await,
            "the stored records did not change"
        );
        assert!(run(&r, &owner(), &Call::List).await.contains("1 posts"));
    }

    // ---- failures reach staff as codes -----------------------------------------------------

    #[tokio::test]
    async fn a_failed_discord_call_is_a_code_in_the_reply_and_one_alert_per_call() {
        let r = live().await;
        r.templates.set("rules", &tpl("v1"));
        r.discord.with(|s| s.fail_send = Some(DiscordError::Failed));
        let text = run(&r, &owner(), &post_call("rules")).await;
        assert!(text.contains("discord_failed"), "{text}");
        assert_eq!(r.alerts.codes(), vec!["discord_failed"]);
        assert!(
            keys(&r).await.is_empty(),
            "nothing is recorded for a failed send"
        );

        r.discord
            .with(|s| s.fail_send = Some(DiscordError::Forbidden));
        let text = run(&r, &owner(), &post_call("rules")).await;
        assert!(text.contains("discord_forbidden"), "{text}");
        assert_eq!(
            r.alerts.codes(),
            vec!["discord_failed", "discord_forbidden"]
        );

        r.discord.with(|s| s.fail_send = None);
        assert!(run(&r, &owner(), &post_call("rules"))
            .await
            .contains("posted"));
        assert_eq!(r.alerts.codes().len(), 2, "a success alerts nothing");

        r.templates.set("rules", &tpl("v2"));
        r.discord.with(|s| s.fail_edit = Some(DiscordError::Failed));
        let text = run(&r, &owner(), &sync_call(Some("rules"))).await;
        assert!(text.contains("discord_failed"), "{text}");
        assert_eq!(r.alerts.codes().len(), 3);
        for code in r.alerts.codes() {
            assert_clean(code);
        }
    }

    #[tokio::test]
    async fn a_refusal_is_not_a_failure_and_alerts_nothing() {
        let r = live().await;
        let missing = run(&r, &owner(), &post_call("missing")).await;
        assert!(missing.contains("template_not_found"), "{missing}");
        let hostile = run(&r, &owner(), &post_call("../x")).await;
        assert!(hostile.contains("invalid_key"), "{hostile}");
        r.templates.set("bad", "{not json");
        let bad = run(&r, &owner(), &post_call("bad")).await;
        assert!(bad.contains("template_invalid"), "{bad}");
        assert!(r.alerts.codes().is_empty());
        assert_eq!(r.discord.calls(), 0);
    }

    #[tokio::test]
    async fn each_template_and_key_refusal_has_its_own_code() {
        let r = live().await;
        r.templates.set("bad", "{not json");
        let cases = [
            ("missing", "template_not_found"),
            ("bad", "template_invalid"),
            ("../secret", "invalid_key"),
            ("C:\\x", "invalid_key"),
        ];
        for (key, code) in cases {
            let text = run(&r, &owner(), &post_call(key)).await;
            assert!(text.contains(code), "{key}: {text}");
            assert!(
                !text.contains("secret") && !text.contains("C:"),
                "hostile key echoed: {text}"
            );
        }
    }

    #[tokio::test]
    async fn the_same_key_twice_at_once_is_busy_and_the_first_still_finishes() {
        let r = live().await;
        r.templates.set("rules", &tpl("v1"));
        run(&r, &owner(), &post_call("rules")).await;
        r.templates.set("rules", &tpl("v2"));
        let (entered, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        r.discord
            .with(|s| s.gate = Some((entered.clone(), release.clone())));
        let rt = r.rt.clone();
        let first = tokio::spawn(async move {
            rt.dispatch(&owner(), &sync_call(Some("rules")), NOW)
                .await
                .text()
                .to_string()
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), entered.notified())
            .await
            .expect("the first call reaches Discord");
        let text = run(&r, &owner(), &post_call("rules")).await;
        assert!(text.contains("busy"), "{text}");
        assert!(r.alerts.codes().is_empty(), "busy is a refusal");
        release.notify_one();
        let text = first.await.unwrap();
        assert!(text.contains("edited"), "{text}");
        assert_eq!(r.discord.with(|s| (s.sends, s.edits)), (1, 1));
    }

    #[tokio::test]
    async fn before_the_store_is_open_every_call_is_disabled_and_touches_nothing() {
        let (rt, discord, templates, _) = unopened(&plan(Mode::Live, Publishers::OwnerOnly, HOME));
        templates.set("rules", &tpl("v1"));
        for call in [post_call("rules"), sync_call(None), Call::List] {
            let text = rt.dispatch(&owner(), &call, NOW).await.text().to_string();
            assert!(text.contains("disabled"), "{text}");
        }
        assert_eq!(discord.calls(), 0);
        assert_eq!(templates.reads.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn replies_and_alerts_carry_no_id_path_or_template_text() {
        let r = live().await;
        r.templates.set("rules", &tpl(SENTINEL_TEXT));
        r.templates
            .set("bad", &format!("{{\"title\":\"{SENTINEL_TEXT}\", nope"));
        let mut texts = Vec::new();
        for call in [
            post_call("rules"),
            post_call("rules"),
            post_call("bad"),
            post_call("../.."),
            sync_call(None),
            Call::List,
        ] {
            texts.push(run(&r, &owner(), &call).await);
        }
        r.discord.with(|s| s.fail_send = Some(DiscordError::Failed));
        r.templates.set("rules-2", &tpl(SENTINEL_TEXT));
        texts.push(run(&r, &owner(), &post_call("rules-2")).await);
        for text in texts.iter().map(String::as_str).chain(r.alerts.codes()) {
            assert_clean(text);
        }
        // The run really did something: it is not clean because nothing happened.
        assert!(
            texts[0].contains("posted") && texts[1].contains("unchanged"),
            "{texts:?}"
        );
        assert!(texts[2].contains("template_invalid") && texts[3].contains("invalid_key"));
        assert!(texts[5].contains("1 posts"), "{texts:?}");
        assert!(texts[6].contains("discord_failed"), "{texts:?}");
        assert_eq!(r.alerts.codes(), vec!["discord_failed"]);
    }

    // ---- the template reader never builds a path from an unchecked key ---------------------

    #[derive(Default)]
    struct Recording {
        keys: Mutex<Vec<String>>,
    }

    #[s::async_trait]
    impl TemplateSource for Recording {
        async fn read(&self, key: &str) -> Result<String, SourceError> {
            self.keys.lock().unwrap().push(key.to_string());
            Ok("{}".to_string())
        }
    }

    fn hostile_keys() -> Vec<String> {
        let mut keys: Vec<String> = [
            "",
            "..",
            ".",
            "../secret",
            "..\\secret",
            "../../etc/passwd",
            "/etc/passwd",
            "\\\\server\\share\\x",
            "C:\\Windows\\win",
            "c:x",
            "C:",
            "c:/x",
            "con",
            "CON",
            "nul",
            "aux",
            "prn",
            "com1",
            "COM9",
            "lpt1",
            "a/b",
            "a\\b",
            "a.b",
            "a b",
            "Rules",
            "rules.json",
            "rules\0",
            "rules\n",
            "-rules",
            "_rules",
            "é",
            "con.txt",
            "a:b",
            "a*b",
            "..%2f",
            "%2e%2e",
            "~",
            "rules\u{202e}",
            "rules/",
            "rules ",
            "rules.",
            "ru\0les",
        ]
        .iter()
        .map(|k| k.to_string())
        .collect();
        keys.push("a".repeat(65));
        keys
    }

    #[tokio::test]
    async fn hostile_keys_never_reach_the_file_reader() {
        let inner = Arc::new(Recording::default());
        let guarded = GuardedTemplates::new(inner.clone());
        for key in hostile_keys() {
            assert!(guarded.read(&key).await.is_err(), "{key:?} was accepted");
        }
        assert!(
            inner.keys.lock().unwrap().is_empty(),
            "{:?}",
            inner.keys.lock().unwrap()
        );
        for key in ["rules", "rules-2", "a_b", "7days", &"a".repeat(64)] {
            assert!(guarded.read(key).await.is_ok(), "{key}");
        }
        assert_eq!(inner.keys.lock().unwrap().len(), 5);
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("w3b-tests")
            .join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[tokio::test]
    async fn on_a_real_directory_only_the_named_file_under_it_can_be_read() {
        let root = scratch("template-dir");
        let dir = root.join("templates");
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("rules.json"), tpl("ok")).unwrap();
        std::fs::write(dir.join("sub").join("inner.json"), "INNER").unwrap();
        std::fs::write(root.join("secret.json"), "SECRET").unwrap();
        std::fs::write(root.join("secret"), "SECRET").unwrap();
        let guarded = GuardedTemplates::new(Arc::new(DirTemplateSource::new(dir.clone())));
        assert_eq!(guarded.read("rules").await, Ok(tpl("ok")));
        assert_eq!(guarded.read("absent").await, Err(SourceError::NotFound));
        let mut attempts = hostile_keys();
        attempts.extend([
            "../secret".to_string(),
            "sub/inner".to_string(),
            "sub\\inner".to_string(),
            root.join("secret").to_string_lossy().into_owned(),
            dir.join("rules").to_string_lossy().into_owned(),
            dir.join("rules.json").to_string_lossy().into_owned(),
        ]);
        for key in attempts {
            match guarded.read(&key).await {
                Err(SourceError::Unreadable) => {}
                other => panic!("{key:?} gave {other:?}"),
            }
        }
        // A directory or an over-long file under a plain name is still refused.
        std::fs::create_dir_all(dir.join("folder.json")).unwrap();
        assert_eq!(guarded.read("folder").await, Err(SourceError::Unreadable));
        std::fs::write(dir.join("big.json"), vec![b' '; 300 * 1024]).unwrap();
        assert_eq!(guarded.read("big").await, Err(SourceError::TooLarge));
    }

    // ---- the alert sink --------------------------------------------------------------------

    #[derive(Clone, Default)]
    struct Clock(Arc<AtomicI64>);

    impl UnixClock for Clock {
        fn now_secs(&self) -> i64 {
            self.0.load(Ordering::SeqCst)
        }
    }

    #[derive(Clone, Default)]
    struct Posts(Arc<Mutex<Vec<(u64, String)>>>);

    impl AlertPost for Posts {
        fn post(&self, channel_id: u64, text: &str) {
            self.0.lock().unwrap().push((channel_id, text.to_string()));
        }
    }

    #[tokio::test]
    async fn an_alert_is_words_naming_embeds_and_goes_to_the_alert_channel() {
        let (clock, posts) = (Clock::default(), Posts::default());
        let sink = FloodAlerts::new(Some(ALERT_CH), clock, posts.clone());
        sink.alert("discord_failed").await;
        assert_eq!(
            *posts.0.lock().unwrap(),
            vec![(ALERT_CH, "embeds alert: discord failed".to_string())]
        );
    }

    #[tokio::test]
    async fn the_same_code_is_held_back_for_300_seconds_and_other_codes_are_not() {
        let (clock, posts) = (Clock::default(), Posts::default());
        let sink = FloodAlerts::new(Some(ALERT_CH), clock.clone(), posts.clone());
        let count = || posts.0.lock().unwrap().len();
        sink.alert("discord_failed").await;
        clock.0.store(299, Ordering::SeqCst);
        sink.alert("discord_failed").await;
        assert_eq!(count(), 1, "held back");
        sink.alert("store_failed").await;
        assert_eq!(count(), 2, "another code is its own alert");
        clock.0.store(300, Ordering::SeqCst);
        sink.alert("discord_failed").await;
        assert_eq!(count(), 3, "let through again after the window");
    }

    #[tokio::test]
    async fn without_an_alert_channel_nothing_is_posted() {
        let (clock, posts) = (Clock::default(), Posts::default());
        let sink = FloodAlerts::new(None, clock, posts.clone());
        for code in ["discord_failed", "store_failed", "discord_forbidden"] {
            sink.alert(code).await;
        }
        assert!(posts.0.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_seeded_alert_sequence_never_sends_one_code_twice_inside_a_window() {
        const CODES: [&str; 4] = [
            "discord_failed",
            "discord_forbidden",
            "store_failed",
            "posted_not_recorded",
        ];
        let (clock, posts) = (Clock::default(), Posts::default());
        let sink = FloodAlerts::new(Some(ALERT_CH), clock.clone(), posts.clone());
        let mut seed: u64 = 0x2545_F491_4F6C_DD1D;
        let mut next = move || {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            seed >> 33
        };
        let mut last_sent: HashMap<&str, i64> = HashMap::new();
        let mut expected = 0usize;
        let mut now = 0i64;
        for _ in 0..600 {
            now += (next() % 120) as i64;
            clock.0.store(now, Ordering::SeqCst);
            let code = CODES[(next() % 4) as usize];
            if last_sent.get(code).is_none_or(|at| now - at >= 300) {
                last_sent.insert(code, now);
                expected += 1;
            }
            sink.alert(code).await;
            assert_eq!(
                posts.0.lock().unwrap().len(),
                expected,
                "at {now} for {code}"
            );
        }
        assert!(expected > 4, "the sequence exercised both outcomes");
    }

    // ---- the store is opened once the core database is up ----------------------------------

    #[tokio::test]
    async fn the_hook_creates_the_table_through_the_features_trait() {
        let db = tokio_rusqlite::Connection::open_in_memory().await.unwrap();
        let (rt, ..) = unopened(&plan(Mode::Live, Publishers::OwnerOnly, HOME));
        let hook = EmbedHook::new(Arc::new(rt));
        let hook: &dyn Feature<u8, u16> = &hook;
        assert_eq!(hook.name(), "embeds");
        assert!(hook.enabled() && hook.needs_core_db());
        assert_eq!(hook.core_db_ready(&db).await, Ok(()));
        let tables: i64 = db
            .call(|c| {
                c.query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE name = 'managed_posts'",
                    [],
                    |row| row.get(0),
                )
            })
            .await
            .unwrap();
        assert_eq!(tables, 1);
        let mut registry = crate::jobs::runner::Registry::new();
        hook.register_jobs(&mut registry).unwrap();
        assert!(registry.is_empty(), "embeds register no job kind");
    }

    #[tokio::test]
    async fn a_store_that_cannot_be_prepared_is_a_stable_code_and_the_runtime_stays_closed() {
        let db = tokio_rusqlite::Connection::open_in_memory().await.unwrap();
        db.call(|c| c.execute_batch("CREATE VIEW managed_posts AS SELECT 1 AS x;"))
            .await
            .unwrap();
        let (rt, ..) = unopened(&plan(Mode::Live, Publishers::OwnerOnly, HOME));
        assert_eq!(rt.open(&db).await, Err("sqlite_error"));
        let text = rt
            .dispatch(&owner(), &Call::List, NOW)
            .await
            .text()
            .to_string();
        assert!(text.contains("disabled"), "{text}");
    }

    // ---- the real serenity adapter over a loopback server (no network) ---------------------

    type Seen = Arc<Mutex<Vec<String>>>;

    /// A server on the loopback interface. Each request gets the next canned (status, body);
    /// every raw request is recorded.
    async fn mock(responses: Vec<(u16, String)>) -> (String, Seen) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let seen: Seen = Arc::default();
        let log = seen.clone();
        tokio::spawn(async move {
            let mut queue = responses.into_iter();
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut raw = Vec::new();
                let mut buf = [0u8; 4096];
                loop {
                    let n = socket.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&raw).to_string();
                    if let Some(split) = text.find("\r\n\r\n") {
                        let length = text[..split]
                            .lines()
                            .find_map(|line| {
                                line.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                            })
                            .unwrap_or(0);
                        if raw.len() >= split + 4 + length {
                            break;
                        }
                    }
                }
                log.lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&raw).to_string());
                let (status, body) = queue.next().unwrap_or((500, "{}".to_string()));
                let reply = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(reply.as_bytes()).await;
                let _ = socket.shutdown().await;
            }
        });
        (base, seen)
    }

    fn message_json(id: u64) -> String {
        format!(
            r#"{{"id":"{id}","channel_id":"{CHAN}","author":{{"id":"1","username":"bot","discriminator":"0","avatar":null,"bot":true}},"content":"","timestamp":"2020-01-01T00:00:00.000000+00:00","edited_timestamp":null,"tts":false,"mention_everyone":false,"mentions":[],"mention_roles":[],"attachments":[],"embeds":[],"pinned":false,"type":0}}"#
        )
    }

    fn adapter(base: &str) -> SerenityDiscord {
        let http = s::HttpBuilder::new("synthetic-token")
            .proxy(base)
            .ratelimiter_disabled(true)
            .build();
        SerenityDiscord {
            http: Arc::new(http),
        }
    }

    fn body_of(raw: &str) -> serde_json::Value {
        let body = raw.split("\r\n\r\n").nth(1).unwrap_or("");
        serde_json::from_str(body).unwrap_or(serde_json::Value::Null)
    }

    fn out<'a>(template: &'a template::EmbedTemplate) -> OutgoingEmbed<'a> {
        OutgoingEmbed {
            channel: CHAN,
            template,
            mentions: AllowedMentions::none(),
        }
    }

    #[tokio::test]
    async fn the_real_adapter_sends_and_edits_with_empty_allowed_mentions_and_deletes() {
        let (base, seen) = mock(vec![
            (200, message_json(9_001)),
            (200, message_json(9_001)),
            (204, String::new()),
            (200, message_json(9_001)),
        ])
        .await;
        let discord = adapter(&base);
        let template = template::load(&tpl("hello @everyone")).unwrap();
        assert_eq!(discord.send(&out(&template)).await, Ok(9_001));
        assert_eq!(discord.edit(9_001, &out(&template)).await, Ok(()));
        assert_eq!(discord.delete(CHAN, 9_001).await, Ok(()));
        assert_eq!(
            discord.message_state(CHAN, 9_001).await,
            Ok(MessageState::Present)
        );
        let seen = seen.lock().unwrap().clone();
        let first_line = |raw: &str| raw.lines().next().unwrap_or("").to_string();
        assert_eq!(
            first_line(&seen[0]),
            format!("POST /api/v10/channels/{CHAN}/messages HTTP/1.1")
        );
        assert_eq!(
            first_line(&seen[1]),
            format!("PATCH /api/v10/channels/{CHAN}/messages/9001 HTTP/1.1")
        );
        assert_eq!(
            first_line(&seen[2]),
            format!("DELETE /api/v10/channels/{CHAN}/messages/9001 HTTP/1.1")
        );
        assert_eq!(
            first_line(&seen[3]),
            format!("GET /api/v10/channels/{CHAN}/messages/9001 HTTP/1.1")
        );
        for raw in &seen[..2] {
            let mentions = &body_of(raw)["allowed_mentions"];
            assert_eq!(mentions["parse"], serde_json::json!([]), "{raw}");
            assert_eq!(mentions["users"], serde_json::json!([]), "{raw}");
            assert_eq!(mentions["roles"], serde_json::json!([]), "{raw}");
        }
    }

    #[tokio::test]
    async fn the_real_adapter_reports_a_missing_message_or_permission_as_a_stable_class() {
        let unknown = r#"{"code":10008,"message":"Unknown Message"}"#.to_string();
        let missing_access = r#"{"code":50001,"message":"Missing Access"}"#.to_string();
        let (base, _) = mock(vec![
            (404, unknown.clone()),
            (403, missing_access.clone()),
            (500, "{}".to_string()),
            (404, unknown),
            (403, missing_access.clone()),
            (403, missing_access),
        ])
        .await;
        let discord = adapter(&base);
        let template = template::load(&tpl("t")).unwrap();
        assert_eq!(
            discord.message_state(CHAN, 9_001).await,
            Ok(MessageState::Missing)
        );
        assert_eq!(
            discord.message_state(CHAN, 9_001).await,
            Err(DiscordError::Forbidden)
        );
        assert_eq!(
            discord.message_state(CHAN, 9_001).await,
            Err(DiscordError::Failed)
        );
        assert_eq!(
            discord.edit(9_001, &out(&template)).await,
            Err(DiscordError::NotFound)
        );
        assert_eq!(
            discord.send(&out(&template)).await,
            Err(DiscordError::Forbidden)
        );
        assert_eq!(
            discord.delete(CHAN, 9_001).await,
            Err(DiscordError::Forbidden)
        );
    }
}

//! Inert until wired: the only effects are through the repository and explicit ports.
use super::policy::{
    count_stars, decide, render_post, ChannelFacts, Decision, Event, Mode, PostPlan, Reactor, Row,
    RowState, SourceFacts, StarboardSettings, JUMP_URL_PREFIX,
};
use super::repository::{Message, RepoError, Repository, StoredRow, SWEEP_LIMIT};
use std::future::Future;

const GRACE: i64 = 600;
const WEEK: i64 = 7 * 24 * 60 * 60;
const BOARD_WINDOW: u8 = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PostFailure {
    RateLimited(u64),
    Forbidden,
    NotFound,
    Transient,
    ReconcileGap,
}

impl PostFailure {
    pub fn code(self) -> &'static str {
        match self {
            Self::RateLimited(_) => "starboard_rate_limited",
            Self::Forbidden => "starboard_forbidden",
            Self::NotFound => "starboard_not_found",
            Self::Transient => "starboard_transient",
            Self::ReconcileGap => "starboard_reconcile_gap",
        }
    }
}

pub struct Snapshot {
    pub channel: ChannelFacts,
    pub author: u64,
    pub reactors: Vec<Reactor>,
    pub source: SourceFacts,
}

pub trait StarSource {
    /// Read current facts and reactors for the standard Unicode star only. `NotFound` means
    /// definitively absent, never merely unreadable.
    fn read(&self, msg: Message) -> impl Future<Output = Result<Snapshot, PostFailure>> + Send;
    /// False means definitively absent. Unreadable (including uncertain 404s) is an error.
    fn exists(&self, msg: Message) -> impl Future<Output = Result<bool, PostFailure>> + Send;
}

#[derive(Clone, Copy)]
pub struct Attempt {
    pub source: Message,
    pub at: i64,
}

pub trait BoardPoster {
    fn post(&self, plan: PostPlan) -> impl Future<Output = Result<u64, PostFailure>> + Send;
    fn edit_count(
        &self,
        board: u64,
        count: u32,
    ) -> impl Future<Output = Result<(), PostFailure>> + Send;
    fn delete(&self, board: u64) -> impl Future<Output = Result<(), PostFailure>> + Send;
    /// None certifies the visible window covers the attempt; otherwise return ReconcileGap.
    fn find_post_for_source(
        &self,
        source_message: Attempt,
        limit: u8,
    ) -> impl Future<Output = Result<Option<u64>, PostFailure>> + Send;
}

pub trait Clock {
    fn now(&self) -> i64;
    fn sleep(&self, seconds: u64) -> impl Future<Output = ()> + Send;
}

pub trait StaffAlerter {
    fn alert(&mut self, code: &'static str);
}

#[derive(Debug, PartialEq, Eq)]
pub enum RuntimeError {
    Repository(RepoError),
    Discord(PostFailure),
    PostRejected(PostFailure),
}

impl From<RepoError> for RuntimeError {
    fn from(value: RepoError) -> Self {
        Self::Repository(value)
    }
}

impl RuntimeError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Repository(e) => e.code(),
            Self::Discord(e) => e.code(),
            Self::PostRejected(_) => "starboard_post_failed",
        }
    }
}

impl std::fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}

impl std::error::Error for RuntimeError {}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Sweep {
    pub checked: usize,
    pub skipped: usize,
}

pub struct Runtime<S, P, C, A> {
    repo: Repository,
    source: S,
    poster: P,
    clock: C,
    staff: A,
    settings: StarboardSettings,
    home: Option<u64>,
    shadow_alert_at: Option<i64>,
    pub shadow_actions: u64,
    sweep_cursor: String,
}

enum Recovered {
    Ready(Option<StoredRow>),
    Wait,
}

// Confirmed cleanup works on a previously admitted row; current privacy exclusions cannot
// justify leaving the old copy behind. These facts are never used to admit a new copy.
fn tracked_facts(channel_id: u64) -> ChannelFacts {
    ChannelFacts {
        channel_id,
        category_id: None,
        is_dm: false,
        is_ticket: false,
        is_log_excluded: false,
        is_unknown: false,
    }
}

impl<S: StarSource, P: BoardPoster, C: Clock, A: StaffAlerter> Runtime<S, P, C, A> {
    pub fn new(
        repo: Repository,
        source: S,
        poster: P,
        clock: C,
        staff: A,
        settings: StarboardSettings,
        home: Option<u64>,
    ) -> Self {
        Self {
            repo,
            source,
            poster,
            clock,
            staff,
            settings,
            home,
            shadow_alert_at: None,
            shadow_actions: 0,
            sweep_cursor: String::new(),
        }
    }

    fn enabled(&self) -> bool {
        self.settings.mode != Mode::Off
            && self.settings.channel_id.is_some_and(|id| id != 0)
            && self.home.is_some_and(|id| id != 0)
    }

    fn accepts(&self, msg: Message) -> bool {
        self.enabled() && self.home == Some(msg.guild) && msg.channel != 0 && msg.id != 0
    }

    fn shadow(&mut self, decision: Decision, now: i64) {
        if !matches!(decision, Decision::NoAction | Decision::Ignore(_)) {
            self.shadow_actions = self.shadow_actions.saturating_add(1);
        }
        if decision == Decision::Post
            && self
                .shadow_alert_at
                .is_none_or(|t| now.saturating_sub(t) >= 3600)
        {
            self.shadow_alert_at = Some(now);
            self.staff.alert("starboard_would_post");
        }
    }

    async fn failure(&mut self, error: PostFailure) -> RuntimeError {
        if let PostFailure::RateLimited(secs) = error {
            self.clock.sleep(secs.min(60)).await;
        }
        RuntimeError::Discord(error)
    }

    async fn recover(&mut self, msg: Message, now: i64) -> Result<Recovered, RuntimeError> {
        let row = self.repo.get(msg.guild, msg.id)?;
        let Some(stored) = row.as_ref() else {
            return Ok(Recovered::Ready(None));
        };
        if stored.source != msg {
            return Err(RepoError::InvalidInput.into());
        }
        if self.settings.mode != Mode::Live || stored.row.state != RowState::Pending {
            return Ok(Recovered::Ready(row));
        }
        let Some(at) = stored.attempt_at else {
            return Ok(Recovered::Ready(row));
        };
        match self
            .poster
            .find_post_for_source(Attempt { source: msg, at }, BOARD_WINDOW)
            .await
        {
            Ok(Some(board)) => {
                self.repo.finish_post(msg, board, now, Some(at))?;
                let current = self.repo.get(msg.guild, msg.id)?;
                match current {
                    Some(s) if s.row.state != RowState::Pending => Ok(Recovered::Ready(Some(s))),
                    // A concurrent deletion may have erased the row; never replay a stale Post.
                    _ => Ok(Recovered::Wait),
                }
            }
            Ok(None) if now.saturating_sub(at) >= GRACE && stored.gap_at.is_none() => {
                Ok(Recovered::Ready(row))
            }
            Ok(None) => Ok(Recovered::Wait),
            Err(PostFailure::ReconcileGap) => {
                if self.repo.record_gap(msg, at, now)? {
                    self.staff.alert(PostFailure::ReconcileGap.code());
                }
                Ok(Recovered::Wait)
            }
            Err(error) => Err(self.failure(error).await),
        }
    }

    pub async fn on_star_change(&mut self, msg: Message) -> Result<(), RuntimeError> {
        if !self.accepts(msg) {
            return Ok(());
        }
        let snapshot = self.source.read(msg).await;
        let now = self.clock.now();
        let result = match self.recover(msg, now).await {
            Ok(Recovered::Ready(row)) => self.stars(msg, row, snapshot, now).await,
            Ok(Recovered::Wait) => match snapshot {
                Err(error) if error != PostFailure::NotFound => Err(self.failure(error).await),
                _ => Ok(()),
            },
            Err(error) => Err(error),
        };
        self.report(&result);
        result
    }

    async fn stars(
        &mut self,
        msg: Message,
        row: Option<StoredRow>,
        snapshot: Result<Snapshot, PostFailure>,
        now: i64,
    ) -> Result<(), RuntimeError> {
        let snapshot = match snapshot {
            Ok(snapshot) => snapshot,
            Err(PostFailure::NotFound) => return self.remove_source(msg, row, now).await,
            Err(error) => return Err(self.failure(error).await),
        };
        if snapshot.channel.channel_id != msg.channel {
            return Err(RepoError::InvalidInput.into());
        }
        let count = count_stars(&snapshot.reactors, snapshot.author);
        let event = Event::StarsChanged { count };
        let decision = decide(
            event,
            row.as_ref().map(|s| &s.row),
            &self.settings,
            snapshot.channel,
        );
        if self.settings.mode == Mode::Shadow {
            self.shadow(decision, now);
            return Ok(());
        }
        match decision {
            Decision::Post => {
                self.post(msg, row, count, plan(msg, snapshot.source, count))
                    .await?;
            }
            _ => {
                if let Some(row) = row {
                    if let Decision::UpdateCount(count) = decision {
                        self.repo.update_count(msg, count, now)?;
                    }
                    if let Some(board) = row
                        .row
                        .board_message
                        .filter(|_| row.row.state == RowState::Posted)
                    {
                        // An interrupted edit makes the actual display unknown, even if the
                        // latest count matches what was last known to be displayed.
                        if !matches!(decision, Decision::Ignore(_))
                            && row.shown_count != Some(count)
                        {
                            self.edit(msg, board, count).await?;
                        }
                    } else if row.row.state == RowState::Pending {
                        if let Some(at) = row.attempt_at {
                            self.repo.clear_attempt(msg, at)?;
                        }
                    }
                }
            }
        }
        Ok(())
    }

    async fn post(
        &mut self,
        msg: Message,
        row: Option<StoredRow>,
        count: u32,
        rendered: PostPlan,
    ) -> Result<(), RuntimeError> {
        let expected = row.as_ref().and_then(|r| r.attempt_at);
        // Check existence again after any reconciliation wait; the snapshot could have
        // been obtained before a concurrent source-delete handler ran.
        match self.source.exists(msg).await {
            Ok(true) => {}
            Ok(false) => {
                if row.is_some() {
                    self.repo.delete_pending(msg, expected)?;
                }
                return Ok(());
            }
            Err(error) => return Err(self.failure(error).await),
        }
        let mut now = self.clock.now();
        if row.is_none() && !self.repo.insert_pending(msg, count, now)? {
            return Ok(());
        }
        // Replace an expired, reconciled claim atomically rather than strand it between writes.
        if !self.repo.claim_post(msg, expected, count, now)? {
            return Ok(());
        }
        let mut result = self.poster.post(rendered).await;
        if let Err(PostFailure::RateLimited(secs)) = result {
            self.clock.sleep(secs.min(60)).await;
            let refreshed = match self.source.read(msg).await {
                Ok(snapshot) => snapshot,
                Err(PostFailure::NotFound) => {
                    self.repo.delete_pending(msg, Some(now))?;
                    return Ok(());
                }
                Err(error) => return Err(self.failure(error).await),
            };
            if refreshed.channel.channel_id != msg.channel {
                return Err(RepoError::InvalidInput.into());
            }
            let count = count_stars(&refreshed.reactors, refreshed.author);
            let pending = Row {
                state: RowState::Pending,
                board_message: None,
                count,
            };
            if decide(
                Event::StarsChanged { count },
                Some(&pending),
                &self.settings,
                refreshed.channel,
            ) != Decision::Post
            {
                self.repo.clear_attempt(msg, now)?;
                return Ok(());
            }
            let retry = self.clock.now();
            if !self.repo.claim_post(msg, Some(now), count, retry)? {
                return Ok(());
            }
            now = retry;
            result = self.poster.post(plan(msg, refreshed.source, count)).await;
        }
        match result {
            Ok(board) => {
                self.repo
                    .finish_post(msg, board, self.clock.now(), Some(now))?;
            }
            Err(error @ (PostFailure::Forbidden | PostFailure::NotFound)) => {
                if self.repo.delete_pending(msg, Some(now))? {
                    self.staff.alert("starboard_post_failed");
                }
                return Err(RuntimeError::PostRejected(error));
            }
            Err(error) => return Err(self.failure(error).await),
        }
        Ok(())
    }

    async fn edit(&mut self, msg: Message, board: u64, count: u32) -> Result<(), RuntimeError> {
        let now = self.clock.now();
        if !self.repo.claim_edit(msg, count, now)? {
            return Ok(());
        }
        match self.poster.edit_count(board, count).await {
            Ok(()) => {
                self.repo.finish_edit(msg, count, now, self.clock.now())?;
            }
            Err(PostFailure::NotFound) => {
                self.mark_staff(msg.guild, board, now)?;
                return Err(RuntimeError::Discord(PostFailure::NotFound));
            }
            Err(error @ PostFailure::RateLimited(secs)) => {
                let due = self.clock.now().saturating_add(secs.min(60) as i64);
                self.repo.defer_edit(msg, now, due)?;
                return Err(self.failure(error).await);
            }
            Err(error) => return Err(self.failure(error).await),
        }
        Ok(())
    }

    pub async fn on_source_deleted(&mut self, msg: Message) -> Result<(), RuntimeError> {
        if !self.accepts(msg) {
            return Ok(());
        }
        let now = self.clock.now();
        let result = match self.recover(msg, now).await {
            Ok(Recovered::Ready(row)) => self.remove_source(msg, row, now).await,
            Ok(Recovered::Wait) => Ok(()),
            Err(error) => Err(error),
        };
        self.report(&result);
        result
    }

    async fn remove_source(
        &mut self,
        msg: Message,
        row: Option<StoredRow>,
        now: i64,
    ) -> Result<(), RuntimeError> {
        let Some(row) = row else {
            return Ok(());
        };
        let decision = decide(
            Event::SourceDeleted,
            Some(&row.row),
            &self.cleanup_settings(),
            tracked_facts(msg.channel),
        );
        if self.settings.mode == Mode::Shadow {
            self.shadow(decision, now);
            return Ok(());
        }
        if decision == Decision::RemovePostAndRow {
            let board = row.row.board_message.ok_or(RepoError::CorruptRow)?;
            let mut result = self.poster.delete(board).await;
            if let Err(PostFailure::RateLimited(secs)) = result {
                self.clock.sleep(secs.min(60)).await;
                result = self.poster.delete(board).await;
            }
            match result {
                Ok(()) | Err(PostFailure::NotFound) => {
                    self.repo.delete_row(msg)?;
                }
                Err(error) => return Err(self.failure(error).await),
            }
        } else if row.row.state == RowState::Pending {
            self.repo.delete_pending(msg, row.attempt_at)?;
        } else if matches!(row.row.state, RowState::RemovedByStaff | RowState::Deleted) {
            self.repo.delete_row(msg)?;
        }
        Ok(())
    }

    fn cleanup_settings(&self) -> StarboardSettings {
        StarboardSettings {
            mode: self.settings.mode,
            channel_id: None,
            threshold: self.settings.threshold,
            excluded_channel_ids: Vec::new(),
        }
    }

    fn mark_staff(&mut self, guild: u64, board: u64, now: i64) -> Result<(), RuntimeError> {
        if let Some(row) = self.repo.get_by_board(guild, board)? {
            let decision = decide(
                Event::BoardPostDeleted,
                Some(&row.row),
                &self.cleanup_settings(),
                tracked_facts(row.source.channel),
            );
            if self.settings.mode == Mode::Shadow {
                self.shadow(decision, now);
            } else if decision == Decision::MarkRemovedByStaff {
                self.repo.mark_removed_by_staff(row.source, board, now)?;
            }
        }
        Ok(())
    }

    pub async fn on_board_post_deleted(&mut self, msg: Message) -> Result<(), RuntimeError> {
        if self.accepts(msg) && self.settings.channel_id == Some(msg.channel) {
            let result = self.mark_staff(msg.guild, msg.id, self.clock.now());
            self.report(&result);
            return result;
        }
        Ok(())
    }

    fn report<T>(&mut self, result: &Result<T, RuntimeError>) {
        if let Err(error) = result {
            if self.settings.mode == Mode::Live && !matches!(error, RuntimeError::PostRejected(_)) {
                self.staff.alert(error.code());
            }
        }
    }

    pub async fn recheck(&mut self, now: i64) -> Result<Sweep, RuntimeError> {
        let mut stats = Sweep::default();
        let Some(guild) = self.home.filter(|_| self.enabled()) else {
            return Ok(stats);
        };
        let since = now.saturating_sub(WEEK);
        let cutoff = now
            .checked_sub(GRACE)
            .filter(|_| self.settings.mode == Mode::Live);
        let mut rows = self
            .repo
            .due_page(guild, since, cutoff, &self.sweep_cursor)?;
        if rows.is_empty() && !self.sweep_cursor.is_empty() {
            self.sweep_cursor.clear();
            rows = self.repo.due_page(guild, since, cutoff, "")?;
        }
        if rows.len() < SWEEP_LIMIT as usize {
            self.sweep_cursor.clear();
        } else if let Some(row) = rows.last() {
            self.sweep_cursor = row.source.id.to_string();
        }
        for row in rows {
            stats.checked += 1;
            let result = self.check_row(row, now).await;
            if result.is_err() {
                stats.skipped += 1;
                self.report(&result);
            }
        }
        Ok(stats)
    }

    async fn check_row(&mut self, row: StoredRow, now: i64) -> Result<(), RuntimeError> {
        let msg = row.source;
        let Recovered::Ready(current) = self.recover(msg, now).await? else {
            return Ok(());
        };
        match self.source.exists(msg).await {
            Ok(false) => self.remove_source(msg, current, now).await,
            Ok(true) => {
                if let Some(row) = current {
                    if row.row.state == RowState::Pending {
                        let snapshot = self.source.read(msg).await;
                        self.stars(msg, Some(row), snapshot, now).await?;
                    } else if self.settings.mode == Mode::Live && row.row.state == RowState::Posted
                    {
                        // Deliver an already decided coalesced count without copying new content.
                        if let Some(board) = row.row.board_message {
                            self.edit(msg, board, row.row.count).await?;
                        }
                    }
                }
                Ok(())
            }
            Err(error) => Err(self.failure(error).await),
        }
    }
}

fn plan(msg: Message, source: SourceFacts, count: u32) -> PostPlan {
    let jump = format!("{JUMP_URL_PREFIX}{}/{}/{}", msg.guild, msg.channel, msg.id);
    render_post(source, count, &jump)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::starboard::policy::{Mode, RowState};
    use std::collections::{HashMap, HashSet};
    use std::sync::{
        atomic::{AtomicI64, AtomicU32, Ordering::Relaxed},
        Mutex,
    };

    const MSG: Message = Message {
        guild: 1,
        channel: 2,
        id: 3,
    };
    const BOARD: Message = Message {
        guild: 1,
        channel: 9,
        id: 21,
    };

    #[derive(Default)]
    struct Env {
        now: AtomicI64,
        count: AtomicU32,
        reads: AtomicU32,
        existence: Mutex<HashMap<u64, Result<bool, PostFailure>>>,
        board: Mutex<Option<u32>>,
        source_text: Mutex<String>,
        board_text: Mutex<String>,
        sends: AtomicU32,
        edits: Mutex<Vec<u32>>,
        waits: Mutex<Vec<u64>>,
        alerts: Mutex<Vec<&'static str>>,
        fault: Mutex<Option<PostFailure>>,
        lookup_fault: Mutex<Option<PostFailure>>,
        crash: AtomicU32,
        post_release: tokio::sync::Notify,
        edit_crash: AtomicU32,
        delete_fault: Mutex<Option<PostFailure>>,
        observer: Mutex<Option<Repository>>,
    }

    impl StarSource for &Env {
        async fn read(&self, msg: Message) -> Result<Snapshot, PostFailure> {
            self.reads.fetch_add(1, Relaxed);
            if !self.exists(msg).await? {
                return Err(PostFailure::NotFound);
            }
            Ok(Snapshot {
                channel: ChannelFacts {
                    channel_id: msg.channel,
                    category_id: None,
                    is_dm: false,
                    is_ticket: false,
                    is_log_excluded: false,
                    is_unknown: false,
                },
                author: 1,
                reactors: (1..=u64::from(self.count.load(Relaxed)))
                    .map(Reactor::human)
                    .chain([Reactor::human(1), Reactor::bot(900)])
                    .collect(),
                source: SourceFacts {
                    content: self.source_text.lock().unwrap().clone(),
                    attachments: Vec::new(),
                },
            })
        }
        async fn exists(&self, msg: Message) -> Result<bool, PostFailure> {
            self.existence
                .lock()
                .unwrap()
                .get(&msg.id)
                .copied()
                .unwrap_or(Ok(true))
        }
    }

    impl BoardPoster for &Env {
        async fn post(&self, plan: PostPlan) -> Result<u64, PostFailure> {
            if let Some(observer) = &*self.observer.lock().unwrap() {
                let row = observer.get(MSG.guild, MSG.id).unwrap().unwrap();
                assert_eq!(row.row.state, RowState::Pending);
                assert_eq!(row.attempt_at, Some(self.now()));
            }
            let crash = self.crash.swap(0, Relaxed);
            if crash == 1 {
                std::future::pending::<()>().await;
            }
            if crash == 3 {
                self.post_release.notified().await;
            }
            if let Some(err) = self.fault.lock().unwrap().take() {
                return Err(err);
            }
            self.sends.fetch_add(1, Relaxed);
            *self.board.lock().unwrap() =
                Some(plan.header.split_once(' ').unwrap().1.parse().unwrap());
            *self.board_text.lock().unwrap() = plan.body;
            if crash == 2 {
                std::future::pending::<()>().await;
            }
            Ok(BOARD.id)
        }
        async fn edit_count(&self, _: u64, count: u32) -> Result<(), PostFailure> {
            self.edits.lock().unwrap().push(count);
            *self.board.lock().unwrap() = Some(count);
            if self.edit_crash.swap(0, Relaxed) == 1 {
                std::future::pending::<()>().await;
            }
            Ok(())
        }
        async fn delete(&self, _: u64) -> Result<(), PostFailure> {
            if let Some(error) = self.delete_fault.lock().unwrap().take() {
                return Err(error);
            }
            *self.board.lock().unwrap() = None;
            Ok(())
        }
        async fn find_post_for_source(
            &self,
            msg: Attempt,
            limit: u8,
        ) -> Result<Option<u64>, PostFailure> {
            assert_eq!(limit, 100);
            if let Some(err) = *self.lookup_fault.lock().unwrap() {
                return Err(err);
            }
            Ok(
                (msg.source.id == MSG.id && self.board.lock().unwrap().is_some())
                    .then_some(BOARD.id),
            )
        }
    }

    impl Clock for &Env {
        fn now(&self) -> i64 {
            self.now.load(Relaxed)
        }
        async fn sleep(&self, seconds: u64) {
            self.waits.lock().unwrap().push(seconds);
            self.now.fetch_add(i64::try_from(seconds).unwrap(), Relaxed);
        }
    }

    impl StaffAlerter for &Env {
        fn alert(&mut self, code: &'static str) {
            self.alerts.lock().unwrap().push(code);
        }
    }

    type Rig<'a> = Runtime<&'a Env, &'a Env, &'a Env, &'a Env>;

    fn rig(env: &Env, repo: Repository, mode: Mode, home: Option<u64>) -> Rig<'_> {
        Runtime::new(
            repo,
            env,
            env,
            env,
            env,
            StarboardSettings {
                mode,
                channel_id: Some(9),
                threshold: 3,
                excluded_channel_ids: vec![],
            },
            home,
        )
    }

    fn mem() -> Repository {
        Repository::open(":memory:", &[]).unwrap()
    }

    async fn crash(rt: &mut Rig<'_>, env: &Env, when: u32) {
        env.crash.store(when, Relaxed);
        tokio::select! {
            biased;
            _ = rt.on_star_change(MSG) => panic!("expected an interrupted poster call"),
            _ = std::future::ready(()) => {}
        }
    }

    #[tokio::test]
    async fn lifecycle_drop_throttle_privacy_and_staff_removal() {
        let env = Env::default();
        let mut rt = rig(&env, mem(), Mode::Live, Some(1));
        *env.source_text.lock().unwrap() = "original synthetic copy".into();
        env.count.store(2, Relaxed);
        rt.on_star_change(MSG).await.unwrap();
        assert!(rt.repo.get(1, 3).unwrap().is_none());
        env.count.store(3, Relaxed);
        rt.on_star_change(MSG).await.unwrap();
        assert_eq!(*env.board.lock().unwrap(), Some(3));
        *env.source_text.lock().unwrap() = "edited synthetic copy".into();
        for (now, count) in [(1, 4), (2, 2), (30, 1), (31, 1)] {
            env.now.store(now, Relaxed);
            env.count.store(count, Relaxed);
            rt.on_star_change(MSG).await.unwrap();
            assert_eq!(rt.repo.get(1, 3).unwrap().unwrap().row.count, count);
            assert!(env.board.lock().unwrap().is_some());
        }
        assert_eq!(*env.edits.lock().unwrap(), [4, 1]);
        assert_eq!(*env.board_text.lock().unwrap(), "original synthetic copy");
        assert_eq!(env.reads.load(Relaxed), 6);
        rt.on_source_deleted(MSG).await.unwrap();
        assert_eq!(*env.board.lock().unwrap(), None);
        assert!(rt.repo.get(1, 3).unwrap().is_none());

        let mut rt = rig(&env, mem(), Mode::Live, Some(1));
        env.count.store(4, Relaxed);
        rt.on_star_change(MSG).await.unwrap();
        *env.board.lock().unwrap() = None;
        rt.on_board_post_deleted(BOARD).await.unwrap();
        env.count.store(5, Relaxed);
        rt.on_star_change(MSG).await.unwrap();
        assert_eq!(env.sends.load(Relaxed), 2);
        assert_eq!(
            rt.repo.get(1, 3).unwrap().unwrap().row.state,
            RowState::RemovedByStaff
        );
    }

    #[tokio::test]
    async fn restart_adopts_before_post_and_deletes_after_adopt() {
        for deleted in [false, true] {
            let env = Env::default();
            env.count.store(3, Relaxed);
            let mut rt = rig(&env, mem(), Mode::Live, Some(1));
            crash(&mut rt, &env, 2).await;
            let stored = rt.repo.get(1, 3).unwrap().unwrap();
            assert_eq!(stored.row.state, RowState::Pending);
            assert_eq!(stored.attempt_at, Some(0));
            let mut rt = rig(&env, rt.repo, Mode::Live, Some(1));
            if deleted {
                rt.on_source_deleted(MSG).await.unwrap();
                assert!(rt.repo.get(1, 3).unwrap().is_none());
                assert!(env.board.lock().unwrap().is_none());
            } else {
                env.now.store(600, Relaxed);
                rt.on_star_change(MSG).await.unwrap();
                assert_eq!(
                    rt.repo.get(1, 3).unwrap().unwrap().row.board_message,
                    Some(21)
                );
            }
            assert_eq!(env.sends.load(Relaxed), 1);
        }
    }

    #[tokio::test]
    async fn retry_boundary_and_lookup_failure() {
        let env = Env::default();
        env.count.store(3, Relaxed);
        let mut rt = rig(&env, mem(), Mode::Live, Some(1));
        crash(&mut rt, &env, 1).await;
        let mut rt = rig(&env, rt.repo, Mode::Live, Some(1));
        env.now.store(599, Relaxed);
        rt.on_star_change(MSG).await.unwrap();
        assert_eq!(env.sends.load(Relaxed), 0);
        env.now.store(600, Relaxed);
        *env.lookup_fault.lock().unwrap() = Some(PostFailure::Transient);
        assert_eq!(
            rt.on_star_change(MSG).await,
            Err(RuntimeError::Discord(PostFailure::Transient))
        );
        assert_eq!(rt.repo.get(1, 3).unwrap().unwrap().attempt_at, Some(0));
        assert_eq!(env.sends.load(Relaxed), 0);
        *env.lookup_fault.lock().unwrap() = None;
        rt.recheck(600).await.unwrap();
        assert_eq!(env.sends.load(Relaxed), 1);
        rt.on_star_change(MSG).await.unwrap();
        assert_eq!(env.sends.load(Relaxed), 1);
    }

    #[tokio::test]
    async fn gap_alert_survives_restart_and_a_later_miss_stays_pending() {
        let env = Env::default();
        env.count.store(3, Relaxed);
        let mut rt = rig(&env, mem(), Mode::Live, Some(1));
        crash(&mut rt, &env, 1).await;
        env.now.store(600, Relaxed);
        *env.lookup_fault.lock().unwrap() = Some(PostFailure::ReconcileGap);
        rt.recheck(600).await.unwrap();
        let mut rt = rig(&env, rt.repo, Mode::Live, Some(1));
        rt.on_star_change(MSG).await.unwrap();
        *env.lookup_fault.lock().unwrap() = None;
        rt.on_star_change(MSG).await.unwrap();
        assert_eq!(env.sends.load(Relaxed), 0);
        assert_eq!(
            rt.repo.get(1, 3).unwrap().unwrap().row.state,
            RowState::Pending
        );
        assert_eq!(*env.alerts.lock().unwrap(), ["starboard_reconcile_gap"]);
    }

    #[tokio::test]
    async fn coalesced_edit_and_failed_removal_remain_owed_after_restart() {
        let env = Env::default();
        env.count.store(3, Relaxed);
        let mut rt = rig(&env, mem(), Mode::Live, Some(1));
        rt.on_star_change(MSG).await.unwrap();
        env.now.store(1, Relaxed);
        env.count.store(4, Relaxed);
        env.edit_crash.store(1, Relaxed);
        tokio::select! {
            biased;
            _ = rt.on_star_change(MSG) => panic!("expected an interrupted edit"),
            _ = std::future::ready(()) => {}
        }
        let mut rt = rig(&env, rt.repo, Mode::Live, Some(1));
        env.count.store(3, Relaxed);
        rt.on_star_change(MSG).await.unwrap();
        assert_eq!(*env.board.lock().unwrap(), Some(4));
        env.now.store(31, Relaxed);
        rt.recheck(31).await.unwrap();
        assert_eq!(*env.edits.lock().unwrap(), [4, 3]);
        assert_eq!(*env.board.lock().unwrap(), Some(3));
        *env.delete_fault.lock().unwrap() = Some(PostFailure::Transient);
        assert_eq!(
            rt.on_source_deleted(MSG).await,
            Err(RuntimeError::Discord(PostFailure::Transient))
        );
        assert_eq!(*env.alerts.lock().unwrap(), ["starboard_transient"]);
        assert!(rt.repo.get(1, 3).unwrap().is_some());
        env.existence.lock().unwrap().insert(3, Ok(false));
        rt.recheck(31).await.unwrap();
        assert!(rt.repo.get(1, 3).unwrap().is_none());
        assert!(env.board.lock().unwrap().is_none());
    }

    #[tokio::test]
    async fn rate_limit_caps_wait_and_forbidden_alerts_once_per_chain() {
        let env = Env::default();
        let mut rt = rig(&env, mem(), Mode::Live, Some(1));
        env.count.store(3, Relaxed);
        *env.fault.lock().unwrap() = Some(PostFailure::RateLimited(900));
        rt.on_star_change(MSG).await.unwrap();
        assert_eq!(*env.waits.lock().unwrap(), [60]);
        assert_eq!(env.sends.load(Relaxed), 1);
        let mut rt = rig(&env, mem(), Mode::Live, Some(1));
        *env.fault.lock().unwrap() = Some(PostFailure::Forbidden);
        let _ = rt.on_star_change(MSG).await;
        assert!(rt.repo.get(1, 3).unwrap().is_none());
        rt.on_source_deleted(MSG).await.unwrap();
        assert_eq!(*env.alerts.lock().unwrap(), ["starboard_post_failed"]);
    }

    #[tokio::test]
    async fn shadow_is_read_only_and_other_guilds_off_and_unset_are_inert() {
        let env = Env::default();
        env.count.store(3, Relaxed);
        for (mode, home, guild) in [
            (Mode::Off, Some(1), 1),
            (Mode::Live, None, 1),
            (Mode::Live, Some(0), 1),
            (Mode::Live, Some(1), 2),
        ] {
            let mut rt = rig(&env, mem(), mode, home);
            rt.on_star_change(Message { guild, ..MSG }).await.unwrap();
            rt.on_source_deleted(Message { guild, ..MSG })
                .await
                .unwrap();
            rt.on_board_post_deleted(Message { guild, ..BOARD })
                .await
                .unwrap();
            assert!(rt.repo.get(guild, 3).unwrap().is_none());
        }
        assert_eq!(env.reads.load(Relaxed), 0);
        let mut rt = rig(&env, mem(), Mode::Shadow, Some(1));
        for time in [0, 1, 3599, 3600] {
            env.now.store(time, Relaxed);
            rt.on_star_change(MSG).await.unwrap();
        }
        assert_eq!(env.sends.load(Relaxed), 0);
        assert_eq!(*env.alerts.lock().unwrap(), ["starboard_would_post"; 2]);
        assert!(rt.repo.get(1, 3).unwrap().is_none());
        assert_eq!(env.reads.load(Relaxed), 4);
    }

    #[tokio::test]
    async fn recheck_has_one_budget_and_skips_unreadable_and_old_rows() {
        let env = Env::default();
        let now = 700_000;
        env.now.store(now, Relaxed);
        let mut rt = rig(&env, mem(), Mode::Live, Some(1));
        for id in 10..=39 {
            let msg = Message { id, ..MSG };
            rt.repo.insert_pending(msg, 3, now).unwrap();
            rt.repo.mark_posted(msg, 100 + id, now).unwrap();
            env.existence.lock().unwrap().insert(
                id,
                if id == 10 {
                    Err(PostFailure::Forbidden)
                } else {
                    Ok(false)
                },
            );
        }
        rt.repo.insert_pending(MSG, 3, 1).unwrap();
        rt.repo.mark_posted(MSG, 21, 1).unwrap();
        env.existence.lock().unwrap().insert(3, Ok(false));
        let due = Message { id: 50, ..MSG };
        rt.repo.insert_pending(due, 3, now - 600).unwrap();
        rt.repo.claim_post(due, None, 3, now - 600).unwrap();
        env.existence.lock().unwrap().insert(50, Ok(false));
        let foreign = Message { guild: 2, ..due };
        rt.repo.insert_pending(foreign, 3, now - 601).unwrap();
        rt.repo.claim_post(foreign, None, 3, now - 601).unwrap();
        assert_eq!(
            rt.recheck(now).await.unwrap(),
            Sweep {
                checked: 25,
                skipped: 1
            }
        );
        assert!(rt.repo.get(1, 10).unwrap().is_some());
        assert!(rt.repo.get(1, 11).unwrap().is_none());
        assert!(rt.repo.get(1, 3).unwrap().is_some());
        assert!(rt.repo.get(1, 39).unwrap().is_some());
        assert!(rt.repo.get(1, 50).unwrap().is_some());
        rt.recheck(now).await.unwrap();
        assert!(rt.repo.get(1, 39).unwrap().is_none());
        assert!(rt.repo.get(1, 50).unwrap().is_none());
        assert!(rt.repo.get(2, 50).unwrap().is_some());
    }

    #[tokio::test]
    async fn racing_handlers_persist_before_the_side_effect() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/sb2-tests/race");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("core.sqlite");
        let open = || Repository::open(path.to_str().unwrap(), &[]).unwrap();
        let env = Env::default();
        *env.observer.lock().unwrap() = Some(open());
        env.count.store(3, Relaxed);
        let mut a = rig(&env, open(), Mode::Live, Some(1));
        let mut b = rig(&env, open(), Mode::Live, Some(1));
        env.crash.store(3, Relaxed);
        let (first, racing) = tokio::join!(biased; a.on_star_change(MSG), async {
            let result = b.on_star_change(MSG).await;
            env.post_release.notify_one();
            result
        });
        first.unwrap();
        racing.unwrap();
        assert_eq!(env.sends.load(Relaxed), 1);
        assert_eq!(
            a.repo.get(1, 3).unwrap().unwrap().row.board_message,
            Some(21)
        );
    }

    #[tokio::test]
    async fn seeded_sequences_match_the_model_and_recover_owed_posts() {
        let mut seed = 119_u64;
        let mut cases = HashSet::new();
        for _ in 0..2000 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let point = ((seed >> 32) % 3) as u32;
            let ending = (seed >> 40) % 3;
            cases.insert((point, ending));
            let env = Env::default();
            let mut rt = rig(&env, mem(), Mode::Live, Some(1));
            env.count.store(3, Relaxed);
            if point == 0 {
                rt.on_star_change(MSG).await.unwrap();
            } else {
                crash(&mut rt, &env, point).await;
            }
            let mut rt = rig(&env, rt.repo, Mode::Live, Some(1));
            for step in 1..=8 {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                let count = 3 + ((seed >> 32) % 5) as u32;
                env.count.store(count, Relaxed);
                env.now.store(step * 601, Relaxed);
                rt.on_star_change(MSG).await.unwrap();
                let row = rt.repo.get(1, 3).unwrap().unwrap().row;
                assert_eq!((row.state, row.count), (RowState::Posted, count));
                assert_eq!(*env.board.lock().unwrap(), Some(count));
                assert_eq!(env.sends.load(Relaxed), 1);
            }
            match ending {
                0 => {
                    rt.on_source_deleted(MSG).await.unwrap();
                    assert!(rt.repo.get(1, 3).unwrap().is_none());
                }
                1 => {
                    *env.board.lock().unwrap() = None;
                    rt.on_board_post_deleted(BOARD).await.unwrap();
                    rt.on_star_change(MSG).await.unwrap();
                    assert_eq!(
                        rt.repo.get(1, 3).unwrap().unwrap().row.state,
                        RowState::RemovedByStaff
                    );
                }
                _ => {
                    assert!(env.board.lock().unwrap().is_some());
                }
            }
            assert_eq!(env.sends.load(Relaxed), 1);
        }
        assert_eq!(cases.len(), 9);
    }
}

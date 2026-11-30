use super::policy::{ChannelFacts, PostPlan, Reactor, SourceFacts, StarboardSettings};
use super::repository::{Message, RepoError, Repository};
use std::future::Future;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PostFailure {
    RateLimited(u64),
    Forbidden,
    NotFound,
    Transient,
    ReconcileGap,
}

pub struct Snapshot {
    pub channel: ChannelFacts,
    pub author: u64,
    pub reactors: Vec<Reactor>,
    pub source: SourceFacts,
}

pub trait StarSource {
    fn read(&self, msg: Message) -> impl Future<Output = Result<Snapshot, PostFailure>> + Send;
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
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Sweep {
    pub checked: usize,
    pub skipped: usize,
}

pub struct Runtime<S, P, C, A> {
    pub repo: Repository,
    source: S,
    poster: P,
    clock: C,
    staff: A,
    settings: StarboardSettings,
    home: Option<u64>,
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
        }
    }

    pub async fn on_star_change(&mut self, _msg: Message) -> Result<(), RuntimeError> {
        Ok(())
    }
    pub async fn on_source_deleted(&mut self, _msg: Message) -> Result<(), RuntimeError> {
        Ok(())
    }
    pub async fn on_board_post_deleted(&mut self, _msg: Message) -> Result<(), RuntimeError> {
        Ok(())
    }
    pub async fn recheck(&mut self, _now: i64) -> Result<Sweep, RuntimeError> {
        Ok(Sweep::default())
    }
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
        sends: AtomicU32,
        edits: Mutex<Vec<u32>>,
        waits: Mutex<Vec<u64>>,
        alerts: Mutex<Vec<&'static str>>,
        fault: Mutex<Option<PostFailure>>,
        lookup_fault: Mutex<Option<PostFailure>>,
        crash: AtomicU32,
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
                source: SourceFacts::default(),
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
            if let Some(err) = self.fault.lock().unwrap().take() {
                return Err(err);
            }
            self.sends.fetch_add(1, Relaxed);
            *self.board.lock().unwrap() =
                Some(plan.header.split_once(' ').unwrap().1.parse().unwrap());
            if crash == 2 {
                std::future::pending::<()>().await;
            }
            Ok(BOARD.id)
        }
        async fn edit_count(&self, _: u64, count: u32) -> Result<(), PostFailure> {
            self.edits.lock().unwrap().push(count);
            *self.board.lock().unwrap() = Some(count);
            Ok(())
        }
        async fn delete(&self, _: u64) -> Result<(), PostFailure> {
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
        env.count.store(2, Relaxed);
        rt.on_star_change(MSG).await.unwrap();
        assert!(rt.repo.get(1, 3).unwrap().is_none());
        env.count.store(3, Relaxed);
        rt.on_star_change(MSG).await.unwrap();
        assert_eq!(*env.board.lock().unwrap(), Some(3));
        for (now, count) in [(1, 4), (2, 2), (30, 1), (31, 1)] {
            env.now.store(now, Relaxed);
            env.count.store(count, Relaxed);
            rt.on_star_change(MSG).await.unwrap();
            assert_eq!(rt.repo.get(1, 3).unwrap().unwrap().row.count, count);
            assert!(env.board.lock().unwrap().is_some());
        }
        assert_eq!(*env.edits.lock().unwrap(), [4, 1]);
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
        rt.recheck(now).await.unwrap();
        assert!(rt.repo.get(1, 39).unwrap().is_none());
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
        crash(&mut a, &env, 2).await;
        b.on_star_change(MSG).await.unwrap();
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

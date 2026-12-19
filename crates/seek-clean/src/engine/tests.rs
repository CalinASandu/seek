use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::*;
use crate::facts::RealFacts;
use crate::model::{Level, Reason};
use crate::paths::make_junction;

/// Recycles by really deleting (inside the temp folder only), so later checks see the effect.
#[derive(Default)]
struct FakeRecycler {
    calls: Mutex<Vec<PathBuf>>,
    /// Err, file stays (in use, access denied).
    refuse: Mutex<HashSet<PathBuf>>,
    /// On this call number (1-based): delete the file and return Err, as a silent permanent delete would.
    destroy_at: Mutex<Option<usize>>,
    /// On this call number: delete one file inside the folder and return Err (a half-done folder).
    partial_at: Mutex<Option<usize>>,
    /// The first call waits for this flag, then lingers, so a second commit can overlap it.
    gate: Mutex<Option<Arc<AtomicBool>>>,
}

impl FakeRecycler {
    fn calls(&self) -> Vec<PathBuf> {
        self.calls.lock().unwrap().clone()
    }
}

impl Recycler for FakeRecycler {
    fn recycle(&self, p: &Path) -> Result<String, String> {
        let n = {
            let mut c = self.calls.lock().unwrap();
            c.push(p.to_path_buf());
            c.len()
        };
        let remove = |p: &Path| {
            if p.is_dir() {
                std::fs::remove_dir_all(p).unwrap();
            } else {
                std::fs::remove_file(p).unwrap();
            }
        };
        let gate = self.gate.lock().unwrap().clone();
        if let (1, Some(flag)) = (n, gate) {
            let start = Instant::now();
            while !flag.load(Ordering::SeqCst) && start.elapsed() < Duration::from_secs(3) {
                std::thread::sleep(Duration::from_millis(5));
            }
            std::thread::sleep(Duration::from_millis(300));
        }
        if *self.partial_at.lock().unwrap() == Some(n) {
            let first = std::fs::read_dir(p).unwrap().next().unwrap().unwrap().path();
            std::fs::remove_file(first).unwrap();
            return Err(crate::recycle::failure_text(p, 0x8027_0027_u32 as i32));
        }
        if *self.destroy_at.lock().unwrap() == Some(n) {
            remove(p);
            return Err("lost".to_string());
        }
        if self.refuse.lock().unwrap().contains(p) {
            return Err(crate::recycle::failure_text(p, 0x8027_0027_u32 as i32));
        }
        remove(p);
        Ok(format!(r"C:\$Recycle.Bin\S\$R{n}"))
    }
}

#[derive(Default)]
struct FakeClaims(Mutex<HashSet<PathBuf>>);
impl ClaimCheck for FakeClaims {
    fn is_claimed(&self, folder: &Path) -> Option<String> {
        self.0
            .lock()
            .unwrap()
            .contains(folder)
            .then(|| "SomeApp".to_string())
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
enum ElevMode {
    #[default]
    All,
    Fail,
    OnlyFirst,
}

#[derive(Default)]
struct FakeElevator {
    calls: Mutex<Vec<Vec<ReviewItem>>>,
    mode: Mutex<ElevMode>,
    stop: Mutex<Option<String>>,
}
impl Elevator for FakeElevator {
    fn run(&self, items: &[ReviewItem]) -> Result<crate::facts::AdminAnswer, String> {
        self.calls.lock().unwrap().push(items.to_vec());
        let mode = *self.mode.lock().unwrap();
        if mode == ElevMode::Fail {
            return Err("prompt refused".into());
        }
        let take = if mode == ElevMode::OnlyFirst {
            1
        } else {
            items.len()
        };
        let answered = items
            .iter()
            .take(take)
            .map(|j| ItemOutcome {
                id: j.id,
                path: j.path.clone(),
                size: j.size,
                outcome: Outcome::Moved {
                    bin_path: "bin".into(),
                },
            })
            .collect();
        Ok(crate::facts::AdminAnswer { items: answered, stopped_early: self.stop.lock().unwrap().clone() })
    }
}

/// The real `FileFacts` with hooks, so branches the real one rarely takes can be run.
#[derive(Default)]
struct Wrap {
    /// `recycle_block` answers `NoRecycleBin` for these paths.
    block: Mutex<HashSet<PathBuf>>,
    /// The `batch_bytes` each `recycle_block` call was given.
    batches: Mutex<Vec<u64>>,
    same_bytes_fails: AtomicBool,
    /// `stat` says these folders have something inside it can't read.
    unreadable: Mutex<HashSet<PathBuf>>,
    after_compare: Mutex<Option<Box<dyn Fn() + Send>>>,
}

impl FileFacts for Wrap {
    fn stat(&self, p: &Path) -> Option<Stat> {
        let mut s = RealFacts.stat(p)?;
        s.unreadable = self.unreadable.lock().unwrap().contains(p);
        Some(s)
    }
    fn same_bytes(&self, a: &Path, b: &Path) -> Result<bool, String> {
        if self.same_bytes_fails.load(Ordering::SeqCst) {
            return Err("cannot read".into());
        }
        let r = RealFacts.same_bytes(a, b);
        if let Some(f) = self.after_compare.lock().unwrap().as_ref() {
            f();
        }
        r
    }
    fn file_id(&self, p: &Path) -> Option<(u32, u64)> {
        RealFacts.file_id(p)
    }
    fn recycle_block(&self, p: &Path, _inner_suffix: Option<usize>, batch_bytes: u64, _pass: &crate::facts::DriveCache) -> Option<Lock> {
        self.batches.lock().unwrap().push(batch_bytes);
        self.block
            .lock()
            .unwrap()
            .contains(p)
            .then_some(Lock::NoRecycleBin)
    }
}

struct Env {
    dir: tempfile::TempDir,
    rec: Arc<FakeRecycler>,
    claims: Arc<FakeClaims>,
    elev: Arc<FakeElevator>,
    wrap: Arc<Wrap>,
    engine: Engine,
}

impl Env {
    fn new(with_elevator: bool) -> Env {
        let dir = tempfile::tempdir().unwrap();
        let b = dir.path();
        let s = |p: &str| b.join(p).to_string_lossy().into_owned();
        for d in [
            "win",
            "pf",
            "pd",
            "users/me/docs",
            "users/me/appdata",
            "users/other",
            "left",
        ] {
            std::fs::create_dir_all(b.join(d)).unwrap();
        }
        let places = Places::for_tests(
            &s("win"),
            &[&s("pf")],
            &s("users"),
            &s("users/me"),
            &s("pd"),
            &[&s("users/me/appdata")],
        )
        .with_scan_root_for_tests(&s("left"));
        let rec = Arc::new(FakeRecycler::default());
        let claims = Arc::new(FakeClaims::default());
        let elev = Arc::new(FakeElevator::default());
        let elevator: Option<Arc<dyn Elevator>> = if with_elevator {
            Some(elev.clone() as Arc<dyn Elevator>)
        } else {
            None
        };
        let wrap = Arc::new(Wrap::default());
        let engine = Engine::new(places, rec.clone(), elevator, wrap.clone(), claims.clone());
        Env {
            dir,
            rec,
            claims,
            elev,
            wrap,
            engine,
        }
    }

    fn p(&self, rel: &str) -> PathBuf {
        // Backslashes only: `mklink` reads a `/` as a switch.
        self.dir.path().join(rel.replace('/', "\\"))
    }

    fn file(&self, rel: &str, bytes: &[u8]) -> PathBuf {
        let p = self.p(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, bytes).unwrap();
        p
    }

    fn folder(&self, rel: &str) -> Candidate {
        let p = self.p(rel);
        std::fs::create_dir_all(&p).unwrap();
        std::fs::write(p.join("data.bin"), b"some data").unwrap();
        Candidate::Folder {
            path: p,
            why: Why::Leftover,
            level: Some(Level::Likely),
            reasons: vec![Reason {
                text: "x".into(),
                points: 1,
            }],
        }
    }
}

fn dups(paths: &[&PathBuf]) -> Candidate {
    Candidate::Duplicates {
        copies: paths.iter().map(|p| (*p).clone()).collect(),
    }
}

fn left(r: &CommitResult, id: u32) -> String {
    match &r
        .items
        .iter()
        .find(|i| i.id == id)
        .expect("item in result")
        .outcome
    {
        Outcome::Left { reason } => reason.clone(),
        Outcome::Moved { .. } | Outcome::Deleted { .. } => panic!("item {id} was removed"),
    }
}

fn is_moved(r: &CommitResult, id: u32) -> bool {
    matches!(
        r.items.iter().find(|i| i.id == id).unwrap().outcome,
        Outcome::Moved { .. }
    )
}

#[test]
fn commit_without_a_token_is_refused() {
    let env = Env::new(false);
    assert!(env.engine.commit("no-such-token", &[0], &[]).is_err());
    assert!(env.engine.commit("", &[], &[]).is_err());
}

#[test]
fn a_token_works_only_once() {
    let env = Env::new(false);
    let a = env.file("users/me/docs/a.bin", b"aa");
    let b = env.file("users/me/docs/b.bin", b"aa");
    let prep = env.engine.prepare(vec![dups(&[&a, &b])], &[]);
    assert!(env.engine.commit(&prep.token, &[0], &[]).is_ok());
    assert!(env.engine.commit(&prep.token, &[0], &[]).is_err());
}

#[test]
fn tokens_are_random_and_only_eight_stay_valid() {
    let env = Env::new(false);
    let first = env.engine.prepare(vec![], &[]).token;
    let second = env.engine.prepare(vec![], &[]).token;
    assert_ne!(first, second);
    assert!(first.len() >= 32 && first.chars().all(|c| c.is_ascii_hexdigit()));
    for _ in 0..7 {
        env.engine.prepare(vec![], &[]);
    }
    // 9 prepared so far: the oldest is gone, the second is still there.
    assert!(env.engine.commit(&first, &[], &[]).is_err());
    assert!(env.engine.commit(&second, &[], &[]).is_ok());
}

#[test]
fn dropping_reviews_expires_every_token_and_removes_nothing() {
    let env = Env::new(false);
    let a = env.file("users/me/docs/a.bin", b"aa");
    let b = env.file("users/me/docs/b.bin", b"aa");
    let one = env.engine.prepare(vec![dups(&[&a, &b])], &[]);
    let two = env.engine.prepare(vec![dups(&[&a, &b])], &[]);
    env.engine.drop_reviews();
    for t in [&one.token, &two.token] {
        let e = env.engine.commit(t, &[0], &[]).unwrap_err();
        assert!(e.contains("no longer valid"), "{e}");
    }
    assert!(env.rec.calls().is_empty());
    assert!(a.exists() && b.exists());
    // reviews made after the drop work as before
    let again = env.engine.prepare(vec![dups(&[&a, &b])], &[]);
    assert!(env.engine.commit(&again.token, &[0], &[]).is_ok());
}

#[test]
fn an_item_not_in_the_token_is_refused() {
    let env = Env::new(false);
    let a = env.file("users/me/docs/a.bin", b"aa");
    let b = env.file("users/me/docs/b.bin", b"aa");
    let prep = env.engine.prepare(vec![dups(&[&a, &b])], &[]);
    assert!(env.engine.commit(&prep.token, &[0, 99], &[]).is_err());
    assert!(env.rec.calls().is_empty());
    assert!(a.exists() && b.exists());
}

#[test]
fn a_missing_item_is_left_out_of_prepare() {
    let env = Env::new(false);
    let a = env.file("users/me/docs/a.bin", b"aa");
    let prep = env
        .engine
        .prepare(vec![dups(&[&a, &env.p("users/me/docs/none.bin")])], &[]);
    assert_eq!(prep.items.len(), 1);
    assert_eq!(prep.items[0].path, a.to_string_lossy());
    assert_eq!(prep.items[0].size, 2);
}

#[test]
fn a_repeated_id_is_handled_once_and_only_moved_items_count() {
    let env = Env::new(false);
    let a = env.file("users/me/docs/a.bin", b"aaaa");
    let b = env.file("users/me/docs/b.bin", b"aaaa");
    let prep = env.engine.prepare(vec![dups(&[&a, &b])], &[]);
    let r = env.engine.commit(&prep.token, &[1, 1], &[]).unwrap();
    assert_eq!(r.items.len(), 1);
    assert!(is_moved(&r, 1));
    assert_eq!(r.moved_bytes, 4);
    assert_eq!(env.rec.calls().len(), 1);
}

#[test]
fn the_last_copy_stays() {
    let env = Env::new(false);
    let a = env.file("users/me/docs/a.bin", b"same");
    let b = env.file("users/me/docs/b.bin", b"same");
    let prep = env.engine.prepare(vec![dups(&[&a, &b])], &[]);
    let r = env.engine.commit(&prep.token, &[0, 1], &[]).unwrap();
    assert_eq!(
        r.items
            .iter()
            .filter(|i| matches!(i.outcome, Outcome::Moved { .. }))
            .count(),
        1
    );
    // The first in the group's order is the one kept, every time.
    assert!(a.exists() && !b.exists());
    assert!(left(&r, 0).contains("last copy"));
    assert_eq!(r.moved_bytes, 4);
}

#[test]
fn a_locked_copy_counts_as_the_surviving_copy() {
    let env = Env::new(false);
    let keeper = env.file("pf/app/doc.bin", b"same");
    let copy = env.file("users/me/docs/doc.bin", b"same");
    let prep = env.engine.prepare(vec![dups(&[&keeper, &copy])], &[]);
    assert_eq!(prep.items[0].lock, Some(Lock::ProgramFiles));
    assert_eq!(prep.items[1].lock, None);
    let r = env.engine.commit(&prep.token, &[0, 1], &[]).unwrap();
    assert!(left(&r, 0).contains("Program Files"));
    assert!(is_moved(&r, 1));
    assert!(keeper.exists() && !copy.exists());
}

#[test]
fn a_copy_changed_since_review_stays() {
    let env = Env::new(false);
    let a = env.file("users/me/docs/a.bin", b"same");
    let b = env.file("users/me/docs/b.bin", b"same");
    let prep = env.engine.prepare(vec![dups(&[&a, &b])], &[]);
    std::fs::write(&b, b"same but longer now").unwrap();
    let r = env.engine.commit(&prep.token, &[1], &[]).unwrap();
    assert!(left(&r, 1).contains("changed"));
    assert!(b.exists() && env.rec.calls().is_empty());
}

#[test]
fn a_copy_whose_contents_differ_from_the_survivor_stays() {
    let env = Env::new(false);
    let a = env.file("users/me/docs/a.bin", b"aaaa");
    let b = env.file("users/me/docs/b.bin", b"aaab");
    let prep = env.engine.prepare(vec![dups(&[&a, &b])], &[]);
    let r = env.engine.commit(&prep.token, &[1], &[]).unwrap();
    assert!(left(&r, 1).contains("identical"));
    assert!(a.exists() && b.exists() && env.rec.calls().is_empty());
}

#[test]
fn a_copy_stays_if_the_keeper_was_deleted_after_review() {
    let env = Env::new(false);
    let a = env.file("users/me/docs/a.bin", b"same");
    let b = env.file("users/me/docs/b.bin", b"same");
    let prep = env.engine.prepare(vec![dups(&[&a, &b])], &[]);
    std::fs::remove_file(&a).unwrap();
    let r = env.engine.commit(&prep.token, &[1], &[]).unwrap();
    assert!(left(&r, 1).contains("identical and unchanged"));
    assert!(b.exists() && env.rec.calls().is_empty());
}

#[test]
fn a_copy_stays_if_the_keeper_changed_after_review() {
    let env = Env::new(false);
    let a = env.file("users/me/docs/a.bin", b"same");
    let b = env.file("users/me/docs/b.bin", b"same");
    let prep = env.engine.prepare(vec![dups(&[&a, &b])], &[]);
    std::fs::write(&a, b"diff").unwrap();
    let r = env.engine.commit(&prep.token, &[1], &[]).unwrap();
    assert!(left(&r, 1).contains("identical and unchanged"));
    assert!(b.exists() && env.rec.calls().is_empty());
}

#[test]
fn a_hard_link_is_not_a_surviving_copy() {
    let env = Env::new(false);
    let a = env.file("users/me/docs/a.bin", b"same");
    let b = env.p("users/me/docs/b.bin");
    std::fs::hard_link(&a, &b).unwrap();
    let prep = env.engine.prepare(vec![dups(&[&a, &b])], &[]);
    let r = env.engine.commit(&prep.token, &[1], &[]).unwrap();
    assert!(left(&r, 1).contains("identical and unchanged"));
    assert!(a.exists() && b.exists() && env.rec.calls().is_empty());
}

#[test]
fn a_protected_path_is_refused_even_if_added_after_prepare() {
    let env = Env::new(false);
    let a = env.file("users/me/docs/a.bin", b"same");
    let b = env.file("users/me/docs/b.bin", b"same");
    let prep = env.engine.prepare(vec![dups(&[&a, &b])], &[]);
    let protect = vec![env.p("users/me/docs").to_string_lossy().into_owned()];
    let r = env.engine.commit(&prep.token, &[1], &protect).unwrap();
    assert!(left(&r, 1).contains("always protected"));
    assert!(b.exists() && env.rec.calls().is_empty());
}

#[test]
fn a_linked_pc_file_is_refused() {
    let env = Env::new(false);
    let prep = env.engine.prepare(
        vec![Candidate::LinkedPc {
            path: r"\\other-pc\share\f.bin".into(),
        }],
        &[],
    );
    assert_eq!(prep.items[0].lock, Some(Lock::LinkedPc));
    let r = env.engine.commit(&prep.token, &[0], &[]).unwrap();
    assert!(!is_moved(&r, 0));
    assert!(env.rec.calls().is_empty());
}

#[test]
fn program_files_without_an_elevator_is_refused() {
    let env = Env::new(false);
    let prep = env.engine.prepare(vec![env.folder("pf/oldapp")], &[]);
    assert!(prep.items[0].needs_admin);
    assert_eq!(prep.items[0].lock, None);
    let r = env.engine.commit(&prep.token, &[0], &[]).unwrap();
    assert_eq!(left(&r, 0), "Windows admin rights are needed for this.");
    assert!(env.rec.calls().is_empty());
    assert!(env.p("pf/oldapp").exists());
}

#[test]
fn admin_items_go_through_the_elevator_in_one_call() {
    let env = Env::new(true);
    let prep = env
        .engine
        .prepare(vec![env.folder("pf/one"), env.folder("pf/two")], &[]);
    let r = env.engine.commit(&prep.token, &[0, 1], &[]).unwrap();
    assert!(is_moved(&r, 0) && is_moved(&r, 1));
    let calls = env.elev.calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].len(), 2);
    assert!(
        env.rec.calls().is_empty(),
        "admin items never go through the user-level recycler"
    );
}

#[test]
fn a_stale_file_needs_admin() {
    let env = Env::new(false);
    let f = env.file("pd/Seek/indexes/old.seekidx", b"x");
    let prep = env
        .engine
        .prepare(vec![Candidate::StaleFile { path: f.clone() }], &[]);
    assert!(prep.items[0].needs_admin);
    assert_eq!(prep.items[0].why, Why::StaleData);
    assert_eq!(prep.items[0].lock, None);
}

#[test]
fn a_folder_claimed_at_review_is_locked() {
    let env = Env::new(false);
    let Candidate::Folder { path, .. } = env.folder("left/app") else {
        unreachable!()
    };
    env.claims.0.lock().unwrap().insert(path.clone());
    let prep = env.engine.prepare(
        vec![Candidate::Folder {
            path,
            why: Why::Leftover,
            level: None,
            reasons: vec![],
        }],
        &[],
    );
    assert_eq!(prep.items[0].lock, Some(Lock::Claimed));
}

#[test]
fn a_folder_claimed_after_review_stays() {
    let env = Env::new(false);
    let cand = env.folder("left/app");
    let Candidate::Folder { path, .. } = &cand else {
        unreachable!()
    };
    let path = path.clone();
    let prep = env.engine.prepare(vec![cand], &[]);
    env.claims.0.lock().unwrap().insert(path.clone());
    let r = env.engine.commit(&prep.token, &[0], &[]).unwrap();
    assert!(!is_moved(&r, 0));
    assert!(path.exists() && env.rec.calls().is_empty());
}

#[test]
fn a_folder_with_a_new_file_stays() {
    let env = Env::new(false);
    let cand = env.folder("left/app");
    let Candidate::Folder { path, .. } = &cand else {
        unreachable!()
    };
    let path = path.clone();
    let prep = env.engine.prepare(vec![cand], &[]);
    assert_eq!(prep.items[0].files, 1);
    std::fs::write(path.join("new.txt"), b"hello").unwrap();
    let r = env.engine.commit(&prep.token, &[0], &[]).unwrap();
    assert!(left(&r, 0).contains("changed"));
    assert!(path.exists() && env.rec.calls().is_empty());
}

#[test]
fn a_reparse_point_candidate_is_locked_and_its_target_untouched() {
    let env = Env::new(false);
    let target = env.file("left/target/precious.txt", b"keep me");
    let link = env.p("left/link");
    assert!(make_junction(&link, target.parent().unwrap()));
    let prep = env.engine.prepare(
        vec![Candidate::Folder {
            path: link.clone(),
            why: Why::Leftover,
            level: None,
            reasons: vec![],
        }],
        &[],
    );
    assert_eq!(prep.items[0].lock, Some(Lock::ReparsePoint));
    let r = env.engine.commit(&prep.token, &[0], &[]).unwrap();
    assert!(!is_moved(&r, 0));
    assert!(env.rec.calls().is_empty());
    assert!(target.exists());
}

#[test]
fn a_junction_inside_a_folder_is_not_counted_or_followed() {
    let env = Env::new(false);
    let outside = env.file("left/outside/huge.bin", &vec![1u8; 9000]);
    let cand = env.folder("left/app");
    let Candidate::Folder { path, .. } = &cand else {
        unreachable!()
    };
    assert!(make_junction(&path.join("jump"), outside.parent().unwrap()));
    let prep = env.engine.prepare(vec![cand], &[]);
    assert_eq!((prep.items[0].files, prep.items[0].size), (1, 9));
}

#[test]
fn a_file_reached_through_a_junction_into_the_windows_folder_is_locked() {
    let env = Env::new(false);
    env.file("win/system32/x.dll", b"dll");
    let jump = env.p("users/me/docs/jump");
    assert!(make_junction(&jump, &env.p("win")));
    let via = jump.join("system32").join("x.dll");
    let other = env.file("users/me/docs/x.dll", b"dll");
    let prep = env.engine.prepare(vec![dups(&[&via, &other])], &[]);
    assert_eq!(prep.items[0].lock, Some(Lock::SystemFolder));
    let r = env.engine.commit(&prep.token, &[0], &[]).unwrap();
    assert!(!is_moved(&r, 0));
    assert!(env.rec.calls().is_empty());
    assert!(env.p("win/system32/x.dll").exists());
}

#[test]
fn a_leftover_reached_through_a_junction_into_program_files_needs_admin() {
    let env = Env::new(false);
    env.folder("pf/app");
    let jump = env.p("left/jump");
    assert!(make_junction(&jump, &env.p("pf")));
    let prep = env.engine.prepare(
        vec![Candidate::Folder {
            path: jump.join("app"),
            why: Why::Leftover,
            level: None,
            reasons: vec![],
        }],
        &[],
    );
    assert!(prep.items[0].needs_admin);
}

#[test]
fn the_rest_of_the_batch_stops_when_one_item_cant_be_confirmed() {
    let env = Env::new(false);
    let cands = vec![
        env.folder("left/a"),
        env.folder("left/b"),
        env.folder("left/c"),
    ];
    let prep = env.engine.prepare(cands, &[]);
    *env.rec.destroy_at.lock().unwrap() = Some(2);
    let r = env.engine.commit(&prep.token, &[0, 1, 2], &[]).unwrap();
    assert!(r.stopped_early.is_some());
    assert_eq!(r.items[0].id, 1, "the unconfirmed item is reported first");
    assert!(left(&r, 1).contains("deleted for good"));
    assert!(is_moved(&r, 0));
    assert!(!is_moved(&r, 2));
    assert!(env.p("left/c").exists(), "the rest is untouched");
    assert_eq!(env.rec.calls().len(), 2);
    assert_eq!(r.items.len(), 3);
}

#[test]
fn an_item_that_fails_but_stays_does_not_stop_the_run() {
    let env = Env::new(false);
    let cands = vec![
        env.folder("left/a"),
        env.folder("left/b"),
        env.folder("left/c"),
    ];
    let prep = env.engine.prepare(cands, &[]);
    env.rec.refuse.lock().unwrap().insert(env.p("left/b"));
    let r = env.engine.commit(&prep.token, &[0, 1, 2], &[]).unwrap();
    assert!(r.stopped_early.is_none());
    assert!(is_moved(&r, 0) && is_moved(&r, 2));
    assert!(left(&r, 1).contains("in use"));
    assert!(env.p("left/b").exists());
    assert_eq!(env.rec.calls().len(), 3, "one path per call");
}

#[test]
fn an_in_use_file_reads_as_one_clean_sentence() {
    let env = Env::new(false);
    let prep = env.engine.prepare(vec![env.folder("left/b")], &[]);
    env.rec.refuse.lock().unwrap().insert(env.p("left/b"));
    let r = env.engine.commit(&prep.token, &[0], &[]).unwrap();
    let text = left(&r, 0);
    assert!(text.contains("b is in use by another program"), "{text}");
    assert_eq!(text.matches("left in place").count(), 1, "doubled clause: {text}");
    assert!(env.p("left/b").exists());
}

#[test]
fn a_partly_removed_folder_never_claims_to_be_left_in_place() {
    let env = Env::new(false);
    let prep = env.engine.prepare(vec![env.folder("left/a")], &[]);
    *env.rec.partial_at.lock().unwrap() = Some(1);
    let r = env.engine.commit(&prep.token, &[0], &[]).unwrap();
    let stopped = r.stopped_early.clone().expect("the run stops");
    let item = left(&r, 0);
    for text in [&item, &stopped] {
        assert!(!text.contains("left in place"), "claims it was left: {text}");
    }
    assert!(stopped.contains("in use by another program"), "the cause is still shown: {stopped}");
    assert!(item.contains("deleted for good"), "{item}");
}

fn leftover(p: &Path) -> Candidate {
    Candidate::Folder {
        path: p.to_path_buf(),
        why: Why::Leftover,
        level: None,
        reasons: vec![],
    }
}

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

#[test]
fn a_protected_item_inside_a_listed_folder_locks_the_folder() {
    let env = Env::new(false);
    env.folder("users/me/appdata/OldApp");
    let key = env.file("users/me/appdata/OldApp/license.key", b"k");
    let prot = vec![s(&key)];
    let folder = env.p("users/me/appdata/OldApp");
    let prep = env.engine.prepare(vec![leftover(&folder)], &prot);
    assert_eq!(prep.items[0].lock, Some(Lock::Protected));
    // Protected only after review: commit refuses it too.
    let prep = env.engine.prepare(vec![leftover(&folder)], &[]);
    assert_eq!(prep.items[0].lock, None);
    let r = env.engine.commit(&prep.token, &[0], &prot).unwrap();
    assert!(left(&r, 0).contains("always protected"));
    assert!(key.exists() && env.rec.calls().is_empty());
}

#[test]
fn protecting_a_junction_protects_what_it_points_at() {
    let env = Env::new(false);
    let a = env.file("left/real/a.bin", b"same");
    let docs = env.file("users/me/docs/a.bin", b"same");
    assert!(make_junction(&env.p("left/jump"), &env.p("left/real")));
    let prot = vec![s(&env.p("left/jump"))];
    let prep = env.engine.prepare(vec![dups(&[&a, &docs])], &prot);
    assert_eq!(prep.items[0].lock, Some(Lock::Protected));
    assert_eq!(prep.items[1].lock, None);
}

#[test]
fn a_folder_that_is_or_holds_a_known_place_is_never_a_leftover() {
    let env = Env::new(false);
    for rel in ["users/me", "users/me/appdata", "pf"] {
        let prep = env.engine.prepare(vec![leftover(&env.p(rel))], &[]);
        assert_eq!(prep.items[0].lock, Some(Lock::SystemFolder), "{rel}");
    }
    for rel in ["users", "win", "pd"] {
        let prep = env.engine.prepare(vec![leftover(&env.p(rel))], &[]);
        assert!(prep.items[0].lock.is_some(), "{rel}");
    }
    // Inside AppData or Program Files still works as before.
    env.folder("users/me/appdata/OldApp");
    env.folder("pf/OldApp");
    let prep = env.engine.prepare(
        vec![
            leftover(&env.p("users/me/appdata/OldApp")),
            leftover(&env.p("pf/OldApp")),
        ],
        &[],
    );
    assert_eq!(prep.items[0].lock, None);
    assert_eq!(
        (prep.items[1].lock, prep.items[1].needs_admin),
        (None, true)
    );
}

#[test]
fn a_folder_candidate_must_be_a_folder_with_a_folder_purpose() {
    let env = Env::new(false);
    let Candidate::Folder { path, .. } = env.folder("left/x") else {
        unreachable!()
    };
    for why in [Why::StaleData, Why::Duplicate] {
        let cand = Candidate::Folder {
            path: path.clone(),
            why,
            level: None,
            reasons: vec![],
        };
        let prep = env.engine.prepare(vec![cand], &[]);
        assert_eq!(prep.items[0].lock, Some(Lock::UnsupportedPath), "{why:?}");
    }
    let file = env.file("left/f.txt", b"x");
    let prep = env.engine.prepare(vec![leftover(&file)], &[]);
    assert_eq!(prep.items[0].lock, Some(Lock::UnsupportedPath));
    let dir_as_dup = env.engine.prepare(vec![dups(&[&path])], &[]);
    assert_eq!(dir_as_dup.items[0].lock, Some(Lock::UnsupportedPath));
}

#[test]
fn a_selected_folder_cannot_hold_the_surviving_copy() {
    let env = Env::new(false);
    let old = env.file("left/old/a.bin", b"same");
    let docs = env.file("users/me/docs/a.bin", b"same");
    let prep = env.engine.prepare(
        vec![dups(&[&old, &docs]), leftover(&env.p("left/old"))],
        &[],
    );
    let r = env.engine.commit(&prep.token, &[1, 2], &[]).unwrap();
    assert!(left(&r, 1).contains("last copy"));
    assert!(is_moved(&r, 2));
    assert!(docs.exists());
}

#[test]
fn a_folder_going_through_the_elevator_cannot_hold_the_surviving_copy_either() {
    let env = Env::new(true);
    let old = env.file("pf/old/a.bin", b"same");
    let docs = env.file("users/me/docs/a.bin", b"same");
    let prep = env
        .engine
        .prepare(vec![dups(&[&old, &docs]), leftover(&env.p("pf/old"))], &[]);
    assert!(prep.items[2].needs_admin);
    let r = env.engine.commit(&prep.token, &[1, 2], &[]).unwrap();
    assert!(left(&r, 1).contains("last copy"));
    assert!(is_moved(&r, 2));
    assert!(docs.exists() && env.rec.calls().is_empty());
}

#[test]
fn an_item_inside_another_selected_folder_is_left_and_not_counted_twice() {
    let env = Env::new(false);
    let inside = env.file("left/old/a.bin", b"same");
    let docs = env.file("users/me/docs/a.bin", b"same");
    let prep = env.engine.prepare(
        vec![dups(&[&inside, &docs]), leftover(&env.p("left/old"))],
        &[],
    );
    let folder_size = prep.items[2].size;
    let r = env.engine.commit(&prep.token, &[0, 2], &[]).unwrap();
    assert!(left(&r, 0).contains("inside a folder"));
    assert!(is_moved(&r, 2));
    assert_eq!(r.moved_bytes, folder_size);
    assert_eq!(env.rec.calls().len(), 1);
}

#[test]
fn two_commits_at_once_never_count_each_other_as_the_survivor() {
    let env = Env::new(false);
    let a = env.file("users/me/docs/a.bin", b"same");
    let b = env.file("users/me/docs/b.bin", b"same");
    let one = env.engine.prepare(vec![dups(&[&a, &b])], &[]);
    let two = env.engine.prepare(vec![dups(&[&a, &b])], &[]);
    let flag = Arc::new(AtomicBool::new(false));
    *env.rec.gate.lock().unwrap() = Some(flag.clone());
    std::thread::scope(|sc| {
        let t1 = sc.spawn(|| env.engine.commit(&one.token, &[0], &[]).unwrap());
        let t2 = sc.spawn(|| {
            flag.store(true, Ordering::SeqCst);
            env.engine.commit(&two.token, &[1], &[]).unwrap()
        });
        t1.join().unwrap();
        t2.join().unwrap();
    });
    assert_eq!(
        a.exists() as u8 + b.exists() as u8,
        1,
        "exactly one copy must survive"
    );
}

#[test]
fn a_keeper_that_changes_during_the_compare_is_caught_before_removal() {
    for change_keeper in [true, false] {
        let env = Env::new(false);
        let a = env.file("users/me/docs/a.bin", b"same");
        let b = env.file("users/me/docs/b.bin", b"same");
        let prep = env.engine.prepare(vec![dups(&[&a, &b])], &[]);
        let victim = if change_keeper { a.clone() } else { b.clone() };
        *env.wrap.after_compare.lock().unwrap() = Some(Box::new(move || {
            std::fs::write(&victim, b"changed while comparing").unwrap()
        }));
        let r = env.engine.commit(&prep.token, &[1], &[]).unwrap();
        assert!(
            left(&r, 1).contains("changed"),
            "keeper changed: {change_keeper}"
        );
        assert!(env.rec.calls().is_empty());
    }
}

#[test]
fn queued_admin_bytes_count_towards_the_drive_total() {
    let env = Env::new(true);
    let prep = env
        .engine
        .prepare(vec![env.folder("pf/one"), env.folder("left/a")], &[]);
    env.wrap.batches.lock().unwrap().clear();
    env.engine.commit(&prep.token, &[0, 1], &[]).unwrap();
    // "some data" is 9 bytes: the second item is judged with the queued first one added.
    assert_eq!(*env.wrap.batches.lock().unwrap(), vec![9, 18]);
}

#[test]
fn moved_and_queued_admin_items_both_count_towards_the_drive_total() {
    // A commit asks each drive's bin once (asking takes about a second on a full bin), so what it
    // moved since is added by the engine, like what is queued for the admin step.
    let env = Env::new(true);
    let prep = env.engine.prepare(
        vec![env.folder("pf/one"), env.folder("left/a"), env.folder("left/b")],
        &[],
    );
    env.wrap.batches.lock().unwrap().clear();
    let r = env.engine.commit(&prep.token, &[0, 1, 2], &[]).unwrap();
    assert!(is_moved(&r, 1) && is_moved(&r, 2));
    // "some data" is 9 bytes. pf/one: 9. left/a: 9 + the queued 9. left/b: 9 + the queued 9 + the
    // 9 that left/a moved.
    assert_eq!(*env.wrap.batches.lock().unwrap(), vec![9, 18, 27]);
}

#[test]
fn a_copy_in_the_recycle_bin_is_not_a_surviving_copy() {
    let env = Env::new(false);
    let a = env.file("users/me/docs/a.bin", b"same");
    let in_bin = env.file("$Recycle.Bin/S-1-5-21/$Rabc123.bin", b"same");
    let prep = env.engine.prepare(vec![dups(&[&a, &in_bin])], &[]);
    let r = env.engine.commit(&prep.token, &[0], &[]).unwrap();
    assert!(left(&r, 0).contains("last copy"));
    assert!(a.exists() && env.rec.calls().is_empty());
}

#[test]
fn a_claim_on_the_real_location_counts() {
    let env = Env::new(false);
    env.folder("left/realdir/app");
    assert!(make_junction(
        &env.p("left/jumpdir"),
        &env.p("left/realdir")
    ));
    env.claims
        .0
        .lock()
        .unwrap()
        .insert(PathBuf::from(canon(&env.p("left/realdir/app"))));
    let prep = env
        .engine
        .prepare(
            vec![Candidate::Folder { path: env.p("left/jumpdir/app"), why: Why::Uninstall, level: None, reasons: vec![] }],
            &[],
        );
    assert_eq!(prep.items[0].lock, Some(Lock::Claimed));
}

#[test]
fn a_folder_that_is_half_removed_stops_the_run() {
    let env = Env::new(false);
    let prep = env
        .engine
        .prepare(vec![env.folder("left/a"), env.folder("left/b")], &[]);
    *env.rec.partial_at.lock().unwrap() = Some(1);
    let r = env.engine.commit(&prep.token, &[0, 1], &[]).unwrap();
    assert!(r.stopped_early.is_some());
    assert_eq!(r.items[0].id, 0);
    assert!(left(&r, 0).contains("deleted for good"));
    assert!(left(&r, 1).contains("stopped"));
    assert!(env.p("left/b").exists());
    assert_eq!(env.rec.calls().len(), 1);
}

#[test]
fn a_block_from_the_pre_checks_holds_at_prepare_and_at_commit() {
    let env = Env::new(false);
    let Candidate::Folder { path: blocked, .. } = env.folder("left/blocked") else {
        unreachable!()
    };
    env.wrap.block.lock().unwrap().insert(blocked.clone());
    let prep = env.engine.prepare(vec![leftover(&blocked)], &[]);
    assert_eq!(prep.items[0].lock, Some(Lock::NoRecycleBin));

    let Candidate::Folder { path: later, .. } = env.folder("left/later") else {
        unreachable!()
    };
    let prep = env.engine.prepare(vec![leftover(&later)], &[]);
    assert_eq!(prep.items[0].lock, None);
    env.wrap.block.lock().unwrap().insert(later.clone());
    let r = env.engine.commit(&prep.token, &[0], &[]).unwrap();
    assert!(left(&r, 0).contains("for good"));
    assert!(later.exists() && env.rec.calls().is_empty());
}

#[test]
fn a_failed_byte_comparison_is_not_a_match() {
    let env = Env::new(false);
    let a = env.file("users/me/docs/a.bin", b"same");
    let b = env.file("users/me/docs/b.bin", b"same");
    let prep = env.engine.prepare(vec![dups(&[&a, &b])], &[]);
    env.wrap.same_bytes_fails.store(true, Ordering::SeqCst);
    let r = env.engine.commit(&prep.token, &[1], &[]).unwrap();
    assert!(left(&r, 1).contains("identical and unchanged"));
    assert!(b.exists() && env.rec.calls().is_empty());
}

#[test]
fn admin_items_do_not_run_after_a_stop() {
    let env = Env::new(true);
    let prep = env
        .engine
        .prepare(vec![env.folder("pf/one"), env.folder("left/a")], &[]);
    *env.rec.destroy_at.lock().unwrap() = Some(1);
    let r = env.engine.commit(&prep.token, &[0, 1], &[]).unwrap();
    assert!(r.stopped_early.is_some());
    assert!(env.elev.calls.lock().unwrap().is_empty());
    assert!(left(&r, 0).contains("stopped"));
    assert!(env.p("pf/one").exists());
}

#[test]
fn a_failed_elevator_run_does_not_claim_everything_stayed() {
    let env = Env::new(true);
    *env.elev.mode.lock().unwrap() = ElevMode::Fail;
    let prep = env
        .engine
        .prepare(vec![env.folder("pf/one"), env.folder("pf/two")], &[]);
    let r = env.engine.commit(&prep.token, &[0, 1], &[]).unwrap();
    for id in [0, 1] {
        let why = left(&r, id);
        assert!(
            why.contains("may have removed") && !why.contains("left in place"),
            "{why}"
        );
    }
    assert_eq!(r.moved_bytes, 0);
}

#[test]
fn an_elevators_early_stop_reaches_the_commit_result() {
    let env = Env::new(true);
    *env.elev.stop.lock().unwrap() = Some("A.b could not be confirmed".into());
    let prep = env.engine.prepare(vec![env.folder("pf/one")], &[]);
    let r = env.engine.commit(&prep.token, &[0], &[]).unwrap();
    assert_eq!(r.stopped_early.as_deref(), Some("A.b could not be confirmed"));
}

#[test]
fn a_partial_elevator_answer_is_reported_item_by_item() {
    let env = Env::new(true);
    *env.elev.mode.lock().unwrap() = ElevMode::OnlyFirst;
    let prep = env
        .engine
        .prepare(vec![env.folder("pf/one"), env.folder("pf/two")], &[]);
    let r = env.engine.commit(&prep.token, &[0, 1], &[]).unwrap();
    assert!(is_moved(&r, 0));
    assert!(left(&r, 1).contains("no answer"));
    assert_eq!(r.moved_bytes, 9);
    assert_eq!(r.items.len(), 2);
}

#[test]
fn a_file_swapped_for_a_look_alike_stays() {
    let env = Env::new(false);
    let a = env.file("users/me/docs/a.bin", b"same");
    let b = env.file("users/me/docs/b.bin", b"same");
    let prep = env.engine.prepare(vec![dups(&[&a, &b])], &[]);
    // Same size, same modified time, different file on disk: only the file ID can tell.
    let mtime = std::fs::metadata(&b).unwrap().modified().unwrap();
    let c = env.file("users/me/docs/c.bin", b"same");
    std::fs::File::options()
        .write(true)
        .open(&c)
        .unwrap()
        .set_modified(mtime)
        .unwrap();
    std::fs::remove_file(&b).unwrap();
    std::fs::rename(&c, &b).unwrap();
    assert_eq!(
        RealFacts.stat(&b).map(|s| (s.size, s.modified_ms)),
        Some((4, prep.items[1].modified_ms))
    );
    let r = env.engine.commit(&prep.token, &[1], &[]).unwrap();
    assert!(left(&r, 1).contains("changed"));
    assert!(b.exists() && env.rec.calls().is_empty());
}

#[test]
fn a_leftover_request_outside_the_scan_roots_is_locked() {
    let env = Env::new(false);
    env.file("users/me/docs/Photos/a.jpg", b"x");
    env.file("elsewhere/Projects/a.rs", b"x");
    let prep = env
        .engine
        .prepare(vec![leftover(&env.p("users/me/docs/Photos")), leftover(&env.p("elsewhere/Projects"))], &[]);
    assert_eq!(prep.items.len(), 2);
    for item in &prep.items {
        assert_eq!(item.lock, Some(Lock::UnsupportedPath), "{}", item.path);
    }
    // Commit refuses them too.
    let r = env.engine.commit(&prep.token, &[0, 1], &[]).unwrap();
    assert!(r.items.iter().all(|i| matches!(i.outcome, Outcome::Left { .. })));
    assert!(env.p("elsewhere/Projects/a.rs").exists());
}

#[test]
fn a_leftover_request_two_levels_deep_is_locked() {
    let env = Env::new(false);
    env.file("left/app/inner/a.bin", b"x");
    env.file("left/app2/a.bin", b"x");
    let prep = env.engine.prepare(vec![leftover(&env.p("left/app/inner")), leftover(&env.p("left/app2"))], &[]);
    assert_eq!(prep.items[0].lock, Some(Lock::UnsupportedPath));
    assert_eq!(prep.items[1].lock, None);
}

#[test]
fn a_stale_request_outside_seeks_data_folder_is_locked() {
    let env = Env::new(false);
    let ok_idx = env.file("pd/Seek/indexes/a.seekidx", b"x");
    let ok_log = env.file("pd/Seek/journal/a.LOG", b"x");
    let other = env.file("pd/Other/a.seekidx", b"x");
    let wrong_ext = env.file("pd/Seek/indexes/devices.json", b"x");
    let swapped = env.file("pd/Seek/journal/a.seekidx", b"x");
    let nested = env.file("pd/Seek/indexes/sub/a.seekidx", b"x");
    let docs = env.file("users/me/docs/a.seekidx", b"x");
    let prep = env.engine.prepare(
        [&ok_idx, &ok_log, &other, &wrong_ext, &swapped, &nested, &docs]
            .iter()
            .map(|p| Candidate::StaleFile { path: (*p).clone() })
            .collect(),
        &[],
    );
    let locks: Vec<Option<Lock>> = prep.items.iter().map(|i| i.lock).collect();
    let bad = Some(Lock::UnsupportedPath);
    assert_eq!(locks[0], None);
    assert_eq!(locks[1], None);
    assert_eq!(&locks[2..], &[bad; 5], "{locks:?}");
}

/// Spellings Win32 reads differently from `canon`: a named stream and `.`/`..` segments.
fn odd_spellings(env: &Env) -> Vec<(PathBuf, bool)> {
    let folder = env.p("left/foo");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("data.bin"), b"x").unwrap();
    let file = env.file("users/me/docs/a.iso", b"x");
    let s = |p: &Path, tail: &str| PathBuf::from(format!("{}{tail}", p.display()));
    vec![
        (s(&folder, "::$INDEX_ALLOCATION"), true),
        (s(&file, "::$DATA"), false),
        (env.p("left").join(".").join("foo"), true),
        (env.p("left").join("foo").join("..").join("foo"), true),
        // Windows trims trailing dots and spaces, so these name `foo` too
        (s(&folder, "."), true),
        (s(&folder, " "), true),
        (s(&folder, "..."), true),
    ]
}

fn odd_candidate(env: &Env, path: &Path, is_dir: bool) -> Candidate {
    if is_dir {
        Candidate::Folder { path: path.to_path_buf(), why: Why::Leftover, level: None, reasons: vec![] }
    } else {
        Candidate::Duplicates { copies: vec![path.to_path_buf(), env.file("users/me/docs/b.iso", b"x")] }
    }
}

#[test]
fn stream_names_and_dot_segments_are_locked_unsupported_at_prepare() {
    let env = Env::new(false);
    for (path, is_dir) in odd_spellings(&env) {
        let prep = env.engine.prepare(vec![odd_candidate(&env, &path, is_dir)], &[]);
        assert_eq!(prep.items[0].lock, Some(Lock::UnsupportedPath), "{}", path.display());
    }
}

#[test]
fn stream_names_and_dot_segments_are_refused_at_commit_and_never_recycled() {
    let env = Env::new(false);
    for (path, is_dir) in odd_spellings(&env) {
        let prep = env.engine.prepare(vec![odd_candidate(&env, &path, is_dir)], &[]);
        let r = env.engine.commit(&prep.token, &[0], &[]).unwrap();
        assert!(!is_moved(&r, 0), "{}", path.display());
    }
    assert!(env.rec.calls().is_empty());
}

#[test]
fn judging_refuses_an_odd_spelling_on_its_own() {
    // The commit-time judge sees only the path it kept: the same refusal has to come from there.
    let env = Env::new(false);
    for (path, _) in odd_spellings(&env) {
        let stat = env.wrap.stat(&path).expect("exists");
        let (lock, _, _) = env.engine.judge(&path, Why::Leftover, &stat, &Ctx::new(&[]));
        assert_eq!(lock, Some(Lock::UnsupportedPath), "{}", path.display());
    }
}

#[test]
fn a_folder_with_something_unreadable_inside_is_locked_unreadable_not_dropped_as_missing() {
    for admin in [false, true] {
        let env = Env::new(admin);
        let readable = env.folder("left/readable");
        let blocked = env.folder("pf/blocked");
        let gone = env.folder("left/vanished");
        env.wrap.unreadable.lock().unwrap().insert(env.p("pf/blocked"));
        std::fs::remove_dir_all(env.p("left/vanished")).unwrap();
        let prep = env.engine.prepare(vec![readable, blocked, gone], &[]);
        // the item that really vanished is still dropped; the unreadable one is listed, locked, with its reason
        assert_eq!(prep.items.len(), 2, "{:?}", prep.items.iter().map(|i| &i.path).collect::<Vec<_>>());
        assert_eq!(prep.items[0].lock, None);
        assert_eq!(prep.items[1].lock, Some(Lock::Unreadable));
        let r = env.engine.commit(&prep.token, &[0, 1], &[]).unwrap();
        assert!(is_moved(&r, 0));
        assert!(!is_moved(&r, 1));
        assert_eq!(left(&r, 1), crate::reasons::lock_reason(Lock::Unreadable));
        assert!(env.p("pf/blocked").exists());
    }
}

mod uninstall;
mod history;

// ---- Smart suggestions ------------------------------------------------------------------------------

fn item(p: &Path, why: Why) -> Candidate {
    Candidate::Item { path: p.to_path_buf(), why, is_dir: p.is_dir(), size: 0, files: 0, level: None, reasons: vec![] }
}

fn elevated_env() -> (Env, Engine) {
    let env = Env::new(false);
    let b = env.dir.path();
    let s = |p: &str| b.join(p).to_string_lossy().into_owned();
    let places = Places::for_tests(&s("win"), &[&s("pf")], &s("users"), &s("users/me"), &s("pd"), &[&s("users/me/appdata")]);
    let engine = Engine::new_elevated(places, env.rec.clone(), env.wrap.clone(), env.claims.clone());
    (env, engine)
}

#[test]
fn admin_clutter_is_deleted_for_good_never_through_a_junction() {
    let (env, engine) = elevated_env();
    let log = env.file(r"win\Temp\old.log", b"old");
    let sub = env.p(r"win\Temp\setup");
    env.file(r"win\Temp\setup\a.bin", b"aaaa");
    let keep = env.file(r"users\me\docs\precious.txt", b"mine");
    assert!(make_junction(&sub.join("docs"), &env.p(r"users\me\docs")));
    let sized = |p: &PathBuf, size| Candidate::Item { path: p.clone(), why: Why::Clutter, is_dir: p.is_dir(), size, files: 1, level: None, reasons: vec![] };
    let prep = engine.prepare(vec![sized(&log, 3), sized(&sub, 4)], &[]);
    assert!(prep.items.iter().all(|i| i.lock.is_none() && i.needs_admin), "{:?}", prep.items);
    let r = engine.commit(&prep.token, &[0, 1], &[]).unwrap();
    assert!(r.items.iter().all(|i| i.outcome == Outcome::Deleted { kept: None }), "{:?}", r.items);
    assert!(!log.exists() && !sub.exists());
    assert!(keep.exists(), "what a junction points to is never deleted");
    assert!(env.rec.calls().is_empty(), "nothing went to the Recycle Bin");
    assert_eq!(r.moved_bytes, 3 + 4, "the index's sizes: a cache is never walked");
}

#[test]
fn a_cache_is_deleted_for_good_without_admin_and_never_recycled() {
    // Apps make caches again; recycling 30 GB of one is slow and fills the bin (agreed with the user).
    let env = Env::new(false);
    let cache = env.p(r"users\me\appdata\Chrome\Cache\Cache_Data");
    env.file(r"users\me\appdata\Chrome\Cache\Cache_Data\f_0001", b"cached");
    let prep = env.engine.prepare(vec![item(&cache, Why::Clutter)], &[]);
    assert_eq!(prep.items[0].lock, None, "{:?}", prep.items[0]);
    assert!(!prep.items[0].needs_admin);
    let r = env.engine.commit(&prep.token, &[0], &[]).unwrap();
    assert_eq!(r.items[0].outcome, Outcome::Deleted { kept: None }, "{:?}", r.items);
    assert!(!cache.exists());
    assert!(env.rec.calls().is_empty(), "nothing went to the Recycle Bin");
}

#[test]
fn a_cache_review_takes_its_size_from_the_index_and_goes_even_if_it_changed() {
    let env = Env::new(false);
    let cache = env.p(r"users\me\appdata\Razer\Logs");
    env.file(r"users\me\appdata\Razer\Logs\a.log", b"a");
    let c = Candidate::Item { path: cache.clone(), why: Why::Clutter, is_dir: true, size: 370_000_000, files: 900, level: None, reasons: vec![] };
    let prep = env.engine.prepare(vec![c], &[]);
    assert_eq!((prep.items[0].size, prep.items[0].files), (370_000_000, 900), "the index's numbers, no walk");
    env.file(r"users\me\appdata\Razer\Logs\b.log", b"written since"); // a cache changes by itself
    let r = env.engine.commit(&prep.token, &[0], &[]).unwrap();
    assert_eq!(r.items[0].outcome, Outcome::Deleted { kept: None }, "{:?}", r.items);
}

#[test]
fn a_cache_swapped_for_a_link_after_review_is_left_and_what_it_points_to_kept() {
    let env = Env::new(false);
    let cache = env.p(r"users\me\appdata\App\Cache");
    env.file(r"users\me\appdata\App\Cache\x", b"x");
    let keep = env.file(r"users\me\docs\precious.txt", b"mine");
    let prep = env.engine.prepare(vec![item(&cache, Why::Clutter)], &[]);
    std::fs::remove_dir_all(&cache).unwrap();
    assert!(make_junction(&cache, &env.p(r"users\me\docs")));
    let r = env.engine.commit(&prep.token, &[0], &[]).unwrap();
    assert!(matches!(r.items[0].outcome, Outcome::Left { .. }), "{:?}", r.items);
    assert!(keep.exists());
}

#[test]
fn forgotten_is_files_only_and_clutter_in_system_folders_stays_locked() {
    let env = Env::new(false);
    let dl = env.p(r"users\me\docs\old");
    env.file(r"users\me\docs\old\a.zip", b"z");
    let sys = env.file(r"win\System32\x.dll", b"x");
    let prep = env.engine.prepare(vec![item(&dl, Why::Forgotten), item(&sys, Why::Clutter)], &[]);
    assert_eq!(prep.items[0].lock, Some(Lock::UnsupportedPath), "a forgotten item is a file");
    assert_eq!(prep.items[1].lock, Some(Lock::SystemFolder));
}

#[test]
fn admin_clutter_reached_through_a_junction_is_locked_not_deleted() {
    let (env, engine) = elevated_env();
    std::fs::create_dir_all(env.p(r"win\Temp")).unwrap();
    let keep = env.file(r"users\me\docs\precious.txt", b"mine");
    assert!(make_junction(&env.p(r"win\Temp\link"), &env.p(r"users\me\docs")));
    let via = env.p(r"win\Temp\link\precious.txt");
    let prep = engine.prepare(vec![item(&via, Why::Clutter)], &[]);
    assert!(prep.items[0].lock.is_some(), "{:?}", prep.items[0]);
    let _ = engine.commit(&prep.token, &[0], &[]);
    assert!(keep.exists());
}

#[test]
fn a_full_bin_never_blocks_a_delete_for_good() {
    let (env, engine) = elevated_env();
    let log = env.file(r"win\Temp\old.log", b"old");
    env.wrap.block.lock().unwrap().insert(log.clone());
    let prep = engine.prepare(vec![item(&log, Why::Clutter)], &[]);
    assert_eq!(prep.items[0].lock, None);
}

#[test]
fn clutter_in_program_files_is_locked() {
    let env = Env::new(false);
    let f = env.file(r"pf\App\cache\x.bin", b"x");
    let prep = env.engine.prepare(vec![item(&f, Why::Clutter)], &[]);
    assert_eq!(prep.items[0].lock, Some(Lock::ProgramFiles));
}


#[test]
fn clutter_never_takes_a_profile_folder_or_a_whole_app_data_folder() {
    // What a wrong %TEMP% (the profile, or AppData\Local itself) would offer as "temporary files".
    let env = Env::new(false);
    env.file(r"users\me\Documents\cv.docx", b"mine");
    env.file(r"users\me\appdata\Google\Chrome\prefs", b"p");
    let docs = env.p(r"users\me\Documents");
    let google = env.p(r"users\me\appdata\Google");
    let prep = env.engine.prepare(vec![item(&docs, Why::Clutter), item(&google, Why::Clutter)], &[]);
    assert!(prep.items.iter().all(|i| i.lock.is_some()), "{:?}", prep.items);
}

#[test]
fn a_removal_reports_each_item_as_it_goes() {
    let env = Env::new(false);
    let prep = env.engine.prepare(vec![env.folder("left/a"), env.folder("left/b")], &[]);
    let seen = Mutex::new(Vec::new());
    let r = env
        .engine
        .commit_with(&prep.token, &[0, 1], &[], None, &|p| seen.lock().unwrap().push(p))
        .unwrap();
    assert!(is_moved(&r, 0) && is_moved(&r, 1));
    let seen = seen.into_inner().unwrap();
    let at = |i: usize| (seen[i].done, seen[i].total, seen[i].done_bytes, seen[i].total_bytes);
    // "some data" is 9 bytes: each item is announced before it goes, then the end.
    assert_eq!(seen.len(), 3, "{seen:?}");
    assert_eq!((at(0), at(1), at(2)), ((0, 2, 0, 18), (1, 2, 9, 18), (2, 2, 18, 18)));
    assert!(seen[0].current.ends_with('a') && seen[1].current.ends_with('b'));
}

#[test]
fn the_admin_step_never_goes_into_a_folder_path_by_path() {
    // Going past a file in use means reopening paths one by one, and in the elevated process another
    // program could swap one for a link. There the delete stays on handles and stops at that file.
    use std::os::windows::fs::OpenOptionsExt;
    let (env, engine) = elevated_env();
    let held = env.file(r"win\Temp\setup\a.bin", b"held");
    let after = env.file(r"win\Temp\setup\z\b.bin", b"after");
    let prep = engine.prepare(vec![item(&env.p(r"win\Temp\setup"), Why::Clutter)], &[]);
    let open = std::fs::OpenOptions::new().read(true).share_mode(0).open(&held).unwrap();
    let r = engine.commit(&prep.token, &[0], &[]).unwrap();
    drop(open);
    assert!(matches!(r.items[0].outcome, Outcome::Left { .. }), "{:?}", r.items);
    assert!(held.exists() && after.exists());
}

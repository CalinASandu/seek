//! The removal engine: `prepare` looks at the disk and hands back what the review sheet shows,
//! `commit` removes a subset of exactly that, re-checking everything at the last moment.
//! Safety rules 1, 3, 4, 5 and 7 live here (see the cleanup design spec). The only way out of
//! this module is `Recycler::recycle`, which can only fill the Recycle Bin.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::{Arc, Mutex};

use crate::facts::{ClaimCheck, Elevator, FileFacts, Recycler, Stat};
use crate::history::{self, History};
use crate::model::{
    Candidate, CommitResult, ItemOutcome, Level, Lock, Outcome, Prepared, Reason, Recorded, ReviewItem, Why,
};
use crate::paths::{canon, has_odd_spelling, in_system_store, is_inside, real_location, target_location};
use crate::protect::{candidate_lock, in_shared_folder, lock_for, uninstall_lock, Places};
use crate::reasons::*;
use support::{inside_any, new_token, run_admin, spellings};

/// Tokens that stay valid at once. Older ones are dropped.
const MAX_TOKENS: usize = 8;

/// One outstanding review, by item id. Ids grow in the order the items were listed, so the first
/// copy of a group is the one with the lowest id. Each item is what `prepare` read about it;
/// `commit` compares the disk with that.
type Review = BTreeMap<u32, ReviewItem>;

impl ReviewItem {
    /// The disk still says what review saw. Anything that was a link, an online-only file or
    /// unreadable was locked at review, so those flags must still be off.
    fn matches(&self, s: &Stat) -> bool {
        s.size == self.size
            && s.modified_ms == self.modified_ms
            && s.is_dir == self.is_dir
            && s.files == self.files
            && !(s.reparse || s.cloud || s.unreadable)
    }

    /// A candidate before the disk is read: `is_dir` is the shape it is expected to have.
    fn seed(path: String, why: Why, is_dir: bool, group: Option<u32>, level: Option<Level>, reasons: Vec<Reason>) -> ReviewItem {
        ReviewItem { id: 0, path, file_id: None, size: 0, modified_ms: 0, is_dir, files: 1, why, lock: None, needs_admin: false, group, level, reasons }
    }
}

/// Per-call state for judging: the user's protected entries (as written and as they really are,
/// in `canon` form) and the bytes queued for the admin step on each drive: not in the bin yet, so
/// the bin's own size does not include them. Moved items are not added; the bin counts them.
struct Ctx {
    prot: Vec<String>,
    planned: HashMap<String, u64>,
}

impl Ctx {
    fn new(user_protected: &[String]) -> Ctx {
        let mut prot = Vec::new();
        for p in user_protected {
            prot.push(canon(Path::new(p)));
            // A protected link protects what it points at, and its own parents' real spelling.
            prot.extend(real_location(Path::new(p)));
            prot.extend(target_location(Path::new(p)));
        }
        Ctx {
            prot,
            planned: HashMap::new(),
        }
    }

    fn plan(&mut self, drive: &str, size: u64) {
        let t = self.planned.entry(drive.to_string()).or_insert(0);
        *t = t.saturating_add(size);
    }
}

/// What a commit works from.
struct Plan<'a> {
    review: &'a Review,
    sel: &'a BTreeSet<u32>,
    spell: &'a HashMap<u32, Vec<String>>,
}

struct Checked<'a> {
    admin: bool,
    twin: Option<&'a ReviewItem>,
    drive: String,
}

enum Step {
    Moved(String),
    Deleted,
    /// Left in place (a delete for good that couldn't finish), for this reason as written.
    Kept(String),
    Stayed(String),
    Stop(String),
}

/// What `execute` did with one item.
enum Exec {
    /// Left in place, for this reason.
    Left(String),
    /// Needs admin: queued for the elevator, on this drive.
    Admin(String),
    Moved(String),
    /// Deleted for good (Windows-level clutter only).
    Deleted,
    /// Not confirmed in the Recycle Bin and no longer verifiably whole: everything after stops.
    Stop(String),
}

/// What running a set of reviewed items did.
struct Run {
    out: Vec<ItemOutcome>,
    moved_bytes: u64,
    stopped: Option<String>,
    /// The items to hand to the elevator, as the elevated side should check them.
    admin: Vec<ReviewItem>,
    /// When each item was moved (by this process), so its history entry carries its own time.
    moved_at: HashMap<u32, i64>,
}

/// Held across the last look at an item and its move to the Recycle Bin. The normal one holds
/// nothing; the elevated process holds the folders above the item so none can be swapped for a
/// link in between. `Err` is the reason the item stays.
pub trait Guard: Send + Sync {
    fn hold(&self, path: &Path) -> Result<Box<dyn std::any::Any + Send>, String>;
}

/// Holds nothing.
pub struct NoGuard;

impl Guard for NoGuard {
    fn hold(&self, _path: &Path) -> Result<Box<dyn std::any::Any + Send>, String> {
        Ok(Box::new(()))
    }
}

pub struct Engine {
    guard: Arc<dyn Guard>,
    places: Places,
    recycler: Arc<dyn Recycler>,
    elevator: Option<Arc<dyn Elevator>>,
    /// True only inside the elevated process: items that need admin are recycled there and then,
    /// not handed to an elevator or locked as needing admin.
    elevated: bool,
    facts: Arc<dyn FileFacts>,
    claims: Arc<dyn ClaimCheck>,
    tokens: Mutex<VecDeque<(String, Review)>>,
    /// Held for the whole of every `commit`: two commits never judge each other's survivors.
    serial: Mutex<()>,
    /// Where each commit is written down (the window's engine only; never the elevated process's).
    history: Option<Arc<History>>,
}

impl Engine {
    pub fn new(
        places: Places,
        recycler: Arc<dyn Recycler>,
        elevator: Option<Arc<dyn Elevator>>,
        facts: Arc<dyn FileFacts>,
        claims: Arc<dyn ClaimCheck>,
    ) -> Engine {
        Engine {
            guard: Arc::new(NoGuard),
            places,
            recycler,
            elevator,
            elevated: false,
            facts,
            claims,
            tokens: Mutex::new(VecDeque::new()),
            serial: Mutex::new(()),
            history: None,
        }
    }

    /// Records every commit, item by item, in `history`. Only the window's engine gets one: the
    /// elevated process reports to the window, which writes it down.
    pub fn with_history(mut self, history: Arc<History>) -> Engine {
        self.history = Some(history);
        self
    }

    /// Replaces the guard held around each item's last look and recycle.
    pub fn with_guard(mut self, guard: Arc<dyn Guard>) -> Engine {
        self.guard = guard;
        self
    }

    /// The engine of the elevated process (`elevated::run_main`): the same rules and the same
    /// recycling, but items that need admin are removed here, since this process has it. It has
    /// no elevator, so it can never ask for another prompt.
    pub fn new_elevated(
        places: Places,
        recycler: Arc<dyn Recycler>,
        facts: Arc<dyn FileFacts>,
        claims: Arc<dyn ClaimCheck>,
    ) -> Engine {
        let mut e = Engine::new(places, recycler, None, facts, claims);
        e.elevated = true;
        e
    }

    /// Rule 1: looks at each candidate on disk and returns what the review sheet shows, with a
    /// single-use token. Items that no longer exist are left out. Nothing here is selected.
    pub fn prepare(&self, candidates: Vec<Candidate>, user_protected: &[String]) -> Prepared {
        let ctx = Ctx::new(user_protected);
        let mut built: Vec<ReviewItem> = Vec::new();
        let mut next_group = 0u32;
        let text = |p: std::path::PathBuf| p.to_string_lossy().into_owned();
        for cand in candidates {
            match cand {
                Candidate::Duplicates { copies } => {
                    let g = next_group;
                    next_group += 1;
                    for p in copies {
                        let s = ReviewItem::seed(text(p), Why::Duplicate, false, Some(g), None, vec![]);
                        self.add(&mut built, s, &ctx);
                    }
                }
                Candidate::Folder { path, why, level, reasons } => {
                    self.add(&mut built, ReviewItem::seed(text(path), why, true, None, level, reasons), &ctx);
                }
                Candidate::Shortcut { path, level, reasons } => {
                    let s = ReviewItem::seed(text(path), Why::Uninstall, false, None, level, reasons);
                    self.add(&mut built, s, &ctx);
                }
                Candidate::Picked { path } => {
                    let s = ReviewItem::seed(text(path), Why::Picked, false, None, None, vec![]);
                    self.add(&mut built, s, &ctx);
                }
                Candidate::StaleFile { path } => {
                    let s = ReviewItem::seed(text(path), Why::StaleData, false, None, None, vec![]);
                    self.add(&mut built, s, &ctx);
                }
                Candidate::Item { path, why, is_dir, level, reasons } => {
                    // Only Smart suggestions' kinds come this way.
                    let why = if matches!(why, Why::Clutter | Why::Forgotten) { why } else { Why::Forgotten };
                    self.add(&mut built, ReviewItem::seed(text(path), why, is_dir, None, level, reasons), &ctx);
                }
                Candidate::LinkedPc { path } => {
                    let mut item = ReviewItem::seed(path, Why::Duplicate, false, None, None, vec![]);
                    item.id = built.len() as u32;
                    item.lock = Some(Lock::LinkedPc);
                    built.push(item);
                }
            }
        }
        let token = new_token();
        let review: Review = built.iter().map(|i| (i.id, i.clone())).collect();
        let mut tokens = self.tokens.lock().unwrap();
        tokens.push_back((token.clone(), review));
        while tokens.len() > MAX_TOKENS {
            tokens.pop_front();
        }
        Prepared { token, items: built }
    }

    /// Reads the disk for one seeded candidate and judges it. A candidate that is gone is dropped.
    fn add(&self, built: &mut Vec<ReviewItem>, mut item: ReviewItem, ctx: &Ctx) {
        let path = Path::new(&item.path);
        let Some(stat) = self.facts.stat(path) else {
            return;
        };
        let (mut lock, needs_admin, _) = self.judge(path, item.why, &stat, ctx);
        // A folder candidate is a folder with a folder's purpose; a file candidate is a file.
        let right_kind = stat.is_dir == item.is_dir
            && (!item.is_dir || matches!(item.why, Why::Leftover | Why::Uninstall | Why::Clutter));
        if !right_kind {
            lock = lock.or(Some(Lock::UnsupportedPath));
        }
        item.file_id = self.facts.file_id(path);
        item.id = built.len() as u32;
        item.size = stat.size;
        item.modified_ms = stat.modified_ms;
        item.is_dir = stat.is_dir;
        item.files = stat.files;
        item.lock = lock;
        item.needs_admin = needs_admin;
        built.push(item);
    }

    /// Why this path can't be removed now (if it can't), whether removing it needs admin, and its
    /// drive. Used at `prepare` and again at `commit`. A path is judged under both spellings: as
    /// written and as it really is on disk (a junction into `C:\Windows` is Windows). A protected
    /// entry counts when it holds the path or sits inside it.
    fn judge(
        &self,
        path: &Path,
        why: Why,
        st: &Stat,
        ctx: &Ctx,
    ) -> (Option<Lock>, bool, String) {
        let c = canon(path);
        let c = c.as_str();
        // The path as written is what gets stat'ed and recycled, so a spelling `canon` would read
        // differently (a stream name, `.` or `..`) is refused before anything is judged.
        if has_odd_spelling(path) {
            return (Some(Lock::UnsupportedPath), false, c.chars().take(2).collect());
        }
        let real = real_location(path);
        let spell: Vec<&str> = std::iter::once(c).chain(real.as_deref()).collect();
        let mut lock = spell
            .iter()
            .find_map(|s| lock_for(&self.places, s, why, &ctx.prot));
        if lock.is_none() && real.is_none() {
            lock = Some(Lock::UnsupportedPath); // exists but can't be located: fail closed
        }
        // Deleted for good only when every spelling is inside an admin catalog folder: a junction
        // in `C:\Windows\Temp` must not carry a delete anywhere else.
        let in_admin = |s: &&str| self.places.in_admin_clutter(s);
        let admin_clutter = why == Why::Clutter && spell.iter().all(in_admin);
        if lock.is_none() && why == Why::Clutter && !admin_clutter && spell.iter().any(in_admin) {
            lock = Some(Lock::UnsupportedPath);
        }
        // Clutter is what an app keeps in its own folders: never your profile's folders or a whole
        // app's folder in AppData, whatever a catalog base (a wrong %TEMP%) resolved to.
        let user_folder = |s: &&str| self.places.is_profile_or_known_folder(s) || self.places.is_app_data_child(s);
        if lock.is_none() && why == Why::Clutter && spell.iter().any(user_folder) {
            lock = Some(Lock::AppData);
        }
        if lock.is_none() && st.is_dir && spell.iter().any(|s| self.places.is_or_contains_place(s))
        {
            lock = Some(Lock::SystemFolder);
        }
        if lock.is_none()
            && ctx
                .prot
                .iter()
                .any(|p| spell.iter().any(|s| is_inside(p, s)))
        {
            lock = Some(Lock::Protected);
        }
        if lock.is_none() {
            lock = candidate_lock(&self.places, c, why);
        }
        // What an uninstall left: a folder that is not the user's own, or a Start Menu shortcut.
        // Under both spellings, so a junction can't carry a shortcut out of the Start Menu.
        if lock.is_none() && why == Why::Uninstall {
            lock = spell.iter().find_map(|s| uninstall_lock(&self.places, s, st.is_dir));
        }
        // Folders shared with Windows and other apps (Roaming\Microsoft\Protect, Microsoft\Edge and the
        // like): nothing inside them is ever an uninstall's to offer, however it is asked for.
        if lock.is_none() && why == Why::Uninstall && st.is_dir && spell.iter().any(|s| in_shared_folder(&self.places, s)) {
            lock = Some(Lock::SharedFolder);
        }
        let pf = |s: &&str| self.places.in_program_files(s);
        // Program Files, and the all-users Start Menu in ProgramData, can't be changed without admin.
        let admin = why == Why::StaleData
            || (matches!(why, Why::Leftover | Why::Uninstall) && spell.iter().any(pf))
            || (why == Why::Uninstall && spell.iter().any(|s| self.places.in_program_data(s)))
            || admin_clutter;
        if lock.is_none() && st.unreadable {
            lock = Some(Lock::Unreadable);
        }
        if lock.is_none() && st.cloud {
            lock = Some(Lock::CloudPlaceholder);
        }
        if lock.is_none() && st.reparse {
            lock = Some(Lock::ReparsePoint);
        }
        let claimed = |p: &Path| self.claims.is_claimed(p).is_some();
        // A cache is its app's by design: what is in use stays because Windows refuses to move it.
        if lock.is_none()
            && why != Why::Clutter
            && st.is_dir
            && (claimed(path) || real.as_deref().is_some_and(|r| claimed(Path::new(r))))
        {
            lock = Some(Lock::Claimed);
        }
        let drive: String = real.as_deref().unwrap_or(c).chars().take(2).collect();
        // A delete for good never touches the Recycle Bin, so its checks don't apply.
        if lock.is_none() && !admin_clutter {
            let batch = ctx
                .planned
                .get(&drive)
                .copied()
                .unwrap_or(0)
                .saturating_add(st.size);
            lock = self.facts.recycle_block(path, st.longest_inner, batch);
        }
        (lock, admin, drive)
    }

    /// Forgets every outstanding review: their tokens stop working (the sheet reports it expired)
    /// and what they remembered about the disk is freed. Removes nothing.
    pub fn drop_reviews(&self) {
        self.tokens
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    /// Takes the token out of the store (single use) and returns its review.
    fn take(&self, token: &str) -> Option<Review> {
        let mut tokens = self.tokens.lock().unwrap();
        let pos = tokens.iter().position(|(t, _)| t == token)?;
        tokens.remove(pos).map(|(_, r)| r)
    }

    /// Rules 1, 3, 4, 5, 7: removes the chosen items of one review, or leaves each in place with
    /// a reason. The token is spent whatever happens. `user_protected` is read afresh.
    pub fn commit(
        &self,
        token: &str,
        ids: &[u32],
        user_protected: &[String],
    ) -> Result<CommitResult, String> {
        self.commit_as(token, ids, user_protected, None)
    }

    /// `commit`, with every history entry tagged as removed by auto-clean run `run`.
    pub fn commit_as(&self, token: &str, ids: &[u32], user_protected: &[String], run: Option<&str>) -> Result<CommitResult, String> {
        let _serial = self.serial.lock().unwrap_or_else(|e| e.into_inner());
        let review = self
            .take(token)
            .ok_or("This review is no longer valid. Review the items again.")?;
        let sel: BTreeSet<u32> = ids.iter().copied().collect();
        if sel.iter().any(|id| !review.contains_key(id)) {
            return Err("Some of these items were not part of the review.".into());
        }
        let Run { mut out, mut moved_bytes, mut stopped, admin, moved_at } = self.run(&review, &sel, user_protected);

        // What this process moved is written down before the admin prompt: a Quit while that is
        // open still keeps it. The admin items are written when the answer comes back.
        let mut errors: Vec<String> = Vec::new();
        let mut notes: Vec<String> = Vec::new();
        let mut recorded: Vec<Recorded> = Vec::new();
        let written = out.len();
        let mut keep = |(error, note, moved): (Option<String>, Option<String>, Vec<Recorded>)| {
            errors.extend(error);
            notes.extend(note);
            recorded.extend(moved);
        };
        keep(self.record(&review, &out, &moved_at, false, run));
        if let Some(e) = self.elevator.as_ref().filter(|_| !admin.is_empty()) {
            run_admin(
                e.as_ref(),
                &admin,
                &mut out,
                &mut moved_bytes,
                &mut stopped,
            );
        }
        keep(self.record(&review, &out[written..], &HashMap::new(), true, run));
        errors.dedup();
        notes.dedup();
        let history_error = (!errors.is_empty()).then(|| errors.join(" "));
        let history_note = (!notes.is_empty()).then(|| notes.join(" "));
        Ok(CommitResult {
            items: out,
            moved_bytes,
            stopped_early: stopped,
            recorded,
            history_error,
            history_note,
        })
    }

    /// The elevated process's commit: the items the window reviewed, as the window recorded them
    /// (`file_id` included), are checked against the disk and recycled by the same code as an
    /// ordinary commit. Nothing here trusts the records beyond what the disk then confirms. The
    /// caller refuses repeated ids before this.
    pub fn remove_approved(&self, items: Vec<ReviewItem>, user_protected: &[String]) -> CommitResult {
        let _serial = self.serial.lock().unwrap_or_else(|e| e.into_inner());
        let review: Review = items.into_iter().map(|i| (i.id, i)).collect();
        let sel: BTreeSet<u32> = review.keys().copied().collect();
        let run = self.run(&review, &sel, user_protected);
        CommitResult { items: run.out, moved_bytes: run.moved_bytes, stopped_early: run.stopped, recorded: Vec::new(), history_error: None, history_note: None }
    }

    /// Goes through the chosen items in id order, each through `execute`. Items inside a chosen
    /// folder, and everything after an unconfirmed removal, stay.
    fn run(&self, review: &Review, sel: &BTreeSet<u32>, user_protected: &[String]) -> Run {
        let spell: HashMap<u32, Vec<String>> = sel.iter().map(|id| (*id, spellings(Path::new(&review[id].path)))).collect();
        let dirs: Vec<u32> = sel.iter().copied().filter(|i| review[i].is_dir).collect();
        let inner: HashSet<u32> = sel
            .iter()
            .copied()
            .filter(|x| dirs.iter().any(|d| d != x && inside_any(&spell[x], &spell[d])))
            .collect();
        let plan = Plan { review, sel, spell: &spell };
        let mut ctx = Ctx::new(user_protected);
        let mut stayed: HashSet<u32> = HashSet::new();
        let mut run = Run { out: Vec::new(), moved_bytes: 0, stopped: None, admin: Vec::new(), moved_at: HashMap::new() };
        for &id in sel {
            let rec = &review[&id];
            let mk = |outcome| ItemOutcome { id, path: rec.path.clone(), size: rec.size, outcome };
            let left = |reason: &str| Outcome::Left { reason: reason.into() };
            let outcome = if run.stopped.is_some() {
                left(STOPPED)
            } else if inner.contains(&id) {
                left(NESTED)
            } else {
                match self.execute(&plan, &stayed, id, &ctx) {
                    Exec::Left(reason) => left(&reason),
                    Exec::Admin(drive) => {
                        ctx.plan(&drive, rec.size);
                        // The sheet's words (level, reasons) don't go to the admin step.
                        run.admin.push(ReviewItem { level: None, reasons: vec![], group: None, ..rec.clone() });
                        continue;
                    }
                    Exec::Moved(bin_path) => {
                        run.moved_at.insert(id, history::now_ms());
                        run.moved_bytes = run.moved_bytes.saturating_add(rec.size);
                        Outcome::Moved { bin_path }
                    }
                    Exec::Deleted => {
                        run.moved_at.insert(id, history::now_ms());
                        run.moved_bytes = run.moved_bytes.saturating_add(rec.size);
                        Outcome::Deleted
                    }
                    Exec::Stop(why) => {
                        run.stopped = Some(format!("{} could not be confirmed in the Recycle Bin ({why}). The rest was left untouched.", rec.path));
                        run.out.insert(0, mk(left(DESTROYED)));
                        continue;
                    }
                }
            };
            if matches!(outcome, Outcome::Left { .. }) {
                stayed.insert(id);
            }
            run.out.push(mk(outcome));
        }
        run
    }

    /// The one place an item is checked against its approved record and recycled, for the
    /// window's commit and the elevated process alike: its parents held (in the elevated process),
    /// the fresh rules and the same-file check (`check`), the last look, then the move to the
    /// Recycle Bin, one path straight after its own last look.
    fn execute(&self, plan: &Plan, stayed: &HashSet<u32>, id: u32, ctx: &Ctx) -> Exec {
        let rec = &plan.review[&id];
        // Held from the last look until the item is moved (the elevated process holds the folders
        // above it, so none can be swapped for a link in between).
        let _hold = match self.guard.hold(Path::new(&rec.path)) {
            Ok(h) => h,
            Err(why) => return Exec::Left(why),
        };
        let c = match self.check(plan, stayed, id, ctx) {
            Ok(c) => c,
            Err(reason) => return Exec::Left(reason),
        };
        // The last look before removal, so the byte comparison above can't have gone stale.
        if !self.unchanged(rec) || c.twin.is_some_and(|t| !self.unchanged(t)) {
            return Exec::Left(CHANGED.into());
        }
        if c.admin && self.elevator.is_some() {
            return Exec::Admin(c.drive);
        }
        if c.admin && !self.elevated {
            return Exec::Left(NEEDS_ADMIN.into());
        }
        match self.recycle_step(rec) {
            Step::Moved(bin_path) => Exec::Moved(bin_path),
            Step::Deleted => Exec::Deleted,
            Step::Kept(why) => Exec::Left(why),
            Step::Stayed(why) => Exec::Left(format!("Windows could not move it to the Recycle Bin ({why}), so it was left in place.")),
            Step::Stop(why) => Exec::Stop(why),
        }
    }

    /// Writes one history entry per item, moved or left. Each carries the time it moved (items
    /// with no time here, left ones and the admin step's, get now). A failure here never undoes a
    /// removal: it comes back as an error text for the result to show. A damaged file that was set
    /// aside is not an error (everything was recorded): it comes back as a note. Returns
    /// `(error, note, moved entries that were written)`.
    fn record(&self, review: &Review, items: &[ItemOutcome], moved_at: &HashMap<u32, i64>, by_admin: bool, run: Option<&str>) -> (Option<String>, Option<String>, Vec<Recorded>) {
        let Some(history) = self.history.as_ref() else {
            return (None, None, Vec::new());
        };
        if items.is_empty() {
            return (None, None, Vec::new());
        }
        let now = history::now_ms();
        let entries: Vec<history::Entry> = items
            .iter()
            .map(|i| {
                let (bin_path, left_reason) = match &i.outcome {
                    Outcome::Moved { bin_path } => (Some(bin_path.clone()), None),
                    Outcome::Deleted => (None, None),
                    Outcome::Left { reason } => (None, Some(reason.clone())),
                };
                history::Entry {
                    id: history::new_id(),
                    time_ms: moved_at.get(&i.id).copied().unwrap_or(now),
                    original_path: i.path.clone(),
                    size: i.size,
                    why: review.get(&i.id).map_or(Why::Leftover, |r| r.why),
                    needs_admin: by_admin && bin_path.is_some(),
                    bin_path,
                    left_reason,
                    put_back_ms: None,
                    deleted: i.outcome == Outcome::Deleted,
                    run: run.map(String::from),
                }
            })
            .collect();
        match history.append(&entries) {
            Ok(note) => {
                let moved = entries
                    .iter()
                    .filter(|e| e.bin_path.is_some())
                    .map(|e| Recorded { id: e.id.clone(), path: e.original_path.clone(), needs_admin: e.needs_admin })
                    .collect();
                (None, note, moved)
            }
            Err(e) if entries.iter().any(|e| e.bin_path.is_some()) => (
                Some(format!(
                    "Moved to the Recycle Bin, but they weren't recorded. {e} Put them back from the Recycle Bin if needed."
                )),
                None,
                Vec::new(),
            ),
            Err(e) => (Some(format!("Nothing was recorded in Recently removed. {e}")), None, Vec::new()),
        }
    }

    /// Recycles one item. If Windows reports failure, the item counts as still there only when it
    /// is verifiably whole: a file that exists, a folder whose stat equals what review recorded.
    /// Anything else may have been destroyed, and the caller stops everything.
    fn recycle_step(&self, rec: &ReviewItem) -> Step {
        let path = Path::new(&rec.path);
        // Windows-level clutter is deleted for good (agreed with the user): Windows owns it and
        // makes it again. Decided by where it is, never by anything the caller says.
        if rec.why == Why::Clutter && spellings(path).iter().any(|s| self.places.in_admin_clutter(s)) {
            if !spellings(path).iter().all(|s| self.places.in_admin_clutter(s)) {
                return Step::Kept("It leads outside the Windows folder it was listed in, so it was left in place.".into());
            }
            return match crate::recycle::delete_for_good(path) {
                Ok(()) => Step::Deleted,
                Err(why) => Step::Kept(format!("{why}.")),
            };
        }
        let failure = match self.recycler.recycle(path) {
            Ok(bin_path) => return Step::Moved(bin_path),
            Err(e) => e,
        };
        let whole = if rec.is_dir {
            self.facts.stat(path).is_some_and(|s| rec.matches(&s))
        } else {
            std::fs::symlink_metadata(path).is_ok()
        };
        if whole {
            Step::Stayed(failure)
        } else {
            Step::Stop(failure)
        }
    }

    /// Rule 5 and the rules before it, for one item, reading the disk again.
    fn check<'a>(
        &self,
        plan: &Plan<'a>,
        stayed: &HashSet<u32>,
        id: u32,
        ctx: &Ctx,
    ) -> Result<Checked<'a>, String> {
        let rec: &'a ReviewItem = &plan.review[&id];
        if let Some(l) = rec.lock {
            return Err(lock_reason(l).into());
        }
        let path = Path::new(&rec.path);
        let now = self.facts.stat(path).ok_or(GONE)?;
        if !rec.matches(&now) || !self.same_id(rec) {
            return Err(CHANGED.into());
        }
        let (lock, admin, drive) = self.judge(path, rec.why, &now, ctx);
        if let Some(l) = lock {
            return Err(lock_reason(l).into());
        }
        let twin = match rec.group {
            Some(g) => Some(self.survivor(plan, stayed, id, g)?),
            None => None,
        };
        Ok(Checked { admin, twin, drive })
    }

    fn same_id(&self, r: &ReviewItem) -> bool {
        r.file_id.is_some() && self.facts.file_id(Path::new(&r.path)) == r.file_id
    }

    /// Still what review saw: same stat, same file on disk (not swapped for a look-alike).
    fn unchanged(&self, r: &ReviewItem) -> bool {
        self.facts.stat(Path::new(&r.path)).is_some_and(|s| r.matches(&s)) && self.same_id(r)
    }

    /// Rule 4: another copy of the group must stay, unchanged since review, a different file on
    /// disk (not a hard link), byte for byte the same, and not in the Recycle Bin, not in a
    /// selected folder that is about to go. Locked copies count. Returns that copy.
    fn survivor<'a>(
        &self,
        plan: &Plan<'a>,
        stayed: &HashSet<u32>,
        id: u32,
        group: u32,
    ) -> Result<&'a ReviewItem, String> {
        let rec = &plan.review[&id];
        let going: Vec<&String> = plan
            .sel
            .iter()
            .filter(|d| !stayed.contains(*d) && plan.review[*d].is_dir)
            .flat_map(|d| &plan.spell[d])
            .collect();
        let mut candidates = 0;
        for (oid, o) in plan
            .review
            .iter()
            .filter(|(k, o)| **k != id && o.group == Some(group))
        {
            // Selected copies don't count, unless they were tried first and stayed.
            if plan.sel.contains(oid) && !stayed.contains(oid) {
                continue;
            }
            let os = spellings(Path::new(&o.path));
            if os
                .iter()
                .any(|s| in_system_store(s) || going.iter().any(|d| is_inside(s, d)))
            {
                continue;
            }
            candidates += 1;
            if self.unchanged(o)
                && o.file_id != rec.file_id
                && self.facts.same_bytes(Path::new(&rec.path), Path::new(&o.path)) == Ok(true)
            {
                return Ok(o);
            }
        }
        Err(if candidates == 0 { LAST_COPY } else { NO_TWIN }.into())
    }
}

mod support;
#[cfg(test)]
mod tests;

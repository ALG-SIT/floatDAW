//! Acknowledged, idempotent transport toggle.
//!
//! Every physical Space press (main window, detached editor webview, native editor window) carries a
//! stable request id. The ledger runs the "read playing, then play/stop" decision inside ONE critical
//! section, so two rapid presses are `play` then `stop` regardless of how late any acknowledgement
//! reaches a UI. A request that already committed returns its recorded result again instead of
//! toggling twice (lost-acknowledgement retries); a request that failed before commit records
//! nothing, so retrying it with the same id performs the toggle exactly once. Memory is bounded.

use std::collections::{HashMap, VecDeque};

/// Committed results remembered per client for idempotent retries of the most recent requests.
pub(crate) const REPLAY_PER_CLIENT: usize = 16;
/// Live (registered, not yet released) clients per project session. Closed clients are retired and their
/// slot is reused; a full ledger refuses NEW registrations observably instead of evicting a live client.
pub(crate) const ACTIVE_CLIENTS: usize = 64;
/// Longest accepted request id.
pub(crate) const MAX_REQUEST_ID_LEN: usize = 64;
/// Longest accepted registration source. Every real source fits: `plugin-editor-<UUID>` window labels are
/// 50 bytes, `native:<16 hex>` instance sources 23. Automation clients name their own source, so the bound
/// stays explicit instead of growing with whatever a client sends.
pub(crate) const MAX_SOURCE_LEN: usize = 128;

/// Upper bound per supervision tick. The host takes at most this many from the shared counter and
/// leaves the rest there, so a backlog is drained over later ticks without losing a press.
const MAX_FORWARDED_TOGGLES_PER_TICK: u32 = 8;
/// Pressed-but-unacknowledged requests held per editor instance. Presses beyond this stay in the shared
/// counter (the source of truth) until there is room; an unacknowledged press is never dropped.
const MAX_PENDING_NATIVE_TOGGLES: u32 = 64;

/// Per-editor-instance press queue, owned by the project session's facade.
///
/// Every press keeps a stable `<client>:<sequence>` id until the backend acknowledges it, so a retry after
/// an ambiguous failure cannot toggle twice. The queue lives with the facade (project session), not in a
/// process-global: a project switch drops it, and opening another editor never touches this one.
#[derive(Debug)]
pub(crate) struct NativeToggleQueue {
    client: String,
    next_sequence: u64,
    pending: std::collections::VecDeque<String>,
}

impl NativeToggleQueue {
    pub(crate) fn new(client: String) -> Self {
        Self {
            client,
            next_sequence: 1,
            pending: std::collections::VecDeque::new(),
        }
    }

    /// The registration ticket this queue's request ids are issued under.
    pub(crate) fn client(&self) -> &str {
        &self.client
    }

    /// Editor closed: bounded delivery attempts of what is already queued; the rest is cancelled.
    pub(crate) fn finish(&mut self, sink: &dyn Fn(&str) -> bool) {
        for _ in 0..3 {
            self.tick(|_| 0, sink);
            if self.pending.is_empty() {
                break;
            }
        }
        self.pending.clear();
    }

    /// One supervision tick. `take(n)` removes at most `n` presses from the shared counter; it is only
    /// asked for as many as the queue can hold, so a full queue leaves the backlog in the counter.
    pub(crate) fn tick(&mut self, take: impl FnOnce(u32) -> u32, sink: &dyn Fn(&str) -> bool) {
        let free = MAX_PENDING_NATIVE_TOGGLES.saturating_sub(self.pending.len() as u32);
        let want = free.min(MAX_FORWARDED_TOGGLES_PER_TICK);
        let taken = if want == 0 { 0 } else { take(want).min(want) };
        for _ in 0..taken {
            self.pending
                .push_back(format!("{}:{}", self.client, self.next_sequence));
            self.next_sequence += 1;
        }
        while let Some(id) = self.pending.front() {
            if !sink(id) {
                break; // keep it (same id) and retry on the next tick
            }
            self.pending.pop_front();
        }
    }
}

/// Why a request was not executed.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum LedgerError<E> {
    /// The id is not `<ticket>:<sequence>` with `[A-Za-z0-9_.:-]` characters and a numeric sequence.
    InvalidId,
    /// The ticket is unknown: never issued by this project session (stale project / forged), or retired.
    /// Request ids never admit a client by themselves.
    UnknownClient,
    /// The ticket belongs to another source window / native instance.
    WrongSource,
    /// The sequence is not newer than the high-watermark and is no longer replayable.
    Stale,
    /// All live-client slots are taken; release one and register again.
    Full,
    /// The ledger is sealed (project handoff / shutdown): every ticket is retired and nothing may register or run.
    Closed,
    /// The toggle itself failed; nothing was committed.
    Toggle(E),
}

#[derive(Debug)]
struct ClientLedger<T> {
    /// The source (window label / native instance) the ticket was issued to.
    owner: String,
    /// The concrete window generation that owns the ticket (0 for the main window and non-window sources).
    /// A newer window re-using the same label has another generation, so it is never confused with this one.
    window: u64,
    /// Highest sequence that committed for this client.
    high: u64,
    recent: VecDeque<(u64, T)>,
}

/// Registration tickets + per-client monotonic high-watermark with a bounded replay window.
///
/// `register` issues a ticket `t<epoch>x<generation>` bound to one source. The generation only increases and
/// the epoch is unique per ledger (= per project session), so a retired ticket, a ticket from another
/// project, or an invented one is `UnknownClient` forever; a request id can never admit a client.
/// `release` retires a ticket and frees its slot. Memory is bounded by `ACTIVE_CLIENTS * REPLAY_PER_CLIENT`.
#[derive(Debug)]
pub(crate) struct ToggleLedger<T> {
    epoch: u64,
    next_generation: u64,
    clients: HashMap<String, ClientLedger<T>>,
    /// Set by `seal`: all tickets are gone and registrations/requests are refused until `reopen`.
    sealed: bool,
}

impl<T> Default for ToggleLedger<T> {
    fn default() -> Self {
        Self {
            epoch: fresh_epoch(),
            next_generation: 1,
            clients: HashMap::new(),
            sealed: false,
        }
    }
}

/// A process-unique, non-repeating epoch (clock nanoseconds mixed with a counter).
fn fresh_epoch() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64);
    (nanos ^ (COUNTER.fetch_add(1, Ordering::Relaxed) << 48)) & 0x00ff_ffff_ffff_ffff
}

fn split_id(id: &str) -> Option<(&str, u64)> {
    let valid = !id.is_empty()
        && id.len() <= MAX_REQUEST_ID_LEN
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-'));
    if !valid {
        return None;
    }
    let (client, sequence) = id.rsplit_once(':')?;
    if client.is_empty() {
        return None;
    }
    Some((client, sequence.parse().ok()?))
}

impl<T: Clone> ToggleLedger<T> {
    #[cfg(test)]
    pub(crate) fn with_epoch(epoch: u64) -> Self {
        Self {
            epoch,
            next_generation: 1,
            clients: HashMap::new(),
            sealed: false,
        }
    }

    #[cfg(test)]
    /// Issues a ticket bound to `source` (not tied to a concrete window generation).
    pub(crate) fn register(&mut self, source: &str) -> Result<String, LedgerError<()>> {
        self.register_in_window(source, 0)
    }

    /// Issues a ticket bound to `source` and to the concrete window `window` generation that owns it.
    pub(crate) fn register_in_window(
        &mut self,
        source: &str,
        window: u64,
    ) -> Result<String, LedgerError<()>> {
        if self.sealed {
            return Err(LedgerError::Closed);
        }
        if source.is_empty() || source.len() > MAX_SOURCE_LEN {
            return Err(LedgerError::WrongSource);
        }
        if source == "main" {
            // The main window is a single page: a re-registration (page reload / project reopen in the same
            // window) retires the earlier main tickets. Retired identities never come back.
            self.clients.retain(|_, entry| entry.owner != "main");
        }
        if self.clients.len() >= ACTIVE_CLIENTS {
            return Err(LedgerError::Full);
        }
        let ticket = format!("t{:x}x{:x}", self.epoch, self.next_generation);
        self.next_generation += 1;
        self.clients.insert(
            ticket.clone(),
            ClientLedger {
                owner: source.to_owned(),
                window,
                high: 0,
                recent: VecDeque::new(),
            },
        );
        Ok(ticket)
    }

    #[cfg(test)]
    /// Retires `ticket` (only by its owner) and frees the slot. Unknown tickets are an error, not a no-op.
    pub(crate) fn release(&mut self, source: &str, ticket: &str) -> Result<(), LedgerError<()>> {
        self.release_in_window(source, 0, ticket)
    }

    /// `release` for a request coming from the concrete window `window` generation.
    pub(crate) fn release_in_window(
        &mut self,
        source: &str,
        window: u64,
        ticket: &str,
    ) -> Result<(), LedgerError<()>> {
        match self.clients.get(ticket) {
            None => Err(LedgerError::UnknownClient),
            Some(entry) if entry.owner != source || entry.window != window => {
                Err(LedgerError::WrongSource)
            }
            Some(_) => {
                self.clients.remove(ticket);
                Ok(())
            }
        }
    }

    /// Retires every ticket owned by the concrete window `window` generation of `source` and nothing else:
    /// other windows and a newer window re-using the same label keep their tickets. Returns the retired count.
    pub(crate) fn retire_window(&mut self, source: &str, window: u64) -> usize {
        let before = self.clients.len();
        self.clients
            .retain(|_, entry| !(entry.owner == source && entry.window == window));
        before - self.clients.len()
    }

    /// Retires every ticket and refuses registrations and requests until `reopen`.
    pub(crate) fn seal(&mut self) {
        self.sealed = true;
        self.clients.clear();
    }

    /// Admits registrations again after an aborted handoff. Retired tickets never come back.
    pub(crate) fn reopen(&mut self) {
        self.sealed = false;
    }

    #[cfg(test)]
    /// Runs `toggle` once per new `id` of a registered ticket owned by `source`; replays or rejects anything
    /// at or below the client's watermark.
    pub(crate) fn apply<E>(
        &mut self,
        source: &str,
        id: &str,
        toggle: impl FnOnce() -> Result<T, E>,
    ) -> Result<T, LedgerError<E>> {
        self.apply_in_window(source, 0, id, toggle)
    }

    /// `apply` for a request coming from the concrete window `window` generation: a ticket owned by an
    /// older generation of the same label is refused before it can touch playback.
    pub(crate) fn apply_in_window<E>(
        &mut self,
        source: &str,
        window: u64,
        id: &str,
        toggle: impl FnOnce() -> Result<T, E>,
    ) -> Result<T, LedgerError<E>> {
        if self.sealed {
            return Err(LedgerError::Closed);
        }
        let (client, sequence) = split_id(id).ok_or(LedgerError::InvalidId)?;
        let entry = self
            .clients
            .get_mut(client)
            .ok_or(LedgerError::UnknownClient)?;
        if entry.owner != source || entry.window != window {
            return Err(LedgerError::WrongSource);
        }
        if sequence <= entry.high {
            return entry
                .recent
                .iter()
                .find(|(known, _)| *known == sequence)
                .map(|(_, result)| result.clone())
                .ok_or(LedgerError::Stale);
        }
        let result = toggle().map_err(LedgerError::Toggle)?;
        entry.high = sequence;
        if entry.recent.len() == REPLAY_PER_CLIENT {
            entry.recent.pop_front();
        }
        entry.recent.push_back((sequence, result.clone()));
        Ok(result)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn live(&self) -> usize {
        self.clients.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    const MAIN: &str = "main";

    fn flip(playing: &Cell<bool>) -> Result<bool, &'static str> {
        playing.set(!playing.get());
        Ok(playing.get())
    }

    #[test]
    fn two_fast_presses_are_play_then_stop() {
        let playing = Cell::new(false);
        let mut ledger = ToggleLedger::default();
        let t = ledger.register(MAIN).unwrap();
        assert_eq!(
            ledger.apply(MAIN, &format!("{t}:1"), || flip(&playing)),
            Ok(true)
        );
        assert_eq!(
            ledger.apply(MAIN, &format!("{t}:2"), || flip(&playing)),
            Ok(false)
        );
    }

    #[test]
    fn failure_before_commit_records_nothing_and_retry_toggles_once() {
        let playing = Cell::new(false);
        let mut ledger = ToggleLedger::default();
        let t = ledger.register(MAIN).unwrap();
        let id = format!("{t}:1");
        assert_eq!(
            ledger.apply(MAIN, &id, || Err::<bool, _>("busy")),
            Err(LedgerError::Toggle("busy"))
        );
        assert!(!playing.get());
        assert_eq!(ledger.apply(MAIN, &id, || flip(&playing)), Ok(true));
        assert!(playing.get());
    }

    #[test]
    fn ambiguous_ack_retry_replays_even_while_other_clients_churn() {
        let playing = Cell::new(false);
        let mut ledger = ToggleLedger::default();
        let held = ledger.register("editor-a").unwrap();
        let id = format!("{held}:1");
        assert_eq!(ledger.apply("editor-a", &id, || flip(&playing)), Ok(true)); // ACK lost
        for _ in 0..300 {
            let other = ledger.register("editor-b").unwrap();
            ledger
                .apply::<&str>("editor-b", &format!("{other}:1"), || flip(&playing))
                .unwrap();
            ledger.release("editor-b", &other).unwrap();
        }
        let after_churn = playing.get();
        assert_eq!(
            ledger.apply("editor-a", &id, || flip(&playing)),
            Ok(true),
            "replayed, not re-run"
        );
        assert_eq!(playing.get(), after_churn);
    }

    #[test]
    fn a_hundred_sequential_editor_open_press_close_cycles_all_succeed_with_bounded_state() {
        let mut ledger = ToggleLedger::default();
        for n in 0..100_u32 {
            let t = ledger.register("editor").unwrap();
            assert_eq!(
                ledger.apply::<()>("editor", &format!("{t}:1"), || Ok(n)),
                Ok(n),
                "cycle {n}"
            );
            ledger.release("editor", &t).unwrap();
            assert_eq!(ledger.live(), 0, "closed clients leave no state behind");
        }
    }

    #[test]
    fn a_retired_ticket_is_rejected_even_after_its_slot_is_reused() {
        let toggles = Cell::new(0_u32);
        let run = || {
            toggles.set(toggles.get() + 1);
            Ok::<u32, ()>(1)
        };
        let mut ledger = ToggleLedger::default();
        let old = ledger.register("editor").unwrap();
        ledger.apply("editor", &format!("{old}:1"), run).unwrap();
        ledger.release("editor", &old).unwrap();
        let fresh = ledger.register("editor").unwrap(); // reuses the freed slot with a NEW generation
        assert_ne!(old, fresh);
        let before = toggles.get();
        assert_eq!(
            ledger.apply("editor", &format!("{old}:1"), run),
            Err(LedgerError::UnknownClient)
        );
        assert_eq!(
            ledger.apply("editor", &format!("{old}:2"), run),
            Err(LedgerError::UnknownClient)
        );
        assert_eq!(toggles.get(), before, "retired identity executed nothing");
        assert_eq!(
            ledger.release("editor", &old),
            Err(LedgerError::UnknownClient),
            "double release is observable"
        );
        assert_eq!(ledger.apply("editor", &format!("{fresh}:1"), run), Ok(1));
    }

    #[test]
    fn simultaneous_clients_beyond_the_cap_are_refused_observably_then_a_freed_slot_succeeds() {
        let mut ledger = ToggleLedger::<u8>::default();
        let tickets: Vec<String> = (0..ACTIVE_CLIENTS)
            .map(|_| ledger.register("editor").unwrap())
            .collect();
        assert_eq!(ledger.register("editor"), Err(LedgerError::Full));
        ledger.release("editor", &tickets[10]).unwrap();
        assert!(ledger.register("editor").is_ok());
        assert_eq!(ledger.register("editor"), Err(LedgerError::Full));
        // live clients keep working while the ledger is full
        assert_eq!(
            ledger.apply::<()>("editor", &format!("{}:1", tickets[0]), || Ok(1)),
            Ok(1)
        );
    }

    #[test]
    fn unknown_forged_malformed_foreign_epoch_and_wrong_source_are_rejected_and_never_auto_admitted()
     {
        let run = || Ok::<u8, ()>(1);
        let mut ledger = ToggleLedger::with_epoch(0xabc);
        let t = ledger.register("editor-1").unwrap();
        assert_eq!(
            ledger.apply("editor-1", "web:s:1", run),
            Err(LedgerError::UnknownClient),
            "an id never admits a client"
        );
        assert_eq!(ledger.live(), 1);
        let other_project = ToggleLedger::<u8>::with_epoch(0xdef)
            .register("editor-1")
            .unwrap();
        assert_eq!(
            ledger.apply("editor-1", &format!("{other_project}:1"), run),
            Err(LedgerError::UnknownClient)
        );
        assert_eq!(
            ledger.apply("editor-2", &format!("{t}:1"), run),
            Err(LedgerError::WrongSource),
            "ticket is bound to its source"
        );
        assert_eq!(
            ledger.release("editor-2", &t),
            Err(LedgerError::WrongSource)
        );
        for bad in [
            "",
            "nosequence",
            &format!("{t}:"),
            &format!("{t}:abc"),
            ":1",
            "has space:1",
            &format!("{}:1", "x".repeat(MAX_REQUEST_ID_LEN)),
        ] {
            assert_eq!(
                ledger.apply("editor-1", bad, run),
                Err(LedgerError::InvalidId),
                "{bad}"
            );
        }
        assert_eq!(ledger.register(""), Err(LedgerError::WrongSource));
    }

    #[test]
    fn real_window_labels_register_and_oversized_sources_are_refused() {
        let mut ledger = ToggleLedger::<u8>::default();
        let label = format!("plugin-editor-{}", uuid::Uuid::new_v4());
        assert_eq!(label.len(), 50);
        assert!(ledger.register_in_window(&label, 1).is_ok());
        assert!(ledger.register("native:0123456789abcdef").is_ok());
        assert!(ledger.register(&"s".repeat(MAX_SOURCE_LEN)).is_ok());
        assert_eq!(
            ledger.register(&"s".repeat(MAX_SOURCE_LEN + 1)),
            Err(LedgerError::WrongSource)
        );
        assert_eq!(ledger.register(""), Err(LedgerError::WrongSource));
    }

    #[test]
    fn an_old_sequence_below_the_watermark_is_stale_after_many_newer_requests() {
        let playing = Cell::new(false);
        let mut ledger = ToggleLedger::default();
        let t = ledger.register(MAIN).unwrap();
        for n in 1..=200 {
            ledger
                .apply::<&str>(MAIN, &format!("{t}:{n}"), || flip(&playing))
                .unwrap();
        }
        let before = playing.get();
        assert_eq!(
            ledger.apply(MAIN, &format!("{t}:1"), || flip(&playing)),
            Err(LedgerError::Stale)
        );
        assert_eq!(
            ledger.apply(MAIN, &format!("{t}:200"), || flip(&playing)),
            Ok(before),
            "latest is replayed"
        );
        assert_eq!(playing.get(), before);
    }

    #[test]
    fn a_new_project_session_is_a_fresh_ledger_that_rejects_the_old_projects_tickets() {
        let mut old = ToggleLedger::<u8>::default();
        let old_ticket = old.register("main").unwrap();
        old.apply::<()>("main", &format!("{old_ticket}:1"), || Ok(1))
            .unwrap();
        let mut new = ToggleLedger::<u8>::default(); // project switch builds a new facade, hence a new epoch
        assert_eq!(
            new.apply::<()>("main", &format!("{old_ticket}:2"), || Ok(2)),
            Err(LedgerError::UnknownClient)
        );
        assert_eq!(new.live(), 0);
    }

    #[test]
    fn main_window_re_registration_retires_its_earlier_tickets_so_reloads_do_not_leak_slots() {
        let mut ledger = ToggleLedger::<u8>::default();
        let first = ledger.register("main").unwrap();
        for _ in 0..200 {
            ledger.register("main").unwrap(); // page reloads
        }
        assert_eq!(ledger.live(), 1);
        assert_eq!(
            ledger.apply::<()>("main", &format!("{first}:1"), || Ok(1)),
            Err(LedgerError::UnknownClient)
        );
        let editor = ledger.register("editor-1").unwrap();
        ledger.register("main").unwrap();
        assert!(
            ledger
                .apply::<()>("editor-1", &format!("{editor}:1"), || Ok(2))
                .is_ok(),
            "editors are unaffected"
        );
    }

    #[test]
    fn retiring_a_window_generation_touches_only_that_generations_tickets() {
        let mut ledger = ToggleLedger::<u8>::default();
        let old = ledger.register_in_window("plugin-editor-x", 1).unwrap();
        let newer = ledger.register_in_window("plugin-editor-x", 2).unwrap();
        let other = ledger.register_in_window("plugin-editor-y", 1).unwrap();
        assert_eq!(ledger.retire_window("plugin-editor-x", 1), 1);
        assert_eq!(
            ledger.retire_window("plugin-editor-x", 1),
            0,
            "late duplicate Destroyed"
        );
        assert_eq!(ledger.live(), 2);
        assert_eq!(
            ledger.apply_in_window::<()>("plugin-editor-x", 1, &format!("{old}:1"), || Ok(1)),
            Err(LedgerError::UnknownClient)
        );
        assert_eq!(
            ledger.apply_in_window::<()>("plugin-editor-x", 1, &format!("{newer}:1"), || Ok(1)),
            Err(LedgerError::WrongSource),
            "an old generation cannot drive the newer window's ticket"
        );
        assert_eq!(
            ledger.apply_in_window::<()>("plugin-editor-x", 2, &format!("{newer}:1"), || Ok(2)),
            Ok(2)
        );
        assert_eq!(
            ledger.apply_in_window::<()>("plugin-editor-y", 1, &format!("{other}:1"), || Ok(3)),
            Ok(3)
        );
    }

    #[test]
    fn seal_retires_everything_and_reopen_never_resurrects_tickets() {
        let mut ledger = ToggleLedger::<u8>::default();
        let ticket = ledger.register("main").unwrap();
        ledger.seal();
        assert_eq!(ledger.live(), 0);
        assert_eq!(ledger.register("main"), Err(LedgerError::Closed));
        assert_eq!(
            ledger.apply::<()>("main", &format!("{ticket}:1"), || Ok(1)),
            Err(LedgerError::Closed)
        );
        ledger.reopen();
        assert_eq!(
            ledger.apply::<()>("main", &format!("{ticket}:1"), || Ok(1)),
            Err(LedgerError::UnknownClient)
        );
        assert!(ledger.register("main").is_ok());
    }
}

#[cfg(test)]
mod native_toggle_tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::collections::HashSet;

    fn ok(_: &str) -> bool {
        true
    }

    /// A model of the shared counter plus the bounded `take` the editor offers.
    struct Shared(Cell<u32>);
    impl Shared {
        fn take(&self, max: u32) -> u32 {
            let n = self.0.get().min(max);
            self.0.set(self.0.get() - n);
            n
        }
    }

    #[test]
    fn seventeen_presses_drain_8_8_1_0_with_distinct_stable_ids() {
        let shared = Shared(Cell::new(17));
        let mut queue = NativeToggleQueue::new("native:1:a".into());
        let delivered = RefCell::new(Vec::new());
        let mut per_tick = Vec::new();
        for _ in 0..4 {
            let before = delivered.borrow().len();
            queue.tick(|m| shared.take(m), &|id| {
                delivered.borrow_mut().push(id.to_owned());
                true
            });
            per_tick.push(delivered.borrow().len() - before);
        }
        assert_eq!(per_tick, vec![8, 8, 1, 0]);
        let ids = delivered.borrow();
        assert_eq!(ids.iter().collect::<HashSet<_>>().len(), 17);
        assert_eq!(ids[0], "native:1:a:1");
    }

    #[test]
    fn unacknowledged_press_is_retained_and_retried_with_the_same_id() {
        let shared = Shared(Cell::new(1));
        let mut queue = NativeToggleQueue::new("native:1:a".into());
        let seen = RefCell::new(Vec::<String>::new());
        let fail = Cell::new(true);
        let sink = |id: &str| {
            seen.borrow_mut().push(id.to_owned());
            !fail.get()
        };
        queue.tick(|m| shared.take(m), &sink);
        queue.tick(|m| shared.take(m), &sink);
        fail.set(false);
        queue.tick(|m| shared.take(m), &sink);
        queue.tick(|m| shared.take(m), &sink);
        let seen = seen.borrow();
        assert_eq!(seen.len(), 3);
        assert!(seen.iter().all(|id| *id == seen[0]));
    }

    #[test]
    fn a_full_queue_leaves_the_backlog_in_the_shared_counter_and_drops_nothing() {
        // 200 presses while the backend is unavailable: at most 64 are held, 136 stay in the counter.
        let shared = Shared(Cell::new(200));
        let mut queue = NativeToggleQueue::new("native:1:a".into());
        for _ in 0..40 {
            queue.tick(|m| shared.take(m), &|_| false);
        }
        assert_eq!(queue.pending.len() as u32, MAX_PENDING_NATIVE_TOGGLES);
        assert_eq!(shared.0.get(), 200 - MAX_PENDING_NATIVE_TOGGLES);
        // Backend recovers: every one of the 200 presses is delivered exactly once, in order.
        let delivered = RefCell::new(Vec::new());
        for _ in 0..60 {
            queue.tick(|m| shared.take(m), &|id| {
                delivered.borrow_mut().push(id.to_owned());
                true
            });
        }
        let ids = delivered.borrow();
        assert_eq!(ids.len(), 200);
        let expected: Vec<String> = (1..=200).map(|n| format!("native:1:a:{n}")).collect();
        assert_eq!(*ids, expected);
        assert_eq!(shared.0.get(), 0);
    }

    #[test]
    fn queues_are_per_editor_so_opening_another_editor_keeps_unacknowledged_presses() {
        let a_shared = Shared(Cell::new(3));
        let b_shared = Shared(Cell::new(0));
        let mut a = NativeToggleQueue::new("native:1:a".into());
        let mut b = NativeToggleQueue::new("native:1:b".into());
        a.tick(|m| a_shared.take(m), &|_| false); // editor A: 3 presses, backend down
        b.tick(|m| b_shared.take(m), &ok); // editor B starts supervising meanwhile
        assert_eq!(
            a.pending.len(),
            3,
            "B's start did not discard A's unacknowledged presses"
        );
        let delivered = RefCell::new(Vec::new());
        a.tick(|m| a_shared.take(m), &|id| {
            delivered.borrow_mut().push(id.to_owned());
            true
        });
        assert_eq!(delivered.borrow().len(), 3);
    }
}

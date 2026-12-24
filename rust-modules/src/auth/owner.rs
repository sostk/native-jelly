//! Concrete auth decisions and immutable publications. Resource operations belong to the
//! application adapter; constructing or observing this value performs no external work.
//!
//! What is left for this machine is the boot's own server install and *Delete all local data*. A
//! Jellyfin sign-in, a user switch and a sign-out are `app::jf_login`'s and never pass through it.

use super::Phase;
use crate::catalog::session::{Session as PersistedSession, UserRef};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Arc;
use nj_machine::machine::{Canon, LogicalState, MachineId};

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct ProfilePublication {
    pub epoch: u64,
    pub scope: ProfileScope,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) enum Command {
    ActivateDevBootstrap,
    EraseLocal,
}

/// Ordered application/coordinator work; the owner describes it without invoking another
/// machine, platform API or global publication from inside its transition.
#[derive(Clone, Copy, Serialize, Deserialize)]
pub(crate) enum CoordinatorAction {
    CloseTelemetry,
    LocalDataErased,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) enum RegistryPlan {
    DevInstall { primary: crate::catalog::session::ServerRef, extras: Vec<crate::catalog::session::SourceRef>, client_id: String },
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct CommitPlan {
    pub registry: Vec<RegistryPlan>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) enum BootstrapAuthority {
    Account,
    DevPms { primary: crate::catalog::session::ServerRef, extras: Vec<crate::catalog::session::SourceRef> },
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) enum ReadyInstall {
    PrimaryAndExtras(Vec<crate::catalog::session::SourceRef>),
    AlreadyInstalled,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct PendingCommit {
    pub req: u32,
    pub epoch: u64,
    pub arrival: u64,
}

/// Typed result of consuming a commit permit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum CommitAdmission {
    /// The permit was not current (wrong request/epoch/arrival). Nothing ran.
    StaleAuthority,
    /// Authority was current and the registry work ran.
    RegistryOnly,
}

impl CommitAdmission {
    pub(crate) fn accepted(self) -> bool {
        !matches!(self, Self::StaleAuthority)
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub(crate) struct CommitReply {
    pub req: u32,
    pub epoch: u64,
    pub arrival: u64,
    pub admission: CommitAdmission,
}

/// Execution-time permission borrowed from the sole owner. Not serialized state or an effect:
/// keeping it alive prevents changing the owner while its separate adapter commits resources.
pub(crate) struct CommitPermit<'a> {
    req: u32,
    epoch: u64,
    arrival: u64,
    owner: std::marker::PhantomData<&'a SessionMachine>,
}

impl CommitPermit<'_> {
    pub fn reply(self, admission: CommitAdmission) -> CommitReply {
        CommitReply { req: self.req, epoch: self.epoch, arrival: self.arrival, admission }
    }
}

/// Every variant is data. Closures, native Clients and MainThread cannot enter logical effects.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) enum SessionFx {
    Commit { req: u32, epoch: u64, arrival: u64, plan: CommitPlan },
    Ready { epoch: u64, scope: ProfileScope, server: crate::catalog::session::ServerRef, token: String, install: ReadyInstall },
    PublishProfile(ProfilePublication),
    Erase { req: u32, epoch: u64, all_local: bool },
    Coordinator(CoordinatorAction),
}

pub(crate) trait SessionHost: nj_machine::machine::Host {
    fn session_effect(effect: SessionFx) -> Self::Fx;
}

pub(crate) enum SessionEvent {
    Command(Command),
    Commit(CommitReply),
    Erased { epoch: u64, leftovers: usize },
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Pending {
    pub epoch: u64,
}

/// Only the owner may allocate this generation; adapters publish the supplied value verbatim.
#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ProfileScope(pub u32);

/// Private persisted init data, not diagnostic output. No constructor consults the filesystem.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct SessionInit {
    pub authority: BootstrapAuthority,
    pub phase: Phase,
    pub persisted: PersistedSession,
    pub epoch: u64,
    pub next_req: u32,
    pub pending: BTreeMap<u32, Pending>,
    pub pending_commit: Option<PendingCommit>,
    /// The epoch of one ordered erase awaiting resource completion.
    pub pending_erase: Option<u64>,
    pub profile_scope: ProfileScope,
    pub delete_leftovers: usize,
}

impl SessionInit {
    pub fn captured(persisted: PersistedSession) -> Self {
        Self { authority: BootstrapAuthority::Account, phase: Phase::Idle, persisted, epoch: 1, next_req: 0,
            pending: BTreeMap::new(), pending_commit: None, pending_erase: None,
            profile_scope: ProfileScope(0), delete_leftovers: 0 }
    }

    pub fn captured_boot(saved: PersistedSession, primary: Option<crate::catalog::session::ServerRef>,
        extras: Vec<crate::catalog::session::SourceRef>) -> Self {
        let mut init = Self::captured(saved);
        if let Some(primary) = primary {
            // The stored account's credentials stay on disk only: nothing that runs on the
            // installed server may read them from here.
            init.persisted = PersistedSession { account_token: String::new(), server: Default::default(),
                user: Default::default(), home_users: Vec::new(), sources: Vec::new(), profiles: Vec::new(),
                ..init.persisted };
            init.authority = BootstrapAuthority::DevPms { primary, extras };
        }
        init
    }
}

fn write_user(w: &mut Canon, user: &UserRef) {
    w.u64(user.id as u64).str(&user.uuid).str(&user.title).str(&user.thumb).str(&user.token);
    w.option(user.plex_tv_token.as_ref(), |w, t| { w.str(t); });
}

fn write_profile(w: &mut Canon, profile: &crate::catalog::session::ProfileCreds) {
    w.str(&profile.uuid);
    write_user(w, &profile.user);
    write_server(w, &profile.server);
    write_sources(w, &profile.sources);
    w.option(profile.pin.as_ref(), |w, pin| { w.str(&pin.salt).str(&pin.hash).u32(pin.iters); });
}

fn write_server(w: &mut Canon, server: &crate::catalog::session::ServerRef) {
    w.str(&server.name).str(&server.machine_id).str(&server.address)
        .u64(server.port as u64).str(&server.token).str(&server.origin_url);
    write_tier(w, server.tier);
}

fn write_tier(w: &mut Canon, tier: Option<crate::catalog::probe::Location>) {
    use crate::catalog::probe::Location;
    w.u8(match tier { None => 0, Some(Location::Local) => 1,
        Some(Location::Remote) => 2 });
}

fn write_sources(w: &mut Canon, sources: &[crate::catalog::session::SourceRef]) {
    w.seq(sources.len());
    for s in sources {
        // The carried household EVIDENCE joins the canonical digest beside raw `owned`. It has to:
        // a state whose only difference is that plex.tv now names the grant's owner is a different
        // state, and a digest blind to it would grade the correction as no change at all.
        w.str(&s.machine_id).str(&s.name).str(&s.shared_by).bool(s.owned)
            .bool(s.home).u64(s.owner_id as u64)
            .str(&s.address).u64(s.port as u64).str(&s.token).str(&s.origin_url);
        write_tier(w, s.tier);
    }
}

/// Explicit field encoding. Serde is only the private init round-trip, never the state hash.
fn write_persisted(w: &mut Canon, s: &PersistedSession) {
    w.str(&s.client_id).str(&s.account_token);
    write_server(w, &s.server);
    write_user(w, &s.user);
    write_sources(w, &s.sources);
    w.seq(s.home_users.len());
    for user in &s.home_users {
        w.u64(user.id as u64).str(&user.uuid).str(&user.title).str(&user.thumb)
            .bool(user.protected).bool(user.admin);
    }
    w.seq(s.profiles.len());
    for profile in &s.profiles { write_profile(w, profile); }
    // Preferences are captured input retained by the controller, not authority for disk writes.
    // Include their exact captured values in init/canonical state even though patches never write
    // them over a newer store-owned value.
    w.bool(s.auto_sign_in());
    if s.language != nj_platform::i18n::Preference::System {
        w.str("language").str(s.language.tag());
    }
    w.seq(s.recent_searches.len());
    for recent in &s.recent_searches {
        w.str(&recent.user).seq(recent.terms.len());
        for term in &recent.terms { w.str(term); }
    }
    w.seq(s.last_library.len());
    for last in &s.last_library {
        w.str(&last.user).seq(last.libs.len());
        for lib in &last.libs { w.str(&lib.kind).str(&lib.machine_id).u64(lib.key as u64); }
    }
    w.seq(s.home_pins.len());
    for pins in &s.home_pins {
        w.str(&pins.user).bool(pins.asked);
        for list in [&pins.on, &pins.off] {
            w.seq(list.len());
            for lib in list { w.str(&lib.machine_id).u64(lib.key as u64); }
        }
    }
    w.option(s.last_hero_blur, |w, blur| {
        for corner in blur { for channel in corner { w.f32(channel); } }
    });
    w.option(s.playback_quality, |w, quality| {
        use crate::catalog::session::PlaybackQuality;
        w.u8(match quality { PlaybackQuality::Auto => 0, PlaybackQuality::Original => 1,
            PlaybackQuality::P1080High => 2, PlaybackQuality::P1080 => 3,
            PlaybackQuality::P720 => 4, PlaybackQuality::P720Low => 5, PlaybackQuality::P480 => 6 });
    });
}

impl LogicalState for SessionInit {
    fn write(&self, w: &mut Canon) {
        match &self.authority {
            BootstrapAuthority::Account => { w.u8(0); }
            BootstrapAuthority::DevPms { primary, extras } => {
                w.u8(1); write_server(w, primary); write_sources(w, extras);
            }
        }
        w.u8(match self.phase { Phase::Idle => 0, Phase::Ready => 6, Phase::Error => 7, Phase::Deleted => 8 });
        write_persisted(w, &self.persisted);
        w.u64(self.epoch).u32(self.next_req).u64(self.delete_leftovers as u64).u32(self.profile_scope.0);
        w.seq(self.pending.len());
        for (&req, pending) in &self.pending { w.u32(req).u64(pending.epoch); }
        w.option(self.pending_commit.as_ref(), |w, commit| {
            w.u32(commit.req).u64(commit.epoch).u64(commit.arrival);
        });
        w.option(self.pending_erase, |w, epoch| { w.u64(epoch); });
    }
    fn probe(&self, out: &mut String) {
        use std::fmt::Write;
        let _ = write!(out, "session phase={:?} requests={} scope={}",
            self.phase, self.pending.len(), self.profile_scope.0);
    }
}

impl LogicalState for SessionMachine {
    fn write(&self, w: &mut Canon) { self.state.write(w); }
    fn probe(&self, out: &mut String) { self.state.probe(out); }
}

/// Derived UI facts only. Credentials and writable controller state are not part of the view.
#[derive(PartialEq, Eq)]
pub(crate) struct SessionSnapshot {
    pub phase: Phase,
    pub delete_leftovers: usize,
}

#[derive(Clone, Copy)]
pub(crate) struct SessionRead<'a>(pub &'a SessionSnapshot);

impl SessionSnapshot {
    pub fn read(&self) -> SessionRead<'_> { SessionRead(self) }
    fn from_state(state: &SessionInit) -> Self {
        Self { phase: state.phase, delete_leftovers: state.delete_leftovers }
    }
}

pub(crate) struct SessionMachine {
    state: SessionInit,
    publication: Arc<SessionSnapshot>,
    subhash: u64,
    logical_dirty: bool,
}

impl SessionMachine {
    pub fn from_init(state: SessionInit) -> Self {
        let mut canon = Canon::new();
        state.write(&mut canon);
        let subhash = canon.finish();
        let publication = Arc::new(SessionSnapshot::from_state(&state));
        Self { state, publication, subhash, logical_dirty: true }
    }
    // Required controlled-init boundary; full AppInit capture remains a following stage.
    pub fn snapshot_init(&self) -> SessionInit { self.state.clone() }
    pub fn read(&self) -> SessionRead<'_> { self.publication.read() }
    pub fn publication(&self) -> Arc<SessionSnapshot> { Arc::clone(&self.publication) }
    pub fn subhash(&self) -> u64 { self.subhash }
    // Cached hashes already change on logical transitions; aggregate dirty consumption is
    // separate from UI Arc damage and remains a following-stage App recording integration.
    #[cfg_attr(not(test), expect(dead_code, reason = "aggregate App logical-dirty consumer is not integrated yet"))]
    pub fn take_logical_dirty(&mut self) -> bool { std::mem::take(&mut self.logical_dirty) }

    fn refresh_subhash(&mut self) {
        let mut canon = Canon::new();
        self.state.write(&mut canon);
        let next = canon.finish();
        if next != self.subhash {
            self.subhash = next;
            self.logical_dirty = true;
        }
    }

    pub fn ready_is_current(&self, epoch: u64, scope: ProfileScope) -> bool {
        self.state.epoch == epoch && self.state.profile_scope == scope && self.state.phase == Phase::Ready
    }

    pub fn publication_is_current(&self, publication: &ProfilePublication) -> bool {
        publication.epoch == self.state.epoch && publication.scope == self.state.profile_scope
    }

    /// Read-only authorization at effect execution, after any carried cancellation command.
    pub fn commit_is_current(&self, req: u32, epoch: u64, arrival: u64) -> bool {
        self.state.epoch == epoch
            && self.state.pending.contains_key(&req)
            && self.state.pending_commit.as_ref().is_some_and(|commit|
                commit.req == req && commit.epoch == epoch && commit.arrival == arrival)
    }

    pub fn commit_permit(&self, req: u32, epoch: u64, arrival: u64) -> Option<CommitPermit<'_>> {
        self.commit_is_current(req, epoch, arrival).then_some(CommitPermit {
            req, epoch, arrival, owner: std::marker::PhantomData,
        })
    }

    fn begin_commit(&mut self, req: u32, arrival: u64, plan: CommitPlan, emit: &mut impl FnMut(SessionFx)) -> bool {
        if self.state.pending_commit.is_some() { return false; }
        let Some(pending) = self.state.pending.get(&req) else { return false };
        if pending.epoch != self.state.epoch { return false; }
        let epoch = pending.epoch;
        self.state.pending_commit = Some(PendingCommit { req, epoch, arrival });
        emit(SessionFx::Commit { req, epoch, arrival, plan });
        true
    }

    fn activate_dev(&mut self, emit: &mut impl FnMut(SessionFx)) -> bool {
        if self.state.phase != Phase::Idle || self.state.pending_commit.is_some()
            || self.state.pending_erase.is_some() { return false; }
        let BootstrapAuthority::DevPms { primary, extras } = &self.state.authority else { return false };
        let registry = vec![RegistryPlan::DevInstall { primary: primary.clone(), extras: extras.clone(),
            client_id: self.state.persisted.client_id.clone() }];
        let Some(req) = self.allocate() else { return false };
        self.begin_commit(req, 0, CommitPlan { registry }, emit)
    }

    fn apply_commit_reply(&mut self, reply: CommitReply, emit: &mut impl FnMut(SessionFx)) -> bool {
        if !self.commit_is_current(reply.req, reply.epoch, reply.arrival) { return false; }
        // Clearing it is what makes a duplicate reply inert.
        self.state.pending_commit = None;
        self.state.pending.remove(&reply.req);
        if !reply.admission.accepted() {
            self.state.phase = Phase::Error;
        } else if let BootstrapAuthority::DevPms { primary, .. } = &self.state.authority {
            let primary = primary.clone();
            self.state.phase = Phase::Ready;
            self.publish_profile(emit);
            emit(SessionFx::Ready { epoch: self.state.epoch, scope: self.state.profile_scope,
                token: primary.token.clone(), server: primary, install: ReadyInstall::AlreadyInstalled });
        }
        self.replace_publication();
        true
    }

    fn advance_epoch(&mut self) -> Option<u64> {
        let epoch = self.state.epoch.checked_add(1)?;
        self.state.pending_commit = None;
        self.state.pending.clear();
        self.state.epoch = epoch;
        Some(epoch)
    }

    fn publish_profile(&mut self, emit: &mut impl FnMut(SessionFx)) {
        // This is the sole scope allocator. Resource publication will store this explicit value
        // rather than independently incrementing another generation.
        self.state.profile_scope.0 = self.state.profile_scope.0.wrapping_add(1);
        emit(SessionFx::PublishProfile(ProfilePublication {
            epoch: self.state.epoch, scope: self.state.profile_scope,
        }));
    }

    fn erase(&mut self, emit: &mut impl FnMut(SessionFx)) -> bool {
        if self.state.pending_erase.is_some() || self.state.epoch.checked_add(1).is_none() { return false; }
        emit(SessionFx::Coordinator(CoordinatorAction::CloseTelemetry));
        self.advance_epoch().expect("epoch preflight");
        self.state.persisted = PersistedSession::default();
        self.state.pending_erase = Some(self.state.epoch);
        self.state.authority = BootstrapAuthority::Account;
        self.publish_profile(emit);
        emit(SessionFx::Erase { req: self.state.next_req, epoch: self.state.epoch, all_local: true });
        self.replace_publication();
        true
    }

    fn erased(&mut self, epoch: u64, leftovers: usize, emit: &mut impl FnMut(SessionFx)) -> bool {
        let Some(expected) = self.state.pending_erase else { return false };
        if expected != epoch || self.state.epoch != epoch { return false; }
        self.state.pending_erase = None;
        self.state.delete_leftovers = leftovers;
        self.state.phase = Phase::Deleted;
        emit(SessionFx::Coordinator(CoordinatorAction::LocalDataErased));
        self.replace_publication();
        true
    }

    /// The checked allocator is independent from the full-width auth epoch. Exhaustion cannot
    /// reuse an address.
    fn allocate(&mut self) -> Option<u32> {
        let req = self.state.next_req.checked_add(1)?;
        self.state.next_req = req;
        self.state.pending.insert(req, Pending { epoch: self.state.epoch });
        Some(req)
    }

    fn replace_publication(&mut self) {
        let next = SessionSnapshot::from_state(&self.state);
        if *self.publication != next { self.publication = Arc::new(next); }
    }
}

impl<H: SessionHost> nj_machine::machine::Machine<H> for SessionMachine {
    type Ev = SessionEvent;

    fn step(&mut self, ev: &SessionEvent, _cx: &nj_machine::machine::Cx<'_, H>,
        fx: &mut nj_machine::machine::Effects<'_, H>) -> nj_machine::machine::Handled {
        use nj_machine::machine::{Fx, Handled};
        let before = self.publication();
        let mut emit = |effect| fx.push(Fx::App(H::session_effect(effect)));
        let handled = match ev {
            SessionEvent::Command(Command::ActivateDevBootstrap) => self.activate_dev(&mut emit),
            SessionEvent::Command(Command::EraseLocal) => self.erase(&mut emit),
            SessionEvent::Commit(reply) => self.apply_commit_reply(*reply, &mut emit),
            SessionEvent::Erased { epoch, leftovers } => self.erased(*epoch, *leftovers, &mut emit),
        };
        if !Arc::ptr_eq(&before, &self.publication) {
            fx.invalidate(nj_machine::present::Provenance::Landing(MachineId::Session));
        }
        self.refresh_subhash();
        if handled { Handled::Yes } else { Handled::No }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct OwnerHost;
    impl nj_machine::machine::Host for OwnerHost {
        type Arg = nj_machine::machine::BareArg;
        type Fx = SessionFx;
        type Msg = SessionEvent;
        type Elem = u32;
        type Views<'a> = SessionRead<'a>;
        type Init = SessionInit;
        type Memory = ();
    }
    impl SessionHost for OwnerHost {
        fn session_effect(effect: SessionFx) -> SessionFx { effect }
    }

    fn step(owner: &mut SessionMachine, event: SessionEvent) -> Vec<SessionFx> {
        use nj_machine::machine::{Cx, Effects, Fx, InputOwner, EntryId, Machine, Tick};
        let publication = owner.publication();
        let cx = Cx::<OwnerHost> { views: publication.read(), tick: Tick::default(),
            measure: &nj_machine::machine::BareMeasure, press: Default::default(),
            focus: Default::default(), owner: InputOwner::Entry(EntryId(0)) };
        let mut present = nj_machine::present::Present::new();
        let mut effects = Vec::new();
        owner.step(&event, &cx, &mut Effects::new(&mut effects, MachineId::Session, &mut present));
        effects.into_iter().map(|effect| match effect.fx {
            Fx::App(effect) => effect,
            _ => panic!("Session emitted a non-domain effect"),
        }).collect()
    }

    fn captured_session() -> SessionInit {
        SessionInit::captured(PersistedSession { client_id: "synthetic-client".into(), ..Default::default() })
    }

    #[test]
    fn delete_leftovers_is_recorded_and_reread_without_being_consumed() {
        let mut a = SessionMachine::from_init(captured_session());
        let b = SessionMachine::from_init(captured_session());
        let erase = |owner: &mut SessionMachine, leftovers| {
            step(owner, SessionEvent::Command(Command::EraseLocal));
            let epoch = owner.state.epoch;
            step(owner, SessionEvent::Erased { epoch, leftovers });
        };
        erase(&mut a, 3);
        let retained = a.publication();
        assert_eq!(a.read().0.delete_leftovers, 3);
        assert_eq!(a.read().0.delete_leftovers, 3, "the read is not a consuming queue");
        assert_eq!(b.read().0.delete_leftovers, 0, "another owner cannot inherit the sweep count");
        erase(&mut a, 0);
        assert_eq!(a.read().0.delete_leftovers, 0, "a clean sweep replaces the earlier count");
        assert_eq!(retained.read().0.delete_leftovers, 3, "retained reads stay coherent");
    }

    // Moved from `i18n`'s tests: it grades `SessionInit`'s recorded hash, and `i18n` (a layer
    // below `auth`) cannot name `SessionInit`.
    #[test]
    fn captured_language_changes_the_recorded_session_hash() {
        use nj_machine::machine::LogicalState;
        let a = SessionInit::captured(PersistedSession::default());
        let mut b = a.clone();
        b.persisted.language = nj_platform::i18n::Preference::Be;
        assert_ne!(a.hash(), b.hash());
    }

    #[test]
    fn independent_owners_construct_without_io_or_a_global_lock() {
        let mut a = SessionMachine::from_init(captured_session());
        let mut init = captured_session();
        init.phase = Phase::Ready;
        init.epoch = u32::MAX as u64 + 7;
        let mut b = SessionMachine::from_init(init);
        assert_eq!(a.allocate(), Some(1));
        assert_eq!(b.allocate(), Some(1));
        assert_eq!(a.read().0.phase, Phase::Idle);
        assert_eq!(b.read().0.phase, Phase::Ready);
        assert_eq!(b.state.pending[&1].epoch, u32::MAX as u64 + 7);
        a.state.next_req = u32::MAX;
        assert!(a.allocate().is_none());
        assert_eq!(b.allocate(), Some(2));
    }

    #[test]
    fn private_init_round_trip_preserves_owned_decisions_and_probe_omits_secrets() {
        let mut init = captured_session();
        init.persisted.account_token = "synthetic-token".into();
        init.epoch = u32::MAX as u64 + 2;
        let a = SessionMachine::from_init(init);
        let encoded = serde_json::to_vec(&a.snapshot_init()).unwrap();
        let b = SessionMachine::from_init(serde_json::from_slice(&encoded).unwrap());
        let (mut ca, mut cb) = (Canon::new(), Canon::new());
        a.write(&mut ca); b.write(&mut cb);
        assert_eq!(ca.finish(), cb.finish());
        let mut probe = String::new();
        b.probe(&mut probe);
        assert!(!probe.contains("synthetic"));
    }
}

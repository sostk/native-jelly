//! Per-application Session resources: the boot's registry install, the profile generation the UI
//! reads, and *Delete all local data*. Nothing here can obtain a mutable SessionMachine.

use std::marker::PhantomData;
use std::rc::Rc;
use crate::auth::owner::{CommitPermit, CommitPlan, CommitReply};

enum Resources {
    Live { publisher: crate::catalog::session::ProfilePublisher },
    #[cfg(test)]
    Fixture(FixtureResources),
}

/// Test resource boundary, not a decision machine. Registry operations are recorded, not run.
#[cfg(test)]
pub(crate) struct FixtureResources {
    pub disk: crate::catalog::session::Session,
    pub registry_writes: Vec<crate::auth::owner::RegistryPlan>,
    pub profile: Option<crate::auth::owner::ProfilePublication>,
    pub coordinator_events: Vec<crate::auth::owner::CoordinatorAction>,
    pub sweep_leftovers: usize,
}

/// Only auxiliary IO is stubbed: this mode executes the real disk and registry paths.
/// Tests must hold the resource serial lock and a scoped TempSession throughout its lifetime.
#[cfg(test)]
struct ResourceTestIo {
    recording_root: Option<std::path::PathBuf>,
    coordinator_events: Vec<crate::auth::owner::CoordinatorAction>,
    erase_sweeps: Vec<bool>,
}

// Admission retries are polled by the bridge on the frame thread, not by the worker.
// Use logical milliseconds so replay/test ticks control the same one-second backoff.
const STORAGE_RETRY_MS: u32 = 1_000;

/// Ceiling on the wait between clears that came back incomplete. An incomplete clear is a
/// credential that really survived (an absent candidate counts as retired), so the erase is never
/// abandoned — but each attempt rewrites and fsyncs the revocation marker and logs, and a
/// candidate that stays undeletable must not do that every second for the life of the process.
const ERASE_RETRY_CAP_MS: u32 = 30_000;

/// 1 s, 2 s, 4 s … after the `incomplete`-th consecutive incomplete clear, capped.
fn erase_retry_delay(incomplete: u32) -> u32 {
    STORAGE_RETRY_MS
        .saturating_mul(1 << incomplete.saturating_sub(1).min(15))
        .min(ERASE_RETRY_CAP_MS)
}

struct PendingErase {
    epoch: u64,
    all_local: bool,
    diagnostics: bool,
    ticket: Option<nj_base::storage_worker::TypedTicket<EraseWorkerOutcome>>,
    retry_at: u32,
    /// Consecutive clears that reported a surviving credential; drives [`erase_retry_delay`].
    incomplete: u32,
    /// The install language the first attempt read before clearing. A retry carries it, because
    /// once the credential file is gone a re-read can no longer see what to retain.
    language: Option<nj_platform::i18n::Preference>,
}

struct EraseWorkerOutcome {
    complete: bool,
    failures: Vec<String>,
    /// The next-launch language after this erase: retained by sign-out, System after delete-all.
    language: nj_platform::i18n::Preference,
}

pub(crate) struct SessionAdapter {
    resources: Resources,
    controlled_home: bool,
    replay_resources: bool,
    recording_leftovers: usize,
    erasures: std::collections::VecDeque<PendingErase>,
    #[cfg(test)]
    resource_test_io: Option<ResourceTestIo>,
    // Construction proves the live adapter originated on main without duplicating or moving the
    // Player adapter's exclusive token. The owned adapter remains !Send/!Sync afterwards.
    main_thread: PhantomData<Rc<()>>,
}

impl SessionAdapter {
    pub(crate) fn recording_retired_for_erasure(&mut self, failed: bool) {
        self.recording_leftovers += usize::from(failed);
        if self.controlled_home && !self.replay_resources {
            self.controlled_home = false;
            match &mut self.resources {
                Resources::Live { publisher } => publisher.resume_live(),
                #[cfg(test)] Resources::Fixture(_) => {}
            }
        }
    }
    /// Controlled Home executes only its captured DevInstall resource operation. It cannot
    /// mint identity, write credentials, or invoke platform coordination.
    pub(crate) fn controlled_home(mt: &nj_base::task::MainThread, replay: bool) -> Self {
        let mut adapter = Self::empty(Resources::Live {
            publisher: crate::catalog::session::ProfilePublisher::scoped(mt),
        });
        adapter.controlled_home = true;
        adapter.replay_resources = replay;
        adapter
    }
    #[cfg(test)]
    pub(crate) fn live_resources_for_test(mt: &nj_base::task::MainThread) -> Self {
        nj_base::testlock::assert_held("live Session resource test");
        let mut adapter = Self::empty(Resources::Live {
            publisher: crate::catalog::session::ProfilePublisher::new(mt),
        });
        adapter.resource_test_io = Some(ResourceTestIo { recording_root: None,
            coordinator_events: Vec::new(), erase_sweeps: Vec::new() });
        adapter
    }

    pub(crate) fn live(_mt: &nj_base::task::MainThread) -> Self {
        Self::empty(Resources::Live {
            publisher: crate::catalog::session::ProfilePublisher::new(_mt),
        })
    }
    #[cfg(test)]
    pub(crate) fn live_recording_resources_for_test(mt: &nj_base::task::MainThread, root: std::path::PathBuf) -> Self {
        assert!(root.is_absolute() && root.is_dir());
        let mut adapter = Self::live_resources_for_test(mt);
        adapter.resource_test_io.as_mut().unwrap().recording_root = Some(root);
        adapter
    }
    #[cfg(test)]
    pub(crate) fn fixture() -> Self { Self::fixture_with(crate::catalog::session::Session::default()) }

    #[cfg(test)]
    pub(crate) fn fixture_with(disk: crate::catalog::session::Session) -> Self {
        Self::empty(Resources::Fixture(FixtureResources {
            disk, registry_writes: Vec::new(), profile: None,
            coordinator_events: Vec::new(), sweep_leftovers: 0,
        }))
    }

    #[cfg(test)]
    pub(crate) fn fixture_resources(&mut self) -> &mut FixtureResources {
        let Resources::Fixture(resources) = &mut self.resources else { panic!("not a fixture adapter") };
        resources
    }

    fn empty(resources: Resources) -> Self {
        Self { resources, controlled_home: false, replay_resources: false, recording_leftovers: 0,
            erasures: Default::default(), main_thread: PhantomData,
            #[cfg(test)] resource_test_io: None }
    }

    #[cfg(test)]
    pub(crate) fn persistence_pending(&self) -> bool { !self.erasures.is_empty() }

    pub(crate) fn commit(&mut self, permit: CommitPermit<'_>, plan: &CommitPlan) -> CommitReply {
        use crate::auth::owner::{CommitAdmission, RegistryPlan};
        if self.controlled_home {
            let [RegistryPlan::DevInstall { primary, extras, client_id }] = plan.registry.as_slice() else {
                return permit.reply(CommitAdmission::StaleAuthority);
            };
            if !extras.is_empty() { return permit.reply(CommitAdmission::StaleAuthority); }
            let origin = primary.origin();
            // #95 step 8 / A1+A2: apply the connection facts inside the same registration write
            // (`ConnectionFacts::default()` is a no-op when `primary.tier` is unknown), deriving
            // the IP family from the stored ADDRESS rather than `origin.host()` — a `plex.direct`
            // origin's host is a certificate NAME, which `IpVersion::of_host` cannot parse.
            let connection = crate::catalog::ConnectionFacts::new(
                primary.tier,
                crate::catalog::IpVersion::of_host(&primary.address),
            );
            let id = crate::catalog::register_pinned_with_client_id("", &origin,
                &primary.token, primary.resolve_pin().as_ref(), client_id, connection);
            if self.replay_resources {
                if let Some(client) = crate::catalog::client_for(id) { client.disable_data_io(); }
            }
            crate::catalog::set_current(id);
            return permit.reply(CommitAdmission::RegistryOnly);
        }
        match &mut self.resources {
            Resources::Live { .. } => for operation in &plan.registry {
                crate::auth::execute_session_registry(operation);
            },
            #[cfg(test)]
            Resources::Fixture(resources) => resources.registry_writes.extend(plan.registry.iter().cloned()),
        }
        permit.reply(CommitAdmission::RegistryOnly)
    }

    pub(crate) fn publish_profile(&mut self, publication: crate::auth::owner::ProfilePublication) {
        match &mut self.resources {
            Resources::Live { publisher } => publisher.publish(None, publication.scope.0),
            #[cfg(test)]
            Resources::Fixture(resources) => resources.profile = Some(publication),
        }
    }

    /// Credential revocation is immediate; the physical clear runs on the persistence FIFO.
    pub(crate) fn begin_erase(&mut self, epoch: u64, all_local: bool,
        meta: &mut crate::stores::metadata::MetadataStore) -> Option<usize> {
        if matches!(self.resources, Resources::Live { .. }) {
            crate::catalog::revoke_all();
            crate::catalog::session::revoke_cached_session();
            let diagnostics = all_local;
            #[cfg(test)]
            let diagnostics = diagnostics && self.resource_test_io.is_none();
            if diagnostics { nj_platform::storage::diagnostics::disable(); }
            self.erasures.push_back(PendingErase {
                epoch, all_local, diagnostics, ticket: None, retry_at: crate::app::clock::now(), incomplete: 0,
                language: None,
            });
            self.submit_erase();
            None
        } else { Some(self.finish_erase(all_local, meta, Vec::new())) }
    }

    fn submit_erase(&mut self) {
        let Some(pending) = self.erasures.front_mut() else { return; };
        let now = crate::app::clock::now();
        // SDL's millisecond counter wraps; the retry is due within the forward half-range.
        if pending.ticket.is_some() || now.wrapping_sub(pending.retry_at) >= u32::MAX / 2 { return; }
        let (diagnostics, all_local, language) = (pending.diagnostics, pending.all_local, pending.language);
        pending.ticket = nj_base::storage_worker::submit(move || {
            let erasure = crate::catalog::session::clear_for_erase(all_local, language);
            let cleared = matches!(erasure.outcome,
                crate::catalog::session::ClearOutcome::Durable { legacy_swept: true });
            // A sign-out that could not retain the language retries, carrying it; delete-all
            // reports a language it could not reset among its leftovers instead.
            let complete = cleared && (all_local || erasure.preference_failures.is_empty());
            if !complete {
                nj_base::eventlog::log("session: queued clear incomplete; retaining revocation and retrying");
            }
            crate::catalog::session::revoke_cached_session();
            let mut failures: Vec<String> = if diagnostics {
                nj_platform::storage::diagnostics::finish_disable(nj_base::paths::runtime_dir())
                    .err()
                    .into_iter()
                    .collect()
            } else {
                Vec::new()
            };
            if all_local { failures.extend(erasure.preference_failures); }
            nj_machine::idle::wake();
            nj_machine::present::wake_from_worker();
            EraseWorkerOutcome { complete, failures, language: erasure.retained_language }
        }).ok();
        pending.retry_at = now.wrapping_add(STORAGE_RETRY_MS);
    }

    pub(crate) fn take_erased(&mut self, meta: &mut crate::stores::metadata::MetadataStore)
        -> Option<crate::auth::owner::SessionEvent> {
        self.submit_erase();
        let pending = self.erasures.front()?;
        let worker_failures = match pending.ticket.as_ref()?.try_recv() {
            Err(std::sync::mpsc::TryRecvError::Empty) => return None,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                // Keep the request and retry through a restarted shared worker.
                self.erasures.front_mut()?.ticket = None;
                return None;
            }
            Ok(outcome) if !outcome.complete => {
                let pending = self.erasures.front_mut()?;
                pending.ticket = None;
                pending.language = Some(outcome.language);
                pending.incomplete = pending.incomplete.saturating_add(1);
                pending.retry_at = crate::app::clock::now().wrapping_add(erase_retry_delay(pending.incomplete));
                return None;
            }
            Ok(outcome) => {
                nj_platform::i18n::set_saved_preference(outcome.language);
                outcome.failures
            }
        };
        let pending = self.erasures.pop_front().expect("pending clear");
        let leftovers = self.finish_erase(pending.all_local, meta, worker_failures);
        Some(crate::auth::owner::SessionEvent::Erased { epoch: pending.epoch, leftovers })
    }

    fn finish_erase(&mut self, all_local: bool, meta: &mut crate::stores::metadata::MetadataStore,
        worker_failures: Vec<String>) -> usize {
        let recording_leftovers = if all_local { std::mem::take(&mut self.recording_leftovers) } else { 0 };
        recording_leftovers + match &mut self.resources {
            Resources::Live { .. } => {
                #[cfg(test)]
                if let Some(io) = &mut self.resource_test_io {
                    io.erase_sweeps.push(all_local);
                    return recording_leftovers + if all_local {
                        io.recording_root.as_ref().map_or(0, |root| crate::ui::rec::erase_owned_artifacts(root,
                        super::super::input::remove_or_prove_absent).len())
                    } else { 0 }; // Other host cache/runtime sweeps remain disabled in resource tests.
                }
                nj_platform::imgcache::clear();
                if all_local {
                    let leftovers = super::super::input::delete_all_local_data(meta, worker_failures);
                    if super::super::input::delete_outcome(leftovers.len()).report_leftovers {
                        nj_base::eventlog::log(&format!("privacy: local data erased; {} file(s) could not be removed: {}",
                            leftovers.len(), leftovers.join("; ")));
                    }
                    leftovers.len()
                } else { 0 }
            }
            #[cfg(test)]
            Resources::Fixture(resources) => {
                resources.disk = Default::default();
                if all_local { resources.sweep_leftovers } else { 0 }
            }
        }
    }

    /// Fixture adapters record the owner's ordered coordinator work. Live, the Bridge itself routes
    /// it: closing telemetry goes through the physical Consent owner, and a finished erase to the
    /// loop.
    #[cfg(test)]
    pub(crate) fn coordinator(&mut self, action: crate::auth::owner::CoordinatorAction) {
        if let Some(io) = &mut self.resource_test_io { io.coordinator_events.push(action); }
        else if let Resources::Fixture(resources) = &mut self.resources { resources.coordinator_events.push(action); }
    }

    pub(crate) fn profile_resource_view(&self) -> Option<std::sync::Arc<crate::catalog::session::CurrentProfile>> {
        match &self.resources {
            Resources::Live { publisher } => Some(publisher.snapshot()),
            #[cfg(test)]
            Resources::Fixture(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check_erase_retry_uses_frame_time(start: u32) {
        let _serial = nj_base::testlock::serial();
        let _session = crate::catalog::session::TempSession::new("logical-storage-retry");
        struct ResetClock;
        impl Drop for ResetClock {
            fn drop(&mut self) { crate::app::clock::set_replay(0); }
        }
        let _clock = ResetClock;
        crate::app::clock::set_replay(start);
        let mt = unsafe { nj_base::task::MainThread::assume() };
        let mut adapter = SessionAdapter::live_resources_for_test(&mt);
        adapter.erasures.push_back(PendingErase { epoch: 1, all_local: false, diagnostics: false, ticket: None,
            retry_at: crate::app::clock::now(), incomplete: 0, language: None });
        let (release, held) = std::sync::mpsc::channel();
        let (started, entered) = std::sync::mpsc::channel();
        let _block = nj_base::storage_worker::submit(move || {
            started.send(()).unwrap();
            let _ = held.recv();
        }).unwrap();
        entered.recv().unwrap();
        for _ in 0..nj_base::storage_worker::CAPACITY {
            let _ = nj_base::storage_worker::submit(|| ()).unwrap();
        }
        let submit = |adapter: &mut SessionAdapter| {
            let _frame = nj_base::task::FrameScope::enter();
            adapter.submit_erase();
        };
        let admitted = |adapter: &SessionAdapter| adapter.erasures.front().unwrap().ticket.is_some();
        submit(&mut adapter);
        let initially_admitted = admitted(&adapter);
        release.send(()).unwrap();
        nj_base::storage_worker::drain_for_test();
        assert!(!initially_admitted, "the full queue must arm backoff");
        crate::app::clock::set_replay(start.wrapping_add(999));
        submit(&mut adapter);
        assert!(!admitted(&adapter), "retry must wait for a full logical second");
        crate::app::clock::set_replay(start.wrapping_add(1_000));
        submit(&mut adapter);
        assert!(admitted(&adapter), "advancing frame time must release the retry without a real sleep");
    }

    #[test]
    fn erase_retry_uses_logical_frame_time_across_tick_wrap() {
        check_erase_retry_uses_frame_time(u32::MAX - 500);
    }

    /// The webOS 4.10.2 mount: the session candidate does not exist and every unlink in its
    /// directory answers EROFS. Returns the fault guard and the adapter.
    fn erase_behind_a_read_only_mount(session: &crate::catalog::session::TempSession,
        mt: &nj_base::task::MainThread) -> (nj_platform::storage::UnlinkFaultForTest, SessionAdapter) {
        crate::catalog::session::save(&crate::catalog::session::Session {
            client_id: "install".into(), account_token: "old".into(), ..Default::default() });
        std::fs::remove_file(session.path()).unwrap();
        let erofs = nj_platform::storage::UnlinkFaultForTest::install(session.path().parent().unwrap(), libc::EROFS);
        (erofs, SessionAdapter::live_resources_for_test(mt))
    }

    /// "Delete all local data" rides the same erase queue; its sweep and the route to sign-in only
    /// run from `finish_erase`, which the stuck clear never reached on the television.
    #[test]
    fn delete_all_local_data_behind_a_read_only_mount_reaches_its_sweep() {
        let _serial = nj_base::testlock::serial();
        let session = crate::catalog::session::TempSession::new("erase-local-erofs");
        let mt = unsafe { nj_base::task::MainThread::assume() };
        let (_erofs, mut adapter) = erase_behind_a_read_only_mount(&session, &mt);
        let mut meta = crate::stores::metadata::MetadataStore::default();
        assert!(adapter.begin_erase(7, true, &mut meta).is_none());
        nj_base::storage_worker::drain_for_test();
        assert!(matches!(adapter.take_erased(&mut meta), Some(crate::auth::owner::SessionEvent::Erased { epoch: 7, .. })),
            "the all-local erase completes");
        assert_eq!(adapter.resource_test_io.as_ref().unwrap().erase_sweeps, [true],
            "finish_erase ran the all-local sweep");
    }

    /// PR #265 review: the app language is install-wide ("all users on this TV"), so the erase
    /// queue's ordinary sign-out must keep it across a relaunch while revoking every credential.
    /// Only "Delete all local data" returns it to System, both on disk and as the confirmed
    /// next-launch preference the Language screen shows.
    #[test]
    fn signout_keeps_the_install_language_and_only_delete_all_resets_it() {
        use nj_platform::i18n::Preference;
        let _serial = nj_base::testlock::serial();
        let session = crate::catalog::session::TempSession::new("erase-language");
        struct Restore(Preference);
        impl Drop for Restore {
            fn drop(&mut self) { nj_platform::i18n::set_saved_preference(self.0); }
        }
        let _restore = Restore(nj_platform::i18n::saved_preference());
        crate::catalog::session::save(&crate::catalog::session::Session {
            client_id: "install".into(), account_token: "old".into(), ..Default::default() });
        assert!(crate::catalog::session::set_language(Preference::Be), "setup: a durable language");
        let relaunch = || {
            crate::catalog::session::redirect_for_test(Some(session.path()));
            nj_platform::i18n::set_saved_preference(Preference::System);
            crate::catalog::session::load()
        };
        let mt = unsafe { nj_base::task::MainThread::assume() };
        let mut adapter = SessionAdapter::live_resources_for_test(&mt);
        let mut meta = crate::stores::metadata::MetadataStore::default();

        assert!(adapter.begin_erase(1, false, &mut meta).is_none());
        nj_base::storage_worker::drain_for_test();
        assert!(matches!(adapter.take_erased(&mut meta),
            Some(crate::auth::owner::SessionEvent::Erased { epoch: 1, .. })));
        assert_eq!(nj_platform::i18n::saved_preference(), Preference::Be,
            "sign-out must not change the confirmed next-launch language");
        let signed_out = relaunch();
        assert!(signed_out.account_token.is_empty(), "sign-out still revokes the credential");
        assert_eq!(signed_out.language, Preference::Be,
            "an ordinary sign-out must keep the install-wide language across relaunch");

        nj_platform::i18n::set_saved_preference(Preference::Be);
        assert!(adapter.begin_erase(2, true, &mut meta).is_none());
        nj_base::storage_worker::drain_for_test();
        assert!(matches!(adapter.take_erased(&mut meta),
            Some(crate::auth::owner::SessionEvent::Erased { epoch: 2, .. })));
        assert_eq!(nj_platform::i18n::saved_preference(), Preference::System,
            "Delete all local data resets the confirmed next-launch language");
        assert_eq!(relaunch().language, Preference::System,
            "Delete all local data must not leave the language behind on disk");
    }

    #[test]
    fn erase_retry_delay_doubles_to_its_cap() {
        let delays: Vec<u32> = (1..=8).map(erase_retry_delay).collect();
        assert_eq!(delays, [1_000, 2_000, 4_000, 8_000, 16_000, 30_000, 30_000, 30_000]);
        assert_eq!(erase_retry_delay(u32::MAX), ERASE_RETRY_CAP_MS);
    }

    /// A credential that really survives the clear keeps the erase queued (the revocation is
    /// never dropped), but its retries back off to [`ERASE_RETRY_CAP_MS`] instead of rewriting
    /// the revocation marker and logging every second; once the file can go, the same erase
    /// completes.
    #[test]
    fn a_clear_that_leaves_a_credential_retries_with_capped_backoff_and_never_gives_up() {
        use std::os::unix::fs::PermissionsExt;
        let _serial = nj_base::testlock::serial();
        let session = crate::catalog::session::TempSession::new("erase-capped-backoff");
        crate::catalog::session::save(&crate::catalog::session::Session {
            client_id: "install".into(), account_token: "old".into(), ..Default::default() });
        let file = session.path();
        let dir = file.parent().unwrap().to_path_buf();
        struct Restore(std::path::PathBuf, std::path::PathBuf);
        impl Drop for Restore {
            fn drop(&mut self) {
                let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o700));
                let _ = std::fs::set_permissions(&self.1, std::fs::Permissions::from_mode(0o600));
                crate::app::clock::set_replay(0);
            }
        }
        let _restore = Restore(dir.clone(), file.clone());
        // Neither unlink (directory) nor neutralize (file) is permitted: a real survivor.
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o400)).unwrap();
        crate::app::clock::set_replay(100);
        let mt = unsafe { nj_base::task::MainThread::assume() };
        let mut adapter = SessionAdapter::live_resources_for_test(&mt);
        let mut meta = crate::stores::metadata::MetadataStore::default();
        assert!(adapter.begin_erase(1, false, &mut meta).is_none());
        let mut waits = Vec::new();
        for _ in 0..7 {
            nj_base::storage_worker::drain_for_test();
            assert!(adapter.take_erased(&mut meta).is_none(), "the revocation is retained");
            let due = adapter.erasures.front().expect("the erase stays queued").retry_at;
            waits.push(due.wrapping_sub(crate::app::clock::now()));
            crate::app::clock::set_replay(due.wrapping_sub(1));
            adapter.submit_erase();
            assert!(adapter.erasures.front().unwrap().ticket.is_none(), "no retry before it is due");
            crate::app::clock::set_replay(due);
            adapter.submit_erase();
            assert!(adapter.erasures.front().unwrap().ticket.is_some(), "the due retry runs");
        }
        assert_eq!(waits, [1_000, 2_000, 4_000, 8_000, 16_000, 30_000, 30_000]);
        nj_base::storage_worker::drain_for_test();
        assert!(adapter.take_erased(&mut meta).is_none(), "the eighth attempt fails too");
        assert!(file.exists(), "the credential really survived every attempt");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        crate::app::clock::set_replay(adapter.erasures.front().unwrap().retry_at);
        let completed = adapter.take_erased(&mut meta);
        nj_base::storage_worker::drain_for_test();
        let completed = completed.or_else(|| adapter.take_erased(&mut meta));
        assert!(matches!(completed, Some(crate::auth::owner::SessionEvent::Erased { epoch: 1, .. })),
            "the next due retry retires the file once it can go");
        assert!(!file.exists());
    }

    /// A worker can start as soon as its job is submitted. Native and cache revocation must
    /// therefore precede submission, not merely precede a later completion being delivered.
    #[test]
    fn erase_revokes_in_memory_credentials_before_the_canonical_clear() {
        let source = include_str!("session.rs");
        let begin = source.split("pub(crate) fn begin_erase(").nth(1).unwrap()
            .split("fn submit_erase(").next().unwrap();
        let submitted = begin.find("self.submit_erase()").unwrap();
        assert!(begin.find("crate::catalog::revoke_all()").unwrap() < submitted);
        assert!(begin.find("crate::catalog::session::revoke_cached_session()").unwrap() < submitted);
        let worker = source.split("fn submit_erase(").nth(1).unwrap()
            .split("pub(crate) fn take_erased(").next().unwrap();
        assert!(worker.contains("crate::catalog::session::clear_for_erase(all_local, language)"));
    }

}


//! Production boot capture + Bridge authority tests, with synthetic inputs only.
use super::*;

fn frame(rig: &mut Bridge, d: &mut Dispatcher<AppHost>) {
    d.frame_with(rig, Tick::default(), Vec::new(), Vec::new(), &mut NoTap, false);
    rig.settle_session_io_for_test(d);
}

fn dev_fixture() -> Bridge {
    let saved = crate::catalog::session::Session { client_id: "synthetic-device".into(),
        account_token: "synthetic-saved-a".into(), ..Default::default() };
    let dev = crate::catalog::session::ServerRef { address: "127.0.0.2".into(), port: 32400,
        token: "synthetic-dev-b".into(), ..Default::default() };
    let mut rig = Bridge::for_session_test(super::super::boot::captured_session_for_boot(saved.clone(), Some(dev), Vec::new()));
    // Explicit resource baseline is the actual saved A, not sanitized in-memory auth input.
    rig.session_adapter.fixture_resources().disk = saved;
    rig
}

/// A commit reply that names no commit: the owner refuses it and changes nothing.
fn emit_inert(d: &mut Dispatcher<AppHost>) {
    use crate::auth::owner::{CommitAdmission, CommitReply, SessionEvent};
    d.emit(MachineId::Session, Fx::Deliver(MachineId::Session,
        Delivery::Machine(AppMsg::Session(SessionEvent::Commit(CommitReply {
            req: u32::MAX, epoch: 0, arrival: 0, admission: CommitAdmission::RegistryOnly,
        })))));
}

#[test]
fn erase_retires_a_pending_activation_without_reinstalling_grants() {
    use crate::auth::owner::{BootstrapAuthority, CommitAdmission, CommitReply, CoordinatorAction, SessionEvent};
    for activated in [false, true] {
        let mut rig = dev_fixture();
        let mut d = Dispatcher::<AppHost>::new();
        if activated { execute_session_command(&mut d, crate::auth::SessionCmd::ActivateDevBootstrap); }
        execute_session_command(&mut d, crate::auth::SessionCmd::EraseLocal);
        frame(&mut rig, &mut d);
        let state = rig.session.snapshot_init();
        assert!(matches!(state.authority, BootstrapAuthority::Account));
        assert!(state.persisted.account_token.is_empty());
        assert!(rig.session_adapter.fixture_resources().disk.account_token.is_empty());
        assert!(rig.session_adapter.fixture_resources().registry_writes.is_empty(),
            "cancelled activation cannot execute its registry grant");
        assert_eq!(state.phase, crate::auth::Phase::Deleted);
        let events = &rig.session_adapter.fixture_resources().coordinator_events;
        assert!(matches!(events.as_slice(), [CoordinatorAction::CloseTelemetry, CoordinatorAction::LocalDataErased]));
        let before = rig.session.subhash();
        d.emit(MachineId::Session, Fx::Deliver(MachineId::Session,
            Delivery::Machine(AppMsg::Session(SessionEvent::Commit(CommitReply {
                req: 1, epoch: 1, arrival: 0, admission: CommitAdmission::RegistryOnly,
            })))));
        frame(&mut rig, &mut d);
        assert_eq!(rig.session.subhash(), before);
        assert!(rig.take_session_ready().is_none());
    }
}

/// The boot's server install was refused: the owner says so and hands nothing over.
#[test]
fn a_refused_activation_ends_in_error_without_a_handoff() {
    use crate::auth::owner::{CommitAdmission, CommitReply, SessionEvent};
    let mut rig = dev_fixture();
    let mut d = Dispatcher::<AppHost>::new();
    execute_session_command(&mut d, crate::auth::SessionCmd::ActivateDevBootstrap);
    // Inject an explicit negative resource reply through the real queue, ahead of the real one.
    d.emit(MachineId::Session, Fx::Deliver(MachineId::Session,
        Delivery::Machine(AppMsg::Session(SessionEvent::Commit(CommitReply {
            req: 1, epoch: 1, arrival: 0, admission: CommitAdmission::StaleAuthority,
        })))));
    frame(&mut rig, &mut d);
    assert_eq!(rig.auth_read().0.phase, crate::auth::Phase::Error);
    assert!(rig.session.snapshot_init().pending.is_empty());
    assert!(rig.take_session_ready().is_none());
}

#[test]
fn bridge_cached_session_hash_distinguishes_logical_state_without_ui_damage() {
    let init = crate::auth::SessionInit::captured(Default::default());
    let mut other = init.clone();
    other.next_req = 1;
    let mut a = Bridge::for_session_test(init);
    let b = Bridge::for_session_test(other);
    assert_eq!(a.auth_read().0.phase, b.auth_read().0.phase);
    assert_ne!(a.session_subhash(), b.session_subhash());
    assert_eq!(a.session_subhash(), a.session.subhash());
    assert!(a.session.take_logical_dirty());
    let before = a.session_subhash();
    let read = a.session.publication();
    let mut d = Dispatcher::<AppHost>::new();
    emit_inert(&mut d);
    d.frame_with(&mut a, Tick::default(), Vec::new(), Vec::new(), &mut NoTap, false);
    assert_eq!(a.session_subhash(), before);
    assert!(!a.session.take_logical_dirty());
    assert!(std::sync::Arc::ptr_eq(&read, &a.session.publication()));
}

#[test]
fn carried_dev_ready_is_not_handed_off_after_erase() {
    let mut witnessed = false;
    for remaining in 1..16 {
        let mut rig = dev_fixture();
        let mut d = Dispatcher::<AppHost>::new();
        for _ in 0..crate::ui::dispatch::MAX_STEPS_PRE + crate::ui::dispatch::MAX_STEPS_POST - remaining {
            emit_inert(&mut d);
        }
        execute_session_command(&mut d, crate::auth::SessionCmd::ActivateDevBootstrap);
        frame(&mut rig, &mut d);
        if rig.auth_read().0.phase != crate::auth::Phase::Ready || rig.session_ready.is_some() { continue; }
        witnessed = true;
        execute_session_command(&mut d, crate::auth::SessionCmd::EraseLocal);
        frame(&mut rig, &mut d);
        assert_eq!(rig.auth_read().0.phase, crate::auth::Phase::Deleted);
        assert!(rig.take_session_ready().is_none());
        break;
    }
    assert!(witnessed, "actual Ready effect must be carried after activation ACK");
}

struct Cleanup<'a>(&'a nj_base::task::MainThread);

impl Drop for Cleanup<'_> {
    fn drop(&mut self) {
        crate::catalog::reset_servers_for_test();
        crate::catalog::session::ProfilePublisher::new(self.0).publish(None, 0);
    }
}

#[test]
fn dev_native_activation_is_ephemeral() {
    use crate::auth::owner::ReadyInstall;
    use crate::catalog::session::{self, Session, ServerRef, SourceRef};
    let _lock = nj_base::testlock::serial();
    let mt = unsafe { nj_base::task::MainThread::assume() };
    for saved_account in [false, true] {
        let tmp = session::TempSession::new("dev-bootstrap-owner");
        let _cleanup = Cleanup(&mt);
        tmp.assert_only_target();
        crate::catalog::reset_servers_for_test();
        let saved = Session { client_id: "synthetic-device".into(),
            account_token: if saved_account { "synthetic-account-a".into() } else { String::new() },
            ..Default::default() };
        if saved_account { session::save(&saved); }
        else { std::fs::remove_file(tmp.path()).unwrap(); }
        let before = std::fs::read(tmp.path()).ok();
        let primary = ServerRef { address: "127.0.0.2".into(), port: 32400,
            origin_url: "http://127.0.0.2:32400".into(), token: "synthetic-pms-b".into(),
            tier: Some(crate::catalog::probe::Location::Local), ..Default::default() };
        let extra = SourceRef { machine_id: "synthetic-extra".into(), name: "Synthetic extra".into(),
            address: "192.0.2.3".into(), port: 32400,
            origin_url: "https://192-0-2-3.synthetic.plex.direct:32400".into(),
            token: "synthetic-extra-token".into(), shared_by: "Synthetic owner".into(), owned: false,
            tier: Some(crate::catalog::probe::Location::Remote), ..Default::default() };
        let init = super::super::boot::captured_session_for_boot(saved, Some(primary), vec![extra.clone()]);
        let mut rig = Bridge::for_session_test(init);
        rig.session_adapter = super::super::adapters::session::SessionAdapter::live_resources_for_test(&mt);
        let mut d = Dispatcher::<AppHost>::new();
        execute_session_command(&mut d, crate::auth::SessionCmd::ActivateDevBootstrap);
        assert_eq!(crate::catalog::server_ids().count(), 0);
        assert!(rig.take_session_ready().is_none());
        frame(&mut rig, &mut d);
        let ready = rig.take_session_ready().unwrap();
        assert_eq!(ready.token, "synthetic-pms-b");
        assert!(matches!(ready.install, ReadyInstall::AlreadyInstalled));
        assert!(rig.take_session_ready().is_none());
        assert!(session::current().is_none());
        assert_eq!(session::current_gen(), rig.session.snapshot_init().profile_scope.0);
        let ids: Vec<_> = crate::catalog::server_ids().collect();
        assert_eq!(ids.len(), 2);
        assert_eq!(crate::catalog::client_for(ids[0]).unwrap().origin().host(), "127.0.0.2");
        let shared = crate::catalog::client_for(ids[1]).unwrap();
        assert_eq!(shared.machine_id(), extra.machine_id);
        assert_eq!(shared.origin().base(), extra.origin_url);
        assert_eq!(shared.resolve_pin(), extra.resolve_pin().as_ref());
        assert_eq!(shared.link(), extra.tier);
        let facts = crate::catalog::server_facts(ids[1]).unwrap();
        assert_eq!(facts.name, extra.name);
        assert_eq!(facts.handle, extra.shared_by);
        assert_eq!(facts.owned, extra.owned);
        assert_eq!(std::fs::read(tmp.path()).ok(), before, "activation must neither save A/B nor mint a file");
        let scope = rig.session.snapshot_init().profile_scope;
        execute_session_command(&mut d, crate::auth::SessionCmd::ActivateDevBootstrap);
        frame(&mut rig, &mut d);
        assert_eq!(rig.session.snapshot_init().profile_scope.0, scope.0);
        assert!(rig.take_session_ready().is_none());
    }
}

#[test]
fn dev_boot_capture_cannot_keep_saved_account_as_worker_authority() {
    use crate::catalog::session::{Session, ServerRef, UserRef};
    let saved = Session { client_id: "synthetic-client".into(), account_token: "synthetic-account-a".into(),
        user: UserRef { uuid: "synthetic-a".into(), token: "synthetic-profile-a".into(), ..Default::default() },
        ..Default::default() };
    let dev = ServerRef { address: "127.0.0.2".into(), port: 32400,
        origin_url: "http://127.0.0.2:32400".into(), token: "synthetic-pms-b".into(), ..Default::default() };
    // This is the same capture function actual boot uses before creating its sole Bridge.
    let init = super::super::boot::captured_session_for_boot(saved, Some(dev), Vec::new());
    let rig = Bridge::for_session_test(init);
    let state = rig.session.snapshot_init();
    assert!(state.persisted.account_token.is_empty(), "dev B must not inherit saved A's worker authority");
    assert!(state.persisted.user.token.is_empty());
}

//! Folder pages on the navigation stack: the Library's Folders listing opens a folder as a page of
//! its own, a sub-folder pushes another, and BACK walks up one level at a time until the Library.

use super::*;
use super::test_support::tick;
use crate::catalog::collections::CollectionRef;
use crate::catalog::ServerId;

fn folder(rk: &str, name: &str) -> AppArg {
    AppArg::Content(ContentArg::Collection(CollectionRef::folder(ServerId::UNSET, rk, 1, name)))
}

fn top(d: &Dispatcher<AppHost>) -> AppArg {
    d.nav.top_page().expect("a page on top").arg.clone()
}

/// Two folders deep and back: each BACK pops one folder page, and the folder underneath is the
/// one the store serves again — the page that was opened, not a fresh listing of something else.
#[test]
fn back_walks_up_one_folder_at_a_time() {
    let _guard = nj_base::testlock::serial();
    let mut d = Dispatcher::<AppHost>::new();
    let mut rig = Bridge::for_test(|| 0);
    let mut n = 0u32;
    let mut frames = |d: &mut Dispatcher<AppHost>, rig: &mut Bridge, count: u32| {
        for _ in 0..count { frame(d, rig, tick(n), vec![]); n += 1; }
    };
    show_page(&mut d, AppArg::Library);
    frames(&mut d, &mut rig, 4);
    nav_push(&mut d, folder("60001", "Animazione"));
    frames(&mut d, &mut rig, 30);
    assert!(top(&d) == folder("60001", "Animazione"));
    nav_push(&mut d, folder("60002", "Asterix"));
    frames(&mut d, &mut rig, 30);
    assert!(top(&d) == folder("60002", "Asterix"));
    assert_eq!(rig.stores.collection_view().current().map(|c| (c.id.rk.clone(), c.id.folder)),
        Some(("60002".into(), true)));

    d.request(MachineId::Nav, NavOp::Pop);
    frames(&mut d, &mut rig, 30);
    assert!(top(&d) == folder("60001", "Animazione"), "BACK goes up one folder");
    assert_eq!(rig.stores.collection_view().current().map(|c| c.id.rk.clone()), Some("60001".into()));

    d.request(MachineId::Nav, NavOp::Pop);
    frames(&mut d, &mut rig, 30);
    assert!(top(&d) == AppArg::Library, "and the last BACK ends on the library");
}

//! **Another Jellyfin client controls this television**: the loop's half. Each frame it says what
//! should be connected (`stores::remote_control` does the rest) and turns what arrived into the
//! requests the player page makes of its own keys, so that a command and a key take one way from
//! there (`playback::player_requests`). A title to play takes the way of Play on its own page
//! (`content::play_chosen`), whatever page the viewer is on.
use super::*;
use crate::catalog::session::RemoteControlMode;
use crate::jf::remote_control::Command;
use crate::screens::registry::PlayerReq;
use crate::stores::remote_control::Target;

/// What should be connected now: the sign-in in use, while the viewer allows it and the app is on
/// screen.
pub(super) fn wanted(app: &App) -> Option<Target> {
    // A controlled replay's every input is on its tape, and a command is not.
    if app.boot_initial.is_some() || app.pages.nav.suspended || crate::catalog::session::peek().remote_control == RemoteControlMode::Off {
        return None;
    }
    Target::current()
}

/// Is the program that holds the connection while the app is closed to stay (`stores::remote_control::closed`)?
pub(super) fn stays_closed(app: &App) -> bool {
    app.boot_initial.is_none() && crate::catalog::session::peek().remote_control == RemoteControlMode::Always && crate::jf::store::current().is_some()
}

/// One frame.
pub(super) fn step(app: &mut App, now: u32) -> Vec<PlayerReq> {
    let wanted = wanted(app);
    let stays_closed = stays_closed(app);
    let on_screen = !app.pages.nav.suspended;
    app.remote_control.tick(now, wanted, stays_closed, on_screen).into_iter().filter_map(|command| carry_out(app, command, now)).collect()
}

pub(super) fn carry_out(app: &mut App, command: Command, now: u32) -> Option<PlayerReq> {
    if let Command::Play(play) = command {
        if let Some(why) = refusal(app) {
            log(&format!("remote control: Play refused: {why}"));
            return None;
        }
        // Whoever chose a title for the signed-in user has said who is watching: the user is picked as
        // a launcher's link picks one, and the title starts from their Home. A launcher's own link that
        // still waits gives way to this later choice.
        app.deep_link = matches!(app.route(), AppArg::Profiles).then(crate::jf::store::current).flatten()
            .map(|user| super::deep_link::Pending::for_user(&user.user_id));
        app.remote_control.look_up(play);
        return None;
    }
    if command == Command::Stop {
        app.remote_control.drop_look_up();
        super::content::drop_held_feature();
    }
    let Some(player) = super::bridge::player_mut(&mut app.pages) else {
        log(&format!("remote control: {command:?}, but nothing is playing"));
        return None;
    };
    log(&format!("remote control: {command:?}"));
    // Whoever holds the other device is there, as somebody who presses a key is.
    app.last_input = now;
    let request = player.remote_command(&app.player.session, app.bridge.metadata_view(), command, now);
    if matches!(request, Some(PlayerReq::CommitTrack(_))) {
        // A track picked in the menu closes it, and an open menu would go on showing the last pick.
        super::bridge::dismiss_player_overlays(&mut app.pages);
    }
    request
}

/// Why nothing may be started on the page in front of the viewer: it asks something that only
/// somebody at the television can answer.
fn refusal(app: &App) -> Option<&'static str> {
    match app.route() {
        AppArg::Login => Some("the sign-in page is up"),
        AppArg::Onboard => Some("the first-run pages are up"),
        _ => super::bridge::consent_up(&app.pages).then_some("the first-run pages are up"),
    }
}

/// Play the title that was chosen, once the server has said what it is. A page change under way
/// ends first, because the player goes over the page the viewer arrives at, and so does a link, which
/// is still on its way to one.
pub(super) fn play_looked_up(app: &mut App, now: u32) {
    if super::bridge::page_changes(&app.pages) {
        return;
    }
    let refused = match refusal(app) {
        None if app.deep_link.is_some() => return,
        None if matches!(app.route(), AppArg::Profiles) => Some("nobody was picked"),
        why => why,
    };
    let Some(answer) = app.remote_control.looked_up() else { return };
    let chosen = match refused {
        Some(why) => Err(why.to_owned()),
        None => answer,
    };
    match chosen {
        Ok(chosen) => {
            log(&format!("remote control: Play rk={} from {} s", chosen.movie.rk, chosen.start_ns / 1_000_000_000));
            app.last_input = now;
            super::content::play_chosen(app, chosen, now);
        }
        Err(why) => log(&format!("remote control: Play refused: {why}")),
    }
}

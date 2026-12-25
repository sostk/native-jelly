//! **What the screensaver shows**: full-screen artwork of the viewer's films and series, one at a time,
//! slowly growing, with the title in the lower left and lower right corner in turn. The app's name stands
//! in where there is no artwork: on a page before a viewer is chosen, until the libraries on Home are
//! known, with an empty library, or when the server does not answer.
//!
//! [`Slides`] decides, on the frame's clock; [`Library`] is what it needs of the app: a batch of titles,
//! and their pictures through the image store every page uses. It holds the picture on screen and the one
//! after it, and lets go of each once it has faded out, so the pictures of the page underneath stay loaded
//! as far as the store's limit allows.

use crate::catalog::ServerId;
use crate::ui::consts::{MARGIN_X, SCR_H, SCR_W};
use crate::ui::hero_logo::{band_h, HeroLogo, LogoRung};
use crate::ui::label::HAlign;
use crate::ui::{theme, tex, Crop, Painter, Rect};
use nj_base::eventlog::log;
use std::sync::mpsc::{Receiver, TryRecvError};

/// How long a picture, or the name in one place, stays: its fade in is part of it.
pub(super) const STAY_MS: u32 = 15_000;
/// One picture fades in over the last one.
const FADE_MS: u32 = 1_000;
/// The name's own fades, at both ends of its stay.
const NAME_FADE_MS: u32 = 600;
/// The screen stays black this long before the name stands in for a picture that has not come.
const NAME_AFTER_MS: u32 = 3_000;
/// How long a picture that is ready waits for its logo; after that the title is text for that stay.
const LOGO_GRACE_MS: u32 = 1_500;
/// A picture whose download takes longer than this is passed over: the image store goes on trying by itself.
const PICTURE_MS: u32 = 10_000;
/// So many pictures in a row that did not come: the server is not well, and it is left alone for a while.
const MISSES: u32 = 3;
/// At least this long between two asks for titles.
const ASK_MS: u32 = 120_000;
/// Titles asked for at once: a quarter of an hour of them.
pub(super) const BATCH: usize = 60;
/// The request box: the size of the screen, as the detail page asks for its artwork.
const ART: (i32, i32) = (1920, 1080);
/// The black over everything a picture comes with, its title and logo too: a white logo would else be
/// the brightest thing in a dark room. It is only ever drawn; the television's own brightness is left alone.
const DIM: f32 = 0.5;
/// The black at the foot of a picture, under its title: `(y, alpha)`, straight between them. A white title is
/// then at least three times as bright as the whitest picture behind it. It begins gently, because on a pale
/// picture one straight ramp that is deep enough shows its beginning as a line.
const FOOT: [(f32, f32); 3] = [(240.0, 0.0), (560.0, 0.22), (SCR_H, 0.75)];
/// A picture grows by a tenth in half a minute, around the centre of the screen and at an even pace, for
/// as long as any of it is seen.
const ZOOM_PER_MS: f32 = 0.1 / 30_000.0;
/// It moves in steps of this, 15 a second. A corner is then never more than a quarter of a pixel off, which
/// is what [`nj_machine::idle`] takes for the least the screen can show.
const ZOOM_STEP_MS: u32 = 1_000 / 15;
/// The column a logo may fill, and a title in text, which is one line.
const LOGO_W: f32 = 820.0;
const TITLE_W: f32 = 1400.0;

/// The name's places are the cells of this grid over the safe frame.
const COLS: u32 = 4;
const ROWS: u32 = 5;
const CELLS: u32 = COLS * ROWS;
/// Cells moved per stay: coprime with [`CELLS`], so every cell is lit for the same time, and never
/// onto a neighbour in the same row or column.
const STRIDE: u32 = 7;

/// Where the app's name is and how bright.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct Look { x: f32, y: f32, alpha: f32 }

/// The name `ms` after it came up. A function of time alone.
fn look(ms: u32) -> Look {
    let cell = (ms / STAY_MS).wrapping_mul(STRIDE) % CELLS;
    let (w, h) = ((SCR_W - 2.0 * MARGIN_X) / COLS as f32, (SCR_H - 2.0 * MARGIN_X) / ROWS as f32);
    let at = ms % STAY_MS;
    let edge = at.min(STAY_MS - at).min(NAME_FADE_MS);
    Look {
        x: MARGIN_X + w * ((cell % COLS) as f32 + 0.5),
        y: MARGIN_X + h * ((cell / COLS) as f32 + 0.5),
        alpha: edge as f32 / NAME_FADE_MS as f32,
    }
}

/// One title to show.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Slide {
    pub(super) sid: ServerId,
    pub(super) rk: String,
    pub(super) title: String,
    pub(super) art: String,
    /// It has a logo to stand for the title.
    pub(super) logo: bool,
    /// The store did not have the picture (or the logo) before this slide asked for it, so it is this
    /// slide's to let go of. `None` until it has asked.
    own_art: Option<bool>,
    own_logo: Option<bool>,
}

impl Slide {
    pub(super) fn new(sid: ServerId, rk: String, title: String, art: String, logo: bool) -> Self {
        Self { sid, rk, title, art, logo, own_art: None, own_logo: None }
    }
    fn same_art(&self, other: &Slide) -> bool {
        self.sid == other.sid && self.art == other.art
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Picture { Waiting, Ready, Failed }

/// The artwork and the logo of one slide.
#[derive(Clone, Copy)]
pub(super) struct Pictures { pub(super) art: Picture, pub(super) logo: Picture }

/// What an ask brought.
#[derive(Default)]
pub(super) struct Titles {
    pub(super) slides: Vec<Slide>,
    /// These are all there are, so there is no use in asking again.
    pub(super) all: bool,
}

pub(super) trait Library {
    /// Whether it is known which libraries may be drawn from. Until then nothing is asked for.
    fn known(&self) -> bool;
    /// Ask for titles in random order, off this thread; `None` when the ask could not start.
    fn ask(&mut self) -> Option<Receiver<Titles>>;
    /// Want this slide's pictures: starts their download the first time, keeps them loaded after that.
    fn want(&mut self, slide: &mut Slide) -> Pictures;
    fn release(&mut self, slide: &Slide);
}

/// A slide in its corner, and since when it has been there.
struct Placed { slide: Slide, right: bool, since: u32 }

/// How much larger than the screen a picture is that came up `ms` ago.
fn zoom(ms: u32) -> f32 {
    1.0 + (ms / ZOOM_STEP_MS * ZOOM_STEP_MS) as f32 * ZOOM_PER_MS
}

/// What a frame depends on. The screensaver asks for a frame only when this moves.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct Scene {
    turned: Option<u32>,
    showing: bool,
    /// How far the last turn has come, 0 to 1.
    turn: f32,
    /// The size of the picture that leaves and of the one on screen.
    zoom: [Option<f32>; 2],
    name: Option<Look>,
}

pub(super) struct Slides {
    started: u32,
    titles: Titles,
    next: usize,
    answer: Option<Receiver<Titles>>,
    asked: Option<u32>,
    /// It is certain that there is nothing to show for now.
    barren: bool,
    /// The slide after the one on screen; since when its artwork is on its way; and when it was ready.
    front: Option<Slide>,
    front_since: u32,
    front_ready: Option<u32>,
    misses: u32,
    showing: Option<Placed>,
    leaving: Option<Placed>,
    turned: Option<u32>,
    right: bool,
    name_since: Option<u32>,
}

impl Slides {
    pub(super) fn new(now: u32) -> Self {
        Self {
            started: now, titles: Titles::default(), next: 0, answer: None, asked: None, barren: false,
            front: None, front_since: now, front_ready: None, misses: 0, showing: None, leaving: None, turned: None, right: false, name_since: None,
        }
    }

    /// One iteration. Before a viewer is chosen it is the name alone, whatever was on screen.
    pub(super) fn step(&mut self, now: u32, lib: &mut dyn Library, viewer_chosen: bool) {
        if !viewer_chosen {
            if self.showing.is_some() || self.leaving.is_some() || self.front.is_some() || !self.titles.slides.is_empty() || self.answer.is_some() {
                std::mem::replace(self, Self::new(now)).end(lib);
            }
            self.name_from(now);
            return;
        }
        let since_turn = self.turned.map(|t| now.wrapping_sub(t));
        if since_turn.is_none_or(|ms| ms >= FADE_MS) {
            if let Some(gone) = self.leaving.take() {
                self.let_go(&gone.slide, lib);
            }
            if self.showing.is_some() {
                self.name_since = None;
            }
        }
        self.land();
        self.pick(now, lib);
        for held in [&mut self.showing, &mut self.leaving].into_iter().flatten() {
            lib.want(&mut held.slide);
        }
        let ready = self.ready(now, lib);
        if let Some(logo) = ready.filter(|_| self.leaving.is_none() && self.may_turn(since_turn)) {
            self.leaving = self.showing.take();
            self.showing = self.front.take().map(|slide| Placed { slide: Slide { logo, ..slide }, right: self.right, since: now });
            self.misses = 0;
            self.front_ready = None;
            self.right = !self.right;
            self.barren = false;
            self.turned = Some(now);
            log("screensaver: picture");
        } else if self.showing.is_some() && since_turn.is_some_and(|ms| ms >= 2 * STAY_MS) {
            // Nothing new came for a whole stay: this picture has been lit long enough.
            self.leaving = self.showing.take();
            self.turned = Some(now);
            self.name_from(now);
        }
        if self.showing.is_none() && (self.barren || now.wrapping_sub(self.started) >= NAME_AFTER_MS) {
            self.name_from(now);
        }
    }

    fn name_from(&mut self, now: u32) {
        if self.name_since.is_none() {
            self.name_since = Some(now);
            log("screensaver: name");
        }
    }

    /// Take the answer of an ask that has landed.
    fn land(&mut self) {
        let Some(answer) = &self.answer else { return };
        match answer.try_recv() {
            Err(TryRecvError::Empty) => return,
            Ok(titles) if !titles.slides.is_empty() => (self.titles, self.next) = (titles, 0),
            Ok(_) | Err(TryRecvError::Disconnected) => {
                log("screensaver: no titles");
                self.nothing();
            }
        }
        self.answer = None;
    }

    fn nothing(&mut self) {
        (self.titles, self.next, self.misses) = (Titles::default(), 0, 0);
        self.barren = true;
    }

    /// Choose the slide to load next, or ask for more titles.
    fn pick(&mut self, now: u32, lib: &mut dyn Library) {
        // Not during a turn: that would hold three pictures at once.
        if self.front.is_some() || self.answer.is_some() || self.leaving.is_some() {
            return;
        }
        if self.next >= self.titles.slides.len() {
            if !self.titles.all && lib.known() && self.asked.is_none_or(|at| now.wrapping_sub(at) >= ASK_MS) {
                self.asked = Some(now);
                self.answer = lib.ask();
                if self.answer.is_none() { self.nothing(); }
                return;
            }
            self.next = 0; // from the top
        }
        let Some(slide) = self.titles.slides.get(self.next).cloned() else { return };
        self.next += 1;
        let on_screen = self.showing.as_ref().is_some_and(|s| s.slide.same_art(&slide));
        if !on_screen || self.titles.slides.len() == 1 {
            (self.front, self.front_since) = (Some(slide), now);
        }
    }

    /// Whether the next slide could go up now, and if so whether with its logo.
    fn ready(&mut self, now: u32, lib: &mut dyn Library) -> Option<bool> {
        let front = self.front.as_mut()?;
        let pictures = lib.want(front);
        // The image store starts one of these at a time: waiting for another to finish is not this one's fault.
        if pictures.art == Picture::Ready || front.own_art.is_none() {
            self.front_since = now;
        }
        if pictures.art == Picture::Ready {
            let waited = now.wrapping_sub(*self.front_ready.get_or_insert(now));
            let logo = front.logo && pictures.logo == Picture::Ready;
            return (logo == front.logo || waited >= LOGO_GRACE_MS).then_some(logo);
        }
        self.front_ready = None;
        if pictures.art == Picture::Failed || now.wrapping_sub(self.front_since) >= PICTURE_MS {
            self.miss(lib);
        }
        None
    }

    /// The next slide's picture did not come: go on without that title.
    fn miss(&mut self, lib: &mut dyn Library) {
        let Some(front) = self.front.take() else { return };
        log("screensaver: picture failed");
        let on_screen = [&self.showing, &self.leaving].into_iter().flatten().any(|p| p.slide.same_art(&front));
        if !on_screen { lib.release(&front); }
        self.titles.slides.retain(|s| !s.same_art(&front));
        self.next = self.next.saturating_sub(1);
        self.misses += 1;
        if self.misses >= MISSES || self.titles.slides.is_empty() {
            self.nothing();
        }
    }

    fn may_turn(&self, since_turn: Option<u32>) -> bool {
        let same = match (&self.showing, &self.front) {
            (Some(on), Some(next)) => on.slide.same_art(next),
            _ => false,
        };
        !same && since_turn.is_none_or(|ms| ms >= STAY_MS)
    }

    /// Release a slide, unless the next one is the same picture (a library with one title).
    fn let_go(&mut self, gone: &Slide, lib: &mut dyn Library) {
        match &mut self.front {
            Some(front) if front.same_art(gone) => {
                front.own_art = gone.own_art;
                front.own_logo = gone.own_logo.or(front.own_logo);
            }
            _ => lib.release(gone),
        }
    }

    /// The screensaver is over.
    pub(super) fn end(mut self, lib: &mut dyn Library) {
        let placed: Vec<Slide> = [self.showing.take(), self.leaving.take()].into_iter().flatten().map(|p| p.slide).collect();
        for slide in placed {
            self.let_go(&slide, lib);
        }
        if let Some(front) = self.front.take() {
            lib.release(&front);
        }
    }

    pub(super) fn scene(&self, now: u32) -> Scene {
        let turn = self.turned.map_or(1.0, |t| now.wrapping_sub(t).min(FADE_MS) as f32 / FADE_MS as f32);
        let name = self.name_since.map(|t| {
            let look = look(now.wrapping_sub(t));
            Look { alpha: if self.showing.is_some() { look.alpha * (1.0 - turn) } else { look.alpha }, ..look }
        });
        let zoom = [&self.leaving, &self.showing].map(|p| p.as_ref().map(|p| zoom(now.wrapping_sub(p.since))));
        Scene { turned: self.turned, showing: self.showing.is_some(), turn, zoom, name }
    }

    /// Over a black screen.
    pub(super) fn draw(&self, p: Painter, scene: &Scene) {
        let (gone, come) = (self.leaving.as_ref(), self.showing.as_ref());
        let [gone_zoom, come_zoom] = scene.zoom.map(|z| z.unwrap_or(1.0));
        // Under a picture that fades in the last one stays whole, so the two never let the black through.
        let old = if come.is_some() { 1.0 } else { 1.0 - scene.turn };
        for (placed, alpha, zoom) in [(gone, old, gone_zoom), (come, scene.turn, come_zoom)] {
            if let Some(placed) = placed { artwork(p.alpha(alpha), &placed.slide, zoom); }
        }
        if gone.is_some() || come.is_some() {
            for [(y0, a0), (y1, a1)] in [[FOOT[0], FOOT[1]], [FOOT[1], FOOT[2]]] {
                p.rect(Rect::new(0.0, y0, SCR_W, y1 - y0), 0.0, theme::scrim_black(a0), theme::scrim_black(a1), 0.0);
            }
        }
        for (placed, alpha) in [(gone, 1.0 - scene.turn), (come, scene.turn)] {
            if let Some(placed) = placed { title(p.alpha(alpha), placed); }
        }
        if gone.is_some() || come.is_some() {
            p.rect(Rect::FULL, 0.0, theme::scrim_black(DIM), theme::scrim_black(DIM), 0.0);
        }
        if let Some(name) = scene.name {
            app_name(p.alpha(name.alpha), &name);
        }
    }
}

/// The middle `1 / zoom` of a window into a picture: filling the same place it is `zoom` times as large.
fn zoomed([u, v, w, h]: [f32; 4], zoom: f32) -> [f32; 4] {
    let (zw, zh) = (w / zoom, h / zoom);
    [u + (w - zw) * 0.5, v + (h - zh) * 0.5, zw, zh]
}

fn artwork(p: Painter, slide: &Slide, zoom: f32) {
    let (id, w, h) = tex::resolve_wh_on(slide.sid.raw(), &slide.art, ART.0, ART.1, false);
    if id != 0 {
        p.tex_uv(id, zoomed(Rect::FULL.cover_uv(w, h, Crop::Centre), zoom), Rect::FULL, 0.0, theme::TINT_WHITE);
    }
}

fn title(p: Painter, placed: &Placed) {
    let h = band_h(LogoRung::Hero);
    let (rk, w) = if placed.slide.logo { (placed.slide.rk.as_str(), LOGO_W) } else { ("", TITLE_W) };
    let x = if placed.right { SCR_W - MARGIN_X - w } else { MARGIN_X };
    HeroLogo::new(placed.slide.sid.raw(), rk, &placed.slide.title, LogoRung::Hero)
        .align(if placed.right { HAlign::Right } else { HAlign::Left })
        .draw(p, Rect::new(x, SCR_H - MARGIN_X - h, w, h), &nj_gfx::text::TtfMeasure);
}

fn app_name(p: Painter, at: &Look) {
    let Ok(name) = std::ffi::CString::new(crate::catalog::identity::PRODUCT) else { return };
    let y = nj_gfx::text::text_vcenter_y(theme::size::DISPLAY, 1, at.y);
    p.text(name.as_ptr(), at.x, y, theme::size::DISPLAY, theme::TEXT_TERTIARY, 1, 1);
}

/// The signed-in viewer's own library.
pub(super) struct Viewer {
    /// One entry per request: a library, or `None` for all of them in one. No list: not known yet.
    sections: Option<Vec<Option<i64>>>,
}

impl Viewer {
    /// The libraries the viewer keeps on Home: one taken off it does not come back here.
    pub(super) fn on(directory: crate::stores::browse::DirectoryView<'_>) -> Self {
        Self { sections: home_sections(crate::catalog::current_server(), directory.favorite_sections()) }
    }
}

/// [`Viewer::sections`]. A server that has named no library yet may have one that is off Home.
fn home_sections(server: ServerId, favorites: &[(ServerId, i64, bool)]) -> Option<Vec<Option<i64>>> {
    let ours: Vec<_> = favorites.iter().filter(|(sid, ..)| *sid == server).collect();
    if ours.is_empty() {
        return None;
    }
    if ours.iter().all(|(.., on)| *on) {
        return Some(vec![None]);
    }
    Some(ours.iter().filter(|(.., on)| *on).map(|(_, section, _)| Some(*section)).collect())
}

/// One answer from the libraries' own, a title from each in turn, so a small one shows up beside a large
/// one. A library that did not answer is `None`; one that gave less than it was asked for has no more.
fn merge(libraries: Vec<Option<Vec<Option<Slide>>>>, each: usize) -> Titles {
    let all = libraries.iter().all(|l| l.as_ref().is_some_and(|items| items.len() < each));
    let mut lists: Vec<_> = libraries.into_iter().flatten().map(|items| items.into_iter().flatten()).collect();
    let mut slides = Vec::new();
    loop {
        let round: Vec<Slide> = lists.iter_mut().filter_map(Iterator::next).collect();
        if round.is_empty() { break; }
        slides.extend(round);
    }
    Titles { slides, all }
}

impl Library for Viewer {
    fn known(&self) -> bool { self.sections.is_some() }
    fn ask(&mut self) -> Option<Receiver<Titles>> {
        let client = crate::catalog::client_opt()?;
        let sid = crate::catalog::current_server();
        let sections = self.sections.clone().filter(|s| !s.is_empty())?;
        let (reply, answer) = std::sync::mpsc::channel();
        let each = BATCH.div_ceil(sections.len());
        nj_base::task::spawn_small("screensaver titles", move || {
            let Some(jf) = client.jf() else { return };
            let libraries = sections.into_iter().map(|section| {
                Some(jf.random_backdrops(section, each as i64)?.iter().map(|it| slide_of(sid, it)).collect())
            }).collect();
            let _ = reply.send(merge(libraries, each));
        }).then_some(answer)
    }

    fn want(&mut self, slide: &mut Slide) -> Pictures {
        let sid = slide.sid.raw();
        // The first request says whether anyone had the picture already; `Full` is to ask again.
        let first = |own: &mut Option<bool>, warm: &dyn Fn() -> tex::Warm| {
            if own.is_none() {
                *own = match warm() { tex::Warm::Known => Some(false), tex::Warm::Claimed => Some(true), tex::Warm::Full => None };
            }
            own.is_some()
        };
        let mut art = Picture::Waiting;
        if first(&mut slide.own_art, &|| tex::warm_on(sid, &slide.art, ART.0, ART.1, false)) {
            if tex::resolve_on(sid, &slide.art, ART.0, ART.1, false) != 0 { art = Picture::Ready; }
            else if tex::failed_on(sid, &slide.art, ART.0, ART.1, false) { art = Picture::Failed; }
        }
        let mut logo = Picture::Waiting;
        if slide.logo && slide.own_art.is_some() && first(&mut slide.own_logo, &|| tex::logo_warm(sid, &slide.rk))
            && tex::logo_src(sid, &slide.rk).is_some() {
            logo = Picture::Ready;
        }
        // Its title is text now, and a logo still on its way would keep the next picture from starting.
        if !slide.logo && slide.own_logo.take() == Some(true) {
            tex::logo_forget(sid, &slide.rk);
        }
        Pictures { art, logo }
    }

    fn release(&mut self, slide: &Slide) {
        if slide.own_art == Some(true) { tex::forget_on(slide.sid.raw(), &slide.art, ART.0, ART.1, false); }
        if slide.own_logo == Some(true) { tex::logo_forget(slide.sid.raw(), &slide.rk); }
    }
}

fn slide_of(sid: ServerId, it: &crate::jf::models::BaseItemDto) -> Option<Slide> {
    use crate::jf::{ids, images};
    let art = images::backdrop(it);
    if art.is_empty() { return None; }
    images::note_logo(it);
    Some(Slide::new(sid, ids::intern(&it.id).to_string(), it.name.clone(), art, it.image_tags.contains_key("Logo")))
}

#[cfg(test)]
#[path = "slides_tests.rs"]
mod tests;

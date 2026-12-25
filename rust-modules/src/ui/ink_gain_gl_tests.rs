//! [`InkGain`] in real GL pixels: the subtitles and the controls over them, each with a gain of its
//! own. Run explicitly under a display (xvfb-run on Linux); ordinary host tests have no GL context.
use super::*;
use nj_gfx::gfx;
use std::ffi::c_void;

extern "C" {
    fn SDL_Init(flags: u32) -> c_int;
    fn SDL_GL_SetAttribute(attr: c_int, value: c_int) -> c_int;
    fn SDL_CreateWindow(title: *const c_char, x: c_int, y: c_int, w: c_int, h: c_int, flags: u32) -> *mut c_void;
    fn SDL_GL_CreateContext(window: *mut c_void) -> *mut c_void;
    fn glViewport(x: c_int, y: c_int, w: c_int, h: c_int);
    fn glReadPixels(x: c_int, y: c_int, w: c_int, h: c_int, format: u32, ty: u32, pixels: *mut c_void);
}

unsafe fn open_gl() {
    assert_eq!(SDL_Init(0x20), 0, "SDL video initialization");
    // GLES2, like the simulator and the television, and the surface alpha the picture shows through
    for (attr, value) in [(21, 4), (17, 2), (18, 0), (3, 8)] {
        assert_eq!(SDL_GL_SetAttribute(attr, value), 0);
    }
    let window = SDL_CreateWindow(c"ink gain".as_ptr(), 0, 0, 1920, 1080, 0x2 | 0x8);
    assert!(!window.is_null() && !SDL_GL_CreateContext(window).is_null(), "GL context");
    nj_base::surface::probe(window);
    gfx::init_gl();
    gfx::init_image();
    let (x, y, w, h) = nj_base::surface::viewport();
    glViewport(x, y, w, h);
}

const W: usize = 1920;
const H: usize = 1080;

/// The frame `draw` leaves on the player's transparent clear, top row first.
fn frame(draw: impl FnOnce()) -> Vec<[u8; 4]> {
    gfx::frame_clear_through();
    draw();
    let mut rows = vec![0u8; W * H * 4];
    // SAFETY: the buffer holds the whole 1920x1080 window, RGBA8.
    unsafe { glReadPixels(0, 0, W as c_int, H as c_int, 0x1908, 0x1401, rows.as_mut_ptr().cast()) };
    rows.chunks_exact(W * 4).rev().flat_map(|row| row.chunks_exact(4)).map(|p| [p[0], p[1], p[2], p[3]]).collect()
}

/// A cue: a white glyph block with its black outline, half of it under the panel of [`controls`].
fn subtitles(white: u32, light: f32) {
    let _own = InkGain::enter(1.0);
    let p = Painter::root();
    p.rect(Rect::new(296.0, 696.0, 808.0, 108.0), 0.0, theme::scrim_black(0.85), theme::scrim_black(0.85), 0.0);
    p.tex(white, Rect::new(300.0, 700.0, 800.0, 100.0), 0.0, [light, light, light, 1.0]);
}

/// The ways a control reaches GL: a black scrim, a translucent panel, a lit opaque face, a focused
/// picture and a focused disc with their glass edge and shadow.
fn controls(white: u32, picture: u32) {
    let p = Painter::root();
    p.rect(Rect::new(0.0, 740.0, 1920.0, 340.0), 0.0, theme::scrim_black(0.0), theme::scrim_black(0.6), 0.0);
    p.rect_rimmed(Rect::new(700.0, 600.0, 500.0, 300.0), 28.0, [0.9, 0.7, 0.5, 0.5], [0.5, 0.7, 0.9, 0.5], [1.0, 1.0, 1.0, 0.3], 0.2);
    p.face_rimmed(Rect::new(320.0, 760.0, 200.0, 60.0), 30.0, None, theme::ACCENT, theme::ACCENT, [1.0; 4], 0.0, 2.0, Some([10.0, 0.9, 10.0, 0.5]));
    p.tex_carded(picture, gfx::UV_FULL, Rect::new(1300.0, 400.0, 320.0, 180.0), 14.0, theme::TINT_WHITE, 1.0);
    p.tex_stroked(white, gfx::UV_FULL, Rect::new(1700.0, 400.0, 96.0, 96.0), 48.0, theme::TINT_WHITE, 1.0);
}

#[test]
#[ignore = "requires a real SDL/OpenGL context; run with xvfb-run on Linux"]
fn each_part_is_drawn_in_its_own_light_under_and_beside_the_other() {
    let _serial = nj_base::testlock::serial();
    // SAFETY: the one GL context of this test process, on this thread.
    unsafe { open_gl() };
    let white = gfx::upload_rgba(0, 1, 1, [255u8; 4].as_ptr());
    let ramp: Vec<u8> = (0..64 * 36).flat_map(|i| [(i % 64 * 4) as u8, (i / 64 * 7) as u8, 200, 255]).collect();
    let picture = gfx::upload_rgba(0, 64, 36, ramp.as_ptr());
    let (cue, ui) = (frame(|| subtitles(white, 1.0)), frame(|| controls(white, picture)));

    // Percent of light, brighter controls first, then brighter subtitles.
    for (ui_gain, cue_gain) in [(1.0, 1.0), (0.58, 0.58), (1.0, 0.35), (0.35, 1.0), (0.73, 0.48), (0.48, 0.73)] {
        let both = frame(|| {
            let _ui = InkGain::enter(ui_gain);
            subtitles(white, cue_gain);
            controls(white, picture);
        });
        let (mut worst, mut place) = (0.0f32, 0);
        for (i, got) in both.iter().enumerate() {
            let through = 1.0 - f32::from(ui[i][3]) / 255.0;
            let part = |c: usize, ui_gain: f32, cue_gain: f32| {
                ui_gain * f32::from(ui[i][c]) + cue_gain * f32::from(cue[i][c]) * through
            };
            let want = [part(0, ui_gain, cue_gain), part(1, ui_gain, cue_gain), part(2, ui_gain, cue_gain), part(3, 1.0, 1.0)];
            let off = (0..4).map(|c| (f32::from(got[c]) - want[c]).abs()).fold(0.0, f32::max);
            if off > worst { (worst, place) = (off, i); }
        }
        let at = |x: usize, y: usize| both[y * W + x];
        println!("ui {ui_gain} subtitles {cue_gain}: subtitle alone {:?}, under the panel {:?}, panel alone {:?}, face {:?}, focused picture {:?}, largest difference {worst:.2}/255",
            at(500, 720), at(900, 720), at(900, 640), at(420, 790), at(1460, 402));
        assert!(worst <= 2.5, "ui {ui_gain}, subtitles {cue_gain}: {worst} levels off at {},{}: {:?} from controls {:?} over subtitles {:?}",
            place % W, place / W, both[place], ui[place], cue[place]);
    }
    let plain = frame(|| { subtitles(white, 1.0); controls(white, picture); });
    let hundred = frame(|| { let _ui = InkGain::enter(1.0); subtitles(white, 1.0); controls(white, picture); });
    assert_eq!(plain, hundred, "100 percent is the frame as it always was");
}

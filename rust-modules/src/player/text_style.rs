//! Shared caption geometry for synthesized ASS and the HUD's subtitle notices.
//! Values preserve the existing size/position ladder on the 1920x1080 UI canvas.
use crate::catalog::session::{SubtitlePosition, SubtitleSize};

pub(crate) const SCR_W: f32 = nj_base::surface::LOGICAL_W;
pub(crate) const SCR_H: f32 = nj_base::surface::LOGICAL_H;
pub(crate) const CAPTION_FACE: f32 = 36.0;
pub(crate) const CAPTION_LINE_PITCH: f32 = 48.0;
const CAPTION_WRAP_W: f32 = 760.0;
const CAPTION_MAX_W: f32 = SCR_W * 0.75;
pub(crate) const SUB_BASE_Y: f32 = SCR_H - 100.0;
pub(crate) const SUB_CEIL_Y: f32 = SCR_H - 300.0;
pub(crate) const HUD_LIFT: f32 = SUB_BASE_Y - SUB_CEIL_Y;
pub(crate) const TOP_MARGIN_V: f32 = 100.0;
// libass measures Inter Bold through its OS/2 win metrics (2929 / 2048),
// while the old caption face used em pixels. Keep that conversion explicit.
// Every other face has its own ratio (`sub_font::em`): a size that ignored it drew a server font
// larger or smaller than Inter at the same setting (#82).
pub(super) const INTER_BOLD_WIN_EM: f64 = 2929.0 / 2048.0;

pub(crate) fn size_scale(size: SubtitleSize) -> f32 {
    match size {
        SubtitleSize::Small => 0.78,
        SubtitleSize::Medium => 1.0,
        SubtitleSize::Large => 1.25,
        SubtitleSize::ExtraLarge => 1.5,
    }
}
pub(crate) fn position_lift(position: SubtitlePosition) -> f32 {
    match position {
        // Bottom margin 30: two Medium lines sit inside a 2.39:1 picture's lower bar.
        SubtitlePosition::Lowest => -67.0,
        SubtitlePosition::Low => 0.0,
        SubtitlePosition::Middle => 160.0,
        SubtitlePosition::High => 320.0,
    }
}
pub(crate) fn side_margin(scale: f32) -> u32 {
    ((SCR_W - (CAPTION_WRAP_W * scale).min(CAPTION_MAX_W)) / 2.0).round() as u32
}
pub(crate) fn bottom_margin_v(position: SubtitlePosition) -> u32 {
    (97.0 + position_lift(position)).round() as u32
}
pub(crate) fn bottom_anchor_y(position: SubtitlePosition) -> f32 {
    SCR_H - bottom_margin_v(position) as f32
}
/// The ASS font size that draws a caption `scale` times Medium in a face libass sizes by `em`
/// (its [`INTER_BOLD_WIN_EM`]-like ratio): the caption's cap height is the same whichever face it is.
pub(crate) fn font_size(scale: f32, em: f64) -> f64 {
    CAPTION_FACE as f64 * scale as f64 * em
}
pub(crate) fn line_spacing(scale: f32, em: f64) -> f64 {
    CAPTION_LINE_PITCH as f64 * scale as f64 - font_size(scale, em)
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TextStyle {
    pub size: SubtitleSize,
    pub position: SubtitlePosition,
    /// [`super::sub_font::current_id`]: 0 is the bundled Inter.
    pub font: u32,
}
impl Default for TextStyle {
    fn default() -> Self {
        Self {
            size: SubtitleSize::Medium,
            position: SubtitlePosition::Low,
            font: 0,
        }
    }
}
impl TextStyle {
    pub(crate) fn current() -> Self {
        Self {
            size: crate::route::subtitle_size(),
            position: crate::route::subtitle_position(),
            font: super::sub_font::current_id(),
        }
    }
    pub(crate) fn scale(&self) -> f32 {
        size_scale(self.size)
    }
    /// The em ratio of this style's face: Inter's for the bundled one, the server font's own
    /// otherwise.
    pub(crate) fn em(&self) -> f64 {
        super::sub_font::em(self.font)
    }
}
/// How far a caption placed at `position` rises while something is open at the bottom of the screen that
/// leaves the captions the part above `ceiling`: as far as over the transport ([`SUB_CEIL_Y`]), where a
/// placement below `Low` stands where `Low` does, and further only where that is still below `ceiling`.
pub(crate) fn lift_over(position: SubtitlePosition, ceiling: f32) -> f32 {
    let placed = position_lift(position);
    (HUD_LIFT + placed.max(0.0) - placed).max(SUB_BASE_Y - placed - ceiling)
}

#[cfg(test)]
mod size_tests {
    use super::*;

    /// Issue #82: libass divides a style's font size by the face's own em ratio, so the size has
    /// to carry it. Two faces of different ratios must draw the same caption height.
    #[test]
    fn a_caption_is_the_same_height_in_a_face_with_another_em_ratio() {
        let inter = INTER_BOLD_WIN_EM;
        let taller = inter * 1.25;
        for scale in [0.78_f32, 1.0, 1.25, 1.5] {
            let drawn = |em: f64| font_size(scale, em) / em;
            assert!((drawn(inter) - drawn(taller)).abs() < 1e-9, "scale {scale}: the caption height moved with the face");
        }
    }

    /// The bundled face keeps the size it always had.
    #[test]
    fn inter_keeps_its_size() {
        assert!((font_size(1.0, INTER_BOLD_WIN_EM) - CAPTION_FACE as f64 * 2929.0 / 2048.0).abs() < 1e-9);
        assert!((line_spacing(1.0, INTER_BOLD_WIN_EM) - (CAPTION_LINE_PITCH as f64 - font_size(1.0, INTER_BOLD_WIN_EM))).abs() < 1e-9);
        assert_eq!(TextStyle::default().em(), INTER_BOLD_WIN_EM);
    }
}

#[cfg(test)]
mod position_tests {
    use super::*;

    /// Issue #85: two Medium lines at `Lowest` start below the picture of a 2.39:1 film.
    #[test]
    fn lowest_fits_two_lines_in_the_widescreen_bar() {
        let picture_bottom = (SCR_H + SCR_W / 2.39) / 2.0;
        let top = bottom_anchor_y(SubtitlePosition::Lowest) - 2.0 * CAPTION_LINE_PITCH;
        assert!(top >= picture_bottom, "{top} is inside the picture ({picture_bottom})");
    }

    /// Over the transport every placement rises as it always did, `Lowest` to where `Low` stands. A panel that
    /// reaches higher moves only the placements that would still be behind it.
    #[test]
    fn a_caption_rises_over_the_transport_and_over_a_higher_panel() {
        use SubtitlePosition::{High, Low, Lowest, Middle};
        let stands = |position, ceiling| SUB_BASE_Y - position_lift(position) - lift_over(position, ceiling);
        let over = |ceiling| [Lowest, Low, Middle, High].map(|position| stands(position, ceiling));
        assert_eq!(over(SUB_CEIL_Y), [780.0, 780.0, 620.0, 460.0]);
        assert_eq!(over(650.0), [650.0, 650.0, 620.0, 460.0]);
    }
}

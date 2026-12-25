//! Picture geometry for overlays, independent of the subtitle's authoring resolution.
//! The ACB sourceInfo supplies the decoded raster and pixel aspect ratio; the dev
//! TV's 1440x1080 capture proves that its full-panel window pillarboxes that picture.

use crate::route::PictureZoom;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Viewport {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Aspect(u32, u32);

impl Aspect {
    pub(crate) fn from_raster(width: i32, height: i32) -> Option<Self> {
        (width > 0 && height > 0).then_some(Self(width as u32, height as u32))
    }

    pub(crate) fn fit(self, width: i32, height: i32) -> Viewport {
        let (w, h) = (i64::from(width.max(1)), i64::from(height.max(1)));
        let (num, den) = (i64::from(self.0), i64::from(self.1));
        let (w, h) = if w * den > h * num {
            (((h * num + den / 2) / den).clamp(1, w), h)
        } else {
            (w, ((w * den + num / 2) / num).clamp(1, h))
        };
        Viewport {
            x: (width - w as i32) / 2,
            y: (height - h as i32) / 2,
            width: w as i32,
            height: h as i32,
        }
    }
}

/// The part of the coded `raster` to show over the WHOLE panel for `zoom`, or `None` when the panel's
/// own fit already is the answer: Fit, a picture of the panel's shape, or a raster not known yet.
/// The offsets and the shortened side are even, because 4:2:0 chroma has no odd positions.
pub(super) fn source_region(
    zoom: PictureZoom,
    aspect: Aspect,
    raster: (i32, i32),
    panel: (i32, i32),
) -> Option<Viewport> {
    let (w, h) = raster;
    if w <= 0 || h <= 0 {
        return None;
    }
    // the picture's shape against the panel's, as one cross-multiplied pair
    let wide = i64::from(aspect.0) * i64::from(panel.1);
    let tall = i64::from(aspect.1) * i64::from(panel.0);
    if wide == tall {
        return None;
    }
    let (width, height) = match zoom {
        PictureZoom::Fit => return None,
        PictureZoom::Stretch => (w, h),
        PictureZoom::Crop => {
            let part = |len: i32, num: i64, den: i64| ((i64::from(len) * num / den) as i32 & !1).max(2);
            if wide > tall { (part(w, tall, wide), h) } else { (w, part(h, wide, tall)) }
        }
    };
    Some(Viewport { x: (w - width) / 2 & !1, y: (h - height) / 2 & !1, width, height })
}

/// The picture as one sourceInfo report describes it: the coded raster and the shape of its pixels.
/// It packs into one word, so the callback publishes it and the main thread reads it whole
/// (`Shared::source_video`): a size is never paired with the shape of another report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SourceVideo {
    raster: (u16, u16),
    pixel: (u16, u16),
}

impl SourceVideo {
    pub(super) fn pack(self) -> u64 {
        [self.raster.0, self.raster.1, self.pixel.0, self.pixel.1]
            .into_iter()
            .fold(0, |word, part| (word << 16) | u64::from(part))
    }

    /// `None` for 0, which is "nothing reported yet": a report has no zero in it.
    pub(super) fn unpack(word: u64) -> Option<Self> {
        let part = |shift: u32| (word >> shift) as u16;
        (word != 0).then(|| Self { raster: (part(48), part(32)), pixel: (part(16), part(0)) })
    }

    pub(super) fn raster(self) -> (i32, i32) {
        (i32::from(self.raster.0), i32::from(self.raster.1))
    }

    /// The displayed shape. The product of two `u16` always fits.
    pub(super) fn aspect(self) -> Aspect {
        Aspect(
            u32::from(self.raster.0) * u32::from(self.pixel.0),
            u32::from(self.raster.1) * u32::from(self.pixel.1),
        )
    }
}

/// Parse only the sourceInfo video object, never a similarly named nested field.
/// Observed on the TV as `video:{width,height,pixelAspectRatio:{width,height}}`.
/// This runs only on metadata callbacks, not on the frame/position callback path.
pub(super) fn source_video(bytes: &[u8]) -> Option<SourceVideo> {
    let root: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    let video = root.get("video")?;
    let positive = |v: &serde_json::Value| {
        v.as_u64().and_then(|n| u16::try_from(n).ok()).filter(|&n| n > 0)
    };
    let raster = (positive(video.get("width")?)?, positive(video.get("height")?)?);
    let pixel = match video.get("pixelAspectRatio") {
        Some(par) => (positive(par.get("width")?)?, positive(par.get("height")?)?),
        None => (1, 1),
    };
    Some(SourceVideo { raster, pixel })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source_aspect(bytes: &[u8]) -> Option<Aspect> {
        source_video(bytes).map(SourceVideo::aspect)
    }

    #[test]
    fn picture_fit_covers_pillarbox_letterbox_and_anamorphic_sources() {
        let fit = |json: &[u8]| source_aspect(json).unwrap().fit(1920, 1080);
        assert_eq!(fit(br#"{"video":{"width":1440,"height":1080,"pixelAspectRatio":{"width":1,"height":1}}}"#),
            Viewport { x: 240, y: 0, width: 1440, height: 1080 });
        assert_eq!(
            fit(br#"{"video":{"width":1920,"height":800}}"#),
            Viewport {
                x: 0,
                y: 140,
                width: 1920,
                height: 800
            }
        );
        assert_eq!(fit(br#"{"video":{"width":720,"height":576,"pixelAspectRatio":{"width":64,"height":45}}}"#),
            Viewport { x: 0, y: 0, width: 1920, height: 1080 });
        assert_eq!(
            Aspect::from_raster(3840, 2160).unwrap().fit(1920, 1080),
            Viewport {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080
            }
        );
    }

    /// The displayed shape of `region` once it covers the 16:9 panel, against its shape in the
    /// source: 1.0 is undistorted.
    fn distortion(json: &[u8], raster: (i32, i32), region: Viewport) -> f64 {
        let a = source_aspect(json).unwrap();
        let pixel = f64::from(a.0) / f64::from(a.1) * f64::from(raster.1) / f64::from(raster.0);
        (f64::from(region.width) * pixel / f64::from(region.height)) / (16.0 / 9.0)
    }

    #[test]
    fn crop_fills_the_panel_undistorted_and_stretch_keeps_the_whole_raster() {
        const PANEL: (i32, i32) = (1920, 1080);
        let v = |x, y, width, height| Viewport { x, y, width, height };
        for (json, raster, crop) in [
            // 4:3 loses top and bottom
            (br#"{"video":{"width":1440,"height":1080}}"#.as_slice(), (1440, 1080), v(0, 134, 1440, 810)),
            // 2.40:1 loses the sides
            (br#"{"video":{"width":1920,"height":800}}"#, (1920, 800), v(248, 0, 1422, 800)),
            // the same shape at 4K: the region is in the source's own pixels
            (br#"{"video":{"width":3840,"height":1600}}"#, (3840, 1600), v(498, 0, 2844, 1600)),
            // 4:3 PAL with 16:15 pixels: the coded 5:4 raster alone would keep too few lines
            (br#"{"video":{"width":720,"height":576,"pixelAspectRatio":{"width":16,"height":15}}}"#, (720, 576), v(0, 72, 720, 432)),
        ] {
            let aspect = source_aspect(json).unwrap();
            let region = |zoom| source_region(zoom, aspect, raster, PANEL);
            assert_eq!(region(PictureZoom::Fit), None);
            assert_eq!(region(PictureZoom::Crop), Some(crop));
            assert!((distortion(json, raster, crop) - 1.0).abs() < 0.005, "{raster:?} is distorted");
            assert_eq!(region(PictureZoom::Stretch), Some(v(0, 0, raster.0, raster.1)));
        }
    }

    #[test]
    fn a_picture_of_the_panels_shape_or_an_unknown_raster_is_left_to_the_ordinary_fit() {
        let anamorphic = source_aspect(br#"{"video":{"width":720,"height":576,"pixelAspectRatio":{"width":64,"height":45}}}"#).unwrap();
        let four_three = Aspect::from_raster(4, 3).unwrap();
        for zoom in PictureZoom::LADDER {
            assert_eq!(source_region(zoom, Aspect::from_raster(3840, 2160).unwrap(), (3840, 2160), (1920, 1080)), None);
            assert_eq!(source_region(zoom, anamorphic, (720, 576), (1920, 1080)), None);
            assert_eq!(source_region(zoom, four_three, (0, 0), (1920, 1080)), None);
        }
    }

    #[test]
    fn missing_or_invalid_geometry_does_not_publish_an_aspect() {
        for value in [
            br#"{}"#.as_slice(),
            br#"{"video":{"width":0,"height":1080}}"#,
            br#"{"video":{"width":1920,"height":1080,"pixelAspectRatio":{"width":0,"height":1}}}"#,
            br#"{"video":{"width":-1,"height":1080}}"#,
            br#"{"video":{"width":4294967295,"height":1080}}"#,
        ] {
            assert_eq!(source_aspect(value), None);
        }
        assert_eq!(SourceVideo::unpack(0), None);
    }

    #[test]
    fn a_report_survives_publication_as_one_word() {
        for (json, raster, shape) in [
            (br#"{"video":{"width":720,"height":576,"pixelAspectRatio":{"width":16,"height":15}}}"#.as_slice(), (720, 576), Aspect(11_520, 8_640)),
            (br#"{"video":{"width":65535,"height":65535,"pixelAspectRatio":{"width":65535,"height":1}}}"#, (65_535, 65_535), Aspect(4_294_836_225, 65_535)),
        ] {
            let video = source_video(json).unwrap();
            assert_eq!(SourceVideo::unpack(video.pack()), Some(video));
            assert_eq!((video.raster(), video.aspect()), (raster, shape));
        }
    }
}

//! The bubble above the taskbar: the device-switch notice (FR-105) and the volume
//! feedback of the wheel and middle click (FR-017), a copy of the Windows 11
//! volume indicator. It never takes the focus and lets clicks through; the shell shows
//! it bottom centre above the taskbar and hides it after a while.
//!
//! The Windows compositor draws the material, that of the Windows indicator, below what is
//! painted here: the shadow, the outline and the content. The window frame draws nothing: its
//! shadow is darker than the indicator's.

use crate::backend::{Canvas, Graphics, Pixels, TextAlign};
use crate::controls::device_icon::{self, DeviceIcon};
use crate::icons::{Icon, VolumeLevel};
use crate::theme::{IndicatorMaterial, Material};
use crate::tokens::bubble::{
    BAR, DEVICE_ICON, DEVICE_MAX_WIDTH, DEVICE_PADDING_RIGHT, DEVICE_PADDING_Y, GLYPH, HEIGHT,
    MARGIN, MATERIAL_DARK, MATERIAL_LIGHT, OUTLINE, OUTLINE_OPACITY, PADDING_X, SHADOW,
    SHADOW_OPACITY, VALUE_MIN_WIDTH, WIDTH,
};
use crate::tokens::popup::CORNER_RADIUS;
use crate::tokens::typography::{BODY, CAPTION};
use crate::{Color, Point, Rect, Size, Theme, ThemeMode};

/// What the bubble shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BubbleContent {
    /// The current device changed (FR-105): its drawing, its display name, and what it is
    /// ("Output", "Microphone · calls"...), all ready to show.
    Device {
        /// Drawing of the device.
        icon: DeviceIcon,
        /// Display name (never translated, FR-122).
        name: String,
        /// Kind line, translated.
        kind: String,
    },
    /// A short notice of BetterVolume itself, such as "updated": a glyph, a
    /// title and a detail line, laid out like the device notice.
    Notice {
        /// The glyph, in the accent colour.
        icon: Icon,
        /// First line, translated.
        title: String,
        /// Second line, translated.
        detail: String,
    },
    /// The output volume after a wheel turn or a middle click (FR-017).
    Volume {
        /// Step of the volume glyph (muted included).
        level: VolumeLevel,
        /// Volume in whole percent.
        percent: u8,
    },
}

/// The theme the bubble is painted with: the shell theme on the material of the Windows
/// volume indicator, or on the solid colour that indicator falls back to when translucency
/// is off or cannot be drawn.
pub fn theme(shell: Theme) -> Theme {
    let fallback = shell.controls.solid;
    let material = match shell.material {
        Material::Solid(_) => Material::Solid(fallback),
        _ => {
            let (tint, tint_opacity, luminosity) = match shell.mode {
                ThemeMode::Dark => MATERIAL_DARK,
                ThemeMode::Light => MATERIAL_LIGHT,
            };
            let tint = Color::rgb(tint);
            Material::Indicator(IndicatorMaterial { tint, tint_opacity, luminosity, fallback })
        }
    };
    Theme { material, ..shell }
}

/// Size of the bubble for `content`, in DIPs.
pub fn size(content: &BubbleContent, graphics: &Graphics, text_scale: f32) -> Size {
    match content {
        BubbleContent::Volume { .. } => {
            let value = value_width(graphics, text_scale);
            let width = WIDTH - VALUE_MIN_WIDTH + value;
            Size::new(width.ceil(), HEIGHT.max(BODY.line_height * text_scale + 8.0).ceil())
        }
        BubbleContent::Device { name, kind, .. }
        | BubbleContent::Notice { title: name, detail: kind, .. } => {
            let measure = |text: &str, style| {
                graphics.measure_text(text, style, text_scale).map_or(0.0, |s| s.width)
            };
            let text = measure(name, BODY).max(measure(kind, CAPTION));
            let fixed = PADDING_X + DEVICE_ICON.0 + DEVICE_ICON.1 + DEVICE_PADDING_RIGHT;
            let width = (fixed + text).clamp(WIDTH, DEVICE_MAX_WIDTH);
            let lines = (BODY.line_height + CAPTION.line_height) * text_scale;
            Size::new(width.ceil(), HEIGHT.max(lines + 2.0 * DEVICE_PADDING_Y).ceil())
        }
    }
}

/// Room for the number: the widest value, "100", or the minimum.
fn value_width(graphics: &Graphics, text_scale: f32) -> f32 {
    graphics
        .measure_text("100", BODY, text_scale)
        .map_or(VALUE_MIN_WIDTH, |s| s.width.ceil())
        .max(VALUE_MIN_WIDTH)
}

/// Where the parts of a volume bubble go.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VolumeLayout {
    /// The volume glyph's box.
    pub glyph: Rect,
    /// The whole level bar.
    pub bar: Rect,
    /// The number's box (right-aligned in it).
    pub value: Rect,
}

/// Layout of a volume bubble of `size` (measured on the Windows indicator: glyph 13 from
/// the left, bar from 42 for 110, number right-aligned 12 from the right).
pub fn volume_layout(size: Size) -> VolumeLayout {
    let cy = size.height / 2.0;
    let glyph = Rect::new(GLYPH.0, cy - GLYPH.1 / 2.0, GLYPH.1, GLYPH.1);
    let bar = Rect::new(BAR.0, cy - BAR.2 / 2.0, BAR.1, BAR.2);
    let value_x = bar.right() + BAR.3;
    let value = Rect::new(value_x, 0.0, (size.width - PADDING_X - value_x).max(0.0), size.height);
    VolumeLayout { glyph, bar, value }
}

/// Where the bubble lies in its window, in physical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowLayout {
    /// The bubble itself, without its outline.
    pub body: (i32, i32),
    /// Room on each side of it.
    pub margin: i32,
    /// Width of the outline, inside that room.
    pub outline: i32,
    /// Radius of the bubble's corners.
    pub radius: f32,
}

impl WindowLayout {
    /// The layout of a bubble of `size` at `scale` pixels per DIP.
    pub fn new(size: Size, scale: f32) -> WindowLayout {
        let outline = ((OUTLINE * scale) as i32).max(1);
        WindowLayout {
            body: ((size.width * scale).round() as i32, (size.height * scale).round() as i32),
            margin: (MARGIN * scale) as i32,
            outline,
            radius: (CORNER_RADIUS * scale - outline as f32).max(0.0),
        }
    }

    /// Size of the whole window.
    pub fn window(&self) -> (i32, i32) {
        (self.body.0 + 2 * self.margin, self.body.1 + 2 * self.margin)
    }
}

/// Paints the whole window of the bubble: shadow, outline, solid background if the material
/// is not translucent, and content.
pub fn paint_window(canvas: &mut Canvas<'_>, theme: &Theme, content: &BubbleContent, size: Size) {
    let scale = canvas.scale();
    let layout = WindowLayout::new(size, scale);
    canvas.clear(Color::TRANSPARENT);
    let window = layout.window();
    let surround = surround(&layout, theme, scale);
    let whole = Rect::new(0.0, 0.0, window.0 as f32 / scale, window.1 as f32 / scale);
    canvas.image(&surround, whole, 1.0);
    let margin = layout.margin as f32 / scale;
    let body =
        Rect::new(margin, margin, layout.body.0 as f32 / scale, layout.body.1 as f32 / scale);
    if let Material::Solid(color) = theme.material {
        canvas.fill_rounded(body, layout.radius / scale, color);
    }
    if theme.high_contrast {
        canvas.stroke_rounded(
            body.inset(0.5, 0.5),
            layout.radius / scale,
            1.0,
            theme.surface_stroke,
        );
    }
    paint_content(canvas, theme, content, size, margin);
}

/// The outline and the shadow around the bubble, as an image of the whole window. Nothing is
/// drawn under the bubble, whose material would show it. High contrast: neither.
fn surround(layout: &WindowLayout, theme: &Theme, scale: f32) -> Pixels {
    let (width, height) = layout.window();
    let mut data = vec![0u8; (width * height * 4) as usize];
    if !theme.high_contrast {
        let (down, blur, smaller) = (SHADOW.0 * scale, SHADOW.1 * scale, SHADOW.2 * scale);
        let opacity = match theme.mode {
            ThemeMode::Dark => SHADOW_OPACITY.0,
            ThemeMode::Light => SHADOW_OPACITY.1,
        };
        let outer = (layout.margin - layout.outline) as f32;
        // A blurred rectangle is the product of two blurred spans.
        let span = |length: i32, shift: f32| -> Vec<f32> {
            let from = outer + smaller + shift;
            let to = length as f32 - outer - smaller + shift;
            (0..length)
                .map(|i| {
                    let at = i as f32 + 0.5;
                    normal((at - from) / blur) - normal((at - to) / blur)
                })
                .collect()
        };
        let (across, along) = (span(width, 0.0), span(height, down));
        let outer_radius = layout.radius + layout.outline as f32;
        let covered = |x: i32, y: i32, inset: i32, radius: f32| {
            rounded_coverage((x, y), inset as f32, (width, height), radius)
        };
        for (y, row) in data.chunks_exact_mut(width as usize * 4).enumerate() {
            for (x, pixel) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let shadow = across[x] * along[y] * opacity;
                let (x, y) = (x as i32, y as i32);
                let body = covered(x, y, layout.margin, layout.radius);
                let ring = covered(x, y, layout.margin - layout.outline, outer_radius) - body;
                let stroke = ring.max(0.0) * OUTLINE_OPACITY;
                // The outline over the shadow, both black; premultiplied, so only opacity.
                let alpha = (stroke + shadow * (1.0 - stroke)) * (1.0 - body);
                pixel[3] = (alpha * 255.0).round() as u8;
            }
        }
    }
    Pixels { width: width as u32, height: height as u32, data }
}

/// How much of a pixel lies in the rounded rectangle `inset` from the edges of `size`.
fn rounded_coverage(pixel: (i32, i32), inset: f32, size: (i32, i32), radius: f32) -> f32 {
    // Distance from the centre of the pixel to the shape, by symmetry in one quarter.
    let past = |at: i32, length: i32| {
        let half = length as f32 / 2.0;
        (at as f32 + 0.5 - half).abs() - (half - inset - radius)
    };
    let (dx, dy) = (past(pixel.0, size.0), past(pixel.1, size.1));
    let outside = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - radius;
    (0.5 - outside).clamp(0.0, 1.0)
}

/// The cumulative normal distribution (logistic approximation, within 0.01).
fn normal(x: f32) -> f32 {
    1.0 / (1.0 + (-(0.070_56 * x * x * x + 1.5976 * x)).exp())
}

/// Paints the bubble (background included), without its surroundings.
pub fn paint(canvas: &mut Canvas<'_>, theme: &Theme, content: &BubbleContent, size: Size) {
    crate::controls::paint_surface(canvas, theme, size);
    paint_content(canvas, theme, content, size, 0.0);
}

/// `r` moved by `margin` down and to the right.
fn moved(r: Rect, margin: f32) -> Rect {
    Rect::new(r.x + margin, r.y + margin, r.width, r.height)
}

/// Paints what the bubble shows, `margin` DIPs from the top and left edges of the canvas.
/// Everything is moved by hand rather than with a transform,
/// which would turn off the grid fitting of the text.
fn paint_content(
    canvas: &mut Canvas<'_>,
    theme: &Theme,
    content: &BubbleContent,
    size: Size,
    margin: f32,
) {
    match content {
        BubbleContent::Volume { level, percent } => {
            let layout = volume_layout(size);
            let glyph = moved(layout.glyph, margin);
            canvas.glyph(level.icon().glyph(), GLYPH.1, glyph, theme.text_primary);
            let radius = BAR.2 / 2.0;
            // Its top on a whole pixel, as Windows lays out its indicator: the bar has sharp edges.
            let scale = canvas.scale();
            let bar = moved(layout.bar, margin);
            let bar =
                Rect::new(bar.x, (bar.y * scale + 0.01).floor() / scale, bar.width, bar.height);
            canvas.fill_rounded(bar, radius, theme.controls.slider_track);
            let filled = bar.width * f32::from((*percent).min(100)) / 100.0;
            if filled > 0.0 {
                let part = Rect::new(bar.x, bar.y, filled.max(BAR.2), BAR.2);
                canvas.fill_rounded(part, radius, theme.accent_fill);
            }
            canvas.text(
                &percent.to_string(),
                BODY,
                moved(layout.value, margin),
                TextAlign::Trailing,
                theme.text_primary,
            );
        }
        BubbleContent::Device { icon, name, kind } => {
            let icon_y = (size.height - DEVICE_ICON.0) / 2.0;
            device_icon::paint(
                canvas,
                *icon,
                Point::new(margin + PADDING_X, margin + icon_y),
                DEVICE_ICON.0,
                theme.accent_fill,
            );
            two_lines(canvas, theme, name, kind, size, margin);
        }
        BubbleContent::Notice { icon, title, detail } => {
            let icon_y = (size.height - DEVICE_ICON.0) / 2.0;
            let glyph = moved(Rect::new(PADDING_X, icon_y, DEVICE_ICON.0, DEVICE_ICON.0), margin);
            canvas.glyph(icon.glyph(), DEVICE_ICON.0 * 0.75, glyph, theme.accent_fill);
            two_lines(canvas, theme, title, detail, size, margin);
        }
    }
}

/// The two lines of text right of the picture of a device or notice bubble.
fn two_lines(
    canvas: &mut Canvas<'_>,
    theme: &Theme,
    name: &str,
    kind: &str,
    size: Size,
    margin: f32,
) {
    let text_scale = canvas.text_scale();
    let x = PADDING_X + DEVICE_ICON.0 + DEVICE_ICON.1;
    let width = (size.width - x - DEVICE_PADDING_RIGHT).max(0.0);
    let name_h = BODY.line_height * text_scale;
    let kind_h = CAPTION.line_height * text_scale;
    let top = (size.height - name_h - kind_h) / 2.0;
    canvas.text_wrapped(
        name,
        BODY,
        moved(Rect::new(x, top, width, name_h), margin),
        TextAlign::Leading,
        1,
        theme.text_primary,
    );
    canvas.text_wrapped(
        kind,
        CAPTION,
        moved(Rect::new(x, top + name_h, width, kind_h), margin),
        TextAlign::Leading,
        1,
        theme.text_secondary,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::HighContrastColors;
    use crate::ThemeInputs;

    #[test]
    fn the_volume_layout_matches_the_windows_indicator() {
        let layout = volume_layout(Size::new(WIDTH, HEIGHT));
        assert_eq!(layout.glyph, Rect::new(13.0, 15.5, 16.0, 16.0));
        assert_eq!(layout.bar, Rect::new(42.0, 21.5, 110.0, 4.0));
        assert_eq!(layout.value.right(), WIDTH - 12.0);
        assert_eq!(layout.value.x, 156.0);
        assert_eq!(layout.value.width, VALUE_MIN_WIDTH);
    }

    #[test]
    fn the_bubble_has_the_material_of_the_windows_indicator() {
        for (system_mode, tint, tint_opacity, luminosity) in [
            (ThemeMode::Dark, Color::rgb(0x2C2C2C), 0.15, 0.96),
            (ThemeMode::Light, Color::rgb(0xFCFCFC), 0.0, 0.85),
        ] {
            let inputs = ThemeInputs { system_mode, transparency: true, ..ThemeInputs::default() };
            let shell = Theme::shell(&inputs);
            let bubble = theme(shell);
            let fallback = shell.controls.solid;
            let expected = IndicatorMaterial { tint, tint_opacity, luminosity, fallback };
            assert_eq!(bubble.material, Material::Indicator(expected));
            // Windows refused the material: the solid colour of its own indicator.
            assert_eq!(bubble.opaque().material, Material::Solid(fallback));
        }
    }

    #[test]
    fn the_surroundings_match_the_windows_indicator() {
        // Opacity of the black around the Windows indicator, measured at 225 %.
        let scale = 2.25;
        let layout = WindowLayout::new(Size::new(WIDTH, HEIGHT), scale);
        assert_eq!((layout.body, layout.margin, layout.outline), ((432, 106), 29, 2));
        let dark = Theme::shell(&ThemeInputs::default());
        let dark = Theme { mode: ThemeMode::Dark, ..dark };
        let image = surround(&layout, &dark, scale);
        let at = |x: i32, y: i32| f32::from(image.pixel(x as u32, y as u32)[3]) / 255.0;
        let (width, height) = layout.window();
        let (middle, bottom, right) = (width / 2, height - 29, width - 29);
        let near = |found: f32, measured: f32| {
            assert!((found - measured).abs() < 0.025, "{found} instead of {measured}")
        };
        near(at(middle, 27), 0.21); // outline, above
        near(at(middle, bottom), 0.39); // outline, below
        near(at(right, height / 2), 0.29); // outline, right
        near(at(middle, 20), 0.0);
        near(at(middle, bottom + 2), 0.227);
        near(at(middle, bottom + 14), 0.153);
        near(at(middle, bottom + 26), 0.063);
        near(at(right + 2, height / 2), 0.1);
        near(at(right + 15, height / 2), 0.025);
        // Lighter in light mode, by the ratio of the two opacities; same outline.
        let light = surround(&layout, &Theme { mode: ThemeMode::Light, ..dark }, scale);
        let below = f32::from(light.pixel(middle as u32, bottom as u32 + 2)[3]) / 255.0;
        near(below, 0.227 * SHADOW_OPACITY.1 / SHADOW_OPACITY.0);
        assert!(below < at(middle, bottom + 2) - 0.05);
        // Nothing under the material, nor in high contrast.
        assert_eq!(at(middle, height / 2), 0.0);
        assert_eq!(at(29, height / 2), 0.0);
        let contrast = Theme { high_contrast: true, ..dark };
        assert!(surround(&layout, &contrast, scale).data.iter().all(|b| *b == 0));
    }

    #[test]
    fn the_shadow_stops_above_the_taskbar() {
        for scale in [1.0, 1.25, 1.5, 1.75, 2.0, 2.25, 3.0] {
            let layout = WindowLayout::new(Size::new(WIDTH, HEIGHT), scale);
            assert!(layout.margin <= (crate::tokens::bubble::GAP * scale) as i32);
            assert!(layout.margin > layout.outline);
        }
    }

    #[test]
    fn the_bubble_is_opaque_without_transparency_effects() {
        let inputs = ThemeInputs { transparency: false, ..ThemeInputs::default() };
        let shell = Theme::shell(&inputs);
        assert_eq!(theme(shell).material, Material::Solid(shell.controls.solid));
        // High contrast: the user's window colour, even with transparency effects on.
        let colours = HighContrastColors {
            window: Color::BLACK,
            window_text: Color::WHITE,
            highlight: Color::WHITE,
            highlight_text: Color::BLACK,
            gray_text: Color::WHITE,
            button_face: Color::BLACK,
            button_text: Color::WHITE,
            hotlight: Color::WHITE,
        };
        let inputs = ThemeInputs {
            transparency: true,
            high_contrast: Some(colours),
            ..ThemeInputs::default()
        };
        assert_eq!(theme(Theme::shell(&inputs)).material, Material::Solid(Color::BLACK));
    }
}

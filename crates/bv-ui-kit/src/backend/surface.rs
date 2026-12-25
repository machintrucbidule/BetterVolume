//! A window's drawing surface: a composition swap chain shown through DirectComposition.

use windows::core::Interface;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap1, ID2D1RenderTarget, D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_TARGET,
    D2D1_BITMAP_PROPERTIES1,
};
use windows::Win32::Graphics::DirectComposition::{IDCompositionTarget, IDCompositionVisual};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_UNKNOWN,
    DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory2, IDXGIFactory2, IDXGISurface, IDXGISwapChain1, DXGI_CREATE_FACTORY_FLAGS,
    DXGI_PRESENT, DXGI_PRESENT_PARAMETERS, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1,
    DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_USAGE_RENDER_TARGET_OUTPUT,
};

use super::canvas::{self, Canvas};
use super::{Graphics, GraphicsError};

/// The surface of one window. The window must have been created with
/// `WS_EX_NOREDIRECTIONBITMAP` (its pixels come from composition only).
pub struct WindowSurface {
    swap: IDXGISwapChain1,
    visual: IDCompositionVisual,
    /// Offset of the visual in the window, as last committed.
    offset: (i32, i32),
    /// Rows of the buffer above the picture: during a height change the buffer is as tall
    /// as the tallest height and the picture sits at its bottom ([`draw_tall`](Self::draw_tall)).
    room_above: i32,
    /// A frame drawn by [`draw_tall`](Self::draw_tall) and not shown yet.
    drawn: Drawn,
    _target: IDCompositionTarget,
    bitmap: Option<ID2D1Bitmap1>,
    width: u32,
    height: u32,
    scale: f32,
    shown: bool,
    /// How many of the two buffers hold the picture of the last frame outside the parts a
    /// level frame repaints ([`render_parts`](Self::render_parts)): 0 after a resize, 1
    /// after a frame that changed the picture, 2 once a second frame painted the same.
    same_frames: u8,
}

/// Added to the room above a picture, in pixels. Text is placed on whole pixels; at the
/// usual scales many lines fall exactly halfway between two, where the rounding of the sum
/// would send them up in one frame and down in the next. Far above the rounding errors, far
/// below what shows.
const ROUNDING_NUDGE: f32 = 1.0 / 256.0;

/// What [`WindowSurface::show_drawn`] has left to do.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Drawn {
    /// Nothing is waiting.
    Nothing,
    /// The frame is in the back buffer of the swap chain shown now.
    InBackBuffer,
    /// The frame is in a new swap chain, which the window does not show yet.
    InNewChain,
}

/// A two-buffer swap chain for composition.
fn swap_chain(gpu: &super::Gpu, width: u32, height: u32) -> Result<IDXGISwapChain1, GraphicsError> {
    // SAFETY: plain factory creation.
    let factory: IDXGIFactory2 = unsafe { CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)) }?;
    let desc = DXGI_SWAP_CHAIN_DESC1 {
        Width: width.max(1),
        Height: height.max(1),
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: 2,
        Scaling: DXGI_SCALING_STRETCH,
        SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
        AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
        ..Default::default()
    };
    // SAFETY: the device and the description are valid.
    Ok(unsafe { factory.CreateSwapChainForComposition(&gpu.d3d, &desc, None) }?)
}

/// The parts of a picture to paint again, grown to whole pixels (a part is replaced, never
/// blended at its edges): as rectangles of the buffer, which has `room` rows above the
/// picture, and as the same rectangles in the picture's DIPs, to clip its painting.
fn whole_pixel_parts(
    parts: &[crate::Rect],
    scale: f32,
    room: i32,
    buffer: (u32, u32),
) -> (Vec<RECT>, Vec<crate::Rect>) {
    let (w, h) = (buffer.0 as f32, buffer.1 as f32);
    let room = room as f32;
    parts
        .iter()
        .filter_map(|r| {
            let left = (r.x * scale).floor().clamp(0.0, w);
            let top = ((r.y * scale).floor() + room).clamp(0.0, h);
            let right = (r.right() * scale).ceil().clamp(0.0, w);
            let bottom = ((r.bottom() * scale).ceil() + room).clamp(0.0, h);
            (right > left && bottom > top).then(|| {
                let pixels = RECT {
                    left: left as i32,
                    top: top as i32,
                    right: right as i32,
                    bottom: bottom as i32,
                };
                let clip = crate::Rect::new(
                    left / scale,
                    (top - room) / scale,
                    (right - left) / scale,
                    (bottom - top) / scale,
                );
                (pixels, clip)
            })
        })
        .unzip()
}

impl WindowSurface {
    /// Attaches a surface of `width` × `height` physical pixels to the window `hwnd` (its
    /// raw handle value). Creates the graphics device on first use.
    pub fn new(
        graphics: &Graphics,
        hwnd: isize,
        width: u32,
        height: u32,
        scale: f32,
    ) -> Result<WindowSurface, GraphicsError> {
        let gpu = graphics.gpu()?;
        let swap = swap_chain(gpu, width, height)?;
        let window = HWND(hwnd as *mut core::ffi::c_void);
        // SAFETY: `window` is a live window of this thread (caller's contract); a stale
        // handle only makes the call fail.
        let target = unsafe { gpu.composition.CreateTargetForHwnd(window, true) }?;
        // SAFETY: plain calls on valid composition objects.
        let visual = unsafe {
            let visual = gpu.composition.CreateVisual()?;
            visual.SetContent(&swap)?;
            target.SetRoot(&visual)?;
            visual
        };
        Ok(WindowSurface {
            swap,
            visual,
            offset: (0, 0),
            room_above: 0,
            drawn: Drawn::Nothing,
            _target: target,
            bitmap: None,
            width: width.max(1),
            height: height.max(1),
            scale,
            shown: false,
            same_frames: 0,
        })
    }

    /// Moves the content inside the window by `(x, y)` physical pixels (a window cut at
    /// its top or left edge shows the rest of its content at the right place).
    pub fn set_offset(&mut self, graphics: &Graphics, x: i32, y: i32) -> Result<(), GraphicsError> {
        let y = y - self.room_above;
        if self.offset == (x, y) {
            return Ok(());
        }
        let gpu = graphics.gpu()?;
        // SAFETY: plain calls on valid composition objects of this thread.
        unsafe {
            self.visual.SetOffsetX2(x as f32)?;
            self.visual.SetOffsetY2(y as f32)?;
            gpu.composition.Commit()?;
        }
        self.offset = (x, y);
        Ok(())
    }

    /// Size of the drawing buffer in physical pixels.
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Changes the size (physical pixels) and scale; the next [`render`](Self::render)
    /// paints at the new size.
    pub fn resize(
        &mut self,
        graphics: &Graphics,
        width: u32,
        height: u32,
        scale: f32,
    ) -> Result<(), GraphicsError> {
        let (width, height) = (width.max(1), height.max(1));
        self.scale = scale;
        self.room_above = 0;
        self.drawn = Drawn::Nothing;
        if (width, height) == (self.width, self.height) {
            return Ok(());
        }
        // Every reference to the buffers must be gone before they are resized.
        self.bitmap = None;
        // SAFETY: plain call on the device context of this thread.
        unsafe { graphics.gpu()?.context.SetTarget(None) };
        // SAFETY: no outstanding buffer reference (released above).
        unsafe {
            self.swap.ResizeBuffers(0, width, height, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(0))
        }?;
        self.width = width;
        self.height = height;
        self.same_frames = 0;
        Ok(())
    }

    /// Paints a frame (in DIPs) and shows it.
    pub fn render(
        &mut self,
        graphics: &Graphics,
        text_scale: f32,
        paint: impl FnOnce(&mut Canvas<'_>),
    ) -> Result<(), GraphicsError> {
        let result = self.draw_and_present(graphics, text_scale, paint, &[]);
        // A failed frame may have left a buffer half drawn: trust neither.
        self.same_frames = if result.is_ok() { 1 } else { 0 };
        result
    }

    /// Paints a frame of a height change without showing it: `size` is the picture,
    /// `tallest` the greatest height of the whole change. The buffer takes that height
    /// once, and the picture is drawn at its bottom (`at_bottom`: the window's bottom edge
    /// stays in place) or at its top, so what stands against the edge that does not move is
    /// drawn at the same place in every frame. [`show_drawn`](Self::show_drawn) shows it.
    pub fn draw_tall(
        &mut self,
        graphics: &Graphics,
        size: (u32, u32),
        tallest: u32,
        at_bottom: bool,
        text_scale: f32,
        paint: impl FnOnce(&mut Canvas<'_>),
    ) -> Result<(), GraphicsError> {
        let (width, height) = (size.0.max(1), size.1.max(1));
        if self.drawn != Drawn::InNewChain && (self.width != width || self.height < height) {
            // A new swap chain rather than a resized one: the window goes on showing the
            // old one, untouched, until the new one takes its place with its offset.
            let tallest = tallest.max(height);
            let swap = swap_chain(graphics.gpu()?, width, tallest)?;
            self.bitmap = None;
            self.swap = swap;
            (self.width, self.height) = (width, tallest);
            self.drawn = Drawn::InNewChain;
        }
        self.same_frames = 0;
        self.room_above = if at_bottom { self.height.saturating_sub(height) as i32 } else { 0 };
        self.draw(graphics, text_scale, paint)?;
        if self.drawn == Drawn::InNewChain {
            // Not in the window's tree yet: presenting shows nothing, and leaves the frame
            // ready for the moment the chain is attached.
            self.present(&[])?;
        } else {
            self.drawn = Drawn::InBackBuffer;
        }
        Ok(())
    }

    /// Shows the frame painted by [`draw_tall`](Self::draw_tall), with the content offset
    /// of [`set_offset`](Self::set_offset): quick, so that the caller can move the window
    /// within the same compositor frame.
    pub fn show_drawn(&mut self, graphics: &Graphics, x: i32, y: i32) -> Result<(), GraphicsError> {
        match std::mem::replace(&mut self.drawn, Drawn::Nothing) {
            Drawn::Nothing => {}
            Drawn::InBackBuffer => self.present(&[])?,
            Drawn::InNewChain => {
                let offset = (x, y - self.room_above);
                let gpu = graphics.gpu()?;
                // SAFETY: plain calls on valid composition objects of this thread; content
                // and offset change in one commit.
                unsafe {
                    self.visual.SetContent(&self.swap)?;
                    self.visual.SetOffsetX2(offset.0 as f32)?;
                    self.visual.SetOffsetY2(offset.1 as f32)?;
                    gpu.composition.Commit()?;
                }
                self.offset = offset;
                self.shown = true;
            }
        }
        self.set_offset(graphics, x, y)
    }

    /// Paints a frame in which only `parts` (DIPs) changed since the last one, and shows
    /// it: `paint_parts` paints what lies in the parts (background included) and is run
    /// clipped to each of them, and Windows is told only these parts changed. The
    /// flip-model swap chain hands back the buffer of the frame before the last one, so
    /// this only works once both buffers hold the same picture outside the parts; until
    /// then the whole frame is painted with `paint_all`.
    pub fn render_parts(
        &mut self,
        graphics: &Graphics,
        text_scale: f32,
        parts: &[crate::Rect],
        paint_all: impl FnOnce(&mut Canvas<'_>),
        paint_parts: impl Fn(&mut Canvas<'_>),
    ) -> Result<(), GraphicsError> {
        if self.same_frames < 2 {
            let result = self.draw_and_present(graphics, text_scale, paint_all, &[]);
            self.same_frames = if result.is_ok() { self.same_frames + 1 } else { 0 };
            return result;
        }
        let buffer = (self.width, self.height);
        let (pixels, clips) = whole_pixel_parts(parts, self.scale, self.room_above, buffer);
        if pixels.is_empty() {
            return Ok(());
        }
        let each = |c: &mut Canvas<'_>| {
            for clip in &clips {
                c.clipped(*clip, |c| paint_parts(c));
            }
        };
        let result = self.draw_and_present(graphics, text_scale, each, &pixels);
        if result.is_err() {
            self.same_frames = 0;
        }
        result
    }

    /// Paints with `paint` on the back buffer and presents it, telling Windows that only
    /// `dirty` (physical pixels) changed when it is not empty.
    fn draw_and_present(
        &mut self,
        graphics: &Graphics,
        text_scale: f32,
        paint: impl FnOnce(&mut Canvas<'_>),
        dirty: &[RECT],
    ) -> Result<(), GraphicsError> {
        self.draw(graphics, text_scale, paint)?;
        self.present(dirty)?;
        if !self.shown {
            // SAFETY: plain call; makes the visual tree (set up in `new`) live.
            unsafe { graphics.gpu()?.composition.Commit() }?;
            self.shown = true;
        }
        Ok(())
    }

    /// Paints with `paint` on the back buffer, below the room left above the picture.
    fn draw(
        &mut self,
        graphics: &Graphics,
        text_scale: f32,
        paint: impl FnOnce(&mut Canvas<'_>),
    ) -> Result<(), GraphicsError> {
        let gpu = graphics.gpu()?;
        let dpi = 96.0 * self.scale;
        let bitmap = match &self.bitmap {
            Some(bitmap) => bitmap.clone(),
            None => {
                // SAFETY: buffer 0 is the back buffer of a flip-model swap chain.
                let surface: IDXGISurface = unsafe { self.swap.GetBuffer(0) }?;
                let properties = D2D1_BITMAP_PROPERTIES1 {
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    dpiX: dpi,
                    dpiY: dpi,
                    bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                    ..Default::default()
                };
                // SAFETY: `surface` belongs to the same device as the context.
                let bitmap = unsafe {
                    gpu.context.CreateBitmapFromDxgiSurface(&surface, Some(&properties))
                }?;
                self.bitmap = Some(bitmap.clone());
                bitmap
            }
        };
        // SAFETY: plain setters on the device context of this thread.
        unsafe {
            gpu.context.SetTarget(&bitmap);
            gpu.context.SetDpi(dpi, dpi);
        }
        let target: ID2D1RenderTarget = gpu.context.cast()?;
        let room = (self.room_above as f32 + ROUNDING_NUDGE) / self.scale;
        let below = self.room_above > 0;
        let drawn = canvas::draw(graphics, &target, text_scale, |c| {
            if below {
                c.shifted_down(room, paint);
            } else {
                paint(c);
            }
        });
        // SAFETY: releases the target so the buffer can be presented or resized.
        unsafe { gpu.context.SetTarget(None) };
        drawn
    }

    /// Presents the back buffer (see [`draw_and_present`](Self::draw_and_present)).
    fn present(&self, dirty: &[RECT]) -> Result<(), GraphicsError> {
        if dirty.is_empty() {
            // SAFETY: plain call. Interval 0: composition never tears, and waiting for the
            // next vertical blank would only delay the frame.
            unsafe { self.swap.Present(0, DXGI_PRESENT(0)) }.ok()?;
        } else {
            let parameters = DXGI_PRESENT_PARAMETERS {
                DirtyRectsCount: dirty.len() as u32,
                pDirtyRects: dirty.as_ptr().cast_mut(),
                pScrollRect: std::ptr::null_mut(),
                pScrollOffset: std::ptr::null_mut(),
            };
            // SAFETY: `parameters` points at `dirty`, which outlives the call; every
            // rectangle lies within the buffer (clamped by the caller). Interval 0 as above.
            unsafe { self.swap.Present1(0, DXGI_PRESENT(0), &parameters) }.ok()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Rect;

    #[test]
    fn parts_follow_the_picture_down_a_taller_buffer() {
        let slider = Rect::new(10.0, 20.5, 30.0, 4.0);
        let (at_top, clip) = whole_pixel_parts(&[slider], 1.5, 0, (100, 400));
        assert_eq!(at_top, [RECT { left: 15, top: 30, right: 60, bottom: 37 }]);
        // After the panel shrank, its picture stands at the bottom of the buffer: the same
        // rows, lower by the room above, for the same clip on the picture.
        let (lower, same_clip) = whole_pixel_parts(&[slider], 1.5, 300, (100, 400));
        assert_eq!(lower, [RECT { left: 15, top: 330, right: 60, bottom: 337 }]);
        assert_eq!(clip, same_clip);
        assert_eq!(clip, [Rect::new(10.0, 20.0, 30.0, 7.0 / 1.5)]);
        // Nothing of a part past the buffer.
        assert!(whole_pixel_parts(&[slider], 1.5, 400, (100, 400)).0.is_empty());
    }
}

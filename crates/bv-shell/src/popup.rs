//! Popup windows (flyout and context menu): a borderless, topmost, composition-drawn
//! window with the Windows 11 frame (rounded corners, system translucent material), and
//! its entrance and exit motion.
//!
//! Motion: the system flyouts rise from behind the taskbar. The window is placed just
//! below the taskbar in the z-order and moved, frame by frame, from behind the taskbar's
//! inner edge to its place. The whole window moves (material and frame included), which
//! a composition animation of the content alone cannot do. The loop runs on the UI
//! thread for the duration of the transition only (a quarter of a second) and paces
//! itself on the compositor's frames: nothing runs once the popup is still.

use std::cell::{Cell, RefCell};
use std::time::Instant;

use bv_ui_kit::backend::{Canvas, Graphics, GraphicsError, Place, WindowAcrylic, WindowSurface};
use bv_ui_kit::motion::Transition;
use bv_ui_kit::theme::Material;
use bv_ui_kit::tokens::popup::ROUND_CORNERS;
use bv_ui_kit::{Theme, ThemeMode};
use windows::core::{w, BOOL, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND};
use windows::Win32::Graphics::Dwm::{
    DwmExtendFrameIntoClientArea, DwmFlush, DwmSetWindowAttribute, DWMSBT_NONE,
    DWMSBT_TRANSIENTWINDOW, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND, DWMWCP_ROUND, DWMWINDOWATTRIBUTE,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, GetForegroundWindow, IsWindow, IsWindowVisible, LoadCursorW,
    RegisterClassW, SetForegroundWindow, SetLayeredWindowAttributes, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, GWLP_USERDATA, HWND_TOPMOST, IDC_ARROW, LWA_ALPHA, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOZORDER, SW_HIDE, SW_SHOWNA, WINDOW_EX_STYLE, WNDCLASSW, WNDPROC,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};

use crate::placement::{hidden_origin, lerp, visible_part, Edge};
use crate::screen::Layout;

/// Class of the context menu window.
pub(crate) const MENU_CLASS: PCWSTR = w!("BetterVolume.Menu");
/// Class of the flyout window. Also how the measurement tool finds the flyout.
pub(crate) const FLYOUT_CLASS: PCWSTR = w!("BetterVolume.Flyout");
/// Class of the tooltip window.
pub(crate) const TOOLTIP_CLASS: PCWSTR = w!("BetterVolume.Tooltip");
/// Class of the bubble window (FR-105). Also how checks find the bubble.
pub(crate) const BUBBLE_CLASS: PCWSTR = w!("BetterVolume.Bubble");

/// Registers the popup classes (once per process; a second call fails harmlessly).
pub(crate) fn register_classes(procedure: WNDPROC) -> windows::core::Result<()> {
    // SAFETY: a null module name returns the handle of the current executable.
    let instance: HINSTANCE = unsafe { GetModuleHandleW(None) }?.into();
    let class = WNDCLASSW {
        lpfnWndProc: procedure,
        hInstance: instance,
        // SAFETY: loads a shared system cursor.
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW) }?,
        lpszClassName: MENU_CLASS,
        ..Default::default()
    };
    // SAFETY: `class` is fully initialised and its strings are constants.
    unsafe { RegisterClassW(&class) };
    let class = WNDCLASSW { lpszClassName: FLYOUT_CLASS, ..class };
    // SAFETY: as above.
    unsafe { RegisterClassW(&class) };
    let class = WNDCLASSW { lpszClassName: TOOLTIP_CLASS, ..class };
    // SAFETY: as above.
    unsafe { RegisterClassW(&class) };
    let class = WNDCLASSW { lpszClassName: BUBBLE_CLASS, ..class };
    // SAFETY: as above.
    unsafe { RegisterClassW(&class) };
    Ok(())
}

/// Duration of one compositor frame at 60 Hz, in milliseconds.
const FRAME_MS: f32 = 1000.0 / 60.0;

/// Where a popup stands in the z-order.
#[derive(Clone, Copy)]
enum Layer {
    /// Right below the taskbar (still above every ordinary window): while it moves.
    BelowTaskbar,
    /// Above every window, the hidden-icons panel included: once in place.
    Top,
    /// Unchanged.
    Keep,
}

/// What a popup does when Windows refuses it the focus.
pub(crate) enum Unfocused<'a> {
    /// Hide again at once.
    Hide,
    /// Stay, after running this first (before the entrance).
    Then(&'a dyn Fn()),
}

/// One popup window and its drawing surface.
pub(crate) struct Popup {
    window: HWND,
    surface: RefCell<Option<WindowSurface>>,
    /// The material of the Windows volume indicator, below the surface (the bubble).
    acrylic: RefCell<Option<WindowAcrylic>>,
    /// That material failed once in this window: not tried again.
    acrylic_failed: Cell<bool>,
    /// Room around that material in the window, and the radius of its corners (pixels).
    body: Cell<(i32, f32)>,
    /// Final position and size of the last showing, in physical pixels.
    origin: Cell<(i32, i32)>,
    size: Cell<(i32, i32)>,
    scale: Cell<f32>,
    layout: Cell<Option<Layout>>,
}

impl Popup {
    /// Creates the (hidden) window. `owner` is the hidden message window: the popup
    /// procedure reaches the shell through it.
    pub fn create(owner: HWND, class: PCWSTR) -> windows::core::Result<Popup> {
        Popup::create_with(owner, class, WINDOW_EX_STYLE(0), true)
    }

    /// Creates a window that never takes the focus and lets clicks through (tooltips).
    pub fn create_passive(owner: HWND) -> windows::core::Result<Popup> {
        Popup::create_with(owner, TOOLTIP_CLASS, WS_EX_TRANSPARENT | WS_EX_NOACTIVATE, false)
    }

    /// Creates a passive window (no focus) for the bubble, which draws its own corners,
    /// outline and shadow. Layered as well: only a layered window lets clicks through to
    /// other programs' windows.
    pub fn create_passive_layered(owner: HWND, class: PCWSTR) -> windows::core::Result<Popup> {
        let extra = WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_LAYERED;
        let popup = Popup::create_with(owner, class, extra, false)?;
        // SAFETY: our own window; fully opaque layering (the content decides the pixels).
        unsafe { SetLayeredWindowAttributes(popup.window, COLORREF(0), 255, LWA_ALPHA) }?;
        Ok(popup)
    }

    fn create_with(
        owner: HWND,
        class: PCWSTR,
        extra: WINDOW_EX_STYLE,
        framed: bool,
    ) -> windows::core::Result<Popup> {
        // SAFETY: a null module name returns the handle of the current executable.
        let instance: HINSTANCE = unsafe { GetModuleHandleW(None) }?.into();
        // SAFETY: the class is registered by `register_class`; plain values otherwise.
        let window = unsafe {
            CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | extra,
                class,
                PCWSTR::null(),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                Some(instance),
                None,
            )
        }?;
        // SAFETY: our own window; the value is the owner's handle, read back by the
        // popup procedure only.
        unsafe { SetWindowLongPtrW(window, GWLP_USERDATA, owner.0 as isize) };
        // SAFETY: as above.
        unsafe {
            if !framed {
                // A tooltip draws its own corners and outline over a transparent window:
                // no frame, no material.
                set_attribute(window, DWMWA_WINDOW_CORNER_PREFERENCE, &DWMWCP_DONOTROUND);
            } else {
                // The design system chooses the corners; the frame draws them.
                let corner = if ROUND_CORNERS { DWMWCP_ROUND } else { DWMWCP_DONOTROUND };
                set_attribute(window, DWMWA_WINDOW_CORNER_PREFERENCE, &corner);
                // The system material shows through the whole client area.
                let margins = MARGINS {
                    cxLeftWidth: -1,
                    cxRightWidth: -1,
                    cyTopHeight: -1,
                    cyBottomHeight: -1,
                };
                let _ = DwmExtendFrameIntoClientArea(window, &margins);
            }
        }
        Ok(Popup {
            window,
            surface: RefCell::new(None),
            acrylic: RefCell::new(None),
            acrylic_failed: Cell::new(false),
            body: Cell::new((0, 0.0)),
            origin: Cell::new((0, 0)),
            size: Cell::new((1, 1)),
            scale: Cell::new(1.0),
            layout: Cell::new(None),
        })
    }

    pub fn window(&self) -> HWND {
        self.window
    }

    /// Whether the window still exists (it is never destroyed on purpose before exit).
    pub fn is_alive(&self) -> bool {
        // SAFETY: plain query on a handle; a stale one answers false.
        unsafe { IsWindow(Some(self.window)) }.as_bool()
    }

    pub fn is_visible(&self) -> bool {
        // SAFETY: plain query on our own window.
        unsafe { IsWindowVisible(self.window) }.as_bool()
    }

    pub fn scale(&self) -> f32 {
        self.scale.get()
    }

    /// The frame follows the theme: dark or light frame and material, or opaque. Returns
    /// the theme to paint with: opaque if Windows refused the translucent material (older
    /// builds, policies), so the popup never ends up see-through. The indicator's material
    /// needs the same builds (those that know the backdrop attribute): on older ones, what
    /// it shows is not verified.
    pub fn apply_theme(&self, theme: Theme) -> Theme {
        let dark = BOOL::from(theme.mode == ThemeMode::Dark);
        let translucent = matches!(theme.material, Material::Acrylic { .. });
        let backdrop = if translucent { DWMSBT_TRANSIENTWINDOW } else { DWMSBT_NONE };
        // SAFETY: our own window; values of the documented types.
        let accepted = unsafe {
            set_attribute(self.window, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark);
            set_attribute(self.window, DWMWA_SYSTEMBACKDROP_TYPE, &backdrop)
        };
        if translucent && !accepted {
            // SAFETY: as above.
            unsafe { set_attribute(self.window, DWMWA_SYSTEMBACKDROP_TYPE, &DWMSBT_NONE) };
            return theme.opaque();
        }
        let mut acrylic = self.acrylic.borrow_mut();
        let Material::Indicator(material) = theme.material else {
            *acrylic = None;
            return theme;
        };
        if !accepted || self.acrylic_failed.get() {
            return theme.opaque();
        }
        let drawn = match acrylic.as_mut() {
            Some(acrylic) => acrylic.set(material),
            None => {
                WindowAcrylic::new(self.window.0 as isize, material).map(|new| *acrylic = Some(new))
            }
        };
        if let Err(error) = drawn {
            self.give_up_acrylic(&mut acrylic, &error);
            return theme.opaque();
        }
        theme
    }

    /// The material failed: the bubble stays solid from its next showing on.
    fn give_up_acrylic(&self, acrylic: &mut Option<WindowAcrylic>, error: &GraphicsError) {
        crate::log::error(&format!("translucent material not drawn: {error}"));
        *acrylic = None;
        self.acrylic_failed.set(true);
    }

    /// Where the material of the Windows volume indicator goes: `margin` pixels inside the
    /// window's edges, with corners of `radius` pixels. Applied when the window is placed.
    pub fn set_body(&self, margin: i32, radius: f32) {
        self.body.set((margin, radius));
    }

    /// Sizes the surface (physical pixels) and paints it.
    pub fn paint(
        &self,
        graphics: &Graphics,
        size: (i32, i32),
        scale: f32,
        text_scale: f32,
        paint: impl FnOnce(&mut Canvas<'_>),
    ) -> Result<(), GraphicsError> {
        let (w, h) = (size.0.max(1) as u32, size.1.max(1) as u32);
        self.size.set(size);
        self.scale.set(scale);
        // The window takes the surface's size before it is shown. Done before borrowing the
        // surface: this call sends messages to the popup procedure synchronously.
        // SAFETY: our own window.
        let _ = unsafe {
            SetWindowPos(
                self.window,
                None,
                0,
                0,
                size.0,
                size.1,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            )
        };
        let mut surface = self.surface.borrow_mut();
        match surface.as_mut() {
            Some(s) => s.resize(graphics, w, h, scale)?,
            None => {
                *surface = Some(WindowSurface::new(graphics, self.window.0 as isize, w, h, scale)?)
            }
        }
        surface.as_mut().map_or(Ok(()), |s| s.render(graphics, text_scale, paint))
    }

    /// Paints again at the current size (state change while visible).
    pub fn repaint(
        &self,
        graphics: &Graphics,
        text_scale: f32,
        paint: impl FnOnce(&mut Canvas<'_>),
    ) -> Result<(), GraphicsError> {
        match self.surface.borrow_mut().as_mut() {
            Some(s) => s.render(graphics, text_scale, paint),
            None => Ok(()),
        }
    }

    /// Paints again a frame in which only `parts` (DIPs) changed (see
    /// [`WindowSurface::render_parts`]).
    pub fn repaint_parts(
        &self,
        graphics: &Graphics,
        text_scale: f32,
        parts: &[bv_ui_kit::Rect],
        paint_all: impl FnOnce(&mut Canvas<'_>),
        paint_parts: impl Fn(&mut Canvas<'_>),
    ) -> Result<(), GraphicsError> {
        match self.surface.borrow_mut().as_mut() {
            Some(s) => s.render_parts(graphics, text_scale, parts, paint_all, paint_parts),
            None => Ok(()),
        }
    }

    /// Whether the window has a drawing surface (it keeps the last frame painted).
    pub fn has_surface(&self) -> bool {
        self.surface.borrow().is_some()
    }

    /// Forgets the drawing surface (the graphics objects are being rebuilt).
    pub fn drop_surface(&self) {
        let old = self.surface.borrow_mut().take();
        drop(old);
    }

    /// Shows the (already painted) popup at `origin`, rising from behind the taskbar when
    /// `motion` is given, and gives it the keyboard focus. Returns whether it got the
    /// focus (Windows refuses it when the request no longer comes from the user); in that
    /// case `unfocused` decides, before the popup moves, whether it is hidden again or
    /// what to do first.
    pub fn show(
        &self,
        graphics: &Graphics,
        layout: Layout,
        origin: (i32, i32),
        motion: Option<Transition>,
        unfocused: Unfocused<'_>,
    ) -> bool {
        self.origin.set(origin);
        self.layout.set(Some(layout));
        let start = match motion {
            Some(_) => hidden_origin(origin, self.size.get(), &layout.monitor, layout.edge),
            None => origin,
        };
        // While it rises, the popup sits right below the taskbar (the part not yet risen
        // is hidden behind it; the first position lies past the monitor's edge, so nothing
        // can flash). Without motion, and once in place, it is on top of everything,
        // including the hidden-icons panel it may have been opened from.
        let rising = if motion.is_some() { Layer::BelowTaskbar } else { Layer::Top };
        self.place(graphics, layout, start, rising);
        // SAFETY: our own window.
        let focused = unsafe {
            let _ = ShowWindow(self.window, SW_SHOWNA);
            // The shell lets the owner of a tray icon take the foreground when the user
            // acts on the icon, so this succeeds for clicks and menu requests.
            let _ = SetForegroundWindow(self.window);
            GetForegroundWindow() == self.window
        };
        if !focused {
            match unfocused {
                Unfocused::Hide => {
                    // SAFETY: our own window.
                    let _ = unsafe { ShowWindow(self.window, SW_HIDE) };
                    return false;
                }
                Unfocused::Then(first) => first(),
            }
        }
        // Taking the foreground raised the window: back to its layer.
        self.place(graphics, layout, start, rising);
        if let Some(transition) = motion {
            self.slide(graphics, layout, start, origin, transition);
            self.place(graphics, layout, origin, Layer::Top);
        }
        focused
    }

    /// Final position of the last showing, in physical pixels.
    pub fn origin(&self) -> (i32, i32) {
        self.origin.get()
    }

    /// Resizes the surface of a shown popup and paints it (a bubble's new
    /// content); [`set_frame`](Self::set_frame) then gives the window the same size.
    /// Sends no window message, so the caller may hold its state while painting.
    pub fn resize_render(
        &self,
        graphics: &Graphics,
        size: (i32, i32),
        text_scale: f32,
        paint: impl FnOnce(&mut Canvas<'_>),
    ) -> Result<(), GraphicsError> {
        let (w, h) = (size.0.max(1) as u32, size.1.max(1) as u32);
        let mut surface = self.surface.borrow_mut();
        let Some(surface) = surface.as_mut() else { return Ok(()) };
        surface.resize(graphics, w, h, self.scale.get())?;
        surface.render(graphics, text_scale, paint)
    }

    /// One frame of a height change of a shown popup: paints it, then shows it and gives the
    /// window its place and size in the same compositor frame, so that the edge that stays
    /// in place, and what stands against it, never move. `tallest` is the greatest height
    /// (physical pixels) of the whole change. `paint` runs with the caller's state held;
    /// [`show_tall`](Self::show_tall) sends window messages and must not.
    pub fn draw_tall(
        &self,
        graphics: &Graphics,
        size: (i32, i32),
        tallest: i32,
        text_scale: f32,
        paint: impl FnOnce(&mut Canvas<'_>),
    ) -> Result<(), GraphicsError> {
        let at_bottom = self.layout.get().is_none_or(|l| l.edge != Edge::Top);
        let mut surface = self.surface.borrow_mut();
        let Some(surface) = surface.as_mut() else { return Ok(()) };
        let size = (size.0.max(1) as u32, size.1.max(1) as u32);
        surface.draw_tall(graphics, size, tallest.max(1) as u32, at_bottom, text_scale, paint)
    }

    /// Shows the frame painted by [`draw_tall`](Self::draw_tall) and moves the window with it.
    pub fn show_tall(
        &self,
        graphics: &Graphics,
        origin: (i32, i32),
        size: (i32, i32),
    ) -> Result<(), GraphicsError> {
        self.size.set(size);
        self.origin.set(origin);
        let Some(layout) = self.layout.get() else { return Ok(()) };
        // Right after a composition pass: the whole frame's time is left for the picture
        // and the window to change together. Without a compositor clock, at once.
        // SAFETY: plain call.
        let _ = unsafe { DwmFlush() };
        let (_, offset) = visible_part(origin, size, &layout.monitor);
        if let Some(surface) = self.surface.borrow_mut().as_mut() {
            surface.show_drawn(graphics, offset.0, offset.1)?;
        }
        self.place(graphics, layout, origin, Layer::Keep);
        Ok(())
    }

    /// Moves and sizes a shown popup in one step, keeping its place in the z-order.
    /// Sends window messages to the popup: call it without holding state its window
    /// procedure looks up.
    pub fn set_frame(&self, graphics: &Graphics, origin: (i32, i32), size: (i32, i32)) {
        self.size.set(size);
        self.origin.set(origin);
        if let Some(layout) = self.layout.get() {
            self.place(graphics, layout, origin, Layer::Keep);
        }
    }

    /// Shows the (already painted) popup at `origin` on top of everything, without
    /// activating it and without motion (tooltips).
    pub fn show_inactive(&self, graphics: &Graphics, layout: Layout, origin: (i32, i32)) {
        self.origin.set(origin);
        self.layout.set(Some(layout));
        self.place(graphics, layout, origin, Layer::Top);
        // SAFETY: our own window.
        let _ = unsafe { ShowWindow(self.window, SW_SHOWNA) };
    }

    /// Shows the (already painted) popup at `origin` without activating it, either right
    /// below the taskbar in the z-order (it is about to rise from behind it, moved by its
    /// owner's timer) or on top of everything. Sends window messages to the popup.
    pub fn show_passive(
        &self,
        graphics: &Graphics,
        layout: Layout,
        origin: (i32, i32),
        below_taskbar: bool,
    ) {
        self.origin.set(origin);
        self.layout.set(Some(layout));
        let layer = if below_taskbar { Layer::BelowTaskbar } else { Layer::Top };
        self.place(graphics, layout, origin, layer);
        // SAFETY: our own window.
        let _ = unsafe { ShowWindow(self.window, SW_SHOWNA) };
    }

    /// Puts a shown popup on top of everything, where it stands (end of a rise).
    pub fn raise(&self, graphics: &Graphics) {
        if let Some(layout) = self.layout.get() {
            self.place(graphics, layout, self.origin.get(), Layer::Top);
        }
    }

    /// Puts a shown popup right below the taskbar, where it stands (start of a sink).
    pub fn lower(&self, graphics: &Graphics) {
        if let Some(layout) = self.layout.get() {
            self.place(graphics, layout, self.origin.get(), Layer::BelowTaskbar);
        }
    }

    /// Hides the popup at once, wherever it stands.
    pub fn hide_now(&self) {
        // SAFETY: our own window.
        let _ = unsafe { ShowWindow(self.window, SW_HIDE) };
    }

    /// Hides the popup, sinking behind the taskbar when `motion` is given.
    pub fn hide(&self, graphics: Option<&Graphics>, motion: Option<Transition>) {
        if !self.is_visible() {
            return;
        }
        if let (Some(graphics), Some(transition), Some(layout)) =
            (graphics, motion, self.layout.get())
        {
            let origin = self.origin.get();
            let end = hidden_origin(origin, self.size.get(), &layout.monitor, layout.edge);
            self.place(graphics, layout, origin, Layer::BelowTaskbar);
            self.slide(graphics, layout, origin, end, transition);
        }
        // SAFETY: our own window.
        let _ = unsafe { ShowWindow(self.window, SW_HIDE) };
    }

    /// Puts the popup at `origin`, cut to its monitor (the part past the monitor's edge is
    /// left out and the content shifted to match), in the given layer of the z-order.
    fn place(&self, graphics: &Graphics, layout: Layout, origin: (i32, i32), layer: Layer) {
        let (part, offset) = visible_part(origin, self.size.get(), &layout.monitor);
        let mut flags = SWP_NOACTIVATE;
        let after = match (layer, layout.taskbar) {
            (Layer::BelowTaskbar, Some(taskbar)) => Some(taskbar),
            (Layer::BelowTaskbar, None) | (Layer::Top, _) => Some(HWND_TOPMOST),
            (Layer::Keep, _) => {
                flags |= SWP_NOZORDER;
                None
            }
        };
        if let Some(surface) = self.surface.borrow_mut().as_mut() {
            let _ = surface.set_offset(graphics, offset.0, offset.1);
        }
        let mut acrylic = self.acrylic.borrow_mut();
        if let Some(shown) = acrylic.as_mut() {
            let (margin, radius) = self.body.get();
            let (width, height) = self.size.get();
            let arranged = shown.arrange(Place {
                origin: (offset.0 + margin, offset.1 + margin),
                size: (width - 2 * margin, height - 2 * margin),
                radius,
                scale: self.scale.get(),
            });
            if let Err(error) = arranged {
                self.give_up_acrylic(&mut acrylic, &error);
            }
        }
        // Released before the call below, which sends window messages.
        drop(acrylic);
        // SAFETY: our own window; the taskbar handle is only used as a z-order anchor.
        let _ = unsafe {
            SetWindowPos(
                self.window,
                after,
                part.left,
                part.top,
                part.width(),
                part.height(),
                flags,
            )
        };
    }

    /// Moves the window from `from` to `to` along the transition, one position per
    /// compositor frame.
    fn slide(
        &self,
        graphics: &Graphics,
        layout: Layout,
        from: (i32, i32),
        to: (i32, i32),
        transition: Transition,
    ) {
        let started = Instant::now();
        loop {
            // One frame ahead: each position is the one due when the compositor shows it
            // (next frame), so the very first frame of an entrance already shows pixels.
            let elapsed = started.elapsed().as_secs_f32() * 1000.0 + FRAME_MS;
            self.place(graphics, layout, lerp(from, to, transition.progress(elapsed)), Layer::Keep);
            if elapsed >= transition.duration_ms as f32 {
                break;
            }
            // SAFETY: plain call; waits for the next composition pass.
            if unsafe { DwmFlush() }.is_err() {
                // No compositor clock (should not happen on Windows 11): a frame's time.
                std::thread::sleep(std::time::Duration::from_millis(16));
            }
        }
    }
}

impl Drop for Popup {
    fn drop(&mut self) {
        // What draws in the window goes first.
        drop(self.acrylic.take());
        self.drop_surface();
        // SAFETY: our own window, destroyed once, on its thread.
        let _ = unsafe { DestroyWindow(self.window) };
    }
}

/// Sets one DWM attribute; returns whether Windows accepted it.
///
/// # Safety
/// `window` must be a window of this process and `T` the documented type of `attribute`.
unsafe fn set_attribute<T>(window: HWND, attribute: DWMWINDOWATTRIBUTE, value: &T) -> bool {
    // SAFETY: the caller guarantees the attribute type; size and pointer match `value`.
    unsafe {
        DwmSetWindowAttribute(window, attribute, (value as *const T).cast(), size_of::<T>() as u32)
    }
    .is_ok()
}

#[cfg(test)]
mod tests {
    use bv_ui_kit::controls::bubble;
    use bv_ui_kit::theme::IndicatorMaterial;
    use bv_ui_kit::ThemeInputs;
    use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::DefWindowProcW;

    use super::*;

    unsafe extern "system" fn procedure(
        window: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        // SAFETY: the message as Windows sent it.
        unsafe { DefWindowProcW(window, message, wparam, lparam) }
    }

    #[test]
    fn windows_accepts_the_material_of_its_volume_indicator() {
        register_classes(Some(procedure)).unwrap();
        let popup = Popup::create_passive_layered(HWND::default(), BUBBLE_CLASS).unwrap();
        // Twice: a window that lost the material (transparency turned off) takes it again.
        for _ in 0..2 {
            for system_mode in [ThemeMode::Dark, ThemeMode::Light] {
                let inputs = ThemeInputs { system_mode, transparency: true, ..Default::default() };
                let Material::Indicator(material) = bubble::theme(Theme::shell(&inputs)).material
                else {
                    panic!("the bubble is translucent")
                };
                let mut acrylic = WindowAcrylic::new(popup.window.0 as isize, material).unwrap();
                for scale in [1.0, 2.25] {
                    let place =
                        Place { origin: (13, 13), size: (192, 47), radius: 7.0 * scale, scale };
                    acrylic.arrange(place).unwrap();
                }
                // Shown while Windows changes mode: painted again, not only kept.
                let changed = IndicatorMaterial { luminosity: 0.5, ..material };
                acrylic.set(changed).unwrap();
            }
        }
    }

    #[test]
    fn a_failed_material_leaves_the_bubble_solid() {
        register_classes(Some(procedure)).unwrap();
        let popup = Popup::create_passive_layered(HWND::default(), BUBBLE_CLASS).unwrap();
        popup.acrylic_failed.set(true);
        let inputs = ThemeInputs { transparency: true, ..Default::default() };
        let theme = bubble::theme(Theme::shell(&inputs));
        assert_eq!(popup.apply_theme(theme).material, theme.opaque().material);
        assert!(popup.acrylic.borrow().is_none());
    }
}

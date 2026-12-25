//! The material of the Windows volume indicator, drawn by the Windows compositor below a
//! window's own content: what lies behind the window, blurred, with its luminosity held
//! near that of the tint, then tinted. The system material of the window frame cannot give
//! that look (it does not hold the luminosity).
//!
//! The recipe is the one of the Windows acrylic brush: a blur, a "luminosity" blend, a
//! "color" blend. Its last layer, a noise texture at 2 %, is replaced by its mean, a plain
//! grey: the grain itself is about one level out of 255.

use std::cell::Cell;
use std::mem::ManuallyDrop;

use windows::core::{implement, Interface, GUID, HSTRING, PCWSTR};
use windows::Foundation::{IPropertyValue, PropertyValue};
use windows::Graphics::Effects::{
    IGraphicsEffect, IGraphicsEffectSource, IGraphicsEffectSource_Impl, IGraphicsEffect_Impl,
};
use windows::Win32::Foundation::{E_BOUNDS, E_NOTIMPL, HWND};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_BLEND_MODE, D2D1_BLEND_MODE_COLOR, D2D1_BLEND_MODE_LUMINOSITY, D2D1_BORDER_MODE_HARD,
};
use windows::Win32::Graphics::Direct2D::{
    CLSID_D2D1ArithmeticComposite, CLSID_D2D1Blend, CLSID_D2D1Flood, CLSID_D2D1GaussianBlur,
    D2D1_GAUSSIANBLUR_OPTIMIZATION_BALANCED,
};
use windows::Win32::System::WinRT::Composition::ICompositorDesktopInterop;
use windows::Win32::System::WinRT::Graphics::Direct2D::{
    IGraphicsEffectD2D1Interop, IGraphicsEffectD2D1Interop_Impl, GRAPHICS_EFFECT_PROPERTY_MAPPING,
};
use windows::Win32::System::WinRT::{
    CreateDispatcherQueueController, DispatcherQueueOptions, DQTAT_COM_NONE, DQTYPE_THREAD_CURRENT,
};
use windows::UI::Composition::Desktop::DesktopWindowTarget;
use windows::UI::Composition::{
    CompositionEffectSourceParameter, CompositionRoundedRectangleGeometry, Compositor, SpriteVisual,
};
use windows_numerics::{Vector2, Vector3};

use super::GraphicsError;
use crate::theme::IndicatorMaterial;
use crate::Color;

/// Standard deviation of the blur, in DIPs, as in the Windows brush.
const BLUR: f32 = 30.0;

/// The mean of the noise texture (a grey) and its opacity.
const NOISE: (Color, f32) = (Color { r: 0.5, g: 0.5, b: 0.5, a: 1.0 }, 0.02);

/// Name of the effect's input: what lies behind the window.
const BEHIND: windows::core::PCWSTR = windows::core::w!("behind");

thread_local! {
    /// Whether [`ensure_queue`] has run on this thread.
    static QUEUE: Cell<bool> = const { Cell::new(false) };
}

/// Makes sure this thread has the dispatcher queue the Windows compositor needs, served by
/// the thread's ordinary message loop. A failure shows when the compositor is created (a
/// queue made by someone else is fine). The queue is kept for the thread's life and never
/// released: at the end of the thread, COM is already gone.
fn ensure_queue() {
    if QUEUE.replace(true) {
        return;
    }
    let options = DispatcherQueueOptions {
        dwSize: size_of::<DispatcherQueueOptions>() as u32,
        threadType: DQTYPE_THREAD_CURRENT,
        apartmentType: DQTAT_COM_NONE,
    };
    // SAFETY: the options carry their size.
    let _ = unsafe { CreateDispatcherQueueController(options) }.map(ManuallyDrop::new);
}

/// The material below the content of one window. Dropping it removes the material.
pub struct WindowAcrylic {
    compositor: Compositor,
    visual: SpriteVisual,
    _target: DesktopWindowTarget,
    clip: CompositionRoundedRectangleGeometry,
    material: IndicatorMaterial,
    place: Option<Place>,
}

/// Where the material goes in its window, in physical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    /// Top-left corner.
    pub origin: (i32, i32),
    /// Width and height.
    pub size: (i32, i32),
    /// Radius of the rounded corners.
    pub radius: f32,
    /// Pixels per DIP (the blur follows it).
    pub scale: f32,
}

impl WindowAcrylic {
    /// Attaches the material to the window `hwnd` (its raw handle value), below its drawing
    /// surface. The window must have been created with `WS_EX_NOREDIRECTIONBITMAP`, on this
    /// thread. Nothing shows before [`arrange`](Self::arrange).
    pub fn new(hwnd: isize, material: IndicatorMaterial) -> Result<WindowAcrylic, GraphicsError> {
        ensure_queue();
        let compositor = Compositor::new()?;
        let interop: ICompositorDesktopInterop = compositor.cast()?;
        // SAFETY: a live window of this thread (caller's contract); a stale handle only
        // makes the call fail. Not topmost: the drawing surface is.
        let target = unsafe {
            interop.CreateDesktopWindowTarget(HWND(hwnd as *mut core::ffi::c_void), false)
        }?;
        let visual = compositor.CreateSpriteVisual()?;
        let clip = compositor.CreateRoundedRectangleGeometry()?;
        visual.SetClip(&compositor.CreateGeometricClipWithGeometry(&clip)?)?;
        paint(&compositor, &visual, &material, 1.0)?;
        target.SetRoot(&visual)?;
        Ok(WindowAcrylic { compositor, visual, _target: target, clip, material, place: None })
    }

    /// Changes the material (light or dark mode); nothing to do when it is the same.
    pub fn set(&mut self, material: IndicatorMaterial) -> Result<(), GraphicsError> {
        if self.material != material {
            let scale = self.place.map_or(1.0, |p| p.scale);
            paint(&self.compositor, &self.visual, &material, scale)?;
            self.material = material;
        }
        Ok(())
    }

    /// Puts the material at `place`; nothing to do when it is there already.
    pub fn arrange(&mut self, place: Place) -> Result<(), GraphicsError> {
        if self.place == Some(place) {
            return Ok(());
        }
        if self.place.map_or(1.0, |p| p.scale) != place.scale {
            paint(&self.compositor, &self.visual, &self.material, place.scale)?;
        }
        let size = Vector2 { X: place.size.0.max(0) as f32, Y: place.size.1.max(0) as f32 };
        self.visual.SetOffset(Vector3 {
            X: place.origin.0 as f32,
            Y: place.origin.1 as f32,
            Z: 0.0,
        })?;
        self.visual.SetSize(size)?;
        self.clip.SetSize(size)?;
        self.clip.SetCornerRadius(Vector2 { X: place.radius, Y: place.radius })?;
        self.place = Some(place);
        Ok(())
    }
}

impl Drop for WindowAcrylic {
    fn drop(&mut self) {
        // At once, so that the window can take another one.
        let _ = self.compositor.Close();
    }
}

/// Gives the visual the brush of `material`.
fn paint(
    compositor: &Compositor,
    visual: &SpriteVisual,
    material: &IndicatorMaterial,
    scale: f32,
) -> windows::core::Result<()> {
    // SAFETY: a constant, null-terminated string.
    let name = HSTRING::from_wide(unsafe { BEHIND.as_wide() });
    let behind: IGraphicsEffectSource = CompositionEffectSourceParameter::Create(&name)?.cast()?;
    let blurred = Effect::source(
        CLSID_D2D1GaussianBlur,
        vec![
            PropertyValue::CreateSingle(BLUR * scale)?.cast()?,
            PropertyValue::CreateUInt32(D2D1_GAUSSIANBLUR_OPTIMIZATION_BALANCED.0 as u32)?
                .cast()?,
            PropertyValue::CreateUInt32(D2D1_BORDER_MODE_HARD.0 as u32)?.cast()?,
        ],
        vec![behind],
    );
    // The two blend modes carry each other's name in Direct2D: "color" is the one that takes
    // the luminosity of the upper layer, and the other way round.
    let held = blend(D2D1_BLEND_MODE_COLOR, blurred, material.tint, material.luminosity)?;
    let tinted = blend(D2D1_BLEND_MODE_LUMINOSITY, held, material.tint, material.tint_opacity)?;
    // Factors of: both multiplied, the first, the second, a constant.
    let shares = [0.0, 1.0 - NOISE.1, NOISE.1, 0.0];
    let grained = Effect::source(
        CLSID_D2D1ArithmeticComposite,
        vec![
            PropertyValue::CreateSingleArray(&shares)?.cast()?,
            PropertyValue::CreateBoolean(false)?.cast()?,
        ],
        vec![tinted, flood(NOISE.0)?],
    );
    let effect: IGraphicsEffect = grained.cast()?;
    let brush = compositor.CreateEffectFactory(&effect)?.CreateBrush()?;
    brush.SetSourceParameter(&name, &compositor.CreateBackdropBrush()?)?;
    visual.SetBrush(&brush)
}

/// `below` with a plain colour blended over it.
fn blend(
    mode: D2D1_BLEND_MODE,
    below: IGraphicsEffectSource,
    color: Color,
    opacity: f32,
) -> windows::core::Result<IGraphicsEffectSource> {
    let mode = PropertyValue::CreateUInt32(mode.0 as u32)?.cast()?;
    Ok(Effect::source(CLSID_D2D1Blend, vec![mode], vec![below, flood(color.with_alpha(opacity))?]))
}

/// A plain colour.
fn flood(c: Color) -> windows::core::Result<IGraphicsEffectSource> {
    let value = PropertyValue::CreateSingleArray(&[c.r, c.g, c.b, c.a])?.cast()?;
    Ok(Effect::source(CLSID_D2D1Flood, vec![value], vec![]))
}

/// One Direct2D effect described to the Windows compositor.
#[implement(IGraphicsEffect, IGraphicsEffectSource, IGraphicsEffectD2D1Interop)]
struct Effect {
    id: GUID,
    /// Values of the effect's properties, in the order of their Direct2D index.
    properties: Vec<IPropertyValue>,
    sources: Vec<IGraphicsEffectSource>,
}

impl Effect {
    fn source(
        id: GUID,
        properties: Vec<IPropertyValue>,
        sources: Vec<IGraphicsEffectSource>,
    ) -> IGraphicsEffectSource {
        Effect { id, properties, sources }.into()
    }
}

impl IGraphicsEffectSource_Impl for Effect_Impl {}

impl IGraphicsEffect_Impl for Effect_Impl {
    fn Name(&self) -> windows::core::Result<HSTRING> {
        Ok(HSTRING::new())
    }

    fn SetName(&self, _: &HSTRING) -> windows::core::Result<()> {
        Ok(())
    }
}

impl IGraphicsEffectD2D1Interop_Impl for Effect_Impl {
    fn GetEffectId(&self) -> windows::core::Result<GUID> {
        Ok(self.id)
    }

    fn GetNamedPropertyMapping(
        &self,
        _: &PCWSTR,
        _: *mut u32,
        _: *mut GRAPHICS_EFFECT_PROPERTY_MAPPING,
    ) -> windows::core::Result<()> {
        // Only asked for animated properties; there are none.
        Err(E_NOTIMPL.into())
    }

    fn GetPropertyCount(&self) -> windows::core::Result<u32> {
        Ok(self.properties.len() as u32)
    }

    fn GetProperty(&self, index: u32) -> windows::core::Result<IPropertyValue> {
        self.properties.get(index as usize).cloned().ok_or_else(|| E_BOUNDS.into())
    }

    fn GetSource(&self, index: u32) -> windows::core::Result<IGraphicsEffectSource> {
        self.sources.get(index as usize).cloned().ok_or_else(|| E_BOUNDS.into())
    }

    fn GetSourceCount(&self) -> windows::core::Result<u32> {
        Ok(self.sources.len() as u32)
    }
}

//! Frosted-glass material parameters for the session history popover.
//!
//! The popover background is drawn entirely by Lumen's own GPU renderer: the
//! scene is copied, downsampled, blurred along both axes and then composited
//! through this material. No platform blur API is involved.

/// Visual recipe for the frosted-glass surface, modelled on the macOS 15
/// Sequoia material. Values are in logical points unless noted.
#[derive(Clone, Copy, Debug)]
pub struct FrostedGlass {
    /// Gaussian blur radius of the sampled backdrop.
    pub blur_radius: f32,
    /// How much of the blurred backdrop survives; the remainder is the
    /// material tint. The layer itself stays opaque so the sharp scene behind
    /// it cannot bleed through.
    pub opacity: f32,
    /// Backdrop colour saturation. Dark materials desaturate the backdrop --
    /// a value below 1 is intentional, otherwise terminal colours bleed
    /// through as green/cyan smear instead of a neutral frost.
    pub saturation: f32,
    /// Backdrop brightness.
    pub brightness: f32,
    /// Backdrop contrast.
    pub contrast: f32,
    /// Extra tint laid over the blurred backdrop.
    pub tint_opacity: f32,
    /// Panel corner radius.
    pub corner_radius: f32,
    /// Hairline border opacity.
    pub border_opacity: f32,
    /// Hairline border width.
    pub border_width: f32,
    /// Inner edge highlight.
    pub highlight_opacity: f32,
    /// Outer drop shadow.
    pub shadow_opacity: f32,
    /// Gain applied to the blurred backdrop before it is screen-blended over
    /// the panel colour. This vibrancy glow is what makes the frosted surface
    /// show soft waves of the content behind it.
    pub glow: f32,
}

impl Default for FrostedGlass {
    fn default() -> Self {
        Self {
            blur_radius: 24.0,
            opacity: 0.72,
            saturation: 0.45,
            brightness: 1.05,
            contrast: 1.05,
            tint_opacity: 0.12,
            corner_radius: 14.0,
            border_opacity: 0.32,
            border_width: 1.0,
            highlight_opacity: 0.18,
            shadow_opacity: 0.16,
            glow: 0.75,
        }
    }
}

impl FrostedGlass {
    /// Kernel radius in the low-resolution blur target. The backdrop is
    /// downsampled 8x before blurring, so the kernel is expressed in those
    /// texels; the box downsample supplies part of the total smoothing.
    pub fn kernel_radius(&self) -> f32 {
        (self.blur_radius * 0.42).clamp(2.0, 24.0)
    }
}

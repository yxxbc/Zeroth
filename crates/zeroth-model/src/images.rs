//! Picture geometry the `/settings` menu quotes: widths in **columns**.
//! The image renderer and its budget stay in `zeroth-media`.

/// The widths the **Image width** row cycles. Listed ascending so the menu
/// reads sensibly; the default sits at the end, so cycling from it wraps to
/// the narrowest first.
pub const IMAGE_WIDTH_CHOICES: &[u16] = &[60, 80, 120];

/// The default **Image width**: the widest choice, so a picture opens as large
/// as the terminal allows and narrowing is the deliberate act.
pub const DEFAULT_IMAGE_WIDTH: u16 = 120;

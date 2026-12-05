// SPDX-License-Identifier: MPL-2.0

/// How browser pixels are allowed to cross into the host. A CPU frame may
/// still be uploaded to the host's GPU for display.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum FrameTransfer {
    /// Use GPU sharing when possible, otherwise deliver CPU pixels.
    #[default]
    PreferGpu,
    /// Never read pixels back to CPU memory for delivery.
    GpuOnly,
    /// Deliver pixels in CPU memory; never substitute a shared GPU image.
    CpuOnly,
}

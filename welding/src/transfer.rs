#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum FrameTransfer {
    #[default]
    PreferGpu,
    GpuOnly,
    CpuOnly,
}

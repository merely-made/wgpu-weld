// SPDX-License-Identifier: MPL-2.0
//! Copy a callback-scoped CEF image before Chromium can reuse it.
use std::ffi::{CStr, c_char, c_void};
use std::fs::File;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::FileTypeExt;
use std::path::{Path, PathBuf};
use std::ptr::NonNull;

use super::LinuxFrameOptions;
use crate::FrameTransfer;
use crate::native_frame::{CpuBitmap, DmaBufImage, DmaBufPlane, ImportError, NativeFrame};
use dpi::PhysicalSize;

#[derive(Clone, Copy, Default)]
#[repr(C)]
struct Plane {
    fd: i32,
    offset: i32,
    pitch: i32,
}

#[repr(C)]
struct Source {
    width: i32,
    height: i32,
    count: i32,
    format: u32,
    modifier: u64,
    planes: [Plane; 4],
}

unsafe extern "C" {
    fn weld_copier_new(fd: i32) -> *mut c_void;
    fn weld_copier_destroy(copier: *mut c_void);
    fn weld_snapshot_gpu(
        copier: *mut c_void,
        source: *const Source,
        fd: *mut i32,
        pitch: *mut u32,
    ) -> *const c_char;
    fn weld_snapshot_cpu(
        copier: *mut c_void,
        source: *const Source,
        pixels: *mut u8,
    ) -> *const c_char;
}

struct Device {
    native: NonNull<c_void>,
    _node: File,
}

// SAFETY: the producer serializes access with a mutex. The copier restores the
// calling thread's EGL state before it is unlocked; its context is never
// left current on the callback thread.
unsafe impl Send for Device {}

impl Drop for Device {
    fn drop(&mut self) {
        // SAFETY: `native` came from a successful `weld_copier_new` and is destroyed once,
        // here, by its only owner.
        unsafe { weld_copier_destroy(self.native.as_ptr()) };
    }
}

fn render_node(selected: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(path) = selected {
        return Ok(path.to_owned());
    }
    let entries = std::fs::read_dir("/dev/dri").map_err(|e| e.to_string())?;
    let mut nodes = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name();
        if name
            .to_str()
            .and_then(|s| s.strip_prefix("renderD"))
            .and_then(|s| s.parse::<u32>().ok())
            .is_some()
            && entry
                .file_type()
                .map_err(|e| e.to_string())?
                .is_char_device()
        {
            nodes.push(entry.path());
        }
    }
    match nodes.len() {
        1 => Ok(nodes.remove(0)),
        0 => Err("no DRM render node is available".into()),
        _ => Err(
            "multiple DRM devices: set LinuxFrameOptions::render_node to the browser's render node"
                .into(),
        ),
    }
}

impl Device {
    fn open(selected: Option<&Path>) -> Result<Self, String> {
        let path = render_node(selected)?;
        let node = File::options()
            .read(true)
            .write(true)
            .open(&path)
            .map_err(|e| format!("open {}: {e}", path.display()))?;
        // SAFETY: `node` is an open render-node fd that `Device` keeps alive alongside the
        // copier it creates.
        let native = NonNull::new(unsafe { weld_copier_new(node.as_raw_fd()) })
            .ok_or_else(|| format!("GBM could not open {}", path.display()))?;
        Ok(Self {
            native,
            _node: node,
        })
    }
}

pub(super) struct Copier {
    options: LinuxFrameOptions,
    device: Option<Device>,
}

impl Copier {
    pub(super) fn new(options: LinuxFrameOptions) -> Result<Self, ImportError> {
        let device = match options.transfer {
            FrameTransfer::CpuOnly => None,
            _ => match Device::open(options.render_node.as_deref()) {
                Ok(device) => Some(device),
                Err(error) if options.transfer == FrameTransfer::PreferGpu => {
                    log::warn!("CEF will use software paint: {error}");
                    None
                },
                Err(error) => return Err(ImportError::FrameCopy(error)),
            },
        };
        Ok(Self { options, device })
    }

    pub(super) fn uses_shared_texture(&self) -> bool {
        self.device.is_some()
    }

    pub(super) fn transfer(&self) -> FrameTransfer {
        self.options.transfer
    }

    pub(super) fn snapshot(
        &mut self,
        info: &cef::AcceleratedPaintInfo,
        generation: u64,
    ) -> Result<NativeFrame, ImportError> {
        let invalid = ImportError::InvalidFrame;
        let count = info.plane_count as usize;
        let width = info.extra.coded_size.width;
        let height = info.extra.coded_size.height;
        if width <= 0
            || height <= 0
            || width.checked_mul(4).is_none()
            || count == 0
            || count > 4
            || count > info.planes.len()
        {
            return Err(invalid("invalid CEF image dimensions or plane count"));
        }
        use cef::sys::cef_color_type_t::*;
        let (fourcc, format) = match *info.format.as_ref() {
            CEF_COLOR_TYPE_BGRA_8888 => (*b"AR24", wgpu::TextureFormat::Bgra8UnormSrgb),
            CEF_COLOR_TYPE_RGBA_8888 => (*b"AB24", wgpu::TextureFormat::Rgba8UnormSrgb),
            _ => return Err(invalid("unsupported CEF pixel format")),
        };
        let mut source = Source {
            width,
            height,
            count: count as i32,
            format: u32::from_le_bytes(fourcc),
            modifier: info.modifier,
            planes: [Plane::default(); 4],
        };
        for (src, dst) in info.planes[..count].iter().zip(&mut source.planes) {
            if src.fd < 0 || src.stride == 0 {
                return Err(invalid("invalid CEF plane"));
            }
            *dst = Plane {
                fd: src.fd,
                offset: src
                    .offset
                    .try_into()
                    .map_err(|_| invalid("CEF plane offset out of range"))?,
                pitch: src
                    .stride
                    .try_into()
                    .map_err(|_| invalid("CEF plane stride out of range"))?,
            };
        }
        let device = self
            .device
            .as_ref()
            .ok_or(invalid("missing frame copy device"))?;
        let gpu = || source.copy_gpu(device, format, generation);
        let cpu = || source.copy_cpu(device, format, generation);
        match self.options.transfer {
            FrameTransfer::GpuOnly => gpu(),
            FrameTransfer::CpuOnly => cpu(),
            FrameTransfer::PreferGpu => gpu().or_else(|gpu_error| {
                log::debug!("CEF GPU snapshot unavailable: {gpu_error}; trying CPU");
                cpu().map_err(|cpu_error| {
                    ImportError::FrameCopy(format!("{gpu_error}; {cpu_error}"))
                })
            }),
        }
    }
    pub(super) fn import(
        &self,
        frame: NativeFrame,
        host: &crate::HostWgpuContext,
    ) -> Result<(crate::ImportedTexture, crate::CefSurfaceMode), ImportError> {
        use crate::WgpuTextureImporter;
        let mode = frame.surface_mode();
        if self.options.transfer != FrameTransfer::PreferGpu {
            let texture =
                WgpuTextureImporter::import_with_transfer(frame, host, self.options.transfer)?;
            return Ok((texture, mode));
        }
        let NativeFrame::DmaBufImage(image) = frame else {
            return Ok((WgpuTextureImporter::import(frame, host)?, mode));
        };
        // The Vulkan importer consumes the fd even on failure. Retain our
        // owned snapshot so a host lacking external-image support can receive
        // exactly this frame without waiting for Chromium to repaint.
        let size = image.size();
        let format = image.format();
        let generation = image.generation();
        let fourcc = image.drm_format();
        let (buffers, planes) = image.into_owned_parts();
        let fd = buffers
            .first()
            .ok_or(ImportError::InvalidFrame("missing snapshot fd"))?;
        let pitch = planes
            .first()
            .ok_or(ImportError::InvalidFrame("missing snapshot layout"))?
            .stride();
        let gpu_copy = || {
            let handle = fd
                .try_clone()
                .map_err(|e| ImportError::FrameCopy(e.to_string()))?;
            let for_host = DmaBufImage::from_owned_buffers(
                vec![handle],
                planes,
                size,
                format,
                fourcc,
                0,
                generation,
            )?;
            WgpuTextureImporter::import(NativeFrame::DmaBufImage(for_host), host)
        };
        match gpu_copy() {
            Ok(texture) => Ok((texture, crate::CefSurfaceMode::AcceleratedPaint)),
            Err(gpu_error) => {
                let device = self
                    .device
                    .as_ref()
                    .ok_or(ImportError::InvalidFrame("missing snapshot device"))?;
                let mut source = Source {
                    width: size.width as i32,
                    height: size.height as i32,
                    count: 1,
                    format: fourcc,
                    modifier: 0,
                    planes: [Plane::default(); 4],
                };
                source.planes[0] = Plane {
                    fd: fd.as_raw_fd(),
                    offset: 0,
                    pitch: pitch as i32,
                };
                log::debug!(
                    "CEF host could not import the GPU snapshot: {gpu_error}; mapping it on the CPU"
                );
                let cpu = source
                    .copy_cpu(device, format, generation)
                    .map_err(|e| ImportError::FrameCopy(format!("{gpu_error}; {e}")))?;
                Ok((
                    WgpuTextureImporter::import(cpu, host)?,
                    crate::CefSurfaceMode::CpuPaint,
                ))
            },
        }
    }
}

impl Source {
    fn size(&self) -> PhysicalSize<u32> {
        PhysicalSize::new(self.width as u32, self.height as u32)
    }

    fn copy_gpu(
        &self,
        device: &Device,
        format: wgpu::TextureFormat,
        generation: u64,
    ) -> Result<NativeFrame, ImportError> {
        let mut fd = -1;
        let mut stride = 0;
        let error =
            // SAFETY: `device.native` is a live copier, `self` is the borrowed CEF paint info,
            // and `fd`/`stride` are live local out-parameters.
            unsafe { weld_snapshot_gpu(device.native.as_ptr(), self, &mut fd, &mut stride) };
        check_copy(error)?;
        if fd < 0 {
            return Err(ImportError::InvalidFrame(
                "GPU copy returned no file descriptor",
            ));
        }
        // SAFETY: the copier returned a new dmabuf fd (checked non-negative) whose
        // ownership passes to this caller.
        let owned = unsafe { OwnedFd::from_raw_fd(fd) };
        let bytes = u64::from(stride) * self.height as u64;
        let plane = DmaBufPlane::new(0, 0, bytes, stride);
        let image = DmaBufImage::from_owned_buffers(
            vec![owned],
            vec![plane],
            self.size(),
            format,
            self.format,
            0,
            generation,
        )?;
        log::trace!("CEF transfer: GPU");
        Ok(NativeFrame::DmaBufImage(image))
    }

    fn copy_cpu(
        &self,
        device: &Device,
        format: wgpu::TextureFormat,
        generation: u64,
    ) -> Result<NativeFrame, ImportError> {
        let bytes = (self.width as usize * 4)
            .checked_mul(self.height as usize)
            .ok_or(ImportError::InvalidFrame("CPU frame byte length overflow"))?;
        let mut data = Vec::<u8>::new();
        data.try_reserve_exact(bytes)
            .map_err(|_| ImportError::InvalidFrame("could not allocate CPU frame"))?;
        // SAFETY: `data` has capacity for `bytes`, exactly width * height * 4, which is
        // what `weld_snapshot_cpu` writes for this paint info.
        let error = unsafe { weld_snapshot_cpu(device.native.as_ptr(), self, data.as_mut_ptr()) };
        check_copy(error)?;
        // Success initializes exactly width * height packed four-byte pixels.
        // SAFETY: the copy succeeded, which initializes exactly `bytes` packed pixels within
        // the reserved capacity.
        unsafe {
            data.set_len(bytes);
        }
        log::trace!("CEF transfer: CPU");
        Ok(NativeFrame::CpuBitmap(CpuBitmap {
            data,
            size: self.size(),
            format,
            generation,
        }))
    }
}

fn check_copy(error: *const c_char) -> Result<(), ImportError> {
    if error.is_null() {
        Ok(())
    } else {
        // The C boundary returns only static, NUL-terminated error strings.
        Err(ImportError::FrameCopy(
            // SAFETY: the C boundary returns only static, NUL-terminated error strings, checked
            // non-null above.
            unsafe { CStr::from_ptr(error) }
                .to_string_lossy()
                .into_owned(),
        ))
    }
}

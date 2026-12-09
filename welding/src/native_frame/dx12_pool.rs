use super::*;
use std::sync::atomic::Ordering;

const DESTINATION_POOL_CAPACITY: usize = 3;
const PUBLICATION_PENDING: u8 = 0;
const PUBLICATION_CLAIMED: u8 = 1;
const PUBLICATION_IMPORTED: u8 = 2;
const PUBLICATION_RELEASED: u8 = 3;
const PUBLICATION_CANCELED: u8 = 4;

pub(super) struct SharedReleaseFence {
    pub(super) d3d12: windows::Win32::Graphics::Direct3D12::ID3D12Fence,
    pub(super) d3d11: windows::Win32::Graphics::Direct3D11::ID3D11Fence,
    pub(super) queue: windows::Win32::Graphics::Direct3D12::ID3D12CommandQueue,
    pub(super) next_value: std::sync::atomic::AtomicU64,
}

/// One callback publication's destination-slot custody state.
pub(crate) struct FramePoolLease {
    state: std::sync::atomic::AtomicU8,
    release_value: std::sync::atomic::AtomicU64,
    alias_dropped: std::sync::Arc<std::sync::atomic::AtomicBool>,
    sync: std::sync::Arc<SharedReleaseFence>,
}

impl std::fmt::Debug for FramePoolLease {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("FramePoolLease")
            .field("state", &self.state.load(Ordering::Acquire))
            .finish_non_exhaustive()
    }
}

impl FramePoolLease {
    fn new(sync: std::sync::Arc<SharedReleaseFence>) -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self {
            state: std::sync::atomic::AtomicU8::new(PUBLICATION_PENDING),
            release_value: std::sync::atomic::AtomicU64::new(0),
            alias_dropped: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            sync,
        })
    }

    pub(crate) fn claim(&self) -> bool {
        self.state
            .compare_exchange(
                PUBLICATION_PENDING,
                PUBLICATION_CLAIMED,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
    }

    pub(crate) fn cancel_pending(&self) {
        let _ = self.state.compare_exchange(
            PUBLICATION_PENDING,
            PUBLICATION_CANCELED,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }

    pub(super) fn cancel_claimed(&self) {
        let _ = self.state.compare_exchange(
            PUBLICATION_CLAIMED,
            PUBLICATION_CANCELED,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }

    pub(super) fn attach_alias_witness(&self, texture: &wgpu::Texture) -> Result<(), ImportError> {
        use windows::Win32::Graphics::Direct3D12::ID3D12Resource;
        use windows::core::{IUnknown, Interface};

        // SAFETY: the HAL texture is only borrowed to clone its COM reference, which keeps
        // the D3D12 resource alive on its own; wgpu's tracking is not touched.
        let raw = unsafe {
            texture
                .as_hal::<wgpu::wgc::api::Dx12>()
                .ok_or(ImportError::BackendMismatch {
                    frame: NativeFrameKind::Dx12SharedTexture,
                    wgpu: InteropBackend::Unknown,
                })?
                .raw_resource()
                .clone()
        };
        let resource: ID3D12Resource = raw.cast().map_err(|err| {
            ImportError::Hal(format!("could not access imported D3D12 resource: {err}"))
        })?;
        let witness = Box::new(AliasWitness {
            vtable: &ALIAS_VTABLE,
            refs: std::sync::atomic::AtomicU32::new(1),
            dropped: self.alias_dropped.clone(),
        });
        // SAFETY: the witness has a stable repr(C) layout and static vtable.
        let unknown = unsafe { IUnknown::from_raw(Box::into_raw(witness).cast()) };
        // SAFETY: `resource` is a live ID3D12Resource, the key is a static GUID and
        // `unknown` is a valid IUnknown whose reference D3D12 takes over.
        unsafe {
            resource
                .SetPrivateDataInterface(&ALIAS_KEY, &unknown)
                .map_err(|err| {
                    ImportError::Hal(format!("could not attach D3D12 alias witness: {err}"))
                })?;
        }
        self.state.store(PUBLICATION_IMPORTED, Ordering::Release);
        Ok(())
    }

    fn release_after_submit(&self) -> Result<(), ImportError> {
        if self.state.load(Ordering::Acquire) != PUBLICATION_IMPORTED {
            return Err(ImportError::InvalidFrame("reusable frame is not imported"));
        }
        let value = self.sync.next_value.fetch_add(1, Ordering::AcqRel) + 1;
        if value == u64::MAX {
            return Err(ImportError::InvalidFrame("shared fence value exhausted"));
        }
        // SAFETY: the queue and fence are live COM objects owned by `SharedReleaseFence`;
        // Signal has no memory preconditions beyond valid interfaces.
        unsafe { self.sync.queue.Signal(&self.sync.d3d12, value) }.map_err(|err| {
            ImportError::Hal(format!("signaling reusable-frame fence failed: {err}"))
        })?;
        self.release_value.store(value, Ordering::Release);
        self.state.store(PUBLICATION_RELEASED, Ordering::Release);
        Ok(())
    }

    fn reusable(&self, d3d11_fence: &windows::Win32::Graphics::Direct3D11::ID3D11Fence) -> bool {
        match self.state.load(Ordering::Acquire) {
            PUBLICATION_CANCELED => true,
            PUBLICATION_RELEASED => {
                let value = self.release_value.load(Ordering::Acquire);
                // SAFETY: `d3d11_fence` is a live COM reference borrowed for this call.
                let completed = unsafe { d3d11_fence.GetCompletedValue() };
                completed != u64::MAX
                    && completed >= value
                    && self.alias_dropped.load(Ordering::Acquire)
            },
            _ => false,
        }
    }
}

const ALIAS_KEY: windows::core::GUID =
    windows::core::GUID::from_u128(0x379e94fa_3e28_4b7a_a132_83a29e5e42ac);

#[repr(C)]
struct AliasWitness {
    vtable: *const windows::core::IUnknown_Vtbl,
    refs: std::sync::atomic::AtomicU32,
    dropped: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

unsafe extern "system" fn alias_query(
    this: *mut std::ffi::c_void,
    iid: *const windows::core::GUID,
    out: *mut *mut std::ffi::c_void,
) -> windows::core::HRESULT {
    use windows::core::Interface;
    if out.is_null() {
        return windows::core::HRESULT(0x80004003u32 as i32);
    }
    // SAFETY: `out` was checked non-null above and COM requires it to be writable.
    unsafe { *out = std::ptr::null_mut() };
    // SAFETY: `iid` was checked non-null and COM passes a readable GUID.
    if !iid.is_null() && unsafe { *iid == windows::core::IUnknown::IID } {
        // SAFETY: `this` is the AliasWitness COM was handed, still alive while COM calls
        // into it; `out` is non-null and writable.
        unsafe {
            alias_add(this);
            *out = this;
        }
        windows::core::HRESULT(0)
    } else {
        windows::core::HRESULT(0x80004002u32 as i32)
    }
}

unsafe extern "system" fn alias_add(this: *mut std::ffi::c_void) -> u32 {
    // SAFETY: COM only calls AddRef with the `this` produced by `Box::into_raw` in
    // `attach_alias_witness`, which stays allocated while its count is nonzero.
    unsafe {
        (*this.cast::<AliasWitness>())
            .refs
            .fetch_add(1, Ordering::Relaxed)
            + 1
    }
}

unsafe extern "system" fn alias_release(this: *mut std::ffi::c_void) -> u32 {
    // SAFETY: as for `alias_add`: `this` is a live AliasWitness while COM holds a reference.
    let remaining = unsafe {
        (*this.cast::<AliasWitness>())
            .refs
            .fetch_sub(1, Ordering::AcqRel)
            - 1
    };
    if remaining == 0 {
        // SAFETY: the count reached zero, so this is the last reference to the box leaked in
        // `attach_alias_witness`; it is reclaimed exactly once.
        let witness = unsafe { Box::from_raw(this.cast::<AliasWitness>()) };
        witness.dropped.store(true, Ordering::Release);
    }
    remaining
}

static ALIAS_VTABLE: windows::core::IUnknown_Vtbl = windows::core::IUnknown_Vtbl {
    QueryInterface: alias_query,
    AddRef: alias_add,
    Release: alias_release,
};

pub(super) struct DestinationSlot {
    pub(super) texture: windows::Win32::Graphics::Direct3D11::ID3D11Texture2D,
    pub(super) handle: std::os::windows::io::OwnedHandle,
    pub(super) size: PhysicalSize<u32>,
    pub(super) format: wgpu::TextureFormat,
    pub(super) publication: Option<std::sync::Arc<FramePoolLease>>,
}

pub(super) struct CpuFallbackStaging {
    texture: windows::Win32::Graphics::Direct3D11::ID3D11Texture2D,
    size: PhysicalSize<u32>,
    format: wgpu::TextureFormat,
}

/// Imported Windows frame backed by a reusable destination slot.
///
/// The host must call [`release_after_submit`](Self::release_after_submit)
/// after its last submission that reads this texture. Dropping without release
/// deliberately holds the slot instead of risking overwrite while in use.
pub struct ReusableImportedTexture {
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    pub size: wgpu::Extent3d,
    pub format: wgpu::TextureFormat,
    pub generation: u64,
    lease: std::sync::Arc<FramePoolLease>,
}

impl ReusableImportedTexture {
    pub(super) fn new(imported: ImportedTexture, lease: std::sync::Arc<FramePoolLease>) -> Self {
        Self {
            texture: imported.texture,
            view: imported.view,
            size: imported.size,
            format: imported.format,
            generation: imported.generation,
            lease,
        }
    }

    /// Signal the shared D3D12 fence after the host's most recent queue work.
    /// The slot remains unavailable until both that fence and native alias
    /// destruction are observed by the producer.
    pub fn release_after_submit(self) -> Result<(), ImportError> {
        self.lease.release_after_submit()
    }
}

impl D3d11CallbackFrameCopier {
    #[cfg(feature = "cef-runtime")]
    pub(crate) fn copy_borrowed_to_cpu_fallback(
        &self,
        source_handle: windows::Win32::Foundation::HANDLE,
        size: PhysicalSize<u32>,
        format: wgpu::TextureFormat,
        generation: u64,
    ) -> Result<crate::native_frame::CpuBitmap, ImportError> {
        use windows::Win32::Graphics::Direct3D11::{
            D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_USAGE_STAGING,
            ID3D11Texture2D,
        };
        let _copy_guard = crate::callback_lock(&self.copy_gate);
        // SAFETY: `source_handle` is the shared NT handle CEF lends for this callback and
        // `device1` is a live ID3D11Device1.
        let source = unsafe {
            self.device1
                .OpenSharedResource1::<ID3D11Texture2D>(source_handle)
        }
        .map_err(|error| ImportError::D3d11OpenShared(error.to_string()))?;
        let mut source_desc = Default::default();
        // SAFETY: `source` is a live texture and `source_desc` a valid out-parameter.
        unsafe { source.GetDesc(&mut source_desc) };
        if source_desc.Width != size.width || source_desc.Height != size.height {
            return Err(ImportError::InvalidFrame(
                "CEF source texture dimensions differ from callback metadata",
            ));
        }
        let expected_dxgi_format = match format {
            wgpu::TextureFormat::Rgba8Unorm => {
                windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R8G8B8A8_UNORM
            },
            wgpu::TextureFormat::Bgra8Unorm => {
                windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM
            },
            _ => return Err(ImportError::InvalidFrame("unsupported CPU fallback format")),
        };
        if source_desc.Format != expected_dxgi_format {
            return Err(ImportError::InvalidFrame(
                "CEF source texture format differs from callback metadata",
            ));
        }
        let mut cached = crate::callback_lock(&self.fallback_staging);
        if cached
            .as_ref()
            .is_none_or(|entry| entry.size != size || entry.format != format)
        {
            let mut desc = source_desc;
            desc.Usage = D3D11_USAGE_STAGING;
            desc.BindFlags = 0;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            desc.MiscFlags = 0;
            let mut texture = None;
            // SAFETY: `desc` is a fully initialized staging description, no initial data is
            // passed, and `texture` is a valid out slot.
            unsafe { self.device.CreateTexture2D(&desc, None, Some(&mut texture)) }.map_err(
                |error| {
                    ImportError::Hal(format!(
                        "D3D11 CPU fallback staging creation failed: {error}"
                    ))
                },
            )?;
            *cached = Some(CpuFallbackStaging {
                texture: texture.ok_or_else(|| {
                    ImportError::Hal("D3D11 CPU fallback staging texture was null".into())
                })?,
                size,
                format,
            });
        }
        let Some(entry) = cached.as_ref() else {
            return Err(ImportError::Hal(
                "D3D11 CPU fallback staging texture was not initialized".into(),
            ));
        };
        // SAFETY: both textures are live on this device with the size and format checked
        // above; `copy_gate` serializes use of the immediate context.
        unsafe { self.context.CopyResource(&entry.texture, &source) };
        self.flush_and_wait_for_gpu()?;
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: the staging texture has CPU read access, `mapped` is a valid
        // out-parameter, and Unmap below always runs.
        unsafe {
            self.context
                .Map(&entry.texture, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
        }
        .map_err(|error| ImportError::Hal(format!("D3D11 CPU fallback map failed: {error}")))?;
        let result = (|| {
            let row_bytes = (size.width as usize)
                .checked_mul(4)
                .ok_or(ImportError::InvalidFrame("CPU fallback row size overflow"))?;
            let row_pitch = mapped.RowPitch as usize;
            let required = row_pitch
                .checked_mul(size.height.saturating_sub(1) as usize)
                .and_then(|last| last.checked_add(row_bytes))
                .ok_or(ImportError::InvalidFrame(
                    "CPU fallback mapped extent overflow",
                ))?;
            let byte_len = row_bytes
                .checked_mul(size.height as usize)
                .filter(|&length| length <= isize::MAX as usize)
                .ok_or(ImportError::InvalidFrame("CPU fallback extent overflow"))?;
            if row_pitch < row_bytes || required == 0 || mapped.pData.is_null() {
                return Err(ImportError::InvalidFrame(
                    "invalid D3D11 CPU fallback mapping",
                ));
            }
            let mut data = Vec::new();
            data.try_reserve_exact(byte_len)
                .map_err(|_| ImportError::Hal("CPU fallback pixel allocation failed".into()))?;
            for row in 0..size.height as usize {
                // SAFETY: `row < height` and the mapping was checked to span
                // `row_pitch * (height - 1) + row_bytes`, so the offset stays inside it.
                let start = unsafe { mapped.pData.cast::<u8>().add(row * row_pitch) };
                // SAFETY: these `row_bytes` bytes lie inside the mapped subresource, which stays
                // mapped until Unmap below; the slice is copied out immediately.
                data.extend_from_slice(unsafe { std::slice::from_raw_parts(start, row_bytes) });
            }
            Ok(crate::native_frame::CpuBitmap {
                data,
                size,
                format,
                generation,
            })
        })();
        // SAFETY: the staging texture was mapped above and no slice into it outlives this call.
        unsafe { self.context.Unmap(&entry.texture, 0) };
        result
    }

    pub(crate) fn enable_reusable_frames(&self) {
        self.reusable_enabled.store(true, Ordering::Release);
    }

    pub(crate) fn reuse_enabled(&self) -> bool {
        self.reusable_enabled.load(Ordering::Acquire)
    }

    pub(crate) fn backpressure_count(&self) -> u64 {
        self.backpressure_count.load(Ordering::Acquire)
    }

    pub(crate) fn copy_borrowed_to_reusable_callback_frame(
        &self,
        source_handle: windows::Win32::Foundation::HANDLE,
        size: PhysicalSize<u32>,
        format: wgpu::TextureFormat,
        generation: u64,
    ) -> Result<Dx12SharedTexture, ImportError> {
        let _copy_guard = crate::callback_lock(&self.copy_gate);
        use std::os::windows::io::FromRawHandle;
        use windows::{
            Win32::{
                Foundation::GENERIC_ALL,
                Graphics::{
                    Direct3D11::{
                        D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE,
                        D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX, D3D11_RESOURCE_MISC_SHARED_NTHANDLE,
                        D3D11_USAGE_DEFAULT, ID3D11Texture2D,
                    },
                    Dxgi::{IDXGIKeyedMutex, IDXGIResource1},
                },
            },
            core::{Interface, PCWSTR},
        };

        // SAFETY: `source_handle` is the shared NT handle CEF lends for this callback and
        // `device1` is a live ID3D11Device1.
        let source = unsafe {
            self.device1
                .OpenSharedResource1::<ID3D11Texture2D>(source_handle)
        }
        .map_err(|err| ImportError::D3d11OpenShared(err.to_string()))?;

        let mut pool = crate::callback_lock(&self.destination_pool);
        for slot in &mut *pool {
            if slot
                .publication
                .as_ref()
                .is_some_and(|publication| publication.reusable(&self.shared_release_fence.d3d11))
            {
                slot.publication = None;
            }
        }
        let index = if let Some(index) = pool.iter().position(|slot| slot.publication.is_none()) {
            index
        } else if pool.len() < DESTINATION_POOL_CAPACITY {
            let mut desc = Default::default();
            // SAFETY: `source` is a live texture and `desc` a valid out-parameter.
            unsafe { source.GetDesc(&mut desc) };
            desc.Usage = D3D11_USAGE_DEFAULT;
            desc.BindFlags = (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32;
            desc.CPUAccessFlags = 0;
            desc.MiscFlags = (D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX.0
                | D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0) as u32;
            let mut target = None;
            // SAFETY: `desc` is initialized from the source description with shared NT-handle
            // flags, no initial data is passed, and `target` is a valid out slot.
            unsafe { self.device.CreateTexture2D(&desc, None, Some(&mut target)) }.map_err(
                |err| ImportError::Hal(format!("D3D11 pool texture creation failed: {err}")),
            )?;
            let target = target.ok_or_else(|| {
                ImportError::Hal("D3D11 pool texture creation returned null".into())
            })?;
            let target_resource = target
                .cast::<IDXGIResource1>()
                .map_err(|err| ImportError::Hal(format!("IDXGIResource1 cast failed: {err}")))?;
            let shared =
                // SAFETY: the resource was created with SHARED_NTHANDLE; default security and a
                // null name are permitted.
                unsafe { target_resource.CreateSharedHandle(None, GENERIC_ALL.0, PCWSTR::null()) }
                    .map_err(|err| {
                        ImportError::Hal(format!("DXGI CreateSharedHandle failed: {err}"))
                    })?;
            // SAFETY: CreateSharedHandle returned a fresh handle that this slot now owns alone.
            let handle = unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(shared.0) };
            pool.push(DestinationSlot {
                texture: target,
                handle,
                size,
                format,
                publication: None,
            });
            pool.len() - 1
        } else {
            self.backpressure_count.fetch_add(1, Ordering::AcqRel);
            return Err(ImportError::FramePoolBusy);
        };

        let slot = &mut pool[index];
        if slot.size != size || slot.format != format {
            let mut desc = Default::default();
            // SAFETY: `source` is a live texture and `desc` a valid out-parameter.
            unsafe { source.GetDesc(&mut desc) };
            desc.Width = size.width;
            desc.Height = size.height;
            desc.Format = match format {
                wgpu::TextureFormat::Rgba8Unorm => {
                    windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R8G8B8A8_UNORM
                },
                _ => windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
            };
            desc.Usage = D3D11_USAGE_DEFAULT;
            desc.BindFlags = (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32;
            desc.CPUAccessFlags = 0;
            desc.MiscFlags = (D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX.0
                | D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0) as u32;
            let mut target = None;
            // SAFETY: `desc` is fully initialized with shared NT-handle flags, no initial data
            // is passed, and `target` is a valid out slot.
            unsafe { self.device.CreateTexture2D(&desc, None, Some(&mut target)) }.map_err(
                |err| {
                    ImportError::Hal(format!("D3D11 resized pool texture creation failed: {err}"))
                },
            )?;
            let target = target.ok_or_else(|| {
                ImportError::Hal("D3D11 resized pool texture creation returned null".into())
            })?;
            let target_resource = target
                .cast::<IDXGIResource1>()
                .map_err(|err| ImportError::Hal(format!("IDXGIResource1 cast failed: {err}")))?;
            let shared =
                // SAFETY: the resource was created with SHARED_NTHANDLE; default security and a
                // null name are permitted.
                unsafe { target_resource.CreateSharedHandle(None, GENERIC_ALL.0, PCWSTR::null()) }
                    .map_err(|err| {
                        ImportError::Hal(format!("DXGI CreateSharedHandle failed: {err}"))
                    })?;
            slot.texture = target;
            // SAFETY: CreateSharedHandle returned a fresh handle; assigning drops the old one.
            slot.handle = unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(shared.0) };
            slot.size = size;
            slot.format = format;
        }

        let target_mutex = slot
            .texture
            .cast::<IDXGIKeyedMutex>()
            .map_err(|err| ImportError::Hal(format!("IDXGIKeyedMutex cast failed: {err}")))?;
        // SAFETY: the slot texture was created with SHARED_KEYEDMUTEX and key 0 is the
        // producer's key; the timeout bounds the wait.
        unsafe { target_mutex.AcquireSync(0, 500) }.map_err(|err| {
            ImportError::Hal(format!("IDXGIKeyedMutex AcquireSync failed: {err}"))
        })?;
        // SAFETY: source and slot are live textures on this device and the slot's keyed
        // mutex is held; the slot was sized from the callback's metadata.
        unsafe { self.context.CopyResource(&slot.texture, &source) };
        let copy_result = self.flush_and_wait_for_gpu();
        // SAFETY: releases the key 0 acquired above on the same keyed mutex.
        let release_result = unsafe { target_mutex.ReleaseSync(0) }
            .map_err(|err| ImportError::Hal(format!("IDXGIKeyedMutex ReleaseSync failed: {err}")));
        copy_result?;
        release_result?;

        let handle = slot.handle.try_clone().map_err(|err| {
            ImportError::Hal(format!("duplicating pooled frame handle failed: {err}"))
        })?;
        let publication = FramePoolLease::new(self.shared_release_fence.clone());
        slot.publication = Some(publication.clone());
        let mut result = Dx12SharedTexture::from_owned_handle(handle, size, format, generation)?;
        result.set_pool_lease(publication);
        Ok(result)
    }
}

// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! Windows: callback-time D3D11 copy of CEF's pooled shared texture, then
//! the D3D12 open-shared import (delegated to `grafting`).
//!
//! Split out of `native_frame/mod.rs`.

use super::*;

#[path = "dx12_pool.rs"]
mod dx12_pool;
pub(crate) use dx12_pool::FramePoolLease;
pub use dx12_pool::ReusableImportedTexture;
use dx12_pool::{DestinationSlot, SharedReleaseFence};

/// Copies callback-scoped CEF D3D11 textures into weld-owned shared textures
/// before opening them on the host's D3D12 device.
pub struct D3d11CallbackFrameCopier {
    pub(super) device: windows::Win32::Graphics::Direct3D11::ID3D11Device,
    pub(super) device1: windows::Win32::Graphics::Direct3D11::ID3D11Device1,
    pub(super) context: windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext,
    pub(super) completion_query: windows::Win32::Graphics::Direct3D11::ID3D11Query,
    pub(super) cache_flush_buffer: wgpu::Buffer,
    pub(in crate::native_frame::dx12) shared_release_fence: std::sync::Arc<SharedReleaseFence>,
    pub(in crate::native_frame::dx12) destination_pool: std::sync::Mutex<Vec<DestinationSlot>>,
    pub(in crate::native_frame::dx12) fallback_staging:
        std::sync::Mutex<Option<dx12_pool::CpuFallbackStaging>>,
    pub(super) reusable_enabled: std::sync::atomic::AtomicBool,
    pub(super) backpressure_count: std::sync::atomic::AtomicU64,
    pub(super) copy_gate: std::sync::Mutex<()>,
}

impl D3d11CallbackFrameCopier {
    pub(crate) fn cache_flush_buffer(&self) -> &wgpu::Buffer {
        &self.cache_flush_buffer
    }

    pub fn new(ctx: &HostWgpuContext) -> Result<Self, ImportError> {
        use windows::{
            Win32::{
                Foundation::HMODULE,
                Graphics::{
                    Direct3D::{
                        D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_11_0,
                        D3D_FEATURE_LEVEL_11_1,
                    },
                    Direct3D11::{
                        D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_QUERY_DESC, D3D11_QUERY_EVENT,
                        D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device, ID3D11Device1,
                        ID3D11Device5, ID3D11DeviceContext, ID3D11Fence,
                    },
                    Direct3D12::{D3D12_FENCE_FLAG_SHARED, ID3D12Fence},
                    Dxgi::{CreateDXGIFactory1, IDXGIAdapter, IDXGIFactory4},
                },
            },
            core::Interface,
        };

        if ctx.backend != InteropBackend::Dx12 {
            return Err(ImportError::BackendMismatch {
                frame: NativeFrameKind::Dx12SharedTexture,
                wgpu: ctx.backend,
            });
        }

        // SAFETY: the HAL device is only borrowed to read its adapter LUID; the DXGI factory
        // and adapter calls take no pointers beyond that value.
        let adapter = unsafe {
            let hal_device = ctx.device.as_hal::<wgpu::wgc::api::Dx12>().ok_or(
                ImportError::BackendMismatch {
                    frame: NativeFrameKind::Dx12SharedTexture,
                    wgpu: ctx.backend,
                },
            )?;
            let luid = hal_device.raw_device().GetAdapterLuid();
            let factory = CreateDXGIFactory1::<IDXGIFactory4>()
                .map_err(|err| ImportError::Hal(format!("CreateDXGIFactory1 failed: {err}")))?;
            factory
                .EnumAdapterByLuid::<IDXGIAdapter>(luid)
                .map_err(|err| ImportError::Hal(format!("EnumAdapterByLuid failed: {err}")))?
        };

        let mut device: Option<ID3D11Device> = None;
        let mut context: Option<ID3D11DeviceContext> = None;
        let mut feature_level = D3D_FEATURE_LEVEL::default();
        let feature_levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
        // SAFETY: `adapter` is a live DXGI adapter, the feature-level slice outlives the
        // call, and each out-parameter points at a local `Option`.
        unsafe {
            D3D11CreateDevice(
                Some(&adapter),
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&feature_levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                Some(&mut feature_level),
                Some(&mut context),
            )
        }
        .map_err(|err| ImportError::Hal(format!("D3D11CreateDevice failed: {err}")))?;
        let device = device
            .ok_or_else(|| ImportError::Hal("D3D11CreateDevice returned no device".into()))?;
        let context = context
            .ok_or_else(|| ImportError::Hal("D3D11CreateDevice returned no context".into()))?;
        let device1 = device
            .cast::<ID3D11Device1>()
            .map_err(|err| ImportError::Hal(format!("ID3D11Device1 cast failed: {err}")))?;
        let device5 = device
            .cast::<ID3D11Device5>()
            .map_err(|err| ImportError::Hal(format!("ID3D11Device5 cast failed: {err}")))?;
        let mut completion_query = None;
        // SAFETY: `device` is live; the query description and out slot are locals that
        // outlive the call.
        unsafe {
            device
                .CreateQuery(
                    &D3D11_QUERY_DESC {
                        Query: D3D11_QUERY_EVENT,
                        MiscFlags: 0,
                    },
                    Some(&mut completion_query),
                )
                .map_err(|err| ImportError::Hal(format!("D3D11 CreateQuery failed: {err}")))?;
        }
        let completion_query = completion_query
            .ok_or_else(|| ImportError::Hal("D3D11 CreateQuery returned null".into()))?;
        let cache_flush_buffer = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("weld-cef-dx12-cache-flush"),
            size: wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as u64,
            usage: wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // SAFETY: the HAL device and queue are only borrowed to clone their COM references,
        // which keep them alive independently of wgpu.
        let (native_device, native_queue) = unsafe {
            let device = ctx.device.as_hal::<wgpu::wgc::api::Dx12>().ok_or(
                ImportError::BackendMismatch {
                    frame: NativeFrameKind::Dx12SharedTexture,
                    wgpu: ctx.backend,
                },
            )?;
            let queue =
                ctx.queue
                    .as_hal::<wgpu::wgc::api::Dx12>()
                    .ok_or(ImportError::BackendMismatch {
                        frame: NativeFrameKind::Dx12SharedTexture,
                        wgpu: ctx.backend,
                    })?;
            (device.raw_device().clone(), queue.as_raw().clone())
        };
        let fence: ID3D12Fence =
            // SAFETY: `native_device` is a live ID3D12Device; CreateFence takes no pointers.
            unsafe { native_device.CreateFence(0, D3D12_FENCE_FLAG_SHARED) }
                .map_err(|err| ImportError::Hal(format!("D3D12 CreateFence failed: {err}")))?;
        // SAFETY: `fence` is a live fence created with D3D12_FENCE_FLAG_SHARED; default
        // security and a null name are permitted.
        let shared_handle = unsafe {
            native_device.CreateSharedHandle(
                &fence,
                None,
                windows::Win32::Foundation::GENERIC_ALL.0,
                None,
            )
        }
        .map_err(|err| ImportError::Hal(format!("D3D12 CreateSharedHandle failed: {err}")))?;
        use std::os::windows::io::{AsRawHandle, FromRawHandle};
        let shared_handle =
            // SAFETY: CreateSharedHandle returned a fresh handle that only this binding owns.
            unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(shared_handle.0) };
        let mut d3d11_fence: Option<ID3D11Fence> = None;
        // SAFETY: `shared_handle` stays owned and open for this call and `d3d11_fence` is a
        // local out slot.
        unsafe {
            device5
                .OpenSharedFence::<ID3D11Fence>(
                    windows::Win32::Foundation::HANDLE(shared_handle.as_raw_handle()),
                    &mut d3d11_fence,
                )
                .map_err(|err| ImportError::Hal(format!("D3D11 OpenSharedFence failed: {err}")))?;
        }
        let d3d11_fence = d3d11_fence
            .ok_or_else(|| ImportError::Hal("D3D11 OpenSharedFence returned null".into()))?;

        Ok(Self {
            device,
            device1,
            context,
            completion_query,
            cache_flush_buffer,
            shared_release_fence: std::sync::Arc::new(SharedReleaseFence {
                d3d12: fence,
                d3d11: d3d11_fence,
                queue: native_queue,
                next_value: std::sync::atomic::AtomicU64::new(0),
            }),
            destination_pool: std::sync::Mutex::new(Vec::new()),
            fallback_staging: std::sync::Mutex::new(None),
            reusable_enabled: std::sync::atomic::AtomicBool::new(false),
            backpressure_count: std::sync::atomic::AtomicU64::new(0),
            copy_gate: std::sync::Mutex::new(()),
        })
    }

    fn copy_to_owned_shared_frame(
        &self,
        frame: Dx12SharedTexture,
    ) -> Result<Dx12SharedTexture, ImportError> {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Foundation::HANDLE;

        let size = frame.size;
        let format = frame.format;
        let generation = frame.generation;
        let source_handle = frame.into_owned_handle()?;
        self.copy_borrowed_to_owned_callback_frame(
            HANDLE(source_handle.as_raw_handle()),
            size,
            format,
            generation,
        )
    }

    pub(crate) fn copy_borrowed_to_owned_callback_frame(
        &self,
        source_handle: windows::Win32::Foundation::HANDLE,
        size: PhysicalSize<u32>,
        format: wgpu::TextureFormat,
        generation: u64,
    ) -> Result<Dx12SharedTexture, ImportError> {
        // The event query and immediate context are reused, but their command
        // stream must remain serialized through source-copy completion.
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

        // SAFETY: `source_handle` is a shared NT handle that the caller keeps open for this
        // call, and `device1` is a live ID3D11Device1.
        let source = unsafe {
            self.device1
                .OpenSharedResource1::<ID3D11Texture2D>(source_handle)
        }
        .map_err(|err| ImportError::D3d11OpenShared(err.to_string()))?;
        let mut desc = Default::default();
        // SAFETY: `source` is a live texture and `desc` a valid out-parameter.
        unsafe { source.GetDesc(&mut desc) };
        desc.Usage = D3D11_USAGE_DEFAULT;
        desc.BindFlags = (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32;
        desc.CPUAccessFlags = 0;
        desc.MiscFlags = (D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX.0
            | D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0) as u32;

        let mut target = None;
        // SAFETY: `desc` is copied from the source with shared NT-handle flags, no initial
        // data is passed, and `target` is a valid out slot.
        unsafe { self.device.CreateTexture2D(&desc, None, Some(&mut target)) }
            .map_err(|err| ImportError::Hal(format!("D3D11 CreateTexture2D failed: {err}")))?;
        let target =
            target.ok_or_else(|| ImportError::Hal("D3D11 CreateTexture2D returned null".into()))?;
        let target_mutex = target
            .cast::<IDXGIKeyedMutex>()
            .map_err(|err| ImportError::Hal(format!("IDXGIKeyedMutex cast failed: {err}")))?;
        // SAFETY: the target was created with SHARED_KEYEDMUTEX and key 0 is the producer's
        // key; the timeout bounds the wait.
        unsafe { target_mutex.AcquireSync(0, 500) }.map_err(|err| {
            ImportError::Hal(format!("IDXGIKeyedMutex AcquireSync failed: {err}"))
        })?;
        // SAFETY: `target` was created from `source`'s description, so the copy matches; the
        // keyed mutex is held and `copy_gate` serializes the immediate context.
        unsafe {
            self.context.CopyResource(&target, &source);
        }
        let copy_result = self.flush_and_wait_for_gpu();
        // SAFETY: releases the key 0 acquired above on the same keyed mutex.
        let release_result = unsafe { target_mutex.ReleaseSync(0) }
            .map_err(|err| ImportError::Hal(format!("IDXGIKeyedMutex ReleaseSync failed: {err}")));
        copy_result?;
        release_result?;

        let dxgi_resource = target
            .cast::<IDXGIResource1>()
            .map_err(|err| ImportError::Hal(format!("IDXGIResource1 cast failed: {err}")))?;
        // SAFETY: the resource was created with SHARED_NTHANDLE; default security and a
        // null name are permitted.
        let target_handle = unsafe {
            dxgi_resource
                .CreateSharedHandle(None, GENERIC_ALL.0, PCWSTR::null())
                .map_err(|err| ImportError::Hal(format!("DXGI CreateSharedHandle failed: {err}")))?
        };
        let target_handle =
            // SAFETY: CreateSharedHandle returned a fresh handle that only this binding owns.
            unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(target_handle.0) };
        Ok(Dx12SharedTexture::from_owned_handle(
            target_handle,
            size,
            format,
            generation,
        )?)
    }

    fn flush_and_wait_for_gpu(&self) -> Result<(), ImportError> {
        // SAFETY: the context and query are live and owned by `self`; callers hold
        // `copy_gate`, which serializes the immediate context.
        unsafe {
            self.context.End(&self.completion_query);
            self.context.Flush();
        }

        let mut reported_error = false;
        let mut retry_delay = std::time::Duration::from_millis(1);
        loop {
            let mut data: u32 = 0;
            // SAFETY: `data` is a live local `u32` and the size passed matches it exactly.
            let result = unsafe {
                self.context.GetData(
                    &self.completion_query,
                    Some(&mut data as *mut _ as *mut std::ffi::c_void),
                    std::mem::size_of::<u32>() as u32,
                    0,
                )
            };
            // GetData maps S_FALSE to Ok because it is a non-failing HRESULT;
            // only the event query's nonzero BOOL proves completion.
            if result.is_ok() && data != 0 {
                return Ok(());
            }
            if let Err(error) = result {
                // SAFETY: `device` is a live ID3D11Device; the call takes no pointers.
                if let Err(removed) = unsafe { self.device.GetDeviceRemovedReason() } {
                    return Err(ImportError::DeviceLost(format!(
                        "query failed ({error}); removal reason: {removed}"
                    )));
                }
                // Returning from OnAcceleratedPaint would let CEF recycle the
                // source while an unconfirmed copy may still read it. Keep the
                // callback and source lease alive until the event is signaled.
                if !reported_error {
                    log::error!("D3D11 GPU copy completion query failed: {error}");
                    reported_error = true;
                }
                std::thread::sleep(retry_delay);
                retry_delay = (retry_delay * 2).min(std::time::Duration::from_millis(100));
                continue;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
}

impl WgpuTextureImporter {
    /// Copy a callback-scoped Windows CEF frame into an application-owned
    /// texture before returning the CEF surface to its pool.
    ///
    /// CEF permits opening the shared handle inside `OnAcceleratedPaint`, but
    /// the opened resource must not escape that callback. Copying through D3D11
    /// matches CEF's native Windows sharing path and keeps the pooled source
    /// inside the callback.
    pub fn copy_dx12_callback_frame_to_owned(
        frame: Dx12SharedTexture,
        copier: &D3d11CallbackFrameCopier,
    ) -> Result<Dx12SharedTexture, ImportError> {
        copier.copy_to_owned_shared_frame(frame)
    }

    /// Import a callback-owned CEF frame and perform the cache-visible read
    /// that the D3D11-to-D3D12 handoff requires. Consumes the frame by moving
    /// its Win32 handle into Graft's owned shared-resource wrapper.
    pub fn import_owned_dx12_callback_frame(
        frame: Dx12SharedTexture,
        ctx: &HostWgpuContext,
    ) -> Result<ImportedTexture, ImportError> {
        let imported = Self::import_dx12(frame, ctx)?;
        let cache_flush_buffer = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("weld-cef-dx12-cache-flush"),
            size: wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as u64,
            usage: wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self::flush_import_cache(imported, ctx, &cache_flush_buffer)
    }

    /// Same import path using a caller-owned reusable 256-byte scratch buffer.
    pub fn import_owned_dx12_callback_frame_with_scratch(
        frame: Dx12SharedTexture,
        ctx: &HostWgpuContext,
        cache_flush_buffer: &wgpu::Buffer,
    ) -> Result<ImportedTexture, ImportError> {
        let imported = Self::import_dx12(frame, ctx)?;
        Self::flush_import_cache(imported, ctx, cache_flush_buffer)
    }

    /// Import one pooled destination and retain its producer slot lease.
    pub fn import_reusable_dx12_callback_frame(
        frame: Dx12SharedTexture,
        ctx: &HostWgpuContext,
        cache_flush_buffer: &wgpu::Buffer,
    ) -> Result<ReusableImportedTexture, ImportError> {
        let mut frame = frame;
        let lease = frame.take_pool_lease().ok_or(ImportError::InvalidFrame(
            "frame has no reusable destination lease",
        ))?;
        let imported = match WgpuTextureImporter::import_dx12(frame, ctx) {
            Ok(imported) => imported,
            Err(error) => {
                lease.cancel_claimed();
                return Err(error);
            },
        };
        if let Err(error) = lease.attach_alias_witness(&imported.texture) {
            drop(imported);
            lease.cancel_claimed();
            return Err(error);
        }
        let imported = Self::flush_import_cache_async(imported, ctx, cache_flush_buffer);
        Ok(ReusableImportedTexture::new(imported, lease))
    }

    fn flush_import_cache_async(
        imported: ImportedTexture,
        ctx: &HostWgpuContext,
        cache_flush_buffer: &wgpu::Buffer,
    ) -> ImportedTexture {
        let mut encoder = ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("weld-cef-dx12-cache-flush"),
            });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &imported.texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: cache_flush_buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT),
                    rows_per_image: Some(1),
                },
            },
            wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        let _submission = ctx.queue.submit([encoder.finish()]);
        imported
    }

    fn flush_import_cache(
        imported: ImportedTexture,
        ctx: &HostWgpuContext,
        cache_flush_buffer: &wgpu::Buffer,
    ) -> Result<ImportedTexture, ImportError> {
        let mut encoder = ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("weld-cef-dx12-cache-flush"),
            });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &imported.texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &cache_flush_buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT),
                    rows_per_image: Some(1),
                },
            },
            wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        let submission = ctx.queue.submit([encoder.finish()]);
        ctx.device
            .poll(wgpu::PollType::Wait {
                submission_index: Some(submission),
                timeout: None,
            })
            .map_err(|err| {
                ImportError::Hal(format!("waiting for D3D12 cache flush failed: {err}"))
            })?;
        Ok(imported)
    }

    /// Compatibility path for hosts that want Weld to both copy and import.
    /// New neutral surface-engine hosts call
    /// [`copy_dx12_callback_frame_to_owned`](Self::copy_dx12_callback_frame_to_owned)
    /// in the callback, then import the transferred handle themselves.
    pub fn copy_dx12_callback_frame(
        frame: Dx12SharedTexture,
        ctx: &HostWgpuContext,
        copier: &D3d11CallbackFrameCopier,
    ) -> Result<ImportedTexture, ImportError> {
        let frame = Self::copy_dx12_callback_frame_to_owned(frame, copier)?;
        Self::import_owned_dx12_callback_frame_with_scratch(frame, ctx, copier.cache_flush_buffer())
    }
}

/// The Windows half of [`WgpuTextureImporter::import`] for
/// [`NativeFrame::Dx12SharedTexture`] frames.
pub(super) fn import_dx12(
    frame: Dx12SharedTexture,
    ctx: &HostWgpuContext,
) -> Result<ImportedTexture, ImportError> {
    let frame_size = frame.size();
    if frame_size.width == 0 || frame_size.height == 0 {
        return Err(ImportError::InvalidFrame(
            "D3D shared texture has zero size",
        ));
    }
    if ctx.backend != InteropBackend::Dx12 {
        return Err(ImportError::BackendMismatch {
            frame: NativeFrameKind::Dx12SharedTexture,
            wgpu: ctx.backend,
        });
    }

    // Delegate the generic OpenSharedHandle -> wgpu import to grafting (the
    // shared interop core). welding's CEF-specific callback copy + cache-flush
    // stay in `copy_dx12_callback_frame`, which calls this on the copied,
    // owned shared handle.
    let frame_format = frame.format();
    let frame_generation = frame.generation();
    let owned_handle = frame.into_owned_handle()?;
    let g_host = grafting::HostWgpuContext::new(ctx.device.clone(), ctx.queue.clone());
    let g_resource = grafting::Dx12SharedResource::from_owned_handle(owned_handle);
    let g_frame = grafting::Dx12SharedTexture::new(
        grafting::FrameMetadata {
            size: frame_size,
            format: frame_format,
            generation: frame_generation,
            // The frame has already passed through the D3D11 keyed mutex and
            // GPU copy wait before it reaches this import boundary.
            producer_sync: grafting::SyncMechanism::None,
        },
        g_resource,
        // No external DX12 fence is currently exposed by the CEF copy path.
        0,
    );
    let texture = grafting::import_dx12_shared_texture(g_frame, &g_host)
        .map_err(|err| ImportError::D3d12OpenShared(err.to_string()))?;

    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    Ok(ImportedTexture {
        texture,
        view,
        size: wgpu::Extent3d {
            width: frame_size.width,
            height: frame_size.height,
            depth_or_array_layers: 1,
        },
        format: frame_format,
        generation: frame_generation,
    })
}

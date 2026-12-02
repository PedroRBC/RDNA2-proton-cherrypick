use std::sync::OnceLock;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;

use super::{Context, FFX_COMPUTE_READ, Header, OK, RGBA8_UNORM, Resource, header};
use crate::host::{Host, HostList, transition};
use crate::pillarbox::Scaler;

const SWAPCHAIN_UI: u64 = 0x30002;
const UI_PREMULTIPLIED: u32 = 1 << 0;
const UI_DOUBLE_BUFFERED: u32 = 1 << 1;
const TEXTURE_2D: u32 = 2;
const FFX_PIXEL_READ: u32 = 1 << 3;

#[repr(C)]
struct RegisterUi {
    header: Header,
    resource: Resource,
    flags: u32,
}

#[derive(Default)]
pub(super) struct Ui {
    texture: Option<(ID3D12Resource, (u32, u32))>,
    scaler: Option<Scaler>,
    registered: bool,
    failed: bool,
}

impl Ui {
    fn register(context: &Context, texture: Option<(&ID3D12Resource, (u32, u32))>) -> bool {
        let resource = match texture {
            Some((texture, (w, h))) => Resource {
                resource: texture.as_raw(),
                description: [TEXTURE_2D, RGBA8_UNORM, w, h, 1, 1, 0, 0],
                state: FFX_COMPUTE_READ | FFX_PIXEL_READ,
            },
            None => Resource {
                resource: std::ptr::null_mut(),
                description: [0; 8],
                state: 0,
            },
        };
        let mut desc = RegisterUi {
            header: header(SWAPCHAIN_UI),
            resource,
            flags: UI_PREMULTIPLIED | UI_DOUBLE_BUFFERED,
        };
        // SAFETY: the proxy and the descriptor (including the texture, if any) are live.
        let code = unsafe { (context.api.configure)(&mut { context.handle }, &mut desc.header) };
        if code != OK {
            tracing::warn!(
                code,
                "FidelityFX frame generation: interface plane registration failed"
            );
        }
        code == OK
    }

    pub(super) fn clear(&mut self, context: &Context) -> bool {
        if self.registered && !Self::register(context, None) {
            super::give_up_proxy();
            return false;
        }
        self.registered = false;
        true
    }

    pub(super) fn record(
        &mut self,
        context: &Context,
        host: &Host,
        list: &HostList,
        slot: usize,
        overlay: Option<(&ID3D12Resource, D3D12_RESOURCE_STATES)>,
        display: (u32, u32),
    ) -> Option<ID3D12Resource> {
        static ON: OnceLock<bool> = OnceLock::new();
        if self.failed || !*ON.get_or_init(|| crate::switch::on("VICTORY_FRAMEGEN_UI")) {
            return None;
        }
        let result = overlay.and_then(|(plane, state)| {
            // SAFETY: a live overlay resource.
            let desc = unsafe { plane.GetDesc() };
            let (view, target) = crate::pillarbox::formats(&desc, DXGI_FORMAT_R8G8B8A8_UNORM)?;
            match self.record_plane(host, list, slot, (plane, state, view), (&desc, target), display) {
                Ok(texture) => Some(texture),
                Err(error) => {
                    self.failed = true;
                    tracing::warn!(%error, "FidelityFX frame generation: could not record its interface plane");
                    None
                }
            }
        });
        let Some(texture) = result else {
            self.clear(context);
            return None;
        };
        if !self.registered {
            self.registered = Self::register(context, Some((&texture, display)));
            if !self.registered {
                self.failed = true;
                // SAFETY: an open list that holds the texture.
                unsafe {
                    list.list.ResourceBarrier(&[transition(
                        &texture,
                        D3D12_RESOURCE_STATE_COPY_DEST,
                        D3D12_RESOURCE_STATE_ALL_SHADER_RESOURCE,
                    )])
                };
                return None;
            }
        }
        Some(texture)
    }

    fn record_plane(
        &mut self,
        host: &Host,
        list: &HostList,
        slot: usize,
        (plane, state, view): (&ID3D12Resource, D3D12_RESOURCE_STATES, DXGI_FORMAT),
        (desc, target): (&D3D12_RESOURCE_DESC, DXGI_FORMAT),
        display: (u32, u32),
    ) -> windows::core::Result<ID3D12Resource> {
        if self
            .texture
            .as_ref()
            .is_none_or(|(_, size)| *size != display)
        {
            debug_assert!(!self.registered);
            let own = D3D12_RESOURCE_DESC {
                Width: u64::from(display.0),
                Height: display.1,
                Alignment: 0,
                MipLevels: 1,
                DepthOrArraySize: 1,
                Format: DXGI_FORMAT_R8G8B8A8_TYPELESS,
                Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
                Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                ..*desc
            };
            let mut texture = None;
            // SAFETY: a complete texture description and a live device.
            unsafe {
                host.device.CreateCommittedResource(
                    &D3D12_HEAP_PROPERTIES {
                        Type: D3D12_HEAP_TYPE_DEFAULT,
                        ..Default::default()
                    },
                    D3D12_HEAP_FLAG_NONE,
                    &own,
                    D3D12_RESOURCE_STATE_ALL_SHADER_RESOURCE,
                    None,
                    &mut texture,
                )?;
            }
            self.texture = Some((texture.ok_or_else(windows::core::Error::empty)?, display));
        }
        let texture = &self.texture.as_ref().unwrap().0;
        if self.scaler.is_none() {
            self.scaler = Some(Scaler::new(host)?);
        }
        let scaler = self.scaler.as_mut().unwrap();
        list.keep(plane);
        list.keep(texture);
        const READ: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE;
        const TARGET: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_RENDER_TARGET;
        const READY: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_ALL_SHADER_RESOURCE;
        // SAFETY: an open list that holds both textures.
        unsafe {
            list.list
                .ResourceBarrier(&[transition(texture, READY, TARGET)]);
            if state != READ {
                list.list.ResourceBarrier(&[transition(plane, state, READ)]);
            }
        }
        let drawn = scaler.record(
            host,
            slot,
            &list.list,
            (plane, view),
            (desc.Width as u32, desc.Height),
            (texture, target),
            display,
            0.0,
        );
        // SAFETY: as above. Return the plane to its original state even on error.
        unsafe {
            if state != READ {
                list.list.ResourceBarrier(&[transition(plane, READ, state)]);
            }
            let after = if drawn.is_ok() {
                D3D12_RESOURCE_STATE_COPY_DEST
            } else {
                READY
            };
            list.list
                .ResourceBarrier(&[transition(texture, TARGET, after)]);
        }
        drawn?;
        Ok(texture.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scales_a_premultiplied_plane_with_transparent_borders() {
        let Some(host) = crate::host::host() else {
            eprintln!("skipping frame-generation UI readback: no D3D12 device");
            return;
        };
        let format = DXGI_FORMAT_R8G8B8A8_UNORM;
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: 2,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
            ..Default::default()
        };
        let list = host.new_list().unwrap();
        let mut source = None;
        let mut ui = Ui::default();
        let target = D3D12_RESOURCE_STATE_RENDER_TARGET;
        let copy_source = D3D12_RESOURCE_STATE_COPY_SOURCE;
        // SAFETY: test textures and the open list live through execution.
        unsafe {
            host.device
                .CreateCommittedResource(
                    &D3D12_HEAP_PROPERTIES {
                        Type: D3D12_HEAP_TYPE_DEFAULT,
                        ..Default::default()
                    },
                    D3D12_HEAP_FLAG_NONE,
                    &desc,
                    target,
                    None,
                    &mut source,
                )
                .unwrap();
            let source = source.unwrap();
            list.list.ClearRenderTargetView(
                host.rtv(Some(&source), None),
                &[0.0, 0.5, 0.0, 0.5],
                None,
            );
            let plane = ui
                .record_plane(
                    host,
                    &list,
                    0,
                    (&source, target, format),
                    (&desc, format),
                    (2, 3),
                )
                .unwrap();
            list.list.ResourceBarrier(&[transition(
                &plane,
                D3D12_RESOURCE_STATE_COPY_DEST,
                copy_source,
            )]);
            let stride = D3D12_TEXTURE_DATA_PITCH_ALIGNMENT;
            let buffer = host.read_back_buffer(u64::from(3 * stride)).unwrap();
            let src = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::ManuallyDrop::new(Some(plane.clone())),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                ..Default::default()
            };
            let dst = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::ManuallyDrop::new(Some(buffer.clone())),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: 0,
                        Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                            Format: format,
                            Width: 2,
                            Height: 3,
                            Depth: 1,
                            RowPitch: stride,
                        },
                    },
                },
            };
            list.list.CopyTextureRegion(&dst, 0, 0, 0, &src, None);
            list.close();
            host.execute(&[&list]);
            let mut mapped = std::ptr::null_mut();
            buffer.Map(0, None, Some(&mut mapped)).unwrap();
            let start = mapped.cast::<u8>();
            let stride = stride as usize;
            let corners = [
                *start.cast::<[u8; 4]>(),
                *start.add(stride).cast::<[u8; 4]>(),
                *start.add(2 * stride).cast::<[u8; 4]>(),
            ];
            buffer.Unmap(0, None);
            assert_eq!([corners[0], corners[2]], [[0; 4]; 2]);
            assert_eq!(corners[1][0], 0);
            assert_eq!(corners[1][2], 0);
            assert!(corners[1][1].abs_diff(128) <= 1 && corners[1][3].abs_diff(128) <= 1);
        }
    }
}

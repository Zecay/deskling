//! The overlay's graphics: a transparent DirectComposition swap chain, Direct3D for the instanced sprites,
//! and Direct2D on the same surface for ink, particles, props and speech bubbles.
use std::ffi::c_void;
use std::mem::{size_of, ManuallyDrop};

use windows::core::{s, w, Interface, Result, HSTRING, PCSTR};
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;

use crate::region::Tile;
use crate::sprites;
use crate::wear::Wear;

#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq)]
pub struct Instance {
    pub x: f32, pub y: f32, pub unit: f32, pub sy: f32, pub angle: f32, pub frame: f32, pub flip: f32, pub eye: f32,
    pub tint: [f32; 3], pub shadow: f32, pub tint2: [f32; 3], pub pattern: f32,
}

pub type Color = [f32; 4];

/// Windows needs a moment before it can show a new image at all. This many frames it sits there unseen, then it takes over.
const SETTLE: u8 = 2;
/// The old image is kept this many frames after that, so Windows is surely done with it.
const KEEP: u8 = 3;

fn d2c(c: Color) -> D2D1_COLOR_F { D2D1_COLOR_F { r: c[0], g: c[1], b: c[2], a: c[3] } }
pub fn pt(x: f32, y: f32) -> D2D_POINT_2F { D2D_POINT_2F { x, y } }

/// Which graphics driver to draw with.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Driver { Auto, Hardware, Software }

pub struct Gpu {
    pub software: bool,          // drawing without a real GPU
    pub width: u32,
    pub height: u32,
    pub present_ms: std::cell::Cell<f32>,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    factory2: IDXGIFactory2,
    dcomp: IDCompositionDevice,
    _target: IDCompositionTarget,
    stage: IDCompositionVisual,  // everything Windows shows of the overlay
    layer: Layer,                // what's being drawn
    old: Option<Layer>,          // during a move: the one people still see
    settle: u8,                  // frames until `layer` takes over from it
    past: Vec<(Layer, u8)>,      // off the stage, and the frames until they can go
    waiting: bool,               // `layer` is on the stage already, but unseen
    context1: Option<ID3D11DeviceContext1>,
    rtv: Option<ID3D11RenderTargetView>,
    sprite_vs: ID3D11VertexShader,
    sprite_ps: ID3D11PixelShader,
    shadow_vs: ID3D11VertexShader,
    shadow_ps: ID3D11PixelShader,
    glow_vs: ID3D11VertexShader,
    glow_ps: ID3D11PixelShader,
    glow_view: ID3D11ShaderResourceView,
    sampler: ID3D11SamplerState,
    instances: ID3D11Buffer,
    instance_view: ID3D11ShaderResourceView,
    atlas_view: ID3D11ShaderResourceView,
    constants: ID3D11Buffer,
    blend: ID3D11BlendState,
    raster: ID3D11RasterizerState,
    capacity: usize,
    factory: ID2D1Factory1,
    pub d2d: ID2D1DeviceContext,
    brush: ID2D1SolidColorBrush,
    round: ID2D1StrokeStyle,
    dwrite: IDWriteFactory,
    pub bubble_font: IDWriteTextFormat,
    pub glyph_font: IDWriteTextFormat,
    pub icon_font: IDWriteTextFormat,
    pub zzz_font: IDWriteTextFormat,
    pub boom_font: IDWriteTextFormat,
    pub menu_font: IDWriteTextFormat,
    pub tag_font: IDWriteTextFormat,
}

unsafe fn compile(source: &str, entry: PCSTR, target: PCSTR) -> Result<ID3DBlob> {
    let (mut blob, mut errors) = (None, None);
    let result = D3DCompile(source.as_ptr() as _, source.len(), PCSTR::null(), None, None, entry, target, 0, 0, &mut blob, Some(&mut errors));
    if let (Err(_), Some(e)) = (&result, &errors) {
        let text = std::slice::from_raw_parts(e.GetBufferPointer() as *const u8, e.GetBufferSize());
        eprintln!("{}", String::from_utf8_lossy(text));
    }
    result?;
    Ok(blob.unwrap())
}

unsafe fn blob_bytes(b: &ID3DBlob) -> &[u8] { std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize()) }

unsafe fn vs(d: &ID3D11Device, src: &str, entry: PCSTR) -> Result<ID3D11VertexShader> {
    let blob = compile(src, entry, s!("vs_5_0"))?;
    let mut out = None;
    d.CreateVertexShader(blob_bytes(&blob), None, Some(&mut out))?;
    Ok(out.unwrap())
}

unsafe fn ps(d: &ID3D11Device, src: &str, entry: PCSTR) -> Result<ID3D11PixelShader> {
    let blob = compile(src, entry, s!("ps_5_0"))?;
    let mut out = None;
    d.CreatePixelShader(blob_bytes(&blob), None, Some(&mut out))?;
    Ok(out.unwrap())
}

unsafe fn instance_buffer(d: &ID3D11Device, capacity: usize) -> Result<(ID3D11Buffer, ID3D11ShaderResourceView)> {
    let desc = D3D11_BUFFER_DESC {
        ByteWidth: (capacity * size_of::<Instance>()) as u32, Usage: D3D11_USAGE_DYNAMIC,
        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32, CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
        MiscFlags: D3D11_RESOURCE_MISC_BUFFER_STRUCTURED.0 as u32, StructureByteStride: size_of::<Instance>() as u32,
    };
    let (mut buffer, mut view) = (None, None);
    d.CreateBuffer(&desc, None, Some(&mut buffer))?;
    let buffer = buffer.unwrap();
    d.CreateShaderResourceView(&buffer, None, Some(&mut view))?;
    Ok((buffer, view.unwrap()))
}

/// The two images the overlay is drawn on, one shown while the other is drawn.
unsafe fn buffers(factory: &IDXGIFactory2, device: &ID3D11Device, width: u32, height: u32) -> Result<IDXGISwapChain1> {
    factory.CreateSwapChainForComposition(device, &DXGI_SWAP_CHAIN_DESC1 {
        Width: width, Height: height, Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT, BufferCount: 2,
        Scaling: DXGI_SCALING_STRETCH, SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
        AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED, ..Default::default()
    }, None)
}

/// One image of a part of the desktop, and where Windows shows which bits of it.
struct Layer {
    frame: Tile,                       // the part of the desktop it covers
    swap: IDXGISwapChain1,
    root: IDCompositionVisual,
    tiles: Vec<IDCompositionVisual>,   // windows onto the image, one per busy area
    shown: Vec<Tile>,
}

impl Layer {
    /// Show only these areas of it, from the next `Commit` on.
    unsafe fn show(&mut self, dcomp: &IDCompositionDevice, areas: &[Tile]) -> Result<()> {
        let (ox, oy) = (self.frame.0 as f32, self.frame.1 as f32);
        self.root.SetOffsetX2(ox)?;
        self.root.SetOffsetY2(oy)?;
        while self.tiles.len() < areas.len() {
            let v = dcomp.CreateVisual()?;
            v.SetContent(&self.swap)?;
            self.root.AddVisual(&v, true, None)?;
            self.tiles.push(v);
        }
        for (i, v) in self.tiles.iter().enumerate() {
            let r = areas.get(i).map_or(D2D_RECT_F::default(), |t| D2D_RECT_F { left: t.0 as f32 - ox, top: t.1 as f32 - oy, right: t.2 as f32 - ox, bottom: t.3 as f32 - oy });
            v.SetClip2(&r)?;
        }
        self.shown = areas.to_vec();
        Ok(())
    }
}

unsafe fn text_format(f: &IDWriteFactory, family: &str, weight: DWRITE_FONT_WEIGHT, size: f32) -> Result<IDWriteTextFormat> {
    f.CreateTextFormat(&HSTRING::from(family), None, weight, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, w!("en-us"))
}

impl Gpu {
    pub fn new(hwnd: HWND, width: u32, height: u32, ui: f32, driver: Driver) -> Result<Self> {
        unsafe {
            let (mut device, mut context) = (None, None);
            let mut make = |driver| D3D11CreateDevice(None, driver, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                                                      Some(&[D3D_FEATURE_LEVEL_11_0]), D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut context));
            // PCs and virtual machines without a usable GPU fall back to Windows' software renderer.
            let hardware = if driver == Driver::Software { false } else {
                let made = make(D3D_DRIVER_TYPE_HARDWARE);
                if driver == Driver::Hardware { made.clone()?; }
                made.is_ok()
            };
            if !hardware { make(D3D_DRIVER_TYPE_WARP)?; }
            let device: ID3D11Device = device.unwrap();
            let context: ID3D11DeviceContext = context.unwrap();
            let dxgi: IDXGIDevice = device.cast()?;
            let factory2: IDXGIFactory2 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))?;
            let swap = buffers(&factory2, &device, width, height)?;
            let dcomp: IDCompositionDevice = DCompositionCreateDevice(&dxgi)?;
            let target = dcomp.CreateTargetForHwnd(hwnd, true)?;
            let stage = dcomp.CreateVisual()?;
            target.SetRoot(&stage)?;
            let layer = Layer { frame: (0, 0, width as i32, height as i32), swap, root: dcomp.CreateVisual()?, tiles: Vec::new(), shown: Vec::new() };
            stage.AddVisual(&layer.root, true, None)?;
            dcomp.Commit()?;

            let src = include_str!("shaders.hlsl");
            let sprite_vs = vs(&device, src, s!("SpriteVS"))?;
            let sprite_ps = ps(&device, src, s!("SpritePS"))?;
            let shadow_vs = vs(&device, src, s!("ShadowVS"))?;
            let shadow_ps = ps(&device, src, s!("ShadowPS"))?;
            let glow_vs = vs(&device, src, s!("GlowVS"))?;
            let glow_ps = ps(&device, src, s!("GlowPS"))?;
            let halo = sprites::glow_atlas();
            let halo_w = sprites::GLOW_W * sprites::FRAME_COUNT;
            let halo_desc = D3D11_TEXTURE2D_DESC {
                Width: halo_w as u32, Height: sprites::GLOW_H as u32, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_R8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: D3D11_USAGE_IMMUTABLE,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32, ..Default::default()
            };
            let halo_init = D3D11_SUBRESOURCE_DATA { pSysMem: halo.as_ptr() as _, SysMemPitch: halo_w as u32, SysMemSlicePitch: 0 };
            let (mut halo_tex, mut glow_view, mut sampler) = (None, None, None);
            device.CreateTexture2D(&halo_desc, Some(&halo_init), Some(&mut halo_tex))?;
            device.CreateShaderResourceView(&halo_tex.unwrap(), None, Some(&mut glow_view))?;
            device.CreateSamplerState(&D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR, AddressU: D3D11_TEXTURE_ADDRESS_CLAMP, AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP, MaxLOD: f32::MAX, ..Default::default()
            }, Some(&mut sampler))?;

            let cells = sprites::atlas();
            let atlas_w = sprites::W * sprites::FRAME_COUNT;
            let atlas_desc = D3D11_TEXTURE2D_DESC {
                Width: atlas_w as u32, Height: sprites::H as u32, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_R8_UINT,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: D3D11_USAGE_IMMUTABLE,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32, ..Default::default()
            };
            let init = D3D11_SUBRESOURCE_DATA { pSysMem: cells.as_ptr() as _, SysMemPitch: atlas_w as u32, SysMemSlicePitch: 0 };
            let (mut atlas, mut atlas_view) = (None, None);
            device.CreateTexture2D(&atlas_desc, Some(&init), Some(&mut atlas))?;
            device.CreateShaderResourceView(&atlas.unwrap(), None, Some(&mut atlas_view))?;

            let capacity = 256;
            let (instances, instance_view) = instance_buffer(&device, capacity)?;
            let const_desc = D3D11_BUFFER_DESC { ByteWidth: 32, Usage: D3D11_USAGE_DYNAMIC, BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                                                 CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32, ..Default::default() };
            let mut constants = None;
            device.CreateBuffer(&const_desc, None, Some(&mut constants))?;

            let mut blend_desc = D3D11_BLEND_DESC::default();
            blend_desc.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
                BlendEnable: TRUE, SrcBlend: D3D11_BLEND_ONE, DestBlend: D3D11_BLEND_INV_SRC_ALPHA, BlendOp: D3D11_BLEND_OP_ADD,
                SrcBlendAlpha: D3D11_BLEND_ONE, DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA, BlendOpAlpha: D3D11_BLEND_OP_ADD,
                RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
            };
            let (mut blend, mut raster) = (None, None);
            device.CreateBlendState(&blend_desc, Some(&mut blend))?;
            let raster_desc = D3D11_RASTERIZER_DESC { FillMode: D3D11_FILL_SOLID, CullMode: D3D11_CULL_NONE, DepthClipEnable: TRUE, ..Default::default() };
            device.CreateRasterizerState(&raster_desc, Some(&mut raster))?;

            let factory: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let d2_device = factory.CreateDevice(&dxgi)?;
            let d2d = d2_device.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            d2d.SetDpi(96.0, 96.0);
            d2d.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            let brush = d2d.CreateSolidColorBrush(&d2c([1.0; 4]), None)?;
            let round: ID2D1StrokeStyle = factory.CreateStrokeStyle(&D2D1_STROKE_STYLE_PROPERTIES1 {
                startCap: D2D1_CAP_STYLE_ROUND, endCap: D2D1_CAP_STYLE_ROUND, dashCap: D2D1_CAP_STYLE_ROUND,
                lineJoin: D2D1_LINE_JOIN_ROUND, miterLimit: 10.0, dashStyle: D2D1_DASH_STYLE_SOLID, dashOffset: 0.0,
                transformType: D2D1_STROKE_TRANSFORM_TYPE_NORMAL,
            }, None)?.into();
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let bubble_font = text_format(&dwrite, "Segoe UI", DWRITE_FONT_WEIGHT_NORMAL, 13.5 * ui)?;
            let glyph_font = text_format(&dwrite, "Segoe UI Symbol", DWRITE_FONT_WEIGHT_BOLD, 18.0 * ui)?;
            let icon_font = text_format(&dwrite, &crate::paint::newest(&dwrite, ["Segoe Fluent Icons", "Segoe MDL2 Assets"])?.to_string(), DWRITE_FONT_WEIGHT_NORMAL, 20.0 * ui)?;
            let zzz_font = text_format(&dwrite, "Segoe UI", DWRITE_FONT_WEIGHT_BOLD, 16.0 * ui)?;
            let boom_font = text_format(&dwrite, "Impact", DWRITE_FONT_WEIGHT_NORMAL, 48.0 * ui)?;
            let menu_font = text_format(&dwrite, "Segoe UI", DWRITE_FONT_WEIGHT_SEMI_BOLD, 11.0 * ui)?;
            let tag_font = text_format(&dwrite, "Segoe UI", DWRITE_FONT_WEIGHT_SEMI_BOLD, 11.5 * ui)?;
            for f in [&glyph_font, &icon_font, &zzz_font, &boom_font, &menu_font] {
                f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
                f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            }

            let context1 = context.cast::<ID3D11DeviceContext1>().ok();
            let mut gpu = Gpu {
                software: !hardware, width, height, present_ms: std::cell::Cell::new(0.0), device, context, factory2, dcomp, _target: target, stage, layer, old: None, settle: 0, past: Vec::new(), waiting: false, context1, rtv: None, sprite_vs, sprite_ps,
                shadow_vs, shadow_ps, glow_vs, glow_ps, glow_view: glow_view.unwrap(), sampler: sampler.unwrap(), instances, instance_view, atlas_view: atlas_view.unwrap(), constants: constants.unwrap(),
                blend: blend.unwrap(), raster: raster.unwrap(), capacity, factory, d2d, brush, round, dwrite,
                bubble_font, glyph_font, icon_font, zzz_font, boom_font, menu_font, tag_font,
            };
            gpu.bind_targets()?;
            // Windows loads a font the first time it's drawn, which can freeze a frame, so do that now.
            gpu.clear();
            gpu.begin();
            for font in [&gpu.bubble_font, &gpu.glyph_font, &gpu.zzz_font, &gpu.boom_font, &gpu.menu_font, &gpu.tag_font] {
                gpu.text("Az09!?♪♫✦↻★➤♥☾✎▬✕✸♨☂●❄☻▲▼◎⚙✉⌨‖◌✖‹", font, 200.0, 200.0, [0.0, 0.0, 0.0, 0.01]);
            }
            for i in [crate::icons::PLAY, crate::icons::PENCIL] { gpu.text(i, &gpu.icon_font, 200.0, 200.0, [0.0, 0.0, 0.0, 0.01]); }
            if let Ok(f) = gpu.handwriting(28.0) { gpu.text("Az09", &f, 200.0, 200.0, [0.0, 0.0, 0.0, 0.01]); }
            gpu.end()?;
            gpu.clear();
            Ok(gpu)
        }
    }

    unsafe fn bind_targets(&mut self) -> Result<()> {
        let back: ID3D11Texture2D = self.layer.swap.GetBuffer(0)?;
        let mut rtv = None;
        self.device.CreateRenderTargetView(&back, None, Some(&mut rtv))?;
        self.rtv = rtv;
        let surface: IDXGISurface = back.cast()?;
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            dpiX: 96.0, dpiY: 96.0, bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            colorContext: ManuallyDrop::new(None),
        };
        let bitmap = self.d2d.CreateBitmapFromDxgiSurface(&surface, Some(&props))?;
        self.d2d.SetTarget(&bitmap);
        Ok(())
    }

    /// The desktop changed size: a monitor was added, removed or rescaled.
    pub fn resize(&mut self, width: u32, height: u32) -> Result<()> {
        self.width = width;
        self.height = height;
        self.set_frame((0, 0, width as i32, height as i32))
    }

    /// Cover this part of the desktop instead. Moving or resizing the image on screen would show it in the wrong place, or
    /// not at all, for a frame. So there's a new one, and the old one stays in use until Windows is ready for it.
    pub fn set_frame(&mut self, f: Tile) -> Result<()> {
        let (w, h) = ((f.2 - f.0).max(1) as u32, (f.3 - f.1).max(1) as u32);
        unsafe {
            self.d2d.SetTarget(None);
            self.rtv = None;
            let layer = Layer { frame: f, swap: buffers(&self.factory2, &self.device, w, h)?, root: self.dcomp.CreateVisual()?, tiles: Vec::new(), shown: Vec::new() };
            let last = std::mem::replace(&mut self.layer, layer);
            if !self.settling() { self.old = Some(last); }
            else if self.waiting { self.stage.RemoveVisual(&last.root)?; self.past.push((last, KEEP)); }      // nobody ever saw that one
            self.settle = SETTLE;
            self.waiting = false;
            self.bind_targets()
        }
    }

    /// The last move isn't done yet. Keep drawing, and don't move again until it is.
    pub fn settling(&self) -> bool { self.settle > 0 || self.waiting }

    fn frame_size(&self) -> (f32, f32) { ((self.layer.frame.2 - self.layer.frame.0) as f32, (self.layer.frame.3 - self.layer.frame.1) as f32) }

    fn base(&self) -> Matrix3x2 {
        Matrix3x2 { M11: 1.0, M12: 0.0, M21: 0.0, M22: 1.0, M31: -self.layer.frame.0 as f32, M32: -self.layer.frame.1 as f32 }
    }

    pub fn clear(&self) {
        unsafe { self.context.ClearRenderTargetView(self.rtv.as_ref().unwrap(), &[0.0; 4]); }
    }

    /// Clear only these areas, which is far cheaper than wiping the whole desktop-sized surface.
    pub fn clear_tiles(&self, tiles: &[Tile]) {
        let (Some(c), Some(rtv)) = (&self.context1, &self.rtv) else { self.clear(); return };
        if tiles.is_empty() { return; }
        let (ox, oy, w, h) = (self.layer.frame.0, self.layer.frame.1, self.layer.frame.2 - self.layer.frame.0, self.layer.frame.3 - self.layer.frame.1);
        let rects: Vec<RECT> = tiles.iter().map(|t| RECT { left: (t.0 - ox).clamp(0, w), top: (t.1 - oy).clamp(0, h), right: (t.2 - ox).clamp(0, w), bottom: (t.3 - oy).clamp(0, h) })
            .filter(|r| r.right > r.left && r.bottom > r.top).collect();
        if rects.is_empty() { return; }
        unsafe { c.ClearView(rtv, &[0.0; 4], Some(&rects)); }
    }

    /// Tell Windows to composite only these areas of the overlay.
    pub fn show_tiles(&mut self, tiles: &[Tile]) -> Result<()> {
        unsafe {
            if self.settle > 0 {
                let Some(old) = &mut self.old else { return Ok(()) };
                if tiles == old.shown.as_slice() { return Ok(()); }
                old.show(&self.dcomp, tiles)?;
            } else {
                if !self.waiting && tiles == self.layer.shown.as_slice() { return Ok(()); }
                self.layer.show(&self.dcomp, tiles)?;
                // The switch: both happen in the same moment, because they're in the same `Commit`.
                self.waiting = false;
                if let Some(old) = self.old.take() { self.stage.RemoveVisual(&old.root)?; self.past.push((old, KEEP)); }
            }
            self.dcomp.Commit()
        }
    }

    /// Draw every buddy in two instanced calls: shadows, then sprites.
    pub fn draw_sprites(&mut self, items: &[Instance], glow: f32) -> Result<()> {
        if items.is_empty() { return Ok(()); }
        unsafe {
            if items.len() > self.capacity {
                self.capacity = items.len().next_power_of_two();
                let (b, v) = instance_buffer(&self.device, self.capacity)?;
                self.instances = b;
                self.instance_view = v;
            }
            let c = &self.context;
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            c.Map(&self.instances, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))?;
            std::ptr::copy_nonoverlapping(items.as_ptr(), mapped.pData as *mut Instance, items.len());
            c.Unmap(&self.instances, 0);
            c.Map(&self.constants, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))?;
            let (fw, fh) = self.frame_size();
            std::ptr::copy_nonoverlapping([fw, fh, glow, 0.0, self.layer.frame.0 as f32, self.layer.frame.1 as f32, 0.0, 0.0].as_ptr(), mapped.pData as *mut f32, 8);
            c.Unmap(&self.constants, 0);
            // Direct2D shares this device and changes its state, so everything is set again each frame.
            c.IASetInputLayout(None);
            c.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
            c.RSSetState(&self.raster);
            c.RSSetViewports(Some(&[D3D11_VIEWPORT { Width: fw, Height: fh, MaxDepth: 1.0, ..Default::default() }]));
            c.OMSetBlendState(&self.blend, Some(&[0.0; 4]), u32::MAX);
            c.OMSetDepthStencilState(None, 0);
            c.OMSetRenderTargets(Some(&[self.rtv.clone()]), None);
            c.GSSetShader(None, None);
            c.VSSetConstantBuffers(0, Some(&[Some(self.constants.clone())]));
            c.VSSetShaderResources(0, Some(&[Some(self.instance_view.clone())]));
            c.PSSetShaderResources(1, Some(&[Some(self.atlas_view.clone())]));
            c.VSSetShader(&self.shadow_vs, None);
            c.PSSetShader(&self.shadow_ps, None);
            c.DrawInstanced(4, items.len() as u32, 0, 0);
            if glow > 0.0 {
                c.PSSetConstantBuffers(0, Some(&[Some(self.constants.clone())]));
                c.PSSetShaderResources(2, Some(&[Some(self.glow_view.clone())]));
                c.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
                c.VSSetShader(&self.glow_vs, None);
                c.PSSetShader(&self.glow_ps, None);
                c.DrawInstanced(4, items.len() as u32, 0, 0);
            }
            c.VSSetShader(&self.sprite_vs, None);
            c.PSSetShader(&self.sprite_ps, None);
            c.DrawInstanced(4, items.len() as u32, 0, 0);
            c.OMSetRenderTargets(None, None);
            c.Flush();
        }
        Ok(())
    }

    /// Hands the frame to Windows, and waits for the display.
    pub fn present(&mut self) -> Result<()> {
        let began = std::time::Instant::now();
        let result = unsafe { if self.settle > 0 { self.present_both() } else { self.layer.swap.Present(1, DXGI_PRESENT(0)).ok() } };
        self.past.retain_mut(|p| { p.1 -= 1; p.1 > 0 });
        self.present_ms.set(began.elapsed().as_secs_f32() * 1000.0);
        result
    }

    /// While a new image settles in, people see the same picture on the old one.
    unsafe fn present_both(&mut self) -> Result<()> {
        self.settle -= 1;
        let (Some(old), to) = (&self.old, self.layer.frame) else { return Ok(()) };
        let from = old.frame;
        let (image, onto): (ID3D11Texture2D, ID3D11Texture2D) = (self.layer.swap.GetBuffer(0)?, old.swap.GetBuffer(0)?);
        let mut rtv = None;
        self.device.CreateRenderTargetView(&onto, None, Some(&mut rtv))?;
        if let Some(r) = &rtv { self.context.ClearRenderTargetView(r, &[0.0; 4]); }
        let (l, t, r, b) = (from.0.max(to.0), from.1.max(to.1), from.2.min(to.2), from.3.min(to.3));
        if r > l && b > t {
            let part = D3D11_BOX { left: (l - to.0) as u32, top: (t - to.1) as u32, front: 0, right: (r - to.0) as u32, bottom: (b - to.1) as u32, back: 1 };
            self.context.CopySubresourceRegion(&onto, 0, (l - from.0) as u32, (t - from.1) as u32, 0, &image, 0, Some(&part));
        }
        self.layer.swap.Present(0, DXGI_PRESENT(0)).ok()?;
        if !self.waiting {
            // One pixel in the corner is enough for Windows to load it.
            self.layer.show(&self.dcomp, &[(to.0, to.1, to.0 + 1, to.1 + 1)])?;
            self.stage.AddVisual(&self.layer.root, true, None)?;
            self.dcomp.Commit()?;
            self.waiting = true;
        }
        old.swap.Present(1, DXGI_PRESENT(0)).ok()
    }

    // ---- Direct2D helpers ---------------------------------------------------------

    pub fn image(&self, w: &Wear) -> Result<ID2D1Bitmap1> {
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            dpiX: 96.0, dpiY: 96.0, bitmapOptions: D2D1_BITMAP_OPTIONS_NONE, colorContext: ManuallyDrop::new(None),
        };
        unsafe { self.d2d.CreateBitmap(D2D_SIZE_U { width: w.w, height: w.h }, Some(w.bgra.as_ptr() as *const c_void), w.w * 4, &props) }
    }

    /// Small pictures are pixel art and stay crisp. Bigger ones are smoothed.
    pub fn picture(&self, b: &ID2D1Bitmap1, x: f32, y: f32, w: f32, h: f32, crisp: bool) {
        let mode = if crisp { D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR } else { D2D1_INTERPOLATION_MODE_LINEAR };
        unsafe { self.d2d.DrawBitmap(b, Some(&D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h }), 1.0, mode, None, None); }
    }

    /// Rotate what's drawn next around a point, until `unturn`.
    pub fn turn(&self, angle: f32, cx: f32, cy: f32) {
        let (c, s) = (angle.cos(), angle.sin());
        let m = Matrix3x2 { M11: c, M12: s, M21: -s, M22: c, M31: cx - cx * c + cy * s - self.layer.frame.0 as f32, M32: cy - cx * s - cy * c - self.layer.frame.1 as f32 };
        unsafe { self.d2d.SetTransform(&m); }
    }

    pub fn unturn(&self) { unsafe { self.d2d.SetTransform(&self.base()); } }

    pub fn begin(&self) {
        unsafe {
            self.d2d.BeginDraw();
            self.d2d.SetTransform(&self.base());
        }
    }

    pub fn end(&self) -> Result<()> { unsafe { self.d2d.EndDraw(None, None) } }

    fn set(&self, c: Color) { unsafe { self.brush.SetColor(&d2c(c)); } }

    pub fn rect(&self, x: f32, y: f32, w: f32, h: f32, c: Color) {
        self.set(c);
        unsafe { self.d2d.FillRectangle(&D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h }, &self.brush); }
    }

    pub fn oval(&self, cx: f32, cy: f32, rx: f32, ry: f32, c: Color) {
        self.set(c);
        unsafe { self.d2d.FillEllipse(&D2D1_ELLIPSE { point: pt(cx, cy), radiusX: rx, radiusY: ry }, &self.brush); }
    }

    pub fn ring(&self, cx: f32, cy: f32, rx: f32, ry: f32, width: f32, c: Color) {
        self.set(c);
        unsafe { self.d2d.DrawEllipse(&D2D1_ELLIPSE { point: pt(cx, cy), radiusX: rx, radiusY: ry }, &self.brush, width, None); }
    }

    pub fn line(&self, a: (f32, f32), b: (f32, f32), width: f32, c: Color) {
        self.set(c);
        unsafe { self.d2d.DrawLine(pt(a.0, a.1), pt(b.0, b.1), &self.brush, width, &self.round); }
    }

    pub fn path(&self, pts: &[D2D_POINT_2F], closed: bool) -> Result<ID2D1PathGeometry> {
        unsafe {
            let geo: ID2D1PathGeometry = self.factory.CreatePathGeometry()?.cast()?;
            let sink = geo.Open()?;
            sink.BeginFigure(pts[0], if closed { D2D1_FIGURE_BEGIN_FILLED } else { D2D1_FIGURE_BEGIN_HOLLOW });
            sink.AddLines(&pts[1..]);
            sink.EndFigure(if closed { D2D1_FIGURE_END_CLOSED } else { D2D1_FIGURE_END_OPEN });
            sink.Close()?;
            Ok(geo)
        }
    }

    pub fn stroke(&self, geo: &ID2D1PathGeometry, width: f32, c: Color) {
        self.set(c);
        unsafe { self.d2d.DrawGeometry(geo, &self.brush, width, &self.round); }
    }

    pub fn fill(&self, geo: &ID2D1PathGeometry, c: Color) {
        self.set(c);
        unsafe { self.d2d.FillGeometry(geo, &self.brush, None); }
    }

    pub fn round_rect(&self, x: f32, y: f32, w: f32, h: f32, r: f32, fill: Color, outline: Option<(Color, f32)>) {
        let rr = D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h }, radiusX: r, radiusY: r };
        self.set(fill);
        unsafe {
            self.d2d.FillRoundedRectangle(&rr, &self.brush);
            if let Some((c, width)) = outline {
                self.set(c);
                self.d2d.DrawRoundedRectangle(&rr, &self.brush, width, &self.round);
            }
        }
    }

    pub fn layout(&self, text: &str, font: &IDWriteTextFormat, max_w: f32) -> Result<IDWriteTextLayout> {
        let wide: Vec<u16> = text.encode_utf16().collect();
        unsafe { self.dwrite.CreateTextLayout(&wide, font, max_w, 2000.0) }
    }

    pub fn layout_size(&self, l: &IDWriteTextLayout) -> (f32, f32) {
        let mut m = DWRITE_TEXT_METRICS::default();
        unsafe { let _ = l.GetMetrics(&mut m); }
        (m.widthIncludingTrailingWhitespace, m.height)
    }

    pub fn draw_layout(&self, l: &IDWriteTextLayout, x: f32, y: f32, c: Color) {
        self.set(c);
        unsafe { self.d2d.DrawTextLayout(pt(x, y), l, &self.brush, D2D1_DRAW_TEXT_OPTIONS_NONE); }
    }

    /// Text centred on a point.
    pub fn text(&self, text: &str, font: &IDWriteTextFormat, x: f32, y: f32, c: Color) {
        let wide: Vec<u16> = text.encode_utf16().collect();
        self.set(c);
        unsafe {
            self.d2d.DrawText(&wide, font, &D2D_RECT_F { left: x - 120.0, top: y - 60.0, right: x + 120.0, bottom: y + 60.0 },
                              &self.brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
        }
    }

    pub fn handwriting(&self, size: f32) -> Result<IDWriteTextFormat> {
        unsafe { text_format(&self.dwrite, "Segoe Print", DWRITE_FONT_WEIGHT_BOLD, size) }
    }
}

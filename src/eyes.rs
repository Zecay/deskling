//! One picture of the screen, taken only when you ask a buddy to look. It stays in memory and is never saved.
use std::sync::mpsc::{channel, Receiver};
use std::time::Duration;

use windows::core::{Interface, Result};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::Shell::SHCreateMemStream;
use windows::Win32::UI::WindowsAndMessaging::*;

/// Large enough to read normal text, small enough to be quick.
const LONGEST: i32 = 1536;

/// The monitor you were working on, and the title of the window in front there.
pub fn target(front: HWND) -> (RECT, String) {
    let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe {
        let real = !front.0.is_null() && IsWindowVisible(front).as_bool();
        let c = crate::win::cursor();
        let monitor = if real { MonitorFromWindow(front, MONITOR_DEFAULTTONEAREST) } else { MonitorFromPoint(POINT { x: c.0, y: c.1 }, MONITOR_DEFAULTTONEAREST) };
        let _ = GetMonitorInfoW(monitor, &mut info);
        (info.rcMonitor, if real { title(front) } else { String::new() })
    }
}

/// What a window calls itself. The desktop and the taskbar have nothing to say.
pub fn title(window: HWND) -> String {
    let (mut title, mut class) = ([0u16; 160], [0u16; 40]);
    let (n, m) = unsafe { (GetWindowTextW(window, &mut title) as usize, GetClassNameW(window, &mut class) as usize) };
    if ["Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd"].contains(&String::from_utf16_lossy(&class[..m]).as_str()) { return String::new(); }
    String::from_utf16_lossy(&title[..n]).chars().filter(|c| !c.is_control() && *c != '"').take(120).collect()
}

/// Takes the pictures on another thread, one for each screen. The short wait lets Windows leave our own bar out of them.
pub fn look(areas: Vec<RECT>) -> Receiver<Option<Vec<Vec<u8>>>> {
    let (tell, done) = channel();
    std::thread::spawn(move || unsafe {
        let com = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        std::thread::sleep(Duration::from_millis(60));
        let _ = DwmFlush();
        let _ = tell.send(areas.into_iter().map(|a| capture(a).ok().filter(|j| !j.is_empty())).collect());
        if com { CoUninitialize(); }
    });
    done
}

/// How large the picture of something this size is.
pub fn fit(w: i32, h: i32) -> (i32, i32) {
    let k = (LONGEST as f32 / w.max(h).max(1) as f32).min(1.0);
    (((w as f32 * k).round() as i32).max(1), ((h as f32 * k).round() as i32).max(1))
}

unsafe fn capture(area: RECT) -> Result<Vec<u8>> {
    let (w, h) = (area.right - area.left, area.bottom - area.top);
    if w <= 0 || h <= 0 { return Err(E_INVALIDARG.into()); }
    let screen = GetDC(None);
    let dc = CreateCompatibleDC(screen);
    let picture = CreateCompatibleBitmap(screen, w, h);
    let was = SelectObject(dc, picture);
    let copied = BitBlt(dc, 0, 0, w, h, screen, area.left, area.top, SRCCOPY);
    SelectObject(dc, was);
    let made = copied.and_then(|()| jpeg(picture, fit(w, h)));
    let _ = DeleteObject(picture);
    let _ = DeleteDC(dc);
    ReleaseDC(None, screen);
    made
}

unsafe fn jpeg(picture: HBITMAP, size: (i32, i32)) -> Result<Vec<u8>> {
    let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
    let full = wic.CreateBitmapFromHBITMAP(picture, HPALETTE::default(), WICBitmapIgnoreAlpha)?;
    let small = wic.CreateBitmapScaler()?;
    small.Initialize(&full, size.0 as u32, size.1 as u32, WICBitmapInterpolationModeFant)?;
    let plain = wic.CreateFormatConverter()?;
    plain.Initialize(&small, &GUID_WICPixelFormat24bppBGR, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
    let memory = SHCreateMemStream(None).ok_or_else(|| windows::core::Error::from(E_OUTOFMEMORY))?;
    let encoder = wic.CreateEncoder(&GUID_ContainerFormatJpeg, std::ptr::null())?;
    encoder.Initialize(&memory, WICBitmapEncoderNoCache)?;
    let mut frame: Option<IWICBitmapFrameEncode> = None;
    encoder.CreateNewFrame(&mut frame, std::ptr::null_mut())?;
    let frame = frame.ok_or_else(|| windows::core::Error::from(E_FAIL))?;
    frame.Initialize(None)?;
    frame.SetSize(size.0 as u32, size.1 as u32)?;
    frame.WriteSource(&plain.cast::<IWICBitmapSource>()?, std::ptr::null())?;
    frame.Commit()?;
    encoder.Commit()?;
    let mut end = 0u64;
    memory.Seek(0, STREAM_SEEK_END, Some(&mut end))?;
    memory.Seek(0, STREAM_SEEK_SET, None)?;
    let mut bytes = vec![0u8; end as usize];
    let mut got = 0u32;
    memory.Read(bytes.as_mut_ptr().cast(), bytes.len() as u32, Some(&mut got)).ok()?;
    bytes.truncate(got as usize);
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_keep_their_shape_and_never_grow() {
        assert_eq!(fit(1920, 1080), (1536, 864));
        assert_eq!(fit(1080, 1920), (864, 1536));
        assert_eq!(fit(800, 600), (800, 600));
        assert_eq!(fit(20_000, 1), (1536, 1));
    }

    /// Shows a tiny pink square for a moment and only looks at that spot. Run it with `cargo test our_own -- --ignored`.
    #[test]
    #[ignore = "needs a real screen"]
    fn our_own_windows_can_be_left_out_of_the_picture() {
        use windows::core::w;
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT { unsafe { DefWindowProcW(h, m, w, l) } }
        unsafe {
            let pink = COLORREF(0x00FF00FF);
            let module = GetModuleHandleW(None).unwrap();
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc), hInstance: module.into(), lpszClassName: w!("DesklingEyeTest"), hbrBackground: CreateSolidBrush(pink), ..Default::default() });
            let h = CreateWindowExW(WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, w!("DesklingEyeTest"), None, WS_POPUP, 4, 4, 24, 24, None, None, module, None).unwrap();
            SetLayeredWindowAttributes(h, COLORREF(0), 255, LWA_ALPHA).unwrap();
            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
            let _ = UpdateWindow(h);
            let seen = || {
                std::thread::sleep(Duration::from_millis(120));
                let _ = DwmFlush();
                let (screen, dc) = (GetDC(None), CreateCompatibleDC(None));
                let b = CreateCompatibleBitmap(screen, 1, 1);
                let was = SelectObject(dc, b);
                BitBlt(dc, 0, 0, 1, 1, screen, 16, 16, SRCCOPY).unwrap();
                let c = GetPixel(dc, 0, 0);
                SelectObject(dc, was);
                let _ = (DeleteObject(b), DeleteDC(dc), ReleaseDC(None, screen));
                c
            };
            let before = seen();
            SetWindowDisplayAffinity(h, WDA_EXCLUDEFROMCAPTURE).unwrap();
            let hidden = seen();
            SetWindowDisplayAffinity(h, WDA_NONE).unwrap();
            let after = seen();
            let _ = DestroyWindow(h);
            assert!(before == pink && hidden != pink && after == pink, "{before:?} {hidden:?} {after:?}");
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let whole = capture(target(HWND::default()).0).unwrap();      // only its size is checked
            assert!(whole.len() > 10_000 && whole.starts_with(&[0xFF, 0xD8, 0xFF]));
        }
    }

    #[test]
    fn a_bitmap_becomes_a_real_jpeg() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let dc = GetDC(None);
            let b = CreateCompatibleBitmap(dc, 64, 40);
            ReleaseDC(None, dc);
            let j = jpeg(b, (32, 20)).unwrap();
            let _ = DeleteObject(b);
            assert!(j.starts_with(&[0xFF, 0xD8, 0xFF]) && j.ends_with(&[0xFF, 0xD9]), "{} bytes", j.len());
        }
    }
}

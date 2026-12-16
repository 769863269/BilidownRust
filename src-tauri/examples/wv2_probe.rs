// 鏈€灏?WebView2 controller 澶嶇幇锛氬榻?wry 0.58 绮剧‘璋冪敤锛堢獥鍙ｇ敤 tao 绠€鍖栤€斿€熺敤 user32 鍘熺敓锛?#![allow(non_snake_case)]
use webview2_com::CoreWebView2EnvironmentOptions;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2Controller, ICoreWebView2Environment, ICoreWebView2Environment10,
    ICoreWebView2EnvironmentOptions, CreateCoreWebView2EnvironmentWithOptions,
};
use windows::core::{HSTRING, Interface, PCWSTR, PWSTR};
use windows::Win32::Foundation::{E_POINTER, HWND, RECT};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, RegisterClassW,
    TranslateMessage, MSG, WINDOW_EX_STYLE, WINDOW_STYLE, WNDCLASSW,
};

fn main() {
    unsafe { windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED).unwrap(); }

    unsafe extern "system" fn wndproc(hwnd: windows::Win32::Foundation::HWND, msg: u32, wparam: windows::Win32::Foundation::WPARAM, lparam: windows::Win32::Foundation::LPARAM) -> windows::Win32::Foundation::LRESULT {
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    let class_name: HSTRING = "wv2_probe_cls".into();
    let hmodule = unsafe { windows::Win32::System::LibraryLoader::GetModuleHandleW(None) }.unwrap();
    let hinstance = windows::Win32::Foundation::HINSTANCE(hmodule.0);
    let wc = WNDCLASSW {
        lpszClassName: PCWSTR(class_name.as_ptr()),
        lpfnWndProc: Some(wndproc),
        hInstance: hinstance,
        ..Default::default()
    };
    let atom = unsafe { RegisterClassW(&wc) };
    assert_ne!(atom, 0, "RegisterClassW failed");
    let hwnd: HWND = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            PCWSTR(class_name.as_ptr()),
            PCWSTR(HSTRING::from("probe").as_ptr()),
            WINDOW_STYLE(0x00CF0000 | 0x10000000), // WS_OVERLAPPEDWINDOW|WS_VISIBLE
            100, 100, 800, 600,
            None, None, hinstance.into(), None,
        )
    }
    .unwrap();
    println!("hwnd = {hwnd:?}");

    let opts = CoreWebView2EnvironmentOptions::default();
    unsafe {
        opts.set_additional_browser_arguments(
            "--disable-gpu --disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection".to_string(),
        );
    }
    let iopts: ICoreWebView2EnvironmentOptions = ICoreWebView2EnvironmentOptions::from(opts);
    use std::sync::mpsc;

    let (tx, rx) = mpsc::channel();
    let handler = webview2_com::CreateCoreWebView2EnvironmentCompletedHandler::create(
        Box::new(move |error_code, environment| {
            let result = (|| { error_code?; environment.ok_or_else(|| windows::core::Error::from(E_POINTER)) })();
            tx.send(result).map_err(|_| windows::core::Error::from(E_POINTER))
        }),
    );
    unsafe {
        CreateCoreWebView2EnvironmentWithOptions(PCWSTR::null(), PCWSTR(std::env::args().nth(1).map(|s| HSTRING::from(s)).unwrap_or_default().as_ptr()), &iopts, &handler).unwrap();
    }
    let env: ICoreWebView2Environment = webview2_com::wait_with_pump(rx).unwrap().unwrap();
    println!("ENV OK");

    let (tx, rx) = mpsc::channel();
    let handler = webview2_com::CreateCoreWebView2ControllerCompletedHandler::create(
        Box::new(move |error_code, controller| {
            let result = (|| { error_code?; controller.ok_or_else(|| windows::core::Error::from(E_POINTER)) })();
            tx.send(result).map_err(|_| windows::core::Error::from(E_POINTER))
        }),
    );
    unsafe {
        match env.cast::<ICoreWebView2Environment10>() {
            Ok(env10) => {
                let controller_opts = env10.CreateCoreWebView2ControllerOptions().unwrap();
                env10.CreateCoreWebView2ControllerWithOptions(hwnd, &controller_opts, &handler).unwrap();
            }
            _ => env.CreateCoreWebView2Controller(hwnd, &handler).unwrap(),
        }
    }
    let controller: ICoreWebView2Controller = webview2_com::wait_with_pump(rx).unwrap().unwrap();
    println!("CONTROLLER OK");
    unsafe {
        controller.SetBounds(RECT { left: 0, top: 0, right: 800, bottom: 600 }).unwrap();
        let w = controller.cast::<webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2>().unwrap();
        w.Navigate(&HSTRING::from("data:text/html,<h1>probe ok</h1>")).unwrap();
        controller.SetIsVisible(true).unwrap();
    }
    println!("NAVIGATED 鈥?pump 20s");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        let mut msg = MSG::default();
        unsafe {
            while windows::Win32::UI::WindowsAndMessaging::PeekMessageW(&mut msg, None, 0, 0, windows::Win32::UI::WindowsAndMessaging::PM_REMOVE).as_bool() {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        if std::time::Instant::now() > deadline { break; }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    println!("pump done");
}



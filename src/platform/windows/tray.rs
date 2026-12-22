//! The notification-area icon: open the control panel, quit.

use std::time::Duration;

use tray_icon::menu::{Menu, MenuEvent, MenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage,
};

/// Runs the tray icon on its own thread (it needs a Win32 message loop).
pub fn spawn(control_url: String, quit: impl Fn() + Send + 'static) {
    let spawned = std::thread::Builder::new()
        .name("tray".into())
        .spawn(move || {
            if let Err(e) = run(&control_url, &quit) {
                tracing::warn!("tray icon unavailable: {e:#}");
            }
        });
    if let Err(e) = spawned {
        tracing::warn!("failed to start the tray icon: {e}");
    }
}

fn run(control_url: &str, quit: &dyn Fn()) -> anyhow::Result<()> {
    let open = MenuItem::new("Open control panel", true, None);
    let exit = MenuItem::new("Quit only-phil", true, None);
    let menu = Menu::new();
    menu.append(&open)?;
    menu.append(&exit)?;
    let _tray = TrayIconBuilder::new()
        .with_tooltip("only-phil")
        .with_icon(icon()?)
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .build()?;

    loop {
        // SAFETY: a standard message pump for this thread's windows.
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        while let Ok(event) = MenuEvent::receiver().try_recv() {
            if event.id == *open.id() {
                super::open_url(control_url);
            } else if event.id == *exit.id() {
                quit();
                return Ok(());
            }
        }
        while let Ok(event) = TrayIconEvent::receiver().try_recv() {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                super::open_url(control_url);
            }
        }
        std::thread::sleep(Duration::from_millis(30));
    }
}

/// The app icon from the .exe (see `build.rs`), at the tray's size.
fn icon() -> anyhow::Result<Icon> {
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSMICON};
    // SAFETY: reads a system setting; no pointers involved.
    let size = unsafe { GetSystemMetrics(SM_CXSMICON) }.clamp(16, 256) as u32;
    Icon::from_resource(1, Some((size, size))).or_else(|e| {
        tracing::warn!("app icon missing from the .exe ({e}); using a plain one");
        fallback_icon()
    })
}

/// A 32×32 blue ring, for builds without the embedded icon.
fn fallback_icon() -> anyhow::Result<Icon> {
    const SIZE: u32 = 32;
    let mut rgba = Vec::with_capacity((SIZE * SIZE * 4) as usize);
    let c = SIZE as f32 / 2.0;
    for y in 0..SIZE {
        for x in 0..SIZE {
            let r = (x as f32 + 0.5 - c).hypot(y as f32 + 0.5 - c);
            let pixel = if (5.0..=c - 0.5).contains(&r) {
                [0, 175, 240, 255]
            } else {
                [0, 0, 0, 0]
            };
            rgba.extend_from_slice(&pixel);
        }
    }
    Ok(Icon::from_rgba(rgba, SIZE, SIZE)?)
}

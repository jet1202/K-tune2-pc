//! Windows notification-area icon: the window closes into it and playback keeps going.

use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

#[derive(Clone, Copy, Debug)]
pub enum TrayCmd {
    Show,
    TogglePause,
    Next,
    Prev,
    Pip,
    Quit,
}

pub struct Tray {
    icon: TrayIcon,
    show: MenuItem,
    pause: MenuItem,
    next: MenuItem,
    prev: MenuItem,
    pip: MenuItem,
    quit: MenuItem,
    playing: std::cell::Cell<bool>,
}

impl Tray {
    /// `on` is called on the UI thread's message loop.
    pub fn new(on: impl Fn(TrayCmd) + Send + Sync + 'static) -> Option<Tray> {
        let png = image::load_from_memory(include_bytes!("../assets/tray.png")).ok()?.to_rgba8();
        let (w, h) = png.dimensions();
        let icon = Icon::from_rgba(png.into_raw(), w, h).ok()?;

        let show = MenuItem::new("", true, None);
        let pause = MenuItem::new("", true, None);
        let next = MenuItem::new("", true, None);
        let prev = MenuItem::new("", true, None);
        let pip = MenuItem::new("", true, None);
        let quit = MenuItem::new("", true, None);
        let menu = Menu::new();
        menu.append_items(&[&show, &PredefinedMenuItem::separator(), &pause, &prev, &next, &pip, &PredefinedMenuItem::separator(), &quit])
            .ok()?;

        let ids: Vec<(MenuId, TrayCmd)> = vec![
            (show.id().clone(), TrayCmd::Show),
            (pause.id().clone(), TrayCmd::TogglePause),
            (next.id().clone(), TrayCmd::Next),
            (prev.id().clone(), TrayCmd::Prev),
            (pip.id().clone(), TrayCmd::Pip),
            (quit.id().clone(), TrayCmd::Quit),
        ];
        let on = std::sync::Arc::new(on);
        let on2 = on.clone();
        MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |e: MenuEvent| {
            if let Some((_, cmd)) = ids.iter().find(|(id, _)| *id == e.id) {
                on(*cmd);
            }
        })));
        TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
                on2(TrayCmd::Show);
            }
        }));

        let icon = TrayIconBuilder::new()
            .with_icon(icon)
            .with_tooltip("K-tune")
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .build()
            .ok()?;
        let t = Tray { icon, show, pause, next, prev, pip, quit, playing: std::cell::Cell::new(false) };
        t.retranslate();
        Some(t)
    }

    /// Sets the menu texts in the current language.
    pub fn retranslate(&self) {
        self.show.set_text(tr!("K-tune を表示", "Show K-tune", "إظهار K-tune", "Montri K-tune"));
        self.next.set_text(tr!("次の曲", "Next", "التالي", "Sekva"));
        self.prev.set_text(tr!("前の曲", "Previous", "السابق", "Antaŭa"));
        self.pip.set_text(tr!("ミニプレイヤー", "Mini player", "المشغّل المصغّر", "Miniludilo"));
        self.quit.set_text(tr!("終了", "Quit", "إنهاء", "Eliri"));
        self.set_pause_text();
    }

    fn set_pause_text(&self) {
        self.pause.set_text(if self.playing.get() { tr!("一時停止", "Pause", "إيقاف مؤقت", "Paŭzi") } else { tr!("再生", "Play", "تشغيل", "Ludi") });
    }

    pub fn set_playing(&self, title: Option<&str>, paused: bool) {
        let tip = match title {
            // The tooltip is limited to 128 characters.
            Some(t) => format!("K-tune - {}", t.chars().take(100).collect::<String>()),
            None => "K-tune".to_string(),
        };
        let _ = self.icon.set_tooltip(Some(tip));
        self.playing.set(title.is_some() && !paused);
        self.set_pause_text();
    }
}

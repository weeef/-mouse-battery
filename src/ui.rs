//! The window side:
//!   * the widget: a borderless always-on-top window on the taskbar that also owns the
//!     tray icon. Hover shows the card, click opens a mouse's history, drag moves it.
//!   * the hover card: a click-through popup above the widget with each mouse's details.
//!   * the history window: a 24 h / 7 d / 30 d chart of one mouse's battery.
//! A background thread polls the mice and posts WM_APP_UPDATE.

use crate::config::{Config, Style, ALERT_CHOICES, POLL_CHOICES};
use crate::history::{self, DAY};
use crate::render::{self, Canvas, Chart, Rgb, Theme, WidgetLook};
use crate::state::{Alerts, AppState, Entry, Info};
use crate::update::{self, Release};
use crate::{devices, startup, win, APP_NAME};
use std::cell::RefCell;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, SetDIBitsToDevice, DIB_RGB_COLORS, PAINTSTRUCT};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const WM_APP_TRAY: u32 = WM_APP + 1;
const WM_APP_UPDATE: u32 = WM_APP + 2;
const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_APP_UPDATER: u32 = WM_APP + 3;
const UPDATE_FIRST_CHECK: Duration = Duration::from_secs(20);
const UPDATE_EVERY: Duration = Duration::from_secs(24 * 60 * 60);
const TIMER_ID: usize = 1;
const WIDGET_CLASS: &str = "MouseBatteryWidget";
const CARD_CLASS: &str = "MouseBatteryCard";
const HISTORY_CLASS: &str = "MouseBatteryHistory";

// menu commands
const CMD_REFRESH: usize = 10;
const CMD_QUIT: usize = 11;
const CMD_TOGGLE_WIDGET: usize = 12;
const CMD_TOGGLE_STARTUP: usize = 13;
const CMD_RESET_POSITION: usize = 14;
const CMD_OPEN_FOLDER: usize = 15;
const CMD_LEVEL_BAR: usize = 16;
const CMD_DIM_ASLEEP: usize = 17;
const CMD_HIDE_ASLEEP: usize = 19;
const CMD_NOTIFY_FULL: usize = 18;
const CMD_CHECK_UPDATE: usize = 50;
const CMD_INSTALL_UPDATE: usize = 51;
const CMD_STYLE: usize = 20; // + index into STYLES
const CMD_ALERT: usize = 30; // + index into ALERT_CHOICES
const CMD_POLL: usize = 40; // + index into POLL_CHOICES
const CMD_DEVICE: usize = 100; // + 10 * device index + DEV_*
const DEV_HISTORY: usize = 0;
const DEV_TOGGLE_HIDDEN: usize = 1;

const STYLES: [(Style, &str); 3] =
    [(Style::Icon, "Icon"), (Style::Compact, "Compact (percentage)"), (Style::Ring, "Ring")];
const RANGES: [(&str, u64); 3] = [("24 hours", DAY), ("7 days", 7 * DAY), ("30 days", 30 * DAY)];

type DrawKey = (Vec<Entry>, WidgetLook, Rgb, usize);

/// Shared between the UI and the update threads.
#[derive(Default)]
struct Updater {
    available: Option<Release>,
    busy: bool,
    /// Version already announced, so the daily check does not repeat itself.
    announced: Option<String>,
    notes: Vec<String>,
    quit: bool,
}

fn post_updater(hwnd: isize) {
    unsafe { PostMessageW(hwnd as HWND, WM_APP_UPDATER, 0, 0) };
}

/// Look for a newer release. `manual` also reports "up to date" and errors.
fn check_for_update(updater: &Arc<Mutex<Updater>>, hwnd: isize, manual: bool) {
    {
        let mut u = updater.lock().unwrap();
        if u.busy {
            return;
        }
        u.busy = true;
    }
    let result = update::check();
    let mut u = updater.lock().unwrap();
    u.busy = false;
    match result {
        Ok(Some(r)) => {
            if manual || u.announced.as_deref() != Some(r.version.as_str()) {
                u.notes.push(format!(
                    "Version {} is available. Right-click the widget and choose \"Update to {}\".",
                    r.version, r.version
                ));
                u.announced = Some(r.version.clone());
            }
            u.available = Some(r);
        }
        Ok(None) => {
            u.available = None;
            if manual {
                u.notes.push(format!("You have the latest version ({}).", update::CURRENT));
            }
        }
        Err(e) => {
            dlog!("update check failed: {e}");
            if manual {
                u.notes.push(format!("Could not check for updates: {e}."));
            }
        }
    }
    drop(u);
    post_updater(hwnd);
}

fn install_update(updater: &Arc<Mutex<Updater>>, hwnd: isize) {
    let release = {
        let mut u = updater.lock().unwrap();
        let Some(r) = u.available.clone().filter(|_| !u.busy) else { return };
        u.busy = true;
        u.notes.push(format!("Downloading version {}...", r.version));
        r
    };
    post_updater(hwnd);
    let result = update::install(&release);
    let mut u = updater.lock().unwrap();
    u.busy = false;
    match result {
        Ok(()) => u.quit = true,
        Err(e) => u.notes.push(format!("Update failed: {e}.")),
    }
    drop(u);
    post_updater(hwnd);
}

struct History {
    hwnd: HWND,
    key: &'static str,
    tab: usize,
    canvas: Option<Canvas>,
    tabs: Vec<(i32, i32, i32, i32)>,
}

/// A left-button press on the widget: where the cursor and the window were.
struct Press {
    cursor_x: i32,
    window_x: i32,
    dragging: bool,
}

struct Ui {
    hwnd: HWND,
    card: HWND,
    state: Arc<Mutex<AppState>>,
    refresh: Sender<()>,
    updater: Arc<Mutex<Updater>>,
    poll_secs: Arc<AtomicU64>,
    cfg: Config,
    scale: f32,
    bg: Rgb,
    ticks: u32,
    widget: Option<render::Widget>,
    drawn: Option<DrawKey>,
    press: Option<Press>,
    hovering: bool,
    card_canvas: Option<Canvas>,
    history: Option<History>,
    tray_icon: HICON,
    tray_entry: Option<Option<Entry>>,
    taskbar_created: u32,
}

thread_local! {
    static UI: RefCell<Option<Ui>> = const { RefCell::new(None) };
}

/// Run `f` with the UI state unless it is already borrowed (re-entrant window messages).
fn with_ui<R>(f: impl FnOnce(&mut Ui) -> R) -> Option<R> {
    UI.with(|cell| cell.try_borrow_mut().ok().and_then(|mut ui| ui.as_mut().map(f)))
}

fn alerts_of(cfg: &Config) -> Alerts {
    Alerts { low: cfg.alert_at, full: cfg.notify_full, poll: Duration::from_secs(cfg.poll_secs) }
}

pub fn run(just_updated: bool) {
    let cfg = Config::load();
    let state = Arc::new(Mutex::new(AppState { alerts: alerts_of(&cfg), ..Default::default() }));
    let poll_secs = Arc::new(AtomicU64::new(cfg.poll_secs));
    let updater = Arc::new(Mutex::new(Updater::default()));
    let (tx, rx) = mpsc::channel::<()>();

    let (hwnd, card) = unsafe { (create_widget_window(), create_card_window()) };
    if hwnd.is_null() {
        win::message_box(APP_NAME, "Could not create the widget window.");
        return;
    }

    // background polling thread
    {
        let state = state.clone();
        let poll_secs = poll_secs.clone();
        let target = hwnd as isize;
        std::thread::spawn(move || {
            let mut api = None;
            loop {
                if api.is_none() {
                    api = hidapi::HidApi::new().ok();
                }
                if let Some(api) = api.as_mut() {
                    let readings = devices::read_all(api);
                    state.lock().unwrap().apply(readings);
                }
                unsafe { PostMessageW(target as HWND, WM_APP_UPDATE, 0, 0) };
                match rx.recv_timeout(Duration::from_secs(poll_secs.load(Ordering::Relaxed))) {
                    Ok(()) => while rx.try_recv().is_ok() {},
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
        });
    }

    // update check shortly after start, then once a day
    {
        let updater = updater.clone();
        let target = hwnd as isize;
        std::thread::spawn(move || {
            std::thread::sleep(UPDATE_FIRST_CHECK);
            loop {
                check_for_update(&updater, target, false);
                std::thread::sleep(UPDATE_EVERY);
            }
        });
    }

    let taskbar_created = unsafe { RegisterWindowMessageW(win::wide("TaskbarCreated").as_ptr()) };
    UI.with(|cell| {
        *cell.borrow_mut() = Some(Ui {
            hwnd,
            card,
            state,
            refresh: tx,
            updater,
            poll_secs,
            cfg,
            scale: win::dpi_scale(),
            bg: (32, 32, 32),
            ticks: 0,
            widget: None,
            drawn: None,
            press: None,
            hovering: false,
            card_canvas: None,
            history: None,
            tray_icon: null_mut(),
            tray_entry: None,
            taskbar_created,
        })
    });
    with_ui(|ui| {
        ui.update_tray(NIM_ADD);
        ui.update_widget();
        if just_updated {
            ui.notify(&format!("Updated to version {}.", update::CURRENT));
        }
    });
    unsafe {
        SetTimer(hwnd, TIMER_ID, 1000, None);
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

unsafe fn register(class: &[u16], proc_: WNDPROC, cursor: windows_sys::core::PCWSTR) {
    let wc = WNDCLASSW {
        style: 0,
        lpfnWndProc: proc_,
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: GetModuleHandleW(null()),
        hIcon: null_mut(),
        hCursor: LoadCursorW(null_mut(), cursor),
        hbrBackground: null_mut(),
        lpszMenuName: null(),
        lpszClassName: class.as_ptr(),
    };
    RegisterClassW(&wc);
}

unsafe fn create_widget_window() -> HWND {
    let class = win::wide(WIDGET_CLASS);
    register(&class, Some(widget_proc), IDC_HAND);
    let title = win::wide(APP_NAME);
    CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
        class.as_ptr(),
        title.as_ptr(),
        WS_POPUP,
        0,
        0,
        1,
        1,
        null_mut(),
        null_mut(),
        GetModuleHandleW(null()),
        null(),
    )
}

unsafe fn create_card_window() -> HWND {
    let class = win::wide(CARD_CLASS);
    register(&class, Some(card_proc), IDC_ARROW);
    let hwnd = CreateWindowExW(
        // click-through: layered + transparent
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TRANSPARENT,
        class.as_ptr(),
        null(),
        WS_POPUP,
        0,
        0,
        1,
        1,
        null_mut(),
        null_mut(),
        GetModuleHandleW(null()),
        null(),
    );
    if !hwnd.is_null() {
        SetLayeredWindowAttributes(hwnd, 0, 255, LWA_ALPHA);
        win::style_window(hwnd, !win::apps_light_theme(), true);
    }
    hwnd
}

fn blit(hwnd: HWND, c: Option<&Canvas>) {
    unsafe {
        let mut ps: PAINTSTRUCT = std::mem::zeroed();
        let dc = BeginPaint(hwnd, &mut ps);
        if let Some(c) = c {
            let bmi = win::bitmap_info(c.w, c.h);
            SetDIBitsToDevice(dc, 0, 0, c.w as u32, c.h as u32, 0, 0, 0, c.h as u32, c.px.as_ptr() as _, &bmi, DIB_RGB_COLORS);
        }
        EndPaint(hwnd, &ps);
    }
}

fn client_x(lparam: LPARAM) -> i32 {
    (lparam & 0xFFFF) as i16 as i32
}
fn client_y(lparam: LPARAM) -> i32 {
    ((lparam >> 16) & 0xFFFF) as i16 as i32
}

impl Ui {
    fn theme(&self) -> Theme {
        Theme::new(win::apps_light_theme())
    }

    fn infos(&self) -> Vec<Info> {
        self.state.lock().unwrap().infos()
    }

    fn settings_changed(&mut self) {
        self.cfg.save();
        self.state.lock().unwrap().alerts = alerts_of(&self.cfg);
        self.poll_secs.store(self.cfg.poll_secs, Ordering::Relaxed);
        self.update_widget();
        self.refresh_history();
    }

    // ---------------------------------------------------------------- tray icon

    fn update_tray(&mut self, action: u32) {
        let (tip, entry) = self.state.lock().unwrap().tray();
        let mut nid = self.nid();
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.uCallbackMessage = WM_APP_TRAY;
        win::copy_wide(&mut nid.szTip, &tip);
        let old = self.tray_icon;
        if action == NIM_ADD || self.tray_entry != Some(entry) {
            self.tray_icon = win::make_icon(&render::render_tray_icon(entry.as_ref(), win::tray_icon_size()));
            self.tray_entry = Some(entry);
        }
        nid.hIcon = self.tray_icon;
        unsafe {
            Shell_NotifyIconW(action, &nid);
            if !old.is_null() && old != self.tray_icon {
                DestroyIcon(old);
            }
        }
    }

    fn notify(&self, text: &str) {
        let mut nid = self.nid();
        nid.uFlags = NIF_INFO;
        nid.dwInfoFlags = NIIF_INFO;
        win::copy_wide(&mut nid.szInfo, text);
        win::copy_wide(&mut nid.szInfoTitle, APP_NAME);
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) };
    }

    fn nid(&self) -> NOTIFYICONDATAW {
        let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = self.hwnd;
        nid.uID = 1;
        nid
    }

    fn on_state_update(&mut self) {
        let notes: Vec<String> = std::mem::take(&mut self.state.lock().unwrap().notes);
        for note in notes {
            self.notify(&note);
        }
        self.update_tray(NIM_MODIFY);
        self.update_widget();
        if self.hovering {
            self.show_card();
        }
        self.refresh_history();
    }

    // ---------------------------------------------------------------- widget

    /// Whether a device is drawn on the taskbar: not hidden by hand, and awake unless
    /// sleeping devices are shown.
    fn on_taskbar(&self, e: &Entry) -> bool {
        !self.cfg.is_hidden(e.key) && !(self.cfg.hide_asleep && e.asleep)
    }

    fn look(&self) -> WidgetLook {
        WidgetLook { style: self.cfg.style, bar: self.cfg.level_bar, dim_asleep: self.cfg.dim_asleep }
    }

    fn target_xy(&self, w: i32, h: i32) -> (i32, i32) {
        let tb = win::taskbar_rect();
        let x = match self.cfg.right_offset {
            Some(off) => tb.right - off,
            None => {
                let left = win::tray_left().unwrap_or(tb.right - (260.0 * self.scale) as i32);
                left - w - (4.0 * self.scale) as i32
            }
        };
        let x = x.min(tb.right - w).max(tb.left);
        (x, tb.top + (tb.bottom - tb.top - h) / 2)
    }

    fn size(&self) -> (i32, i32) {
        self.widget.as_ref().map_or((0, 0), |w| (w.canvas.w as i32, w.canvas.h as i32))
    }

    /// Read the taskbar colour just beside the widget so the text blends in.
    fn sample_bg(&mut self) {
        let tb = win::taskbar_rect();
        if tb.bottom - tb.top > 200 {
            return; // vertical taskbar: not supported, keep default
        }
        let w = match self.size().0 {
            0 => (60.0 * self.scale) as i32,
            w => w,
        };
        let (x, _) = self.target_xy(w, 1);
        let px = if x - 3 > tb.left { x - 3 } else { (x + w + 3).min(tb.right - 1) };
        if let Some(c) = win::screen_pixel(px, tb.top + (tb.bottom - tb.top) / 2) {
            self.bg = c;
        }
    }

    fn update_widget(&mut self) {
        unsafe {
            if !self.cfg.visible || win::fullscreen_app_active(self.hwnd) {
                ShowWindow(self.hwnd, SW_HIDE);
                self.hide_card();
                return;
            }
        }
        if self.ticks % 10 == 0 {
            self.sample_bg(); // the taskbar colour changes rarely (theme switch)
        }
        self.ticks = self.ticks.wrapping_add(1);

        let entries: Vec<Entry> =
            self.state.lock().unwrap().entries().into_iter().filter(|e| self.on_taskbar(e)).collect();
        let tb = win::taskbar_rect();
        let height = ((tb.bottom - tb.top).min((40.0 * self.scale).round() as i32)).max(16) as usize;
        let key = (entries, self.look(), self.bg, height);
        if self.drawn.as_ref() != Some(&key) {
            self.widget = Some(render::render_widget(&key.0, key.1, self.bg, self.scale, height));
            self.drawn = Some(key);
            unsafe { InvalidateRect(self.hwnd, null(), 0) };
        }

        let (w, h) = self.size();
        unsafe {
            if self.press.is_none() {
                let (x, y) = self.target_xy(w, h);
                SetWindowPos(self.hwnd, HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
            } else {
                SetWindowPos(self.hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE);
            }
        }
    }

    fn forget_position_cache(&mut self) {
        self.drawn = None; // resample the background at the new spot
        self.ticks = 0;
    }

    /// Which mouse is at client x, if any.
    fn hit(&self, x: i32) -> Option<&'static str> {
        let w = self.widget.as_ref()?;
        w.hits.iter().find(|(_, x0, x1)| x >= *x0 && x < *x1).map(|(k, _, _)| *k).filter(|k| !k.is_empty())
    }

    // ---------------------------------------------------------------- press, drag, click

    fn press_start(&mut self) {
        let (cx, _) = win::cursor_pos();
        if let Some(r) = win::window_rect(self.hwnd) {
            self.press = Some(Press { cursor_x: cx, window_x: r.left, dragging: false });
            unsafe { SetCapture(self.hwnd) };
        }
    }

    fn mouse_move(&mut self) {
        let Some(p) = &mut self.press else {
            if !self.hovering {
                self.hovering = true;
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: self.hwnd,
                    dwHoverTime: 0,
                };
                unsafe { TrackMouseEvent(&mut tme) };
                self.show_card();
            }
            return;
        };
        let cx = win::cursor_pos().0;
        if !p.dragging && (cx - p.cursor_x).abs() < (4.0 * self.scale) as i32 {
            return;
        }
        p.dragging = true;
        let x0 = p.window_x + cx - p.cursor_x;
        self.hide_card();
        let tb = win::taskbar_rect();
        let (w, h) = self.size();
        let x = x0.min(tb.right - w).max(tb.left);
        let y = tb.top + (tb.bottom - tb.top - h) / 2;
        unsafe { SetWindowPos(self.hwnd, null_mut(), x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE) };
    }

    fn press_end(&mut self, client_x: i32) {
        let Some(p) = self.press.take() else { return };
        unsafe { ReleaseCapture() };
        if p.dragging {
            if let Some(r) = win::window_rect(self.hwnd) {
                self.cfg.right_offset = Some(win::taskbar_rect().right - r.left);
                self.cfg.save();
            }
            self.forget_position_cache();
        } else {
            // a click: that mouse's history (or the first one)
            let key = self.hit(client_x).or_else(|| self.infos().first().map(|i| i.key));
            match key {
                Some(k) => self.open_history(k),
                None => {
                    let _ = self.refresh.send(());
                }
            }
        }
    }

    // ---------------------------------------------------------------- hover card

    fn show_card(&mut self) {
        if self.card.is_null() || self.press.as_ref().is_some_and(|p| p.dragging) {
            return;
        }
        let canvas = render::render_card(&self.infos(), &self.theme(), self.scale);
        let (cw, ch) = (canvas.w as i32, canvas.h as i32);
        self.card_canvas = Some(canvas);
        let Some(wr) = win::window_rect(self.hwnd) else { return };
        let tb = win::taskbar_rect();
        let area = win::work_area(wr.left, wr.top);
        let gap = (8.0 * self.scale) as i32;
        let x = (wr.right - cw).min(area.right - cw - gap).max(area.left + gap);
        let at_top = tb.top <= area.top && tb.bottom - tb.top < 200 && tb.top <= 0;
        let y = if at_top { wr.bottom + gap } else { wr.top - ch - gap };
        unsafe {
            SetWindowPos(self.card, HWND_TOPMOST, x, y, cw, ch, SWP_NOACTIVATE | SWP_SHOWWINDOW);
            InvalidateRect(self.card, null(), 0);
        }
    }

    fn hide_card(&mut self) {
        self.hovering = false;
        if !self.card.is_null() {
            unsafe { ShowWindow(self.card, SW_HIDE) };
        }
    }

    // ---------------------------------------------------------------- history window

    fn open_history(&mut self, key: &'static str) {
        self.hide_card();
        if let Some(h) = &mut self.history {
            h.key = key;
            let hwnd = h.hwnd;
            self.refresh_history();
            unsafe {
                ShowWindow(hwnd, SW_SHOWNORMAL);
                SetForegroundWindow(hwnd);
            }
            return;
        }
        let (w, h) = self.history_size();
        let hwnd = unsafe { create_history_window(w, h) };
        if hwnd.is_null() {
            return;
        }
        win::style_window(hwnd, !win::apps_light_theme(), false);
        self.history = Some(History { hwnd, key, tab: 0, canvas: None, tabs: vec![] });
        self.refresh_history();
        unsafe {
            ShowWindow(hwnd, SW_SHOWNORMAL);
            SetForegroundWindow(hwnd);
        }
    }

    fn history_size(&self) -> (i32, i32) {
        ((680.0 * self.scale) as i32, (400.0 * self.scale) as i32)
    }

    fn refresh_history(&mut self) {
        let Some(h) = &self.history else { return };
        let (key, tab, hwnd) = (h.key, h.tab, h.hwnd);
        let info = self.infos().into_iter().find(|i| i.key == key);
        let name = info.as_ref().map_or_else(|| key_name(key), |i| i.name.clone());
        let now = history::now();
        let (_, span) = RANGES[tab];
        let samples = history::load(key, now - span);
        let summary = match &info {
            Some(i) => match i.entry.and_then(|e| e.level) {
                Some(l) => format!("{l}% now  \u{b7}  {}", i.status()),
                None => i.status(),
            },
            None => match samples.last() {
                Some(s) => format!("Not connected. Last seen at {}%.", s.level),
                None => "Not connected.".into(),
            },
        };
        let ticks = ticks(tab, now - span, now, win::utc_offset_secs());
        let tabs: Vec<&str> = RANGES.iter().map(|(l, _)| *l).collect();
        let chart = Chart {
            name: &name,
            summary: &summary,
            samples: &samples,
            from: now - span,
            to: now,
            ticks: &ticks,
            tabs: &tabs,
            tab,
            low_at: self.cfg.alert_at,
        };
        let (w, hgt) = client_size(hwnd).unwrap_or(self.history_size());
        let (canvas, rects) = render::render_history(&chart, &self.theme(), self.scale, w as usize, hgt as usize);
        let title = win::wide(&format!("{name} - Battery history"));
        unsafe {
            SetWindowTextW(hwnd, title.as_ptr());
            InvalidateRect(hwnd, null(), 0);
        }
        if let Some(h) = &mut self.history {
            h.canvas = Some(canvas);
            h.tabs = rects;
        }
    }

    fn history_click(&mut self, x: i32, y: i32) {
        let Some(h) = &mut self.history else { return };
        if let Some(i) = h.tabs.iter().position(|(x0, y0, x1, y1)| x >= *x0 && x < *x1 && y >= *y0 && y < *y1) {
            if i != h.tab {
                h.tab = i;
                self.refresh_history();
            }
        }
    }

    // ---------------------------------------------------------------- updates

    fn on_updater(&mut self) {
        let (notes, quit) = {
            let mut u = self.updater.lock().unwrap();
            (std::mem::take(&mut u.notes), u.quit)
        };
        for note in notes {
            self.notify(&note);
        }
        if quit {
            self.run_command(CMD_QUIT, &[]); // the new version is already starting
        }
    }

    fn spawn_updater(&self, install: bool) {
        let updater = self.updater.clone();
        let target = self.hwnd as isize;
        std::thread::spawn(move || {
            if install {
                install_update(&updater, target);
            } else {
                check_for_update(&updater, target, true);
            }
        });
    }

    /// Label and command of the update menu item (command 0 = greyed out).
    fn update_item(&self) -> (String, usize) {
        let u = self.updater.lock().unwrap();
        match (&u.available, u.busy) {
            (Some(_), true) => ("Downloading update...".to_string(), 0),
            (None, true) => ("Checking for updates...".to_string(), 0),
            (Some(r), false) => (format!("Update to version {}", r.version), CMD_INSTALL_UPDATE),
            (None, false) => ("Check for updates".to_string(), CMD_CHECK_UPDATE),
        }
    }

    // ---------------------------------------------------------------- menu

    fn run_command(&mut self, cmd: usize, keys: &[&'static str]) {
        match cmd {
            CMD_REFRESH => {
                let _ = self.refresh.send(());
            }
            CMD_TOGGLE_WIDGET => {
                self.cfg.visible = !self.cfg.visible;
                self.settings_changed();
            }
            CMD_TOGGLE_STARTUP => startup::toggle(),
            CMD_RESET_POSITION => {
                self.cfg.right_offset = None;
                self.forget_position_cache();
                self.settings_changed();
            }
            CMD_OPEN_FOLDER => win::open_folder(&history::dir()),
            CMD_CHECK_UPDATE => self.spawn_updater(false),
            CMD_INSTALL_UPDATE => self.spawn_updater(true),
            CMD_LEVEL_BAR => {
                self.cfg.level_bar = !self.cfg.level_bar;
                self.settings_changed();
            }
            CMD_HIDE_ASLEEP => {
                self.cfg.hide_asleep = !self.cfg.hide_asleep;
                self.settings_changed();
            }
            CMD_DIM_ASLEEP => {
                self.cfg.dim_asleep = !self.cfg.dim_asleep;
                self.settings_changed();
            }
            CMD_NOTIFY_FULL => {
                self.cfg.notify_full = !self.cfg.notify_full;
                self.settings_changed();
            }
            c if (CMD_STYLE..CMD_STYLE + STYLES.len()).contains(&c) => {
                self.cfg.style = STYLES[c - CMD_STYLE].0;
                self.settings_changed();
            }
            c if (CMD_ALERT..CMD_ALERT + ALERT_CHOICES.len()).contains(&c) => {
                self.cfg.alert_at = ALERT_CHOICES[c - CMD_ALERT];
                self.settings_changed();
            }
            c if (CMD_POLL..CMD_POLL + POLL_CHOICES.len()).contains(&c) => {
                self.cfg.poll_secs = POLL_CHOICES[c - CMD_POLL];
                self.settings_changed();
                let _ = self.refresh.send(());
            }
            c if c >= CMD_DEVICE => {
                let (i, action) = ((c - CMD_DEVICE) / 10, (c - CMD_DEVICE) % 10);
                let Some(&key) = keys.get(i) else { return };
                match action {
                    DEV_HISTORY => self.open_history(key),
                    DEV_TOGGLE_HIDDEN => {
                        self.cfg.toggle_hidden(key);
                        self.settings_changed();
                    }
                    _ => {}
                }
            }
            CMD_QUIT => unsafe {
                Shell_NotifyIconW(NIM_DELETE, &self.nid());
                if let Some(h) = self.history.take() {
                    DestroyWindow(h.hwnd);
                }
                DestroyWindow(self.hwnd);
            },
            _ => {}
        }
    }
}

fn key_name(key: &str) -> String {
    match key {
        "wlmouse" => "WLmouse".into(),
        "attackshark" => "Attack Shark X3".into(),
        "glorious" => "Glorious mouse".into(),
        "pulsar" => "Pulsar".into(),
        k => k.into(),
    }
}

fn client_size(hwnd: HWND) -> Option<(i32, i32)> {
    let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    (unsafe { GetClientRect(hwnd, &mut r) } != 0 && r.right > 0 && r.bottom > 0).then_some((r.right, r.bottom))
}

unsafe fn create_history_window(w: i32, h: i32) -> HWND {
    let class = win::wide(HISTORY_CLASS);
    register(&class, Some(history_proc), IDC_ARROW);
    let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
    let mut r = RECT { left: 0, top: 0, right: w, bottom: h };
    AdjustWindowRectEx(&mut r, style, 0, 0);
    let (ww, wh) = (r.right - r.left, r.bottom - r.top);
    let (cx, cy) = win::cursor_pos();
    let area = win::work_area(cx, cy);
    let x = area.left + (area.right - area.left - ww) / 2;
    let y = area.top + (area.bottom - area.top - wh) / 2;
    let title = win::wide("Battery history");
    CreateWindowExW(0, class.as_ptr(), title.as_ptr(), style, x, y, ww, wh, null_mut(), null_mut(), GetModuleHandleW(null()), null())
}

// ------------------------------------------------------------------ x-axis ticks

/// (year, month 1-12, day 1-31) of a day count since 1970-01-01.
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + (m <= 2) as i64, m, d)
}

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

/// Label positions for the history chart, on local-time boundaries.
fn ticks(tab: usize, from: u64, to: u64, offset: i64) -> Vec<(u64, String)> {
    let step: i64 = match tab {
        0 => 6 * 3600,
        1 => DAY as i64,
        _ => 5 * DAY as i64,
    };
    let local_from = from as i64 + offset;
    let mut t = local_from.div_euclid(step) * step + step;
    let mut out = vec![];
    while t - offset <= to as i64 {
        let days = t.div_euclid(DAY as i64);
        let label = match tab {
            0 => format!("{:02}:00", t.rem_euclid(DAY as i64) / 3600),
            1 => WEEKDAYS[(days + 4).rem_euclid(7) as usize].to_string(),
            _ => {
                let (_, m, d) = civil(days);
                format!("{} {}", MONTHS[m as usize - 1], d)
            }
        };
        out.push(((t - offset) as u64, label));
        t += step;
    }
    out
}

// ------------------------------------------------------------------ menu

fn check(on: bool) -> u32 {
    if on {
        MF_CHECKED
    } else {
        MF_UNCHECKED
    }
}

/// Shows the menu without holding the UI borrow (the menu runs its own message loop).
fn show_menu(hwnd: HWND) {
    let Some((infos, cfg, update_item)) = with_ui(|ui| {
        ui.hide_card();
        (ui.infos(), ui.cfg.clone(), ui.update_item())
    }) else {
        return;
    };
    let keys: Vec<&'static str> = infos.iter().map(|i| i.key).collect();
    let cmd = unsafe {
        let menu = CreatePopupMenu();
        let add = |m: HMENU, id: usize, text: &str, flags: u32| {
            AppendMenuW(m, MF_STRING | flags, id, win::wide(text).as_ptr());
        };
        let sub = |m: HMENU, child: HMENU, text: &str| {
            AppendMenuW(m, MF_POPUP, child as usize, win::wide(text).as_ptr());
        };

        if infos.is_empty() {
            add(menu, 0, "No supported mouse found", MF_GRAYED);
        }
        for (i, info) in infos.iter().enumerate() {
            let label = match info.entry.and_then(|e| e.level) {
                Some(l) => format!("{}\t{}%", info.name, l),
                None => format!("{}\t--", info.name),
            };
            let dm = CreatePopupMenu();
            add(dm, 0, &info.status(), MF_GRAYED);
            AppendMenuW(dm, MF_SEPARATOR, 0, null());
            add(dm, CMD_DEVICE + i * 10 + DEV_HISTORY, "Battery history...", 0);
            add(dm, CMD_DEVICE + i * 10 + DEV_TOGGLE_HIDDEN, "Show on taskbar", check(!cfg.is_hidden(info.key)));
            sub(menu, dm, &label);
        }
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        add(menu, CMD_REFRESH, "Refresh now", 0);

        let settings = CreatePopupMenu();
        let look = CreatePopupMenu();
        for (i, (style, name)) in STYLES.iter().enumerate() {
            add(look, CMD_STYLE + i, name, check(cfg.style == *style) | MFT_RADIOCHECK);
        }
        AppendMenuW(look, MF_SEPARATOR, 0, null());
        add(look, CMD_LEVEL_BAR, "Show level bar", check(cfg.level_bar) | if cfg.style == Style::Ring { MF_GRAYED } else { 0 });
        add(look, CMD_HIDE_ASLEEP, "Hide sleeping devices", check(cfg.hide_asleep));
        add(look, CMD_DIM_ASLEEP, "Dim sleeping devices", check(cfg.dim_asleep) | if cfg.hide_asleep { MF_GRAYED } else { 0 });
        sub(settings, look, "Battery style");

        let alert = CreatePopupMenu();
        for (i, at) in ALERT_CHOICES.iter().enumerate() {
            let text = if *at == 0 { "Off".to_string() } else { format!("At {at}%") };
            add(alert, CMD_ALERT + i, &text, check(cfg.alert_at == *at) | MFT_RADIOCHECK);
        }
        sub(settings, alert, "Low-battery alert");
        add(settings, CMD_NOTIFY_FULL, "Notify when fully charged", check(cfg.notify_full));
        AppendMenuW(settings, MF_SEPARATOR, 0, null());

        let poll = CreatePopupMenu();
        for (i, secs) in POLL_CHOICES.iter().enumerate() {
            let text = if *secs < 60 { format!("{secs} seconds") } else if *secs == 60 { "1 minute".into() } else { format!("{} minutes", secs / 60) };
            add(poll, CMD_POLL + i, &text, check(cfg.poll_secs == *secs) | MFT_RADIOCHECK);
        }
        sub(settings, poll, "Refresh every");
        AppendMenuW(settings, MF_SEPARATOR, 0, null());
        add(settings, CMD_TOGGLE_WIDGET, "Show on taskbar", check(cfg.visible));
        add(settings, CMD_TOGGLE_STARTUP, "Start with Windows", check(startup::enabled()));
        add(settings, CMD_RESET_POSITION, "Reset widget position", 0);
        add(settings, CMD_OPEN_FOLDER, "Open history folder", 0);
        sub(menu, settings, "Settings");

        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        add(menu, 0, &format!("Version {}", update::CURRENT), MF_GRAYED);
        let (label, id) = &update_item;
        add(menu, *id, label, if *id == 0 { MF_GRAYED } else { 0 });
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        add(menu, CMD_QUIT, "Exit", 0);

        let (x, y) = win::cursor_pos();
        SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN, x, y, 0, hwnd, null::<RECT>());
        PostMessageW(hwnd, WM_NULL, 0, 0);
        DestroyMenu(menu); // also destroys the submenus
        cmd as usize
    };
    if cmd != 0 {
        with_ui(|ui| ui.run_command(cmd, &keys));
    }
}

// ------------------------------------------------------------------ window procedures

unsafe extern "system" fn widget_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            if with_ui(|ui| blit(hwnd, ui.widget.as_ref().map(|w| &w.canvas))).is_some() {
                return 0;
            }
        }
        WM_TIMER if wparam == TIMER_ID => {
            with_ui(|ui| ui.update_widget());
            return 0;
        }
        WM_APP_UPDATE => {
            with_ui(|ui| ui.on_state_update());
            return 0;
        }
        WM_APP_UPDATER => {
            with_ui(|ui| ui.on_updater());
            return 0;
        }
        WM_APP_TRAY => {
            match lparam as u32 {
                WM_RBUTTONUP | WM_CONTEXTMENU => show_menu(hwnd),
                WM_LBUTTONUP => {
                    with_ui(|ui| {
                        let first = ui.infos().first().map(|i| i.key);
                        match first {
                            Some(k) => ui.open_history(k),
                            None => {
                                let _ = ui.refresh.send(());
                            }
                        }
                    });
                }
                _ => {}
            }
            return 0;
        }
        WM_LBUTTONDOWN => {
            with_ui(|ui| ui.press_start());
            return 0;
        }
        WM_MOUSEMOVE => {
            with_ui(|ui| ui.mouse_move());
            return 0;
        }
        WM_MOUSELEAVE => {
            with_ui(|ui| ui.hide_card());
            return 0;
        }
        WM_LBUTTONUP => {
            with_ui(|ui| ui.press_end(client_x(lparam)));
            return 0;
        }
        WM_CAPTURECHANGED => {
            with_ui(|ui| {
                if ui.press.as_ref().is_some_and(|p| p.dragging) {
                    ui.press_end(0);
                } else {
                    ui.press = None;
                }
            });
            return 0;
        }
        WM_RBUTTONUP => {
            show_menu(hwnd);
            return 0;
        }
        WM_MOUSEACTIVATE => return MA_NOACTIVATE as LRESULT,
        WM_DESTROY => {
            PostQuitMessage(0);
            return 0;
        }
        _ => {
            // Explorer restarted: put the tray icon back
            if with_ui(|ui| msg == ui.taskbar_created).unwrap_or(false) {
                with_ui(|ui| ui.update_tray(NIM_ADD));
                return 0;
            }
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn card_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_PAINT && with_ui(|ui| blit(hwnd, ui.card_canvas.as_ref())).is_some() {
        return 0;
    }
    if msg == WM_MOUSEACTIVATE {
        return MA_NOACTIVATE as LRESULT;
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn history_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            if with_ui(|ui| blit(hwnd, ui.history.as_ref().and_then(|h| h.canvas.as_ref()))).is_some() {
                return 0;
            }
        }
        WM_ERASEBKGND => return 1,
        WM_LBUTTONDOWN => {
            with_ui(|ui| ui.history_click(client_x(lparam), client_y(lparam)));
            return 0;
        }
        WM_KEYDOWN if wparam == 0x1B => {
            // Esc closes
            PostMessageW(hwnd, WM_CLOSE, 0, 0);
            return 0;
        }
        WM_CLOSE => {
            with_ui(|ui| {
                if ui.history.as_ref().is_some_and(|h| h.hwnd == hwnd) {
                    ui.history = None;
                }
            });
            DestroyWindow(hwnd);
            return 0;
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calendar() {
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(civil(20_812), (2026, 12, 25));
    }

    #[test]
    fn tick_labels() {
        // 2026-12-25 00:00 UTC, no offset
        let t0 = 20_812 * DAY;
        let day = ticks(0, t0, t0 + DAY, 0);
        let labels: Vec<&str> = day.iter().map(|(_, l)| l.as_str()).collect();
        assert_eq!(labels, ["06:00", "12:00", "18:00", "00:00"]);
        let week = ticks(1, t0, t0 + 2 * DAY, 0);
        assert_eq!(week[0].1, "Sat"); // Dec 26 2026
    }
}

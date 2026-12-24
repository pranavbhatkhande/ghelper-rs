use crate::cli::sudo_binary_path;
use crate::dbus_client::{DbusClient, PlatformProfile, fan_preset_points};
use crate::display::{query_edp_monitor, set_refresh_hz_quiet};
use crate::status::{self, StatusReport};
use crate::sysfs::SysRoot;
use anyhow::{Context, Result};
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::symbols::Marker;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Axis, Block, Borders, Chart, Dataset, GraphType, Paragraph, Wrap};
use ratatui::{Frame, Terminal};
use std::io::{self, Stdout};
use std::process::Command;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

const GPU_MODES: [&str; 4] = ["Optimized", "Eco", "Standard", "Ultimate"];
const PROFILES: [&str; 3] = ["Quiet", "Balanced", "Performance"];
const DEFAULT_REFRESH_RATES: [u32; 2] = [60, 120];
const BAT_LIMITS: [u8; 3] = [60, 80, 100];
const KBD_LEVELS: [&str; 4] = ["off", "low", "med", "high"];
const AURA_EFFECTS: [&str; 5] = ["static", "breathe", "rainbow", "pulse", "comet"];
const SLASH_MODES: [&str; 5] = ["Off", "Static", "Bounce", "Flow", "Spectrum"];
const FAN_PRESETS: [&str; 4] = ["auto", "silent", "balanced", "performance"];

const PANEL_COUNT: usize = 6;

#[derive(Debug)]
struct ActionResult {
    ok: bool,
    message: String,
    refresh_external: bool,
}

#[derive(Debug, Clone)]
enum Action {
    GpuMode {
        mode: &'static str,
        force: bool,
    },
    KillGpuApps,
    Profile(&'static str),
    Boost(bool),
    Armoury {
        attr: &'static str,
        value: i32,
        label: &'static str,
    },
    RefreshHz(u32),
    BatteryLimit(u8),
    BatteryOneshot,
    KbdLevel(&'static str),
    AuraEffect(&'static str),
    SlashMode(&'static str),
    FanPreset(&'static str),
    AutoToggle {
        feature: &'static str,
        on: bool,
    },
}

#[derive(Debug, Clone, Copy)]
struct BoundedInt {
    value: i32,
    min: i32,
    max: i32,
    step: i32,
}

impl BoundedInt {
    fn adjust(&mut self, dir: i32) {
        self.value = (self.value + dir * self.step).clamp(self.min, self.max);
    }
}

struct App {
    sys: SysRoot,
    persistent: bool,
    report: StatusReport,
    cached_display: Option<String>,
    cached_slash: Option<String>,
    active_panel: usize,

    // Panel 0: GPU Mode
    gpu_idx: usize,

    // Panel 1: Performance & CPU
    cpu_row: usize,
    profile_idx: usize,
    boost_on: bool,
    ppt_spl: BoundedInt,
    ppt_sppt: BoundedInt,
    ppt_fppt: BoundedInt,
    nv_temp: BoundedInt,

    // Panel 2: Display & Battery
    disp_row: usize,
    refresh_rates: Vec<u32>,
    refresh_idx: usize,
    overdrive_on: bool,
    bat_idx: usize,

    // Panel 3: Lighting & Extras
    light_row: usize,
    kbd_idx: usize,
    aura_idx: usize,
    slash_idx: usize,
    boot_sound_on: bool,

    // Panel 4: Fan Curve Presets
    fan_idx: usize,

    // Panel 5: Auto-AC Rules
    auto_row: usize,
    auto_refresh: bool,
    auto_overdrive: bool,
    auto_boost: bool,

    // Async action feedback
    busy: bool,
    status_msg: String,
    status_is_err: bool,
    tx: Sender<ActionResult>,
    rx: Receiver<ActionResult>,
    last_refresh: Instant,
}

impl App {
    fn new(persistent: bool) -> Self {
        let sys = SysRoot::from_env();
        let report = status::collect(&sys);
        let (tx, rx) = mpsc::channel();

        let detected_rates = query_edp_monitor()
            .ok()
            .map(|m| m.available_rates)
            .filter(|r| !r.is_empty())
            .unwrap_or_else(|| DEFAULT_REFRESH_RATES.to_vec());
        let default_refresh_idx = detected_rates.len().saturating_sub(1);

        let mut app = Self {
            sys,
            persistent,
            cached_display: report.display.clone(),
            cached_slash: report.slash.clone(),
            report,
            active_panel: 0,
            gpu_idx: 0,
            cpu_row: 0,
            profile_idx: 0,
            boost_on: true,
            ppt_spl: BoundedInt {
                value: 35,
                min: 15,
                max: 80,
                step: 5,
            },
            ppt_sppt: BoundedInt {
                value: 35,
                min: 25,
                max: 80,
                step: 5,
            },
            ppt_fppt: BoundedInt {
                value: 65,
                min: 35,
                max: 80,
                step: 5,
            },
            nv_temp: BoundedInt {
                value: 87,
                min: 75,
                max: 87,
                step: 1,
            },
            disp_row: 0,
            refresh_rates: detected_rates,
            refresh_idx: default_refresh_idx,
            overdrive_on: true,
            bat_idx: 2,
            light_row: 0,
            kbd_idx: 2,
            aura_idx: 0,
            slash_idx: 2,
            boot_sound_on: true,
            fan_idx: 0,
            auto_row: 0,
            auto_refresh: false,
            auto_overdrive: false,
            auto_boost: false,
            busy: false,
            status_msg: "Ready — Tab: panel · ↑/↓: item · ←/→: option · Enter: apply".into(),
            status_is_err: false,
            tx,
            rx,
            last_refresh: Instant::now(),
        };
        app.sync_controls_from_report(true);
        app
    }

    fn sync_controls_from_report(&mut self, full: bool) {
        self.gpu_idx = match self.report.gpu_policy.as_str() {
            "optimized" => 0,
            "eco" => 1,
            "standard" => 2,
            "ultimate" => 3,
            _ => 0,
        };
        if let Some(p) = self.report.profile_asusd.as_deref() {
            self.profile_idx = match p {
                "Quiet" => 0,
                "Balanced" => 1,
                "Performance" => 2,
                _ => self.profile_idx,
            };
        }
        if let Some(b) = self.report.boost {
            self.boost_on = b;
        }
        sync_armoury_bound(&self.sys, "ppt_pl1_spl", &mut self.ppt_spl);
        sync_armoury_bound(&self.sys, "ppt_pl2_sppt", &mut self.ppt_sppt);
        sync_armoury_bound(&self.sys, "ppt_pl3_fppt", &mut self.ppt_fppt);
        sync_armoury_bound(&self.sys, "nv_temp_target", &mut self.nv_temp);

        if let Some(od) = self.report.panel_overdrive {
            self.overdrive_on = od;
        }
        if let Some(lim) = self.report.charge_limit_pct {
            self.bat_idx = if lim <= 65 {
                0
            } else if lim <= 90 {
                1
            } else {
                2
            };
        }
        if let Some(kbd) = self.report.keyboard.as_deref() {
            self.kbd_idx = match kbd.to_ascii_lowercase().as_str() {
                "off" => 0,
                "low" => 1,
                "med" => 2,
                "high" | "on" => 3,
                _ => self.kbd_idx,
            };
        }
        if let Some(bs) = self.report.boot_sound {
            self.boot_sound_on = bs;
        }
        self.auto_refresh =
            self.report.auto_refresh_battery.is_some() || self.report.auto_refresh_ac.is_some();
        self.auto_overdrive =
            self.report.auto_overdrive_battery.is_some() || self.report.auto_overdrive_ac.is_some();
        self.auto_boost =
            self.report.auto_boost_battery.is_some() || self.report.auto_boost_ac.is_some();

        if full {
            if let Some(ref d) = self.report.display {
                self.cached_display = Some(d.clone());
                if let Some(hz) = parse_hz_from_display(d) {
                    if !self.refresh_rates.contains(&hz) {
                        self.refresh_rates.push(hz);
                        self.refresh_rates.sort_unstable();
                    }
                    if let Some(pos) = self.refresh_rates.iter().position(|&r| r == hz) {
                        self.refresh_idx = pos;
                    }
                }
            }
            if let Some(ref s) = self.report.slash {
                self.cached_slash = Some(s.clone());
                if s.starts_with("disabled") {
                    self.slash_idx = 0;
                } else if let Some(idx) = SLASH_MODES
                    .iter()
                    .position(|m| s.to_ascii_lowercase().contains(&m.to_ascii_lowercase()))
                {
                    self.slash_idx = idx;
                }
            }
        }
    }

    fn refresh_fast(&mut self) {
        let mut r = status::collect_fast(&self.sys);
        r.display = self.cached_display.clone();
        r.slash = self.cached_slash.clone();
        self.report = r;
        self.last_refresh = Instant::now();
    }

    fn refresh_full(&mut self) {
        let r = status::collect(&self.sys);
        self.cached_display = r.display.clone();
        self.cached_slash = r.slash.clone();
        self.report = r;
        self.sync_controls_from_report(true);
        self.last_refresh = Instant::now();
    }

    fn poll_worker(&mut self) {
        while let Ok(res) = self.rx.try_recv() {
            self.busy = false;
            self.status_msg = res.message;
            self.status_is_err = !res.ok;
            if res.refresh_external {
                self.refresh_full();
            } else {
                self.refresh_fast();
                self.sync_controls_from_report(false);
            }
        }
    }

    fn dispatch(&mut self, action: Action, working_label: &str) {
        if self.busy {
            self.status_msg = "Another action is already in progress...".into();
            self.status_is_err = false;
            return;
        }
        self.busy = true;
        self.status_msg = format!("Working: {working_label}...");
        self.status_is_err = false;
        let tx = self.tx.clone();
        thread::spawn(move || {
            let res = execute_action(action);
            let _ = tx.send(res);
        });
    }

    fn move_item(&mut self, dir: i32) {
        match self.active_panel {
            1 => self.cpu_row = wrap_idx(self.cpu_row, dir, 6),
            2 => self.disp_row = wrap_idx(self.disp_row, dir, 3),
            3 => self.light_row = wrap_idx(self.light_row, dir, 4),
            5 => self.auto_row = wrap_idx(self.auto_row, dir, 3),
            _ => {}
        }
    }

    fn move_option(&mut self, dir: i32) {
        match self.active_panel {
            0 => self.gpu_idx = wrap_idx(self.gpu_idx, dir, GPU_MODES.len()),
            1 => match self.cpu_row {
                0 => self.profile_idx = wrap_idx(self.profile_idx, dir, PROFILES.len()),
                1 => self.boost_on = !self.boost_on,
                2 => self.ppt_spl.adjust(dir),
                3 => self.ppt_sppt.adjust(dir),
                4 => self.ppt_fppt.adjust(dir),
                5 => self.nv_temp.adjust(dir),
                _ => {}
            },
            2 => match self.disp_row {
                0 => {
                    self.refresh_idx = wrap_idx(self.refresh_idx, dir, self.refresh_rates.len());
                }
                1 => self.overdrive_on = !self.overdrive_on,
                2 => self.bat_idx = wrap_idx(self.bat_idx, dir, BAT_LIMITS.len()),
                _ => {}
            },
            3 => match self.light_row {
                0 => self.kbd_idx = wrap_idx(self.kbd_idx, dir, KBD_LEVELS.len()),
                1 => self.aura_idx = wrap_idx(self.aura_idx, dir, AURA_EFFECTS.len()),
                2 => self.slash_idx = wrap_idx(self.slash_idx, dir, SLASH_MODES.len()),
                3 => self.boot_sound_on = !self.boot_sound_on,
                _ => {}
            },
            4 => self.fan_idx = wrap_idx(self.fan_idx, dir, FAN_PRESETS.len()),
            5 => match self.auto_row {
                0 => self.auto_refresh = !self.auto_refresh,
                1 => self.auto_overdrive = !self.auto_overdrive,
                2 => self.auto_boost = !self.auto_boost,
                _ => {}
            },
            _ => {}
        }
    }

    fn apply_selected(&mut self) {
        match self.active_panel {
            0 => {
                let mode = match self.gpu_idx {
                    0 => "optimized",
                    1 => "eco",
                    2 => "standard",
                    _ => "ultimate",
                };
                self.dispatch(
                    Action::GpuMode { mode, force: false },
                    &format!("switching GPU mode to {mode}"),
                );
            }
            1 => match self.cpu_row {
                0 => {
                    let p = match self.profile_idx {
                        0 => "quiet",
                        1 => "balanced",
                        _ => "performance",
                    };
                    self.dispatch(Action::Profile(p), &format!("setting profile to {p}"));
                }
                1 => {
                    let on = self.boost_on;
                    self.dispatch(
                        Action::Boost(on),
                        if on {
                            "enabling CPU boost"
                        } else {
                            "disabling CPU boost"
                        },
                    );
                }
                2 => {
                    let v = self.ppt_spl.value;
                    self.dispatch(
                        Action::Armoury {
                            attr: "ppt_pl1_spl",
                            value: v,
                            label: "PPT SPL",
                        },
                        &format!("setting PPT SPL to {v}W"),
                    );
                }
                3 => {
                    let v = self.ppt_sppt.value;
                    self.dispatch(
                        Action::Armoury {
                            attr: "ppt_pl2_sppt",
                            value: v,
                            label: "PPT SPPT",
                        },
                        &format!("setting PPT SPPT to {v}W"),
                    );
                }
                4 => {
                    let v = self.ppt_fppt.value;
                    self.dispatch(
                        Action::Armoury {
                            attr: "ppt_pl3_fppt",
                            value: v,
                            label: "PPT FPPT",
                        },
                        &format!("setting PPT FPPT to {v}W"),
                    );
                }
                5 => {
                    let v = self.nv_temp.value;
                    self.dispatch(
                        Action::Armoury {
                            attr: "nv_temp_target",
                            value: v,
                            label: "NV Temp Target",
                        },
                        &format!("setting NV Temp Target to {v}°C"),
                    );
                }
                _ => {}
            },
            2 => match self.disp_row {
                0 => {
                    let hz = self
                        .refresh_rates
                        .get(self.refresh_idx)
                        .copied()
                        .unwrap_or(60);
                    self.dispatch(Action::RefreshHz(hz), &format!("setting display to {hz}Hz"));
                }
                1 => {
                    let on = self.overdrive_on;
                    self.dispatch(
                        Action::Armoury {
                            attr: "panel_overdrive",
                            value: i32::from(on),
                            label: "Panel Overdrive",
                        },
                        if on {
                            "enabling overdrive"
                        } else {
                            "disabling overdrive"
                        },
                    );
                }
                2 => {
                    let pct = BAT_LIMITS[self.bat_idx];
                    self.dispatch(
                        Action::BatteryLimit(pct),
                        &format!("setting battery charge limit to {pct}%"),
                    );
                }
                _ => {}
            },
            3 => match self.light_row {
                0 => {
                    let lvl = KBD_LEVELS[self.kbd_idx];
                    self.dispatch(
                        Action::KbdLevel(lvl),
                        &format!("setting keyboard brightness to {lvl}"),
                    );
                }
                1 => {
                    let eff = AURA_EFFECTS[self.aura_idx];
                    self.dispatch(
                        Action::AuraEffect(eff),
                        &format!("setting keyboard Aura effect to {eff}"),
                    );
                }
                2 => {
                    let mode = SLASH_MODES[self.slash_idx];
                    self.dispatch(
                        Action::SlashMode(mode),
                        &format!("setting Slash LED to {mode}"),
                    );
                }
                3 => {
                    let on = self.boot_sound_on;
                    self.dispatch(
                        Action::Armoury {
                            attr: "boot_sound",
                            value: i32::from(on),
                            label: "Boot Sound",
                        },
                        if on {
                            "enabling boot sound"
                        } else {
                            "disabling boot sound"
                        },
                    );
                }
                _ => {}
            },
            4 => {
                let preset = FAN_PRESETS[self.fan_idx];
                self.dispatch(
                    Action::FanPreset(preset),
                    &format!("applying fan preset {preset}"),
                );
            }
            5 => {
                let (feature, on) = match self.auto_row {
                    0 => ("refresh", self.auto_refresh),
                    1 => ("overdrive", self.auto_overdrive),
                    _ => ("boost", self.auto_boost),
                };
                self.dispatch(
                    Action::AutoToggle { feature, on },
                    &format!(
                        "updating auto {feature} = {}",
                        if on { "on" } else { "off" }
                    ),
                );
            }
            _ => {}
        }
    }

    fn handle_key(&mut self, key: KeyEvent) -> bool {
        if key.kind != KeyEventKind::Press {
            return false;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            return true;
        }
        match key.code {
            KeyCode::Char('Q') => return true,
            KeyCode::Char('q') | KeyCode::Esc => {
                if self.persistent {
                    hide_hypr_scratchpad();
                    return false;
                }
                return true;
            }
            KeyCode::Tab => self.active_panel = (self.active_panel + 1) % PANEL_COUNT,
            KeyCode::BackTab => {
                self.active_panel = (self.active_panel + PANEL_COUNT - 1) % PANEL_COUNT
            }
            KeyCode::Char('1') => self.active_panel = 0,
            KeyCode::Char('2') => self.active_panel = 1,
            KeyCode::Char('3') => self.active_panel = 2,
            KeyCode::Char('4') => self.active_panel = 3,
            KeyCode::Char('5') => self.active_panel = 4,
            KeyCode::Char('6') => self.active_panel = 5,
            KeyCode::Down | KeyCode::Char('j') => self.move_item(1),
            KeyCode::Up | KeyCode::Char('k') => self.move_item(-1),
            KeyCode::Right | KeyCode::Char('l') => self.move_option(1),
            KeyCode::Left | KeyCode::Char('h') => self.move_option(-1),
            KeyCode::Enter | KeyCode::Char(' ') => self.apply_selected(),
            KeyCode::Char('r') => {
                self.refresh_full();
                self.status_msg = "Refreshed all hardware telemetry.".into();
                self.status_is_err = false;
            }
            KeyCode::Char('f') => {
                self.gpu_idx = 1;
                self.dispatch(
                    Action::GpuMode {
                        mode: "eco",
                        force: true,
                    },
                    "forcing Eco mode (stopping dGPU apps)",
                );
            }
            KeyCode::Char('x') => {
                self.dispatch(Action::KillGpuApps, "stopping non-compositor dGPU apps");
            }
            KeyCode::Char('o') => {
                self.dispatch(Action::BatteryOneshot, "requesting one-shot 100% charge");
            }
            _ => {}
        }
        false
    }
}

struct TermGuard;

impl Drop for TermGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(io::stdout(), LeaveAlternateScreen);
    }
}

pub fn run(persistent: bool) -> Result<()> {
    enable_raw_mode().context("failed to enable terminal raw mode")?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen).context("failed to enter alternate screen")?;
    let _guard = TermGuard;

    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend).context("failed to initialize ratatui terminal")?;
    let mut app = App::new(persistent);

    run_loop(&mut terminal, &mut app)
}

fn run_loop(terminal: &mut Terminal<CrosstermBackend<Stdout>>, app: &mut App) -> Result<()> {
    loop {
        app.poll_worker();
        if app.last_refresh.elapsed() >= Duration::from_secs(2) {
            app.refresh_fast();
        }

        terminal.draw(|f| draw(f, app))?;

        if event::poll(Duration::from_millis(150))?
            && let Event::Key(key) = event::read()?
            && app.handle_key(key)
        {
            break;
        }
    }
    Ok(())
}

fn draw(f: &mut Frame, app: &App) {
    let area = f.area();
    let root = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(4), // Header + live snapshot
            Constraint::Length(5), // Row 1: GPU + Auto-AC
            Constraint::Length(8), // Row 2: CPU/Profile + Display/Battery
            Constraint::Length(6), // Row 3: Lighting & Extras
            Constraint::Min(9),    // Row 4: Fan curves + live chart
            Constraint::Length(2), // Status + Key hints
        ])
        .split(area);

    draw_header(f, app, root[0]);

    let row1 = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(58), Constraint::Percentage(42)])
        .split(root[1]);
    draw_gpu_panel(f, app, row1[0]);
    draw_auto_panel(f, app, row1[1]);

    let row2 = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(55), Constraint::Percentage(45)])
        .split(root[2]);
    draw_cpu_panel(f, app, row2[0]);
    draw_display_battery_panel(f, app, row2[1]);

    draw_lighting_panel(f, app, root[3]);
    draw_fans_panel(f, app, root[4]);
    draw_footer(f, app, root[5]);
}

fn draw_header(f: &mut Frame, app: &App, area: Rect) {
    let r = &app.report;
    let gpu_badge_color =
        if r.gpu_hardware.starts_with("Eco") || r.gpu_hardware.contains("sleeping") {
            Color::Green
        } else if r.gpu_hardware.starts_with("Ultimate") {
            Color::Cyan
        } else {
            Color::Yellow
        };

    let bat_pct = r
        .battery_pct
        .map(|v| format!("{v}%"))
        .unwrap_or_else(|| "?".into());
    let bat_w = r
        .battery_watts
        .map(|w| format!("{w:.1}W"))
        .unwrap_or_else(|| "?".into());
    let cpu_t = r
        .cpu_temp_c
        .map(|t| format!("{t:.0}°C"))
        .unwrap_or_else(|| "?".into());
    let igpu_t = r
        .igpu_temp_c
        .map(|t| format!("{t:.0}°C"))
        .unwrap_or_else(|| "?".into());
    let apu_w = r
        .apu_power_w
        .map(|w| format!("{w:.1}W"))
        .unwrap_or_else(|| "?".into());
    let cpu_rpm = r
        .cpu_fan_rpm
        .map(|v| v.to_string())
        .unwrap_or_else(|| "?".into());
    let gpu_rpm = r
        .gpu_fan_rpm
        .map(|v| v.to_string())
        .unwrap_or_else(|| "?".into());

    let line1 = Line::from(vec![
        Span::styled(
            " G-Helper ",
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw("  Power: "),
        Span::styled(
            &r.power_source,
            Style::default().add_modifier(Modifier::BOLD),
        ),
        Span::raw(format!(
            "  |  Bat: {bat_pct} ({}, {bat_w})",
            r.battery_status.as_deref().unwrap_or("?")
        )),
        Span::raw("  |  GPU: "),
        Span::styled(
            &r.gpu_hardware,
            Style::default()
                .fg(gpu_badge_color)
                .add_modifier(Modifier::BOLD),
        ),
    ]);

    let mut line2_spans = vec![Span::raw(format!(
        " CPU: {cpu_t} (APU PPT {apu_w})  |  iGPU: {igpu_t}  |  Fans: CPU {cpu_rpm} RPM / GPU {gpu_rpm} RPM"
    ))];
    if !r.dgpu_apps.is_empty() {
        line2_spans.push(Span::raw("  |  dGPU Apps: "));
        line2_spans.push(Span::styled(
            r.dgpu_apps.join(", "),
            Style::default().fg(Color::Yellow),
        ));
    }

    let block = Block::default()
        .title(format!(" {} ", r.model_name))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::DarkGray));

    let p = Paragraph::new(vec![line1, Line::from(line2_spans)])
        .block(block)
        .wrap(Wrap { trim: false });
    f.render_widget(p, area);
}

fn draw_gpu_panel(f: &mut Frame, app: &App, area: Rect) {
    let active = app.active_panel == 0;
    let modes_line = render_pills(&GPU_MODES, app.gpu_idx, active, true);
    let hint = Line::from(vec![
        Span::styled(" Policy: ", Style::default().fg(Color::DarkGray)),
        Span::styled(
            &app.report.gpu_policy,
            Style::default().add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            "   (f: Force Eco · x: Stop dGPU apps)",
            Style::default().fg(Color::DarkGray),
        ),
    ]);
    let p = Paragraph::new(vec![modes_line, Line::raw(""), hint])
        .block(panel_block("[1] GPU Mode", active));
    f.render_widget(p, area);
}

fn draw_auto_panel(f: &mut Frame, app: &App, area: Rect) {
    let active = app.active_panel == 5;
    let rows = [
        ("Auto Refresh (60/120Hz)", app.auto_refresh),
        ("Auto Panel Overdrive   ", app.auto_overdrive),
        ("Auto CPU Boost         ", app.auto_boost),
    ];
    let lines: Vec<Line> = rows
        .iter()
        .enumerate()
        .map(|(i, (label, on))| {
            let sel = active && app.auto_row == i;
            render_bool_row(label, *on, sel)
        })
        .collect();
    let p = Paragraph::new(lines).block(panel_block("[6] Auto-AC Rules", active));
    f.render_widget(p, area);
}

fn draw_cpu_panel(f: &mut Frame, app: &App, area: Rect) {
    let active = app.active_panel == 1;
    let lines = vec![
        render_labeled_pills(
            "Profile    ",
            &PROFILES,
            app.profile_idx,
            active && app.cpu_row == 0,
        ),
        render_bool_row("CPU Boost  ", app.boost_on, active && app.cpu_row == 1),
        render_slider_row("PPT SPL    ", app.ppt_spl, "W", active && app.cpu_row == 2),
        render_slider_row("PPT SPPT   ", app.ppt_sppt, "W", active && app.cpu_row == 3),
        render_slider_row("PPT FPPT   ", app.ppt_fppt, "W", active && app.cpu_row == 4),
        render_slider_row("NV Temp    ", app.nv_temp, "°C", active && app.cpu_row == 5),
    ];
    let p = Paragraph::new(lines).block(panel_block("[2] Performance & CPU", active));
    f.render_widget(p, area);
}

fn draw_display_battery_panel(f: &mut Frame, app: &App, area: Rect) {
    let active = app.active_panel == 2;
    let hz_owned: Vec<String> = app
        .refresh_rates
        .iter()
        .map(|hz| format!("{hz}Hz"))
        .collect();
    let hz_labels: Vec<&str> = hz_owned.iter().map(String::as_str).collect();
    let bat_labels = ["60%", "80%", "100%"];
    let disp_now = app
        .report
        .display
        .as_deref()
        .unwrap_or("eDP (press r to refresh)");
    let lines = vec![
        render_labeled_pills(
            "Refresh    ",
            &hz_labels,
            app.refresh_idx,
            active && app.disp_row == 0,
        ),
        render_bool_row("Overdrive  ", app.overdrive_on, active && app.disp_row == 1),
        render_labeled_pills(
            "Bat Limit  ",
            &bat_labels,
            app.bat_idx,
            active && app.disp_row == 2,
        ),
        Line::raw(""),
        Line::from(Span::styled(
            format!(" Current: {disp_now}"),
            Style::default().fg(Color::DarkGray),
        )),
        Line::from(Span::styled(
            " Press 'o' for one-shot 100% charge",
            Style::default().fg(Color::DarkGray),
        )),
    ];
    let p = Paragraph::new(lines).block(panel_block("[3] Display & Battery", active));
    f.render_widget(p, area);
}

fn draw_lighting_panel(f: &mut Frame, app: &App, area: Rect) {
    let active = app.active_panel == 3;
    let kbd_labels = ["Off", "Low", "Med", "High"];
    let aura_labels = ["Static", "Breathe", "Rainbow", "Pulse", "Comet"];
    let lines = vec![
        render_labeled_pills(
            "Keyboard   ",
            &kbd_labels,
            app.kbd_idx,
            active && app.light_row == 0,
        ),
        render_labeled_pills(
            "Aura Effect",
            &aura_labels,
            app.aura_idx,
            active && app.light_row == 1,
        ),
        render_labeled_pills(
            "Slash LED  ",
            &SLASH_MODES,
            app.slash_idx,
            active && app.light_row == 2,
        ),
        render_bool_row(
            "Boot Sound ",
            app.boot_sound_on,
            active && app.light_row == 3,
        ),
    ];
    let p = Paragraph::new(lines).block(panel_block("[4] Lighting & Extras", active));
    f.render_widget(p, area);
}

fn draw_fans_panel(f: &mut Frame, app: &App, area: Rect) {
    let active = app.active_panel == 4;
    let block = panel_block("[5] Fan Curve Presets", active);
    let inner = block.inner(area);
    f.render_widget(block, area);

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Min(5)])
        .split(inner);

    let preset_labels = ["Auto (Firmware)", "Silent", "Balanced", "Performance"];
    f.render_widget(
        Paragraph::new(render_pills(&preset_labels, app.fan_idx, active, true)),
        chunks[0],
    );

    let preset_name = FAN_PRESETS[app.fan_idx];
    let chart_points: Vec<(f64, f64)> = if preset_name == "auto" {
        // Representative firmware quiet/balanced envelope for visual reference
        vec![
            (45.0, 5.0),
            (60.0, 15.0),
            (70.0, 28.0),
            (78.0, 48.0),
            (88.0, 72.0),
        ]
    } else {
        fan_preset_points(preset_name)
            .unwrap_or_default()
            .into_iter()
            .map(|(t, pwm)| (f64::from(t), (f64::from(pwm) / 255.0) * 100.0))
            .collect()
    };

    let color = if active { Color::Cyan } else { Color::Gray };
    let datasets = vec![
        Dataset::default()
            .name(preset_labels[app.fan_idx])
            .marker(Marker::Braille)
            .graph_type(GraphType::Line)
            .style(Style::default().fg(color))
            .data(&chart_points),
    ];

    let chart = Chart::new(datasets)
        .x_axis(
            Axis::default()
                .title("Temp (°C)")
                .bounds([40.0, 95.0])
                .labels(vec![
                    Span::raw("40°"),
                    Span::raw("60°"),
                    Span::raw("80°"),
                    Span::raw("95°"),
                ]),
        )
        .y_axis(
            Axis::default()
                .title("Fan %")
                .bounds([0.0, 100.0])
                .labels(vec![Span::raw("0%"), Span::raw("50%"), Span::raw("100%")]),
        );

    f.render_widget(chart, chunks[1]);
}

fn draw_footer(f: &mut Frame, app: &App, area: Rect) {
    let status_style = if app.status_is_err {
        Style::default().fg(Color::Red).add_modifier(Modifier::BOLD)
    } else if app.busy {
        Style::default()
            .fg(Color::Yellow)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::Green)
    };
    let quit_hint = if app.persistent {
        "q/Esc: hide · Q: exit"
    } else {
        "q/Esc: quit"
    };
    let lines = vec![
        Line::from(Span::styled(format!(" {}", app.status_msg), status_style)),
        Line::from(Span::styled(
            format!(
                " Tab/1-6: panel · ↑/↓: item · ←/→: value · Enter: apply · r: refresh · {quit_hint}"
            ),
            Style::default().fg(Color::DarkGray),
        )),
    ];
    f.render_widget(Paragraph::new(lines), area);
}

fn panel_block(title: &str, active: bool) -> Block<'_> {
    let border_style = if active {
        Style::default().fg(Color::Cyan)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let title_style = if active {
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::Gray)
    };
    Block::default()
        .title(Span::styled(format!(" {title} "), title_style))
        .borders(Borders::ALL)
        .border_style(border_style)
}

fn render_pills<'a>(items: &[&'a str], idx: usize, focused: bool, leading_space: bool) -> Line<'a> {
    let mut spans = Vec::new();
    if leading_space {
        spans.push(Span::raw(" "));
    }
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            spans.push(Span::raw(" "));
        }
        if i == idx {
            let style = if focused {
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Cyan)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD)
            };
            spans.push(Span::styled(format!("▸{item} "), style));
        } else {
            spans.push(Span::styled(
                format!(" {item} "),
                Style::default().fg(Color::Gray),
            ));
        }
    }
    Line::from(spans)
}

fn render_labeled_pills<'a>(
    label: &'a str,
    items: &[&'a str],
    idx: usize,
    focused: bool,
) -> Line<'a> {
    let prefix = if focused { "▸" } else { " " };
    let label_style = if focused {
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::Gray)
    };
    let mut spans = vec![Span::styled(format!("{prefix}{label}: "), label_style)];
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            spans.push(Span::raw(" "));
        }
        if i == idx {
            let style = if focused {
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Cyan)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD)
            };
            spans.push(Span::styled(format!(" {item} "), style));
        } else {
            spans.push(Span::styled(*item, Style::default().fg(Color::DarkGray)));
        }
    }
    Line::from(spans)
}

fn render_bool_row<'a>(label: &'a str, on: bool, focused: bool) -> Line<'a> {
    let items = ["OFF", "ON"];
    render_labeled_pills(label, &items, usize::from(on), focused)
}

fn render_slider_row<'a>(label: &'a str, b: BoundedInt, unit: &'a str, focused: bool) -> Line<'a> {
    let prefix = if focused { "▸" } else { " " };
    let label_style = if focused {
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::Gray)
    };
    let val_style = if focused {
        Style::default()
            .fg(Color::Black)
            .bg(Color::Cyan)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default()
            .fg(Color::White)
            .add_modifier(Modifier::BOLD)
    };
    Line::from(vec![
        Span::styled(format!("{prefix}{label}: "), label_style),
        Span::styled(format!(" ◀ {}{unit} ▶ ", b.value), val_style),
        Span::styled(
            format!("  ({}..{}{unit})", b.min, b.max),
            Style::default().fg(Color::DarkGray),
        ),
    ])
}

fn sync_armoury_bound(sys: &SysRoot, attr: &str, target: &mut BoundedInt) {
    if let Ok(a) = sys.read_armoury(attr) {
        target.value = a.current;
        if let Some(min) = a.min {
            target.min = min;
        }
        if let Some(max) = a.max {
            target.max = max;
        }
    }
}

fn wrap_idx(cur: usize, dir: i32, len: usize) -> usize {
    if len == 0 {
        return 0;
    }
    ((cur as isize + dir as isize).rem_euclid(len as isize)) as usize
}

fn hide_hypr_scratchpad() {
    // Omarchy Hyprland 0.57+ uses Lua expressions for `hyprctl dispatch`;
    // fall back to classic Hyprlang syntax on non-Lua Hyprland builds.
    let ok = Command::new("/usr/bin/hyprctl")
        .args(["dispatch", r#"hl.dsp.workspace.toggle_special("ghelper")"#])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !ok {
        let _ = Command::new("/usr/bin/hyprctl")
            .args(["dispatch", "togglespecialworkspace", "ghelper"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
}

fn parse_hz_from_display(display: &str) -> Option<u32> {
    let (_, after_at) = display.split_once('@')?;
    let digits: String = after_at
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse().ok()
}

fn run_root_captured(args: &[&str]) -> ActionResult {
    let output = if unsafe { libc::geteuid() } == 0 {
        Command::new(sudo_binary_path())
            .arg("root")
            .args(args)
            .output()
    } else {
        Command::new("/usr/bin/sudo")
            .arg(sudo_binary_path())
            .arg("root")
            .args(args)
            .output()
    };
    match output {
        Ok(out) => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            let msg = if out.status.success() {
                stdout
                    .lines()
                    .last()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("Done.")
                    .trim()
                    .to_string()
            } else {
                stderr
                    .lines()
                    .next()
                    .or_else(|| stdout.lines().last())
                    .unwrap_or("Command failed.")
                    .trim()
                    .to_string()
            };
            ActionResult {
                ok: out.status.success(),
                message: msg,
                refresh_external: false,
            }
        }
        Err(e) => ActionResult {
            ok: false,
            message: format!("Failed to invoke root helper: {e}"),
            refresh_external: false,
        },
    }
}

fn run_asusctl_captured(args: &[&str], ok_msg: &str, refresh_external: bool) -> ActionResult {
    match Command::new("/usr/bin/asusctl").args(args).output() {
        Ok(out) if out.status.success() => ActionResult {
            ok: true,
            message: ok_msg.to_string(),
            refresh_external,
        },
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr);
            ActionResult {
                ok: false,
                message: stderr
                    .lines()
                    .next()
                    .unwrap_or("asusctl failed")
                    .trim()
                    .to_string(),
                refresh_external: false,
            }
        }
        Err(e) => ActionResult {
            ok: false,
            message: format!("asusctl error: {e}"),
            refresh_external: false,
        },
    }
}

fn execute_action(action: Action) -> ActionResult {
    match action {
        Action::GpuMode { mode, force } => {
            if force {
                run_root_captured(&[mode, "--force"])
            } else {
                run_root_captured(&[mode])
            }
        }
        Action::KillGpuApps => run_root_captured(&["kill-gpu"]),
        Action::Profile(p) => match PlatformProfile::parse_cli(p)
            .and_then(|prof| DbusClient::system()?.set_profile(prof))
        {
            Ok(()) => ActionResult {
                ok: true,
                message: format!("Profile set to {p}."),
                refresh_external: false,
            },
            Err(e) => ActionResult {
                ok: false,
                message: format!("Profile error: {e}"),
                refresh_external: false,
            },
        },
        Action::Boost(on) => run_root_captured(&["boost", if on { "on" } else { "off" }]),
        Action::Armoury { attr, value, label } => {
            match DbusClient::system().and_then(|d| d.set_armoury(attr, value)) {
                Ok(()) => ActionResult {
                    ok: true,
                    message: format!("{label} set to {value}."),
                    refresh_external: false,
                },
                Err(e) => ActionResult {
                    ok: false,
                    message: format!("{label} error: {e}"),
                    refresh_external: false,
                },
            }
        }
        Action::RefreshHz(hz) => match set_refresh_hz_quiet(hz) {
            Ok(_) => {
                let disp = query_edp_monitor()
                    .ok()
                    .map(|m| m.short_mode())
                    .unwrap_or_else(|| format!("{hz}Hz"));
                ActionResult {
                    ok: true,
                    message: format!("Display set to {disp}."),
                    refresh_external: true,
                }
            }
            Err(e) => ActionResult {
                ok: false,
                message: format!("Refresh error: {e}"),
                refresh_external: false,
            },
        },
        Action::BatteryLimit(pct) => {
            match DbusClient::system().and_then(|d| d.set_charge_limit(pct)) {
                Ok(()) => ActionResult {
                    ok: true,
                    message: format!("Battery charge limit set to {pct}%."),
                    refresh_external: false,
                },
                Err(e) => ActionResult {
                    ok: false,
                    message: format!("Battery limit error: {e}"),
                    refresh_external: false,
                },
            }
        }
        Action::BatteryOneshot => {
            match DbusClient::system().and_then(|d| d.oneshot_full_charge()) {
                Ok(()) => ActionResult {
                    ok: true,
                    message: "One-shot 100% charge requested.".into(),
                    refresh_external: false,
                },
                Err(e) => ActionResult {
                    ok: false,
                    message: format!("One-shot error: {e}"),
                    refresh_external: false,
                },
            }
        }
        Action::KbdLevel(lvl) => run_asusctl_captured(
            &["leds", "set", lvl],
            &format!("Keyboard brightness set to {lvl}."),
            false,
        ),
        Action::AuraEffect(eff) => {
            let mapped = if eff == "rainbow" {
                "rainbow-cycle"
            } else {
                eff
            };
            run_asusctl_captured(
                &["aura", "effect", mapped],
                &format!("Keyboard Aura effect set to {eff}."),
                false,
            )
        }
        Action::SlashMode(mode) => {
            if mode.eq_ignore_ascii_case("off") {
                run_asusctl_captured(&["slash", "set", "--disable"], "Slash LED disabled.", true)
            } else {
                run_asusctl_captured(
                    &["slash", "set", "--enable", "--mode", mode],
                    &format!("Slash LED mode set to {mode}."),
                    true,
                )
            }
        }
        Action::FanPreset(preset) => {
            match DbusClient::system().and_then(|d| d.set_fan_preset(preset)) {
                Ok(()) => ActionResult {
                    ok: true,
                    message: format!("Fan preset applied: {preset}."),
                    refresh_external: false,
                },
                Err(e) => ActionResult {
                    ok: false,
                    message: format!("Fan preset error: {e}"),
                    refresh_external: false,
                },
            }
        }
        Action::AutoToggle { feature, on } => {
            let key = format!("auto.{feature}");
            run_root_captured(&["set-config", &key, if on { "on" } else { "off" }])
        }
    }
}

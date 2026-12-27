mod colors;
mod equalizer;
mod lyric_layout;

use crate::{
    dacp::Command,
    settings::{AudioMode, Dialog, Field, Input, Mode, Palette, RestartChoice},
    spectrum::{BAND_COUNT, Spectrum},
    state::{LyricLines, Player, PresenceStatus, Visualizer, format_time},
};
use colors::Colors;
use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use image::{DynamicImage, RgbaImage, imageops::FilterType};
use lyric_layout::LyricLayout;
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Position, Rect},
    style::{Color, Modifier, Style},
    symbols::Marker,
    text::{Line, Span},
    widgets::{
        Block, BorderType, Clear, Gauge, Paragraph, Wrap,
        canvas::{Canvas, Line as CanvasLine},
    },
};
use std::{borrow::Cow, f64::consts::TAU, time::Instant};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

const LYRIC_SYNC_STEP_MS: i64 = 250;

pub struct Renderer {
    native_graphics: bool,
    artwork_revision: u64,
    cover: Option<RgbaImage>,
    lyrics_revision: u64,
    lyrics: Option<LyricLayout>,
    first_eq_band: usize,
}

impl Renderer {
    pub fn new(native_graphics: bool) -> Self {
        Self {
            native_graphics,
            artwork_revision: 0,
            cover: None,
            lyrics_revision: 0,
            lyrics: None,
            first_eq_band: 0,
        }
    }

    fn cover_pixels(&mut self, image: &DynamicImage, area: Rect) -> &RgbaImage {
        let size = (u32::from(area.width), u32::from(area.height) * 2);
        if self
            .cover
            .as_ref()
            .is_some_and(|pixels| pixels.dimensions() != size)
        {
            self.cover = None;
        }
        self.cover.get_or_insert_with(|| {
            #[cfg(test)]
            COVER_RESIZES.with(|count| count.set(count.get() + 1));
            image
                .resize_exact(size.0, size.1, FilterType::Triangle)
                .to_rgba8()
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Transport(Command),
    Discord,
    CycleVisualizer,
    OpenSettings,
    OpenEqualizer,
    RetryReceiver,
    Settings(Input),
    Scroll(i8),
    AdjustLyricSync(i64),
    Quit,
}

const BUTTON_ACTIONS: [Action; 4] = [
    Action::Transport(Command::Previous),
    Action::Transport(Command::PlayPause),
    Action::Transport(Command::Next),
    Action::Discord,
];

pub fn key_action(code: KeyCode) -> Option<Action> {
    match code {
        KeyCode::Char('p') => Some(BUTTON_ACTIONS[0]),
        KeyCode::Char(' ') => Some(BUTTON_ACTIONS[1]),
        KeyCode::Char('n') => Some(BUTTON_ACTIONS[2]),
        KeyCode::Char('d') => Some(Action::Discord),
        KeyCode::Char('v') => Some(Action::CycleVisualizer),
        KeyCode::Char('s') => Some(Action::OpenSettings),
        KeyCode::Char('e') => Some(Action::OpenEqualizer),
        KeyCode::Up => Some(Action::Scroll(-1)),
        KeyCode::Down => Some(Action::Scroll(1)),
        KeyCode::Char('[') => Some(Action::AdjustLyricSync(-LYRIC_SYNC_STEP_MS)),
        KeyCode::Char(']') => Some(Action::AdjustLyricSync(LYRIC_SYNC_STEP_MS)),
        KeyCode::Char('q') => Some(Action::Quit),
        _ => None,
    }
}

#[derive(Default)]
pub struct Screen {
    pub buttons: [Rect; 4],
    pub cover: Option<Rect>,
    pub scroll_top: usize,
    pub scroll_max: usize,
    transport: bool,
    settings: Rect,
    retry: Rect,
    modal: Option<SettingsScreen>,
}

struct SettingsScreen {
    area: Rect,
    targets: Vec<(Rect, Input)>,
}

impl Screen {
    pub fn mouse(&self, event: MouseEvent, dragged_column: &mut Option<u16>) -> Option<Action> {
        use MouseEventKind::{Down, Drag, ScrollDown, ScrollUp, Up};
        let is_fader =
            |action: &Action| matches!(action, Action::Settings(Input::Band(_, Some(_))));
        match event.kind {
            Down(MouseButton::Left) => {
                let action = self.click(event.column, event.row);
                *dragged_column = action
                    .as_ref()
                    .is_some_and(is_fader)
                    .then_some(event.column);
                action
            }
            Drag(MouseButton::Left) => self.click((*dragged_column)?, event.row).filter(is_fader),
            Up(MouseButton::Left) => {
                *dragged_column = None;
                None
            }
            ScrollUp | ScrollDown => {
                let Action::Settings(Input::Band(index, _)) =
                    self.click(event.column, event.row)?
                else {
                    return None;
                };
                let step = if event.kind == ScrollUp { 1 } else { -1 };
                Some(Action::Settings(Input::Wheel(index, step)))
            }
            _ => None,
        }
    }

    pub fn click(&self, x: u16, y: u16) -> Option<Action> {
        let position = Position::new(x, y);
        if let Some(modal) = &self.modal {
            if !modal.area.contains(position) {
                return None;
            }
            return modal.targets.iter().find_map(|&(area, input)| {
                area.contains(position).then_some(Action::Settings(input))
            });
        }
        if self.settings.contains(position) {
            return Some(Action::OpenSettings);
        }
        if self.retry.contains(position) {
            return Some(Action::RetryReceiver);
        }
        let index = self
            .buttons
            .iter()
            .position(|area| area.contains(position))?;
        (self.transport || index == 3).then_some(BUTTON_ACTIONS[index])
    }

    pub fn key(&self, key: KeyEvent) -> Option<Action> {
        if key.kind == KeyEventKind::Release {
            return None;
        }
        if key.kind == KeyEventKind::Press
            && key.modifiers == KeyModifiers::CONTROL
            && key.code == KeyCode::Char('c')
        {
            return Some(Action::Quit);
        }
        if self.modal.is_some() {
            return Dialog::key(key)
                .filter(|input| {
                    key.kind == KeyEventKind::Press
                        || matches!(
                            input,
                            Input::Character(_)
                                | Input::Backspace
                                | Input::Move(_)
                                | Input::Adjust(_)
                        )
                })
                .map(Action::Settings);
        }
        if key.modifiers != KeyModifiers::NONE
            || (key.kind == KeyEventKind::Repeat
                && !matches!(key.code, KeyCode::Up | KeyCode::Down))
        {
            return None;
        }
        if key.code == KeyCode::Char('r') && !self.retry.is_empty() {
            return Some(Action::RetryReceiver);
        }
        key_action(key.code)
            .filter(|action| self.transport || !matches!(action, Action::Transport(_)))
    }
}

pub fn draw(
    frame: &mut Frame,
    player: &Player,
    name: &str,
    renderer: &mut Renderer,
    now: Instant,
    dialog: Option<&Dialog>,
    palette: Palette,
) -> Screen {
    if renderer.artwork_revision != player.artwork_revision || player.artwork.is_none() {
        renderer.artwork_revision = player.artwork_revision;
        renderer.cover = None;
    }
    if renderer.lyrics_revision != player.lyrics_revision || player.lyrics.is_none() {
        renderer.lyrics_revision = player.lyrics_revision;
        renderer.lyrics = None;
    }
    let colors = dialog
        .map_or(palette, |dialog| dialog.draft.palette)
        .colors();
    let area = frame.area();
    let mut screen = Screen {
        transport: player.transport,
        ..Screen::default()
    };
    if area.is_empty() {
        return screen;
    }
    let (dialog_width, dialog_height) =
        if dialog.is_some_and(|d| matches!(d.mode, Mode::Equalizer { .. })) {
            (88, 22)
        } else {
            (60, 16)
        };
    if let Some(dialog) = dialog
        && (area.width < dialog_width + 2 || area.height < dialog_height + 2)
    {
        screen.modal = Some(draw_settings(
            colors,
            frame,
            dialog,
            area,
            player.receiver_error.is_some(),
            &mut renderer.first_eq_band,
        ));
        return screen;
    }

    frame.render_widget(
        Block::new().style(Style::new().bg(colors.background).fg(colors.text)),
        area,
    );
    let margin = u16::from(area.width >= 40);
    let area = Rect::new(
        area.x + margin,
        area.y,
        area.width - 2 * margin,
        area.height,
    );
    let hint_height = u16::from(area.height >= 12);
    let [header, body, progress, footer, hints] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(hint_height),
    ])
    .areas(area);

    screen.settings = header_line(colors, frame, player, name, header);
    draw_progress(colors, frame, player, progress);
    let discord = draw_discord(colors, frame, player, footer);
    screen.buttons[3] = discord;
    let controls_width = footer
        .right()
        .saturating_sub(discord.right())
        .saturating_sub(1);
    let transport_hint = Rect::new(
        footer.right() - controls_width,
        footer.y,
        controls_width,
        footer.height,
    );
    draw_transport_hint(colors, frame, player, transport_hint);
    let help = if hints.width >= 76 {
        "v View  e EQ  ↑↓ Scroll  [ Lyrics later  ] Lyrics earlier  d Discord  q Quit"
    } else if hints.width >= 70 {
        "v View  e EQ  ↑↓ Scroll  [ Lyrics later  ] Lyrics earlier  q Quit"
    } else if hints.width >= 54 {
        "v View  e EQ  [ Lyrics later  ] Lyrics earlier  q Quit"
    } else if hints.width >= 48 {
        "v View  [ Lyrics later  ] Lyrics earlier  q Quit"
    } else if hints.width >= 32 {
        "[ Lyrics later  ] Lyrics earlier"
    } else {
        "[ ] Lyrics timing  q Quit"
    };
    frame.render_widget(
        Paragraph::new(help).style(Style::new().fg(colors.muted)),
        hints,
    );

    let wide = body.width >= 66 && body.height >= 10;
    let (track, lyrics) = if wide {
        let [track, _, lyrics] = Layout::horizontal([
            Constraint::Percentage(45),
            Constraint::Length(1),
            Constraint::Fill(1),
        ])
        .areas(body);
        (track, lyrics)
    } else {
        let track_height = if player.visualizer.is_some() && body.height >= 10 {
            (body.height / 2).clamp(7, 11)
        } else {
            6
        };
        let [track, lyrics] =
            Layout::vertical([Constraint::Length(track_height), Constraint::Min(0)]).areas(body);
        (track, lyrics)
    };

    if let Some(error) = &player.receiver_error {
        screen.retry = draw_receiver_error(colors, frame, track, error);
    } else {
        let (cover, buttons) = draw_track(colors, frame, player, name, track, wide, renderer);
        screen.cover = cover;
        screen.buttons[..3].copy_from_slice(&buttons);
    }
    (screen.scroll_top, screen.scroll_max) =
        draw_lyrics(colors, frame, player, lyrics, now, &mut renderer.lyrics);
    if let Some(dialog) = dialog {
        let area = frame.area();
        let area = Rect::new(
            area.x + (area.width - dialog_width) / 2,
            area.y + (area.height - dialog_height) / 2,
            dialog_width,
            dialog_height,
        );
        screen.modal = Some(draw_settings(
            colors,
            frame,
            dialog,
            area,
            player.receiver_error.is_some(),
            &mut renderer.first_eq_band,
        ));
        screen.cover = None;
    }
    screen
}

fn header_line(
    colors: &Colors,
    frame: &mut Frame,
    player: &Player,
    name: &str,
    area: Rect,
) -> Rect {
    let (status, color) = if player.receiver_error.is_some() {
        ("Receiver unavailable", colors.warning)
    } else if player.restarting {
        ("Restarting AirPlay…", colors.warning)
    } else if player.switch_pending && player.ready {
        ("Switch queued", colors.accent)
    } else if player.connected || player.sender_connected {
        ("Connected", colors.accent)
    } else if player.ready {
        ("Ready", colors.muted)
    } else {
        ("Starting UxPlay", colors.warning)
    };
    let settings_label = if area.width >= 16 {
        " Settings "
    } else {
        " s "
    };
    let [label, status_area, _, settings] = Layout::horizontal([
        Constraint::Fill(1),
        Constraint::Length(
            (status.width() as u16).min(area.width.saturating_sub(settings_label.len() as u16 + 1)),
        ),
        Constraint::Length(1),
        Constraint::Length(settings_label.len() as u16),
    ])
    .areas(area);
    frame.render_widget(
        Paragraph::new(if label.width >= 42 {
            Line::from(vec![
                Span::styled("AirPlay", Style::new().fg(colors.accent).bold()),
                Span::styled(format!("  /  {name}"), Style::new().fg(colors.text)),
            ])
        } else {
            Line::styled(name, Style::new().fg(colors.text).bold())
        }),
        label,
    );
    frame.render_widget(
        Paragraph::new(status)
            .style(Style::new().fg(color))
            .right_aligned(),
        status_area,
    );
    frame.render_widget(
        Paragraph::new(settings_label).style(Style::new().fg(colors.text).bg(colors.border)),
        settings,
    );
    settings
}

fn card(colors: &Colors, title: impl Into<Line<'static>>) -> Block<'static> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(colors.border))
        .title(title.into().style(Style::new().fg(colors.muted)))
        .style(Style::new().bg(colors.surface).fg(colors.text))
}

fn draw_settings(
    colors: &Colors,
    frame: &mut Frame,
    dialog: &Dialog,
    area: Rect,
    unavailable: bool,
    first_eq_band: &mut usize,
) -> SettingsScreen {
    let mut screen = SettingsScreen {
        area,
        targets: Vec::new(),
    };
    frame.render_widget(Clear, area);
    let content = if area.width >= 12 && area.height >= 9 {
        let shell = if matches!(dialog.mode, Mode::Equalizer { .. }) {
            let title = if area.width >= 40 {
                " Equalizer · 16 bands "
            } else {
                " Equalizer "
            };
            let (status, color) = if dialog.live_equalizer {
                (
                    if area.width >= 40 {
                        " Live preview "
                    } else {
                        " Live "
                    },
                    colors.accent,
                )
            } else {
                (" On restart ", colors.muted)
            };
            card(colors, title).title(Line::styled(status, Style::new().fg(color)).right_aligned())
        } else {
            card(colors, " Settings ")
        };
        let content = shell.inner(area);
        frame.render_widget(shell, area);
        content
    } else {
        frame.render_widget(
            Block::new().style(Style::new().bg(colors.surface).fg(colors.text)),
            area,
        );
        area
    };
    if content.is_empty() {
        return screen;
    }
    let inset = u16::from(content.width >= 30);
    let content = Rect::new(
        content.x + inset,
        content.y,
        content.width - 2 * inset,
        content.height,
    );
    let help = u16::from(content.height >= 9);
    match dialog.mode {
        Mode::Equalizer { .. } => {
            equalizer::draw(colors, frame, dialog, content, first_eq_band, &mut screen);
        }
        Mode::Edit => {
            let text_height = if content.height >= 12 { 2 } else { 1 };
            let [
                name,
                lyrics,
                view,
                palette,
                timing,
                eq,
                discord,
                notice,
                save,
                hints,
            ] = Layout::vertical([
                Constraint::Length(text_height),
                Constraint::Length(1),
                Constraint::Length(1),
                Constraint::Length(1),
                Constraint::Length(1),
                Constraint::Length(1),
                Constraint::Length(text_height),
                Constraint::Fill(1),
                Constraint::Length(1),
                Constraint::Length(help),
            ])
            .areas(content);
            draw_settings_text_field(
                colors,
                frame,
                dialog,
                name,
                Field::Name,
                if dialog.locked(Field::Name) {
                    "Speaker name (--name)"
                } else {
                    "Speaker name"
                },
                dialog.name(),
            );
            draw_settings_text_field(
                colors,
                frame,
                dialog,
                discord,
                Field::DiscordAppId,
                if dialog.locked(Field::DiscordAppId) {
                    "Discord ID (--discord-app-id)"
                } else if text_height == 1 {
                    "Discord ID"
                } else {
                    "Discord Application ID"
                },
                dialog.discord_app_id().unwrap_or_default(),
            );
            let lyrics_value = if dialog.online_lyrics() { "On" } else { "Off" };
            let lyrics_label = if dialog.locked(Field::Lyrics) {
                format!("Online lyrics  {lyrics_value}  (--no-online-lyrics)")
            } else {
                format!("Online lyrics  {lyrics_value} ›")
            };
            let timing_label = if timing.width >= 35 {
                "Playback timing"
            } else {
                "Timing"
            };
            for (field, label, row) in [
                (Field::Lyrics, lyrics_label, lyrics),
                (
                    Field::View,
                    format!("Default view   {} ›", dialog.draft.view.label()),
                    view,
                ),
                (
                    Field::Palette,
                    format!("Color palette  {} ›", dialog.draft.palette.label()),
                    palette,
                ),
                (
                    Field::AudioMode,
                    format!("{timing_label}  {} ›", dialog.draft.audio_mode.label()),
                    timing,
                ),
                (
                    Field::Equalizer,
                    format!("Equalizer      {} ›", dialog.draft.equalizer.preset.label()),
                    eq,
                ),
            ] {
                frame.render_widget(
                    Paragraph::new(label).style(option_style(
                        colors,
                        dialog.focus == field,
                        dialog.locked(field),
                    )),
                    row,
                );
            }
            draw_notice(colors, frame, dialog, unavailable, notice);
            let save = dialog_button(
                colors,
                frame,
                save,
                if unavailable {
                    " Save & retry "
                } else {
                    " Save "
                },
                dialog.focus == Field::Save,
            );
            frame.render_widget(
                Paragraph::new("Tab/Shift+Tab · Enter · Esc").style(Style::new().fg(colors.muted)),
                hints,
            );
            screen.targets.extend(
                [
                    (name, Field::Name),
                    (lyrics, Field::Lyrics),
                    (view, Field::View),
                    (palette, Field::Palette),
                    (timing, Field::AudioMode),
                    (eq, Field::Equalizer),
                    (discord, Field::DiscordAppId),
                    (save, Field::Save),
                ]
                .into_iter()
                .filter_map(|(area, field)| {
                    (!dialog.locked(field)).then_some((area, Input::Activate(field)))
                }),
            );
        }
        Mode::Confirm {
            audio_changed,
            choice,
        } => {
            let options = RestartChoice::options(audio_changed);
            let [message, buttons, hints] = Layout::vertical([
                Constraint::Fill(1),
                Constraint::Length(options.len() as u16),
                Constraint::Length(help),
            ])
            .areas(content);
            let name = dialog.name().trim();
            let prompt = if audio_changed {
                let mode = dialog.draft.audio_mode.label();
                let eq = dialog.draft.equalizer.preset.label();
                format!(
                    "Switch to {mode} · {eq} EQ?\nSwitching now will stop playback. Reconnect to “{name}” in Apple Music."
                )
            } else {
                format!("Rename to {name}?\nThe connected sender will be disconnected.")
            };
            frame.render_widget(Paragraph::new(prompt).wrap(Wrap { trim: true }), message);
            for (&option, row) in options.iter().zip(
                Layout::vertical(options.iter().map(|_| Constraint::Length(1)))
                    .split(buttons)
                    .iter()
                    .copied(),
            ) {
                let label = match option {
                    RestartChoice::Cancel => " Cancel ",
                    RestartChoice::AfterDisconnect => " Switch after disconnect ",
                    RestartChoice::Now if audio_changed => " Switch now ",
                    RestartChoice::Now => " Rename ",
                };
                screen.targets.push((
                    dialog_button(colors, frame, row, label, choice == option),
                    Input::Confirm(option),
                ));
            }
            frame.render_widget(
                Paragraph::new("Tab/Shift+Tab · Enter · Esc").style(Style::new().fg(colors.muted)),
                hints,
            );
        }
        Mode::Starting { .. } | Mode::Restoring => {
            let [message, notice, hints] = Layout::vertical([
                Constraint::Length(1),
                Constraint::Fill(1),
                Constraint::Length(help),
            ])
            .areas(content);
            let text = if dialog.mode == Mode::Restoring {
                "Restoring the previous receiver…"
            } else {
                "Restarting AirPlay…"
            };
            frame.render_widget(
                Paragraph::new(text).style(Style::new().fg(colors.muted)),
                message,
            );
            draw_notice(colors, frame, dialog, false, notice);
            let escape = if matches!(dialog.mode, Mode::Starting { cancel: true }) {
                "Esc · Cancel"
            } else {
                "Esc · Close"
            };
            frame.render_widget(
                Paragraph::new(escape).style(Style::new().fg(colors.muted)),
                hints,
            );
        }
    }
    screen
}

fn draw_settings_text_field(
    colors: &Colors,
    frame: &mut Frame,
    dialog: &Dialog,
    area: Rect,
    field: Field,
    label: &str,
    mut value: &str,
) {
    let [label_area, input] = if area.height == 1 {
        Layout::horizontal([
            Constraint::Length((label.len() as u16 + 1).min(area.width / 2)),
            Constraint::Fill(1),
        ])
        .areas(area)
    } else {
        Layout::vertical([Constraint::Length(1); 2]).areas(area)
    };
    frame.render_widget(
        Paragraph::new(label).style(Style::new().fg(colors.muted)),
        label_area,
    );
    let focused = dialog.focus == field;
    let selected = focused && dialog.text_selected;
    let style = if selected {
        Style::new().fg(colors.background).bg(colors.accent)
    } else {
        option_style(colors, focused, dialog.locked(field))
    };
    let cursor = if focused && !selected {
        let mut width = 1;
        let mut start = value.len();
        for (index, grapheme) in value.grapheme_indices(true).rev() {
            width += grapheme.width();
            if width > usize::from(input.width) {
                break;
            }
            start = index;
        }
        value = &value[start..];
        "▏"
    } else {
        if field == Field::DiscordAppId && value.is_empty() {
            value = "Not set";
        }
        ""
    };
    frame.render_widget(
        Paragraph::new(format!("{value}{cursor}")).style(style),
        input,
    );
}

fn draw_notice(colors: &Colors, frame: &mut Frame, dialog: &Dialog, unavailable: bool, area: Rect) {
    let mut lines = Vec::new();
    if unavailable {
        lines.push(Line::styled("Receiver unavailable", Style::new().bold()));
    }
    if let Some(error) = &dialog.error {
        lines.extend(error.lines().map(Line::from));
    }
    if let Some(error) = &dialog.media_error {
        lines.push(Line::from(error.as_str()));
    }
    if lines.is_empty() && dialog.mode == Mode::Edit {
        let help = if dialog.switch_pending {
            Some("Switch queued until the iPhone disconnects.")
        } else if dialog.focus == Field::Equalizer {
            Some("Choose a preset or tune 16 bands from −12 to +12 dB.")
        } else if dialog.focus == Field::AudioMode {
            Some(match dialog.draft.audio_mode {
                AudioMode::Responsive => "Hear play, pause, and skip sooner.",
                AudioMode::Synced => {
                    "Follow the iPhone’s lyrics or video. Pause and skip can take about two seconds."
                }
            })
        } else {
            None
        };
        if let Some(help) = help {
            lines.push(Line::styled(help, Style::new().fg(colors.muted)));
        }
    }
    frame.render_widget(
        Paragraph::new(lines)
            .style(Style::new().fg(colors.warning))
            .wrap(Wrap { trim: true }),
        area,
    );
}

fn option_style(colors: &Colors, focused: bool, locked: bool) -> Style {
    if focused {
        Style::new().fg(colors.accent).bg(colors.border).bold()
    } else if locked {
        Style::new().fg(colors.muted)
    } else {
        Style::new().fg(colors.text)
    }
}

fn dialog_button(
    colors: &Colors,
    frame: &mut Frame,
    area: Rect,
    label: &str,
    focused: bool,
) -> Rect {
    let width = area.width.min(label.len() as u16);
    let area = Rect::new(area.right() - width, area.y, width, area.height);
    frame.render_widget(
        Paragraph::new(label).style(option_style(colors, focused, false).bg(colors.border)),
        area,
    );
    area
}

fn draw_receiver_error(colors: &Colors, frame: &mut Frame, area: Rect, error: &str) -> Rect {
    let shell = card(colors, " AirPlay ");
    let content = shell.inner(area);
    frame.render_widget(shell, area);
    let [message, retry] =
        Layout::vertical([Constraint::Fill(1), Constraint::Length(1)]).areas(content);
    frame.render_widget(
        Paragraph::new(error)
            .style(Style::new().fg(colors.warning))
            .wrap(Wrap { trim: true }),
        message,
    );
    dialog_button(colors, frame, retry, " r Retry ", true)
}

fn draw_track(
    colors: &Colors,
    frame: &mut Frame,
    player: &Player,
    name: &str,
    area: Rect,
    wide: bool,
    renderer: &mut Renderer,
) -> (Option<Rect>, [Rect; 3]) {
    let title = match player.visualizer {
        Some(Visualizer::Ribbons) => " Now Playing · Ribbons ",
        Some(Visualizer::Spectrum) => " Now Playing · Spectrum ",
        None => " Now Playing ",
    };
    let shell = card(colors, title);
    let content = shell.inner(area);
    frame.render_widget(shell, area);
    if content.is_empty() {
        return (None, [Rect::ZERO; 3]);
    }

    let has_media = player.connected
        || player.track.is_some()
        || player.artwork.is_some()
        || player.spectrum.is_some();
    let [media, controls, details] =
        if has_media && (wide || player.visualizer.is_some()) && content.height >= 5 {
            Layout::vertical([
                Constraint::Fill(1),
                Constraint::Length(1),
                Constraint::Length(3),
            ])
            .areas(content)
        } else {
            let [details, controls] =
                Layout::vertical([Constraint::Fill(1), Constraint::Length(1)]).areas(content);
            [Rect::ZERO, controls, details]
        };
    let details_text = if let Some(track) = &player.track {
        Paragraph::new(vec![
            Line::styled(track.display_title(), Style::new().fg(colors.text).bold()),
            Line::styled(track.artist.as_str(), Style::new().fg(colors.accent)),
            Line::styled(track.album.as_str(), Style::new().fg(colors.muted)),
        ])
    } else {
        let message = if player.connected {
            Cow::Borrowed("Waiting for track details")
        } else if player.sender_connected {
            Cow::Borrowed("Start playback on your iPhone")
        } else if player.reconnect {
            Cow::Owned(format!("Reconnect to {name} in Apple Music"))
        } else if player.ready {
            Cow::Owned(format!(
                "On your iPhone, open\nNow Playing → AirPlay → {name}"
            ))
        } else {
            Cow::Borrowed("Waiting for AirPlay…")
        };
        Paragraph::new(message)
            .style(Style::new().fg(colors.muted))
            .wrap(Wrap { trim: true })
    };
    frame.render_widget(details_text.centered(), details);

    let buttons = draw_transport(colors, frame, player, controls);
    if let Some(visualizer) = player.visualizer {
        draw_visualizer(colors, frame, media, visualizer, player.spectrum.as_ref());
        return (None, buttons);
    }
    if media.height < 3 {
        return (None, buttons);
    }
    if let Some(image) = &player.artwork {
        let cover = fit_cover(media, image);
        if renderer.native_graphics {
            return (Some(cover), buttons);
        }
        let pixels = renderer.cover_pixels(image, cover);
        draw_half_blocks(colors, frame, pixels, cover);
    } else if player.track.is_some() {
        let line = Rect::new(media.x, media.bottom() - 1, media.width, 1);
        frame.render_widget(
            Paragraph::new("No artwork")
                .style(Style::new().fg(colors.dim))
                .centered(),
            line,
        );
    }
    (None, buttons)
}

fn draw_visualizer(
    colors: &Colors,
    frame: &mut Frame,
    area: Rect,
    visualizer: Visualizer,
    spectrum: Option<&Spectrum>,
) {
    if area.is_empty() {
        return;
    }
    let inset = u16::from(area.width > 8);
    let width = area.width - 2 * inset;
    let plot_width = width.min(3 * BAND_COUNT as u16);
    let chart_height = area.height.min(plot_width.div_ceil(2));
    let area = Rect::new(
        area.x + (area.width - plot_width) / 2,
        area.bottom() - chart_height,
        plot_width,
        chart_height,
    );
    frame.render_widget(
        Block::new().style(Style::new().bg(colors.spectrum_background)),
        area,
    );
    let Some(spectrum) = spectrum else {
        let message = Rect::new(area.x, area.y + area.height / 2, area.width, 1);
        frame.render_widget(
            Paragraph::new("Waiting for audio")
                .style(Style::new().fg(colors.muted))
                .centered(),
            message,
        );
        return;
    };

    match visualizer {
        Visualizer::Ribbons => draw_ribbons(colors, frame, area, spectrum),
        Visualizer::Spectrum => draw_spectrum(colors, frame, area, spectrum),
    }
}

fn draw_ribbons(colors: &Colors, frame: &mut Frame, area: Rect, spectrum: &Spectrum) {
    let strongest = |levels: &[f32]| f64::from(levels.iter().copied().fold(0.0, f32::max));
    let bass = strongest(&spectrum.levels[..8]);
    let treble = strongest(&spectrum.levels[16..]);
    let strength = strongest(&spectrum.levels);
    let rotation = f64::from(spectrum.phase);
    let aspect = (f64::from(area.width) / (2.0 * f64::from(area.height))).max(1.0);
    let canvas = Canvas::default()
        .marker(Marker::Braille)
        .background_color(colors.spectrum_background)
        .x_bounds([-aspect, aspect])
        .y_bounds([-1.0, 1.0])
        .paint(|context| {
            // Paint older traces first, then both bright edges of each ribbon.
            for ((lag, edge), (blue, rose)) in
                [(0.55, -0.025), (0.27, 0.0), (0.0, 0.035), (0.0, -0.018)]
                    .into_iter()
                    .zip(colors.ribbons)
            {
                let phase = rotation - lag;
                for (turn, folds, color) in [(phase, 3.0, blue), (2.2 - phase, 4.0, rose)] {
                    let point = |angle: f64| {
                        let ripple = (7.0 * angle + turn).sin() * 0.055 * treble;
                        let radius = 0.46
                            + 0.17 * bass
                            + edge
                            + ripple
                            + (0.13 + 0.13 * strength) * (folds * angle - turn).cos();
                        let warp = (2.0 * angle + turn).sin() * (0.20 + 0.11 * strength);
                        let (y, x) = (angle + turn + warp).sin_cos();
                        (
                            radius * x,
                            radius * y * (0.81 + 0.19 * (angle + turn).cos()),
                        )
                    };
                    const SEGMENTS: u32 = 96;
                    let (mut x, mut y) = point(0.0);
                    for segment in 1..=SEGMENTS {
                        let angle = TAU * f64::from(segment) / f64::from(SEGMENTS);
                        let (next_x, next_y) = point(angle);
                        context.draw(&CanvasLine::new(x, y, next_x, next_y, color));
                        (x, y) = (next_x, next_y);
                    }
                }
            }
        });
    frame.render_widget(canvas, area);
}

fn draw_spectrum(colors: &Colors, frame: &mut Frame, area: Rect, spectrum: &Spectrum) {
    let show_labels = area.width >= 22 && area.height >= 5;
    let plot_height = area.height - u16::from(show_labels);
    let columns = (area.width / 2).clamp(1, BAND_COUNT as u16);
    let stride = area.width / columns;
    let start_x = area.x + (area.width - stride * columns) / 2;
    let buffer = frame.buffer_mut();
    for column in 0..columns {
        let band = |column| usize::from(column) * BAND_COUNT / usize::from(columns);
        let bands = band(column)..band(column + 1);
        let height = |values: &[f32]| {
            let level = values[bands.clone()]
                .iter()
                .copied()
                .fold(0.0_f32, f32::max);
            (level * f32::from(plot_height)).round() as u16
        };
        let level = height(&spectrum.levels);
        let peak = height(&spectrum.peaks);
        for row in 0..plot_height {
            let (symbol, color) = if peak > 0 && row + 1 == peak {
                ("━", colors.spectrum_peak)
            } else if row < level {
                let color = match row * 3 / plot_height {
                    0 => colors.spectrum_low,
                    1 => colors.spectrum_mid,
                    _ => colors.spectrum_high,
                };
                ("▄", color)
            } else if row % 3 == 0 {
                ("·", colors.spectrum_grid)
            } else {
                continue;
            };
            let y = area.y + plot_height - row - 1;
            let x = start_x + column * stride;
            for x in x..x + stride.saturating_sub(1).max(1) {
                buffer[(x, y)].set_symbol(symbol).set_fg(color);
            }
        }
    }
    if show_labels {
        let y = area.bottom() - 1;
        let label = Style::new().fg(colors.muted);
        buffer.set_string(area.x + 1, y, "50 Hz", label);
        buffer.set_string(area.right() - 7, y, "12 kHz", label);
    }
}

fn fit_cover(area: Rect, image: &DynamicImage) -> Rect {
    let ratio = 2.0 * f64::from(image.width()) / f64::from(image.height());
    let max_width = area.width.saturating_sub(2).clamp(1, 64);
    let max_height = area.height.clamp(1, 32);
    let width = max_width.min((f64::from(max_height) * ratio).round().max(1.0) as u16);
    let height = max_height.min((f64::from(width) / ratio).round().max(1.0) as u16);
    Rect::new(
        area.x + (area.width - width) / 2,
        area.bottom() - height,
        width,
        height,
    )
}

fn draw_half_blocks(colors: &Colors, frame: &mut Frame, pixels: &RgbaImage, area: Rect) {
    for y in 0..area.height {
        for x in 0..area.width {
            let rgb = |row| {
                let [r, g, b, alpha] = pixels.get_pixel(u32::from(x), row).0;
                if alpha == 0 {
                    colors.surface
                } else {
                    Color::Rgb(r, g, b)
                }
            };
            let top = u32::from(y) * 2;
            frame.buffer_mut()[(area.x + x, area.y + y)]
                .set_symbol("▀")
                .set_fg(rgb(top))
                .set_bg(rgb(top + 1));
        }
    }
}

fn draw_lyrics(
    colors: &Colors,
    frame: &mut Frame,
    player: &Player,
    area: Rect,
    now: Instant,
    cached: &mut Option<LyricLayout>,
) -> (usize, usize) {
    let view = player.lyric_view(now);
    let synced = matches!(view.lines, LyricLines::Synced(_));
    if cached
        .as_ref()
        .is_some_and(|layout| layout.sync_label.is_some() != synced)
    {
        *cached = None;
    }
    let sync_label = cached
        .as_ref()
        .map_or_else(|| view.lines.sync_label(), |layout| layout.sync_label);
    let mut title = String::from(" Lyrics");
    if player.lyric_offset_ms != 0 {
        let seconds = player.lyric_offset_ms.unsigned_abs() as f64 / 1000.0;
        let direction = if player.lyric_offset_ms > 0 {
            "earlier"
        } else {
            "later"
        };
        title.push_str(&format!(" · {seconds:.2} s {direction}"));
    }
    if let Some(sync) = sync_label {
        title.push_str(" · ");
        title.push_str(sync);
    }
    title.push(' ');
    let shell = card(colors, title);
    let mut inner = shell.inner(area);
    frame.render_widget(shell, area);
    if inner.height == 0 || inner.width == 0 {
        return (0, 0);
    }
    if inner.width > 8 {
        inner.x += 1;
        inner.width -= 2;
    }

    if let Some(message) = view.message {
        *cached = None;
        frame.render_widget(
            Paragraph::new(message).style(Style::new().fg(colors.muted)),
            inner,
        );
        return (0, 0);
    }

    if cached
        .as_ref()
        .is_some_and(|layout| layout.width != inner.width)
    {
        *cached = None;
    }
    let layout =
        cached.get_or_insert_with(|| LyricLayout::new(view.lines, inner.width, sync_label));
    let focus = view.highlight.as_ref().or(view.lit.last());
    let height = usize::from(inner.height);
    let max = layout.rows.len().saturating_sub(height);
    let top = view
        .scroll
        .unwrap_or_else(|| {
            view.active.map_or(0, |line| {
                layout.focused_row(line, focus).saturating_sub(height / 2)
            })
        })
        .min(max);
    let normal = Style::new().fg(colors.muted);
    let highlight = Style::new().fg(colors.accent).add_modifier(Modifier::BOLD);
    let visible: Vec<_> = layout
        .rows
        .iter()
        .skip(top)
        .take(height)
        .map(|row| {
            let lit = if Some(row.line) == view.active {
                view.lit.as_slice()
            } else {
                &[]
            };
            row.styled(view.lines.text(row.line), normal, lit, highlight)
        })
        .collect();
    frame.render_widget(Paragraph::new(visible), inner);
    (top, max)
}

#[cfg(test)]
thread_local! {
    static COVER_RESIZES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static LYRIC_WRAPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
#[test]
fn fallback_cover_reuses_pixels_across_redraws_and_palette_changes() {
    use image::{Rgba, RgbaImage};
    use ratatui::{Terminal, backend::TestBackend};
    use std::time::Duration;

    let now = Instant::now();
    let mut player = Player::default();
    let set_image = |player: &mut Player, color| {
        let image = RgbaImage::from_pixel(16, 16, Rgba(color));
        player.stage_artwork(Some(image.into()), now);
        player.settle_artwork(now + Duration::from_secs(1));
    };
    let mut renderer = Renderer::new(false);
    let mut render = |player: &Player, width, height, palette: Palette| {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|frame| {
                draw(frame, player, "Test", &mut renderer, now, None, palette);
            })
            .unwrap();
        terminal
            .backend()
            .buffer()
            .content
            .iter()
            .find(|cell| cell.symbol() == "▀")
            .map(|cell| cell.fg)
    };
    COVER_RESIZES.with(|count| count.set(0));
    set_image(&mut player, [0, 0, 0, 0]);
    for palette in [Palette::Default, Palette::Femboy] {
        assert_eq!(
            render(&player, 100, 32, palette),
            Some(palette.colors().surface)
        );
    }
    player.cycle_visualizer();
    assert_eq!(render(&player, 100, 32, Palette::Default), None);
    player.cycle_visualizer();
    player.cycle_visualizer();
    render(&player, 100, 32, Palette::Default);
    assert_eq!(COVER_RESIZES.with(|count| count.get()), 1);
    render(&player, 80, 24, Palette::Default);
    assert_eq!(COVER_RESIZES.with(|count| count.get()), 2);
    set_image(&mut player, [10, 20, 30, 255]);
    assert_eq!(
        render(&player, 80, 24, Palette::Default),
        Some(Color::Rgb(10, 20, 30))
    );
    assert_eq!(COVER_RESIZES.with(|count| count.get()), 3);
}

#[cfg(test)]
#[test]
fn lyrics_reuse_line_breaks_until_width_mode_or_content_changes() {
    use crate::{lyrics::Lyrics, state::Track};
    use ratatui::{Terminal, backend::TestBackend};
    use std::time::{Duration, UNIX_EPOCH};

    let now = Instant::now();
    let mut player = Player::default();
    player.set_track(
        Some(Track {
            title: "Song".into(),
            artist: "Artist".into(),
            ..Track::default()
        }),
        now,
    );
    let request = player.lyrics_request(now + Duration::from_secs(2)).unwrap();
    player.set_lyrics(
        &request,
        Lyrics::from_text(Some("plain lyric"), Some("[00:01.00]timed lyric")),
        now,
    );
    let mut renderer = Renderer::new(false);
    let mut render = |player: &Player, width, palette| {
        let mut terminal = Terminal::new(TestBackend::new(width, 26)).unwrap();
        terminal
            .draw(|frame| {
                draw(frame, player, "Test", &mut renderer, now, None, palette);
            })
            .unwrap();
        terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>()
    };
    LYRIC_WRAPS.with(|count| count.set(0));
    assert!(render(&player, 100, Palette::Default).contains("plain lyric"));
    player.scroll_lyrics(1, now);
    render(&player, 100, Palette::Femboy);
    assert_eq!(LYRIC_WRAPS.with(|count| count.get()), 1);
    player.progress(1, 60, now, UNIX_EPOCH + Duration::from_secs(100));
    assert!(render(&player, 100, Palette::Default).contains("timed lyric"));
    assert_eq!(LYRIC_WRAPS.with(|count| count.get()), 2);
    render(&player, 90, Palette::Default);
    assert_eq!(LYRIC_WRAPS.with(|count| count.get()), 3);
    player.set_lyrics(
        &request,
        Lyrics::from_text(None, Some("[00:01.00]new lyric")),
        now,
    );
    assert!(render(&player, 90, Palette::Default).contains("new lyric"));
    assert_eq!(LYRIC_WRAPS.with(|count| count.get()), 4);
}

#[cfg(test)]
#[test]
fn wide_layout_gives_album_art_room_to_grow() {
    use crate::state::Track;
    use ratatui::{Terminal, backend::TestBackend};

    let now = Instant::now();
    let mut player = Player::default();
    player.stage_artwork(Some(DynamicImage::new_rgb8(32, 32)), now);
    player.set_track(
        Some(Track {
            title: "Album Art".into(),
            ..Track::default()
        }),
        now,
    );

    for (columns, rows, minimum) in [(80, 24, 28), (100, 32, 40), (160, 50, 64)] {
        let mut terminal = Terminal::new(TestBackend::new(columns, rows)).unwrap();
        let mut screen = Screen::default();
        terminal
            .draw(|frame| {
                screen = draw(
                    frame,
                    &player,
                    "Test",
                    &mut Renderer::new(true),
                    now,
                    None,
                    Palette::Default,
                )
            })
            .unwrap();
        let cover = screen.cover.unwrap();
        assert!(
            cover.width >= minimum,
            "{columns}×{rows} terminal used a {cover:?} cover"
        );
        assert!(cover.width.abs_diff(2 * cover.height) <= 1);

        terminal
            .draw(|frame| {
                draw(
                    frame,
                    &player,
                    "Test",
                    &mut Renderer::new(false),
                    now,
                    None,
                    Palette::Default,
                );
            })
            .unwrap();
        let painted = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .filter(|cell| cell.symbol() == "▀")
            .count();
        assert_eq!(
            painted,
            usize::from(cover.width) * usize::from(cover.height)
        );
    }
}

#[cfg(test)]
#[test]
fn wrapped_lyrics_keep_word_highlighting_across_rows() {
    let colors = Palette::Default.colors();
    let normal = Style::new().fg(colors.text);
    let highlight = Style::new().fg(colors.accent).bold();
    let lit = "前".len().."前你🙂".len();
    let focus = "前你".len().."前你🙂".len();
    let lines = ["前你🙂後".into()];
    let layout = LyricLayout::new(LyricLines::Plain(&lines), 4, None);
    assert_eq!(layout.focused_row(0, Some(&focus)), 1);
    let rows: Vec<_> = layout
        .rows
        .iter()
        .map(|row| row.styled(&lines[0], normal, std::slice::from_ref(&lit), highlight))
        .collect();
    assert_eq!(
        rows,
        [
            Line::from(vec![
                Span::styled("前", normal),
                Span::styled("你", highlight)
            ]),
            Line::from(vec![
                Span::styled("🙂", highlight),
                Span::styled("後", normal)
            ]),
        ]
    );
}

#[cfg(test)]
#[test]
fn palette_selection_previews_the_player_colors() {
    use crate::settings::{Overrides, Store};
    use ratatui::{Terminal, backend::TestBackend};

    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(
        Ok(directory.path().join("settings.json")),
        Overrides::default(),
    );
    let mut dialog = Dialog::new(&store);
    let now = Instant::now();
    let player = Player::default();
    let mut terminal = Terminal::new(TestBackend::new(100, 32)).unwrap();
    let mut renderer = Renderer::new(false);
    let mut player_colors = |palette, dialog: Option<&Dialog>| {
        terminal
            .draw(|frame| {
                draw(frame, &player, "Home", &mut renderer, now, dialog, palette);
            })
            .unwrap();
        let buffer = terminal.backend().buffer();
        let header = &buffer[(1, 0)];
        let hint = &buffer[(1, 31)];
        assert_eq!(header.symbol(), "A");
        assert_eq!(hint.symbol(), "v");
        (header.fg, hint.fg)
    };

    let original = player_colors(store.saved.palette, None);
    assert_eq!(
        original,
        (Color::Rgb(133, 232, 188), Color::Rgb(157, 177, 182))
    );
    for pair in [
        (Color::Rgb(246, 187, 212), Color::Rgb(172, 218, 245)),
        (Color::Rgb(92, 141, 221), Color::Rgb(220, 88, 145)),
    ] {
        dialog.edit(Input::Activate(Field::Palette));
        assert_eq!(player_colors(store.saved.palette, Some(&dialog)), pair);
        assert_eq!(player_colors(store.saved.palette, None), original);
        assert_eq!(player_colors(dialog.draft.palette, None), pair);
    }
}

#[cfg(test)]
#[test]
fn lyrics_shortcuts_and_unavailable_playback_controls_are_clear() {
    use ratatui::{Terminal, backend::TestBackend};

    let mut terminal = Terminal::new(TestBackend::new(72, 20)).unwrap();
    let now = Instant::now();
    let mut player = Player::default();
    player.sender_connected = true;
    player.adjust_lyric_sync(500);
    let mut renderer = Renderer::new(false);
    let mut render = |player: &Player| -> String {
        terminal
            .draw(|frame| {
                draw(
                    frame,
                    player,
                    "Living Room",
                    &mut renderer,
                    now,
                    None,
                    Palette::Default,
                );
            })
            .unwrap();
        terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect()
    };
    let text = render(&player);
    assert!(text.contains("Use playback controls on your iPhone"));
    assert!(text.contains("Start playback on your iPhone"));
    assert!(text.contains("[ Lyrics later  ] Lyrics earlier"));
    assert!(text.contains("0.50 s earlier"));
    assert!(!text.contains("Space"));
    player.connected = true;
    player.transport = true;
    for (playing, hint) in [(false, "Space Play  n Next"), (true, "Space Pause  n Next")] {
        player.playing = Some(playing);
        assert!(render(&player).contains(hint));
    }
}

#[cfg(test)]
#[test]
fn connection_instructions_show_a_long_speaker_name() {
    use ratatui::{Terminal, backend::TestBackend};

    let mut terminal = Terminal::new(TestBackend::new(72, 18)).unwrap();
    let mut player = Player::default();
    player.ready = true;
    let name = format!("{}TAILNAME", "Z".repeat(42));
    terminal
        .draw(|frame| {
            draw(
                frame,
                &player,
                &name,
                &mut Renderer::new(false),
                Instant::now(),
                None,
                Palette::Default,
            );
        })
        .unwrap();
    let text: String = terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|cell| cell.symbol())
        .collect();
    assert!(text.contains("Now Playing → AirPlay"));
    assert!(text.contains("TAILNAME"));
}

#[test]
fn settings_dialog_owns_input_and_uses_a_fullscreen_compact_layout() {
    use crate::settings::{Intent, Overrides, Store};
    use ratatui::{Terminal, backend::TestBackend};

    let now = Instant::now();
    let mut player = Player::default();
    player.transport = true;
    player.artwork = Some(DynamicImage::new_rgb8(10, 10).into());
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(
        Ok(directory.path().join("settings.json")),
        Overrides::default(),
    );
    let mut dialog = Dialog::new(&store);

    for (width, height) in [(100, 32), (38, 15)] {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        let mut renderer = Renderer::new(true);
        let mut base = Screen::default();
        let mut overlay = Screen::default();
        terminal
            .draw(|frame| {
                base = draw(
                    frame,
                    &player,
                    "Home",
                    &mut renderer,
                    now,
                    None,
                    Palette::Default,
                )
            })
            .unwrap();
        assert_eq!(
            base.click(base.settings.x, base.settings.y),
            Some(Action::OpenSettings)
        );
        assert_eq!(
            base.key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE)),
            Some(Action::OpenSettings)
        );
        terminal
            .draw(|frame| {
                overlay = draw(
                    frame,
                    &player,
                    "Home",
                    &mut renderer,
                    now,
                    Some(&dialog),
                    store.saved.palette,
                )
            })
            .unwrap();
        assert_eq!(
            overlay.modal.as_ref().unwrap().area == Rect::new(0, 0, width, height),
            width < 62
        );
        assert!(overlay.cover.is_none());
        assert_eq!(overlay.click(base.buttons[3].x, base.buttons[3].y), None);
        for field in [
            Field::Palette,
            Field::DiscordAppId,
            Field::AudioMode,
            Field::Equalizer,
        ] {
            let (area, _) = overlay
                .modal
                .as_ref()
                .unwrap()
                .targets
                .iter()
                .find(|(_, input)| *input == Input::Activate(field))
                .unwrap();
            assert!(!area.is_empty());
            assert_eq!(
                overlay.click(area.x, area.y),
                Some(Action::Settings(Input::Activate(field))),
            );
        }
        for character in ['p', ' ', 'n'] {
            assert_eq!(
                overlay.key(KeyEvent::new(KeyCode::Char(character), KeyModifiers::NONE)),
                Some(Action::Settings(Input::Character(character)))
            );
        }
        let mut press = |code, modifiers| {
            let Some(Action::Settings(input)) = overlay.key(KeyEvent::new(code, modifiers)) else {
                panic!("key did not reach Settings");
            };
            dialog.edit(input)
        };
        press(KeyCode::Char('音'), KeyModifiers::SHIFT);
        press(KeyCode::Char('楽'), KeyModifiers::NONE);
        press(KeyCode::Tab, KeyModifiers::NONE);
        press(KeyCode::Enter, KeyModifiers::NONE);
        press(KeyCode::BackTab, KeyModifiers::SHIFT);
        assert_eq!(
            press(KeyCode::Esc, KeyModifiers::NONE),
            Some(Intent::Dismiss)
        );
        assert_eq!(dialog.focus, Field::Name);
        assert_eq!(dialog.draft.name, "音楽");
        assert!(!dialog.online_lyrics());
        assert!(store.online_lyrics());
        dialog = Dialog::new(&store);
    }
}

fn draw_progress(colors: &Colors, frame: &mut Frame, player: &Player, area: Rect) {
    let (position, duration, ratio) = player.timing.map_or_else(
        || ("--:--".to_owned(), "--:--".to_owned(), 0.0),
        |timing| {
            (
                format_time(timing.position),
                format_time(timing.duration),
                f64::from(timing.position) / f64::from(timing.duration),
            )
        },
    );
    let label = format!(" {position} / {duration} ");
    frame.render_widget(
        Gauge::default()
            .ratio(ratio.clamp(0.0, 1.0))
            .label(label)
            .use_unicode(true)
            .style(Style::new().fg(colors.text).bg(colors.surface))
            .gauge_style(Style::new().fg(colors.accent).bg(colors.surface)),
        area,
    );
}

fn play_button_label(playing: Option<bool>) -> &'static str {
    match playing {
        Some(true) => " Pause ",
        Some(false) => " Play ",
        None => " Play/Pause ",
    }
}

fn draw_transport_hint(colors: &Colors, frame: &mut Frame, player: &Player, area: Rect) {
    let hint = if player.transport {
        let play = play_button_label(player.playing).trim();
        if area.width >= 32 {
            Cow::Owned(format!("p Prev  Space {play}  n Next"))
        } else {
            Cow::Owned(format!("Space {play}"))
        }
    } else if player.connected || player.sender_connected {
        Cow::Borrowed(if area.width >= 36 {
            "Use playback controls on your iPhone"
        } else {
            "Use iPhone controls"
        })
    } else {
        return;
    };
    if hint.width() <= usize::from(area.width) {
        frame.render_widget(
            Paragraph::new(hint)
                .style(Style::new().fg(colors.muted))
                .right_aligned(),
            area,
        );
    }
}

fn draw_transport(colors: &Colors, frame: &mut Frame, player: &Player, area: Rect) -> [Rect; 3] {
    let (icon, padded_icon) = match player.playing {
        Some(true) => ("⏸", " ⏸ "),
        Some(false) => ("▶", " ▶ "),
        None => ("⏯", " ⏯ "),
    };
    let labels = if area.width >= 30 {
        [" Previous ", play_button_label(player.playing), " Next "]
    } else if area.width >= 11 {
        [" ⏮ ", padded_icon, " ⏭ "]
    } else {
        ["⏮", icon, "⏭"]
    };
    let gap = u16::from(area.width >= 5);
    let width = labels.iter().map(|label| label.width() as u16).sum::<u16>() + 2 * gap;
    if area.height == 0 || width > area.width {
        return [Rect::ZERO; 3];
    }
    let mut x = area.x + (area.width - width) / 2;
    let style = if player.transport {
        Style::new().fg(colors.text).bg(colors.border)
    } else {
        Style::new().fg(colors.dim).bg(colors.background)
    };
    labels.map(|label| {
        let button = Rect::new(x, area.y, label.width() as u16, 1);
        frame.render_widget(Paragraph::new(label).style(style), button);
        x = button.right() + gap;
        button
    })
}

fn draw_discord(colors: &Colors, frame: &mut Frame, player: &Player, area: Rect) -> Rect {
    let label = format!(" Discord · {} ", player.discord.label());
    let color = match player.discord {
        PresenceStatus::Off => colors.muted,
        PresenceStatus::Sharing => colors.accent,
        PresenceStatus::Unavailable => colors.warning,
    };
    let area = Rect::new(
        area.x,
        area.y,
        area.width.min(label.width() as u16),
        area.height,
    );
    frame.render_widget(
        Paragraph::new(label).style(Style::new().fg(color).bg(colors.surface)),
        area,
    );
    area
}

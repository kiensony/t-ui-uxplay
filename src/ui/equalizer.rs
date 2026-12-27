use super::{Colors, Dialog, Input, Mode, SettingsScreen, option_style};
use crate::equalizer::{BANDS, LIMIT, frequency};
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::Style,
    widgets::Paragraph,
};

pub(super) fn draw(
    colors: &Colors,
    frame: &mut Frame,
    dialog: &Dialog,
    area: Rect,
    first: &mut usize,
    screen: &mut SettingsScreen,
) {
    let Mode::Equalizer { band, direct, .. } = dialog.mode else {
        return;
    };
    let eq = dialog.draft.equalizer;
    let gains = eq.gains();
    let wide = area.width >= 48;
    let [preset, detail, graph, help, actions] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(u16::from(!wide)),
        Constraint::Fill(1),
        Constraint::Length(u16::from(area.height >= 7)),
        Constraint::Length(1),
    ])
    .areas(area);
    let [prev, name, next, info] = Layout::horizontal([
        Constraint::Length(3),
        Constraint::Length(14),
        Constraint::Length(3),
        Constraint::Fill(1),
    ])
    .areas(preset);
    let button = Style::new().fg(colors.text).bg(colors.border);
    for (rect, text, back) in [
        (prev, "‹", true),
        (name, eq.preset.label(), false),
        (next, "›", false),
    ] {
        frame.render_widget(Paragraph::new(text).centered().style(button), rect);
        screen.targets.push((rect, Input::Tab(back)));
    }
    let mut info = if wide { info } else { detail };
    if area.width < 4 + 4 * BANDS as u16 && info.width >= 27 {
        let [_, left, center, right] = Layout::horizontal([
            Constraint::Fill(1),
            Constraint::Length(2),
            Constraint::Length(23),
            Constraint::Length(2),
        ])
        .areas(info);
        for (rect, arrow, step) in [(left, "←", -1), (right, "→", 1)] {
            frame.render_widget(Paragraph::new(arrow).centered().style(button), rect);
            screen.targets.push((rect, Input::Move(step)));
        }
        info = center;
    }
    let value = format!(
        "{:02}/{BANDS}  {} Hz  {:+} dB",
        band + 1,
        frequency(band),
        gains[band]
    );
    frame.render_widget(
        Paragraph::new(value)
            .right_aligned()
            .style(Style::new().fg(colors.accent).bold()),
        info,
    );
    draw_faders(colors, frame, screen, graph, &gains, band, first);
    let hint = if area.width >= 59 {
        "←→ Band   ↑↓ Gain   Tab/Shift+Tab Preset   0 Reset band"
    } else if area.width >= 28 {
        "←→ Band  ↑↓ Gain  Tab Preset"
    } else {
        "←→ Band ↑↓ dB Tab Preset"
    };
    frame.render_widget(
        Paragraph::new(hint).style(Style::new().fg(colors.muted)),
        help,
    );
    let [flat, custom, _, cancel, apply] = Layout::horizontal([
        Constraint::Length(if wide { 8 } else { 5 }),
        Constraint::Length(if wide { 10 } else { 7 }),
        Constraint::Fill(1),
        Constraint::Length(if wide { 12 } else { 7 }),
        Constraint::Length(if wide { 12 } else { 5 }),
    ])
    .areas(actions);
    for (rect, label, input) in [
        (
            flat,
            if wide { "r Flat" } else { "Flat" },
            Input::Character('r'),
        ),
        (
            custom,
            if wide { "c Custom" } else { "Custom" },
            Input::Character('c'),
        ),
        (
            cancel,
            if wide { "Esc Cancel" } else { "Cancel" },
            Input::Escape,
        ),
        (
            apply,
            match (wide, direct) {
                (true, true) => "Enter Save",
                (true, false) => "Enter Done",
                (false, true) => "Save",
                (false, false) => "Done",
            },
            Input::Enter,
        ),
    ] {
        let style = if input == Input::Enter {
            button.fg(colors.accent).bold()
        } else {
            button
        };
        frame.render_widget(Paragraph::new(label).centered().style(style), rect);
        screen.targets.push((rect, input));
    }
}

fn draw_faders(
    colors: &Colors,
    frame: &mut Frame,
    screen: &mut SettingsScreen,
    area: Rect,
    gains: &[i8; BANDS],
    selected: usize,
    first: &mut usize,
) {
    if area.height < 5 || area.width < 8 {
        return;
    }
    // Keep a center row for zero and scroll the visible frequencies on small terminals.
    let half = ((area.height - 3) / 2).min(LIMIT as u16);
    let height = half * 2 + 1;
    let top = area.y + (area.height - height - 2) / 2;
    let width = ((area.width - 4) / BANDS as u16).clamp(4, 5);
    let count = usize::from((area.width - 4) / width).min(BANDS);
    // Only scroll if the selection leaves the viewport. A wheel event on a
    // visible fader should never move the next fader under the pointer.
    *first = (*first).clamp(
        (selected + 1).saturating_sub(count),
        selected.min(BANDS - count),
    );
    let first = *first;
    let left = area.x + (area.width - width * count as u16 - 4) / 2;
    let muted = Style::new().fg(colors.muted);
    for (row, label) in [
        (0, "+12"),
        (half, "  0"),
        (height - 1, "-12"),
        (height, " Hz"),
        (height + 1, " dB"),
    ] {
        frame.buffer_mut().set_string(left, top + row, label, muted);
    }
    for (i, &gain) in gains.iter().enumerate().skip(first).take(count) {
        let x = left + 4 + (i - first) as u16 * width;
        let active = i == selected;
        let level = (f32::from(gain) * f32::from(half) / f32::from(LIMIT)).round() as i16;
        let knob = (half as i16 - level) as u16;
        let track = Style::new().fg(if active { colors.muted } else { colors.border });
        for row in 0..height {
            let rect = Rect::new(x, top + row, width, 1);
            let (symbol, style) = if row == knob {
                (
                    if active { "╺━╸" } else { "━━━" },
                    if active {
                        Style::new().fg(colors.accent).bold()
                    } else {
                        muted
                    },
                )
            } else if (row > knob.min(half)) && (row < knob.max(half)) {
                ("┃", Style::new().fg(colors.accent))
            } else if row == half {
                ("─┼─", track)
            } else {
                ("│", track)
            };
            frame.render_widget(Paragraph::new(symbol).centered().style(style), rect);
            // Grabbing a handle must preserve its exact gain even if a row
            // represents more than one decibel.
            let db = if row == knob {
                gain
            } else {
                (f32::from(LIMIT) * (1.0 - f32::from(row) / f32::from(half))).round() as i8
            };
            screen.targets.push((rect, Input::Band(i, Some(db))));
        }
        let frequency = frequency(i);
        let label = match frequency {
            0..1000 => frequency.to_string(),
            1000..10000 if width < 5 => {
                let tenths = (frequency + 50) / 100;
                format!("{}k{}", tenths / 10, tenths % 10)
            }
            1000..10000 => format!("{:.1}k", f32::from(frequency) / 1000.0),
            _ => format!("{:.0}k", f32::from(frequency) / 1000.0),
        };
        let value = if gain == 0 {
            "0".into()
        } else {
            format!("{gain:+}")
        };
        let style = option_style(colors, active, false);
        let labels = Rect::new(x, top + height, width, 2);
        frame.render_widget(
            Paragraph::new(format!("{label}\n{value}"))
                .style(style)
                .centered(),
            labels,
        );
        screen.targets.push((labels, Input::Band(i, None)));
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        settings::{Dialog, Field, Input, Overrides, Palette, Store},
        state::Player,
        ui::{Action, Renderer, Screen, draw, key_action},
    };
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::{Terminal, backend::TestBackend};
    use std::time::Instant;

    fn render(
        renderer: &mut Renderer,
        dialog: &Dialog,
        width: u16,
        height: u16,
    ) -> (Screen, String) {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        let mut screen = Screen::default();
        terminal
            .draw(|frame| {
                screen = draw(
                    frame,
                    &Player::default(),
                    "Home",
                    renderer,
                    Instant::now(),
                    Some(dialog),
                    Palette::Default,
                );
            })
            .unwrap();
        let text = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        (screen, text)
    }

    #[test]
    fn equalizer_supports_keyboard_and_mouse_in_wide_and_compact_terminals() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(Ok(dir.path().join("settings.json")), Overrides::default());
        assert_eq!(key_action(KeyCode::Char('e')), Some(Action::OpenEqualizer));
        for (width, height) in [(100, 32), (72, 18), (38, 15), (30, 12)] {
            let mut dialog = Dialog::new(&store);
            dialog.edit(Input::Activate(Field::Equalizer));
            let mut renderer = Renderer::new(false);
            let mut render = |dialog: &Dialog| {
                let (screen, text) = render(&mut renderer, dialog, width, height);
                let mut controls = Vec::new();
                for &(rect, input) in &screen.modal.as_ref().unwrap().targets {
                    assert_eq!(screen.click(rect.x, rect.y), Some(Action::Settings(input)));
                    if let Input::Band(index, Some(gain)) = input {
                        controls.push((index, gain));
                    }
                }
                if width < 72 {
                    for step in [-1, 1] {
                        assert!(
                            screen
                                .modal
                                .as_ref()
                                .unwrap()
                                .targets
                                .iter()
                                .any(|(_, input)| *input == Input::Move(step))
                        );
                    }
                }
                let key = |code| screen.key(KeyEvent::new(code, KeyModifiers::NONE));
                assert_eq!(key(KeyCode::Left), Some(Action::Settings(Input::Move(-1))));
                assert_eq!(
                    key(KeyCode::Down),
                    Some(Action::Settings(Input::Adjust(-1)))
                );
                (text, controls)
            };
            let (text, controls) = render(&dialog);
            assert!(
                text.contains("Equalizer") && text.contains("Flat") && text.contains("25 Hz"),
                "{text}"
            );
            assert!(
                text.contains("Custom") && text.contains("Cancel") && text.contains("Done"),
                "{text}"
            );
            if width >= 72 {
                assert!(text.contains("On restart"), "{text}");
                assert!(!text.contains("8031.2k") && !text.contains("1.2k1.9k"));
            }
            assert!(controls.contains(&(0, 12)) && controls.contains(&(0, -12)));
            if width >= 72 {
                for index in 0..16 {
                    assert!(controls.contains(&(index, 0)));
                }
            } else {
                // Scrolling the rightmost visible fader must keep it under the pointer.
                let last = controls.last().unwrap().0;
                dialog.edit(Input::Wheel(last, 1));
                let (_, after) = render(&dialog);
                assert_eq!(after.last().unwrap().0, last);
                dialog.edit(Input::Band(0, None));
            }
            dialog.live_equalizer = true;
            dialog.edit(Input::Move(-1));
            let (text, controls) = render(&dialog);
            assert!(text.contains("16494 Hz"), "{text}");
            assert!(text.contains("Live"), "{text}");
            assert!(controls.contains(&(15, -12)));
            dialog.edit(Input::Band(15, Some(-12)));
            let (text, _) = render(&dialog);
            assert!(text.contains("Custom") && text.contains("-12 dB"), "{text}");
        }
    }

    #[test]
    fn equalizer_mouse_drag_stays_on_the_grabbed_fader_and_wheel_moves_one_db() {
        use crossterm::event::{MouseButton::Left, MouseEvent, MouseEventKind::*};

        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(Ok(dir.path().join("settings.json")), Overrides::default());
        let mut dialog = Dialog::new(&store);
        dialog.open_equalizer(true);
        dialog.edit(Input::Adjust(1));
        let (screen, _) = render(&mut Renderer::new(false), &dialog, 72, 18);
        let mut drag = None;
        let mut mouse = |kind, target| {
            let &(rect, _) = screen
                .modal
                .as_ref()
                .unwrap()
                .targets
                .iter()
                .find(|(_, input)| *input == target)
                .expect("clickable fader");
            screen.mouse(
                MouseEvent {
                    kind,
                    column: rect.x,
                    row: rect.y,
                    modifiers: KeyModifiers::NONE,
                },
                &mut drag,
            )
        };
        assert_eq!(
            mouse(Down(Left), Input::Band(0, Some(1))),
            Some(Action::Settings(Input::Band(0, Some(1))))
        );
        // Horizontal movement across another handle must not change the grabbed gain.
        assert_eq!(
            mouse(Drag(Left), Input::Band(1, Some(0))),
            Some(Action::Settings(Input::Band(0, Some(1))))
        );
        assert_eq!(
            mouse(Drag(Left), Input::Band(1, Some(12))),
            Some(Action::Settings(Input::Band(0, Some(12))))
        );
        assert_eq!(mouse(Drag(Left), Input::Enter), None);
        assert_eq!(mouse(Up(Left), Input::Enter), None);
        assert_eq!(mouse(Drag(Left), Input::Band(0, Some(-12))), None);
        for (kind, gain) in [(ScrollUp, 1), (ScrollDown, 0)] {
            let Some(Action::Settings(input)) = mouse(kind, Input::Band(3, None)) else {
                panic!()
            };
            dialog.edit(input);
            assert_eq!(dialog.draft.equalizer.gains()[3], gain);
        }
    }
}

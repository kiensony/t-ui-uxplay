use crate::state::LyricLines;
use ratatui::{
    style::Style,
    text::{Line, Span},
};
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

pub(super) struct LyricLayout {
    pub width: u16,
    pub sync_label: Option<&'static str>,
    pub rows: Vec<Row>,
}

impl LyricLayout {
    pub fn new(lines: LyricLines<'_>, width: u16, sync_label: Option<&'static str>) -> Self {
        let mut rows = Vec::new();
        for line in 0..lines.len() {
            wrap_line(&mut rows, line, lines.text(line), usize::from(width));
        }
        Self {
            width,
            sync_label,
            rows,
        }
    }

    pub fn focused_row(&self, line: usize, focus: Option<&Range<usize>>) -> usize {
        let first = self.rows.partition_point(|row| row.line < line);
        let offset = focus.and_then(|focus| {
            self.rows[first..]
                .iter()
                .take_while(|row| row.line == line)
                .position(|row| {
                    row.fragments
                        .iter()
                        .any(|part| part.bytes.start < focus.end && part.bytes.end > focus.start)
                })
        });
        first + offset.unwrap_or_default()
    }
}

pub(super) struct Row {
    pub line: usize,
    fragments: Vec<Fragment>,
}

struct Fragment {
    bytes: Range<usize>,
    space_before: bool,
}

fn wrap_line(rows: &mut Vec<Row>, line: usize, text: &str, width: usize) {
    #[cfg(test)]
    super::LYRIC_WRAPS.with(|count| count.set(count.get() + 1));
    let mut fragments = Vec::new();
    let mut used = 0;
    let mut offset = 0;
    for segment in text.split_inclusive(char::is_whitespace) {
        let start = offset;
        offset += segment.len();
        let word = segment.trim_end_matches(char::is_whitespace);
        if word.is_empty() {
            continue;
        }
        let mut space_before = used != 0;
        if space_before {
            if used + 1 + word.width() > width {
                rows.push(Row {
                    line,
                    fragments: std::mem::take(&mut fragments),
                });
                used = 0;
                space_before = false;
            } else {
                used += 1;
            }
        }
        let mut fragment_start = start;
        for (index, grapheme) in word.grapheme_indices(true) {
            let cells = grapheme.width();
            if used > 0 && used + cells > width {
                let end = start + index;
                if fragment_start < end || space_before {
                    fragments.push(Fragment {
                        bytes: fragment_start..end,
                        space_before,
                    });
                }
                rows.push(Row {
                    line,
                    fragments: std::mem::take(&mut fragments),
                });
                fragment_start = end;
                space_before = false;
                used = 0;
            }
            used += cells;
        }
        fragments.push(Fragment {
            bytes: fragment_start..start + word.len(),
            space_before,
        });
    }
    rows.push(Row { line, fragments });
}

impl Row {
    pub fn styled<'a>(
        &self,
        text: &'a str,
        normal: Style,
        lit: &[Range<usize>],
        highlight: Style,
    ) -> Line<'a> {
        let mut spans = Vec::new();
        let mut ranges = lit.iter().peekable();
        for part in &self.fragments {
            if part.space_before {
                spans.push(Span::styled(" ", normal));
            }
            let word = &text[part.bytes.clone()];
            while ranges
                .peek()
                .is_some_and(|range| range.end <= part.bytes.start)
            {
                ranges.next();
            }
            if ranges
                .peek()
                .is_none_or(|range| range.start >= part.bytes.end)
            {
                spans.push(Span::styled(word, normal));
                continue;
            }
            let mut run_start = 0;
            let mut run_style = normal;
            for (index, grapheme) in word.grapheme_indices(true) {
                let pos = part.bytes.start + index;
                while ranges.peek().is_some_and(|range| range.end <= pos) {
                    ranges.next();
                }
                let style = if ranges
                    .peek()
                    .is_some_and(|range| range.start < pos + grapheme.len())
                {
                    highlight
                } else {
                    normal
                };
                if style != run_style {
                    if run_start < index {
                        spans.push(Span::styled(&word[run_start..index], run_style));
                    }
                    run_start = index;
                    run_style = style;
                }
            }
            spans.push(Span::styled(&word[run_start..], run_style));
        }
        Line::from(spans)
    }
}

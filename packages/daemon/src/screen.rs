//! Plain-text rendering of a pane's scrollback, for the last screen a
//! sleeping pane keeps (`PaneSleep.screen`).
//!
//! A small terminal model, not an emulator: it applies what agent TUIs use
//! to draw (text with East Asian wide and zero-width characters, CR/LF/BS/
//! TAB, cursor moves and positioning, erase in line/display, insert/delete,
//! scroll regions and scroll up/down, save/restore, the alternate screen)
//! to a grid and drops everything else (colors, modes, titles) but the
//! faint and reverse-video styles placeholder text is drawn with. Good
//! enough to show the conversation's last screen and to tell whether an
//! agent's input box is up and what was typed in it (`dialog`); the live
//! pane is the real thing.
//!
//! What only the visible screen is wanted of is rendered from
//! [`screen_tail`], not the whole ring: cheap to copy under the ring's lock,
//! and rendered outside it.

/// Most lines a rendered screen keeps.
pub const SCREEN_LINES: usize = 200;
/// Most bytes a rendered screen keeps (after the line cap).
pub const SCREEN_BYTES: usize = 32 * 1024;

/// Fills the cell after a wide character; never rendered.
const WIDE_TAIL: char = '\u{FFFF}';

/// Cell styles kept: what tells placeholder text (Claude Code's `Try
/// "..."` and prompt suggestions: dim, at times with a reverse-video
/// cursor on the first letter) from typed text. Colors are dropped.
const FAINT: u8 = 1;
const INVERSE: u8 = 2;

/// A character and its style in one `u32` (a `char` needs 21 bits), so a
/// styled screen takes no more memory than a plain one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Cell(u32);

impl Cell {
    const BLANK: Cell = Cell(' ' as u32);

    fn new(ch: char, style: u8) -> Self {
        Cell(ch as u32 | u32::from(style) << 24)
    }

    fn ch(self) -> char {
        char::from_u32(self.0 & 0x1F_FFFF).unwrap_or(' ')
    }

    fn style(self) -> u8 {
        (self.0 >> 24) as u8
    }
}

/// Bytes of output [`screen_tail`] keeps per cell of the screen: room for
/// the colors and cursor moves a TUI draws a frame with.
const TAIL_BYTES_PER_CELL: usize = 16;
const TAIL_MIN: usize = 16 * 1024;
const TAIL_MAX: usize = 128 * 1024;

/// Cells a character takes: 2 for East Asian wide ones and emoji, 0 for
/// combining marks, joiners and variation selectors, else 1. A table of
/// the common ranges, not the whole of Unicode.
fn char_width(ch: char) -> usize {
    let code = ch as u32;
    if matches!(
        code,
        0x0300..=0x036F
            | 0x0483..=0x0489
            | 0x0591..=0x05BD
            | 0x0610..=0x061A
            | 0x064B..=0x065F
            | 0x200B..=0x200F
            | 0x20D0..=0x20FF
            | 0xFE00..=0xFE0F
            | 0xFE20..=0xFE2F
            | 0xE0100..=0xE01EF
    ) {
        return 0;
    }
    if matches!(
        code,
        0x1100..=0x115F
            | 0x231A..=0x231B
            | 0x2329..=0x232A
            | 0x23E9..=0x23EC
            | 0x23F0
            | 0x23F3
            | 0x25FD..=0x25FE
            | 0x2614..=0x2615
            | 0x2648..=0x2653
            | 0x267F
            | 0x2693
            | 0x26A1
            | 0x26AA..=0x26AB
            | 0x26BD..=0x26BE
            | 0x26C4..=0x26C5
            | 0x26CE
            | 0x26D4
            | 0x26EA
            | 0x26F2..=0x26F3
            | 0x26F5
            | 0x26FA
            | 0x26FD
            | 0x2705
            | 0x270A..=0x270B
            | 0x2728
            | 0x274C
            | 0x274E
            | 0x2753..=0x2755
            | 0x2757
            | 0x2795..=0x2797
            | 0x27B0
            | 0x27BF
            | 0x2B1B..=0x2B1C
            | 0x2B50
            | 0x2B55
            | 0x2E80..=0x303E
            | 0x3041..=0x33FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xA000..=0xA4CF
            | 0xA960..=0xA97F
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0xFE10..=0xFE19
            | 0xFE30..=0xFE6F
            | 0xFF00..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x1F004
            | 0x1F0CF
            | 0x1F18E
            | 0x1F191..=0x1F19A
            | 0x1F200..=0x1F251
            | 0x1F300..=0x1F64F
            | 0x1F680..=0x1F6FF
            | 0x1F7E0..=0x1F7EB
            | 0x1F90C..=0x1F9FF
            | 0x1FA70..=0x1FAFF
            | 0x20000..=0x3FFFD
    ) {
        2
    } else {
        1
    }
}

/// The last bytes of a pane's output that its visible `cols` x `rows`
/// screen is drawn from: about [`TAIL_BYTES_PER_CELL`] per cell, starting
/// just after a line feed (else at an escape), so the cut never lands
/// inside an escape sequence or a character. Copy this under the ring's
/// lock and render it with [`visible`] outside.
pub fn screen_tail(bytes: &std::collections::VecDeque<u8>, cols: u16, rows: u16) -> Vec<u8> {
    let want = (usize::from(cols.max(2)) * usize::from(rows.max(1)) * TAIL_BYTES_PER_CELL)
        .clamp(TAIL_MIN, TAIL_MAX);
    if bytes.len() <= want {
        return bytes.iter().copied().collect();
    }
    let cut = bytes.len() - want;
    let start = bytes
        .range(cut..)
        .position(|byte| *byte == b'\n')
        .map(|at| cut + at + 1)
        .or_else(|| {
            bytes
                .range(cut..)
                .position(|byte| *byte == 0x1b)
                .map(|at| cut + at)
        })
        .unwrap_or(bytes.len());
    bytes.range(start..).copied().collect()
}

#[derive(Debug, Clone)]
struct Grid {
    lines: Vec<Vec<Cell>>,
    row: usize,
    col: usize,
    cols: usize,
    rows: usize,
    saved: (usize, usize),
    /// The pen ESC 7 saved with the cursor, for ESC 8.
    saved_pen: u8,
    /// Scroll region (screen rows, inclusive) when it is not the whole screen.
    margins: Option<(usize, usize)>,
    /// The style text is drawn with now (SGR).
    pen: u8,
}

impl Grid {
    fn new(cols: u16, rows: u16) -> Self {
        Self {
            lines: vec![Vec::new()],
            row: 0,
            col: 0,
            cols: usize::from(cols.max(2)),
            rows: usize::from(rows.max(1)),
            saved: (0, 0),
            saved_pen: 0,
            margins: None,
            pen: 0,
        }
    }

    /// Make the whole screen exist as lines; returns its first line.
    fn screen_top(&mut self) -> usize {
        while self.lines.len() < self.rows {
            self.lines.push(Vec::new());
        }
        self.top()
    }

    /// The scroll region as screen rows, inclusive.
    fn region(&self) -> (usize, usize) {
        self.margins.unwrap_or((0, self.rows - 1))
    }

    /// Scroll the region up `count` lines (they leave the screen: this
    /// model only keeps scrollback that line feeds push out).
    fn scroll_up(&mut self, count: usize) {
        let top = self.screen_top();
        let (high, low) = self.region();
        for _ in 0..count.min(low - high + 1) {
            self.lines.remove(top + high);
            self.lines.insert(top + low, Vec::new());
        }
    }

    /// Scroll the region down `count` lines.
    fn scroll_down(&mut self, count: usize) {
        let top = self.screen_top();
        let (high, low) = self.region();
        for _ in 0..count.min(low - high + 1) {
            self.lines.remove(top + low);
            self.lines.insert(top + high, Vec::new());
        }
    }

    /// Insert (or delete) `count` lines at the cursor, inside the region:
    /// lines below the region stay put.
    fn shift_lines(&mut self, count: usize, insert: bool) {
        let top = self.screen_top();
        let (high, low) = self.region();
        let row = self.row;
        if !(top + high..=top + low).contains(&row) {
            return;
        }
        for _ in 0..count.min(top + low - row + 1) {
            if insert {
                self.lines.remove(top + low);
                self.lines.insert(row, Vec::new());
            } else {
                self.lines.remove(row);
                self.lines.insert(top + low, Vec::new());
            }
        }
    }

    /// First line of the visible screen; everything above is scrollback.
    fn top(&self) -> usize {
        self.lines.len().saturating_sub(self.rows)
    }

    fn ensure_row(&mut self) {
        while self.lines.len() <= self.row {
            self.lines.push(Vec::new());
        }
    }

    fn line(&mut self) -> &mut Vec<Cell> {
        self.ensure_row();
        &mut self.lines[self.row]
    }

    fn put(&mut self, ch: char) {
        let width = char_width(ch);
        if width == 0 {
            return;
        }
        if self.col + width > self.cols {
            self.line_feed();
            self.col = 0;
        }
        let (col, pen) = (self.col, self.pen);
        let line = self.line();
        if line.len() < col + width {
            line.resize(col + width, Cell::BLANK);
        }
        // Half of a wide character overwritten: the other half goes too.
        if line[col].ch() == WIDE_TAIL && col > 0 {
            line[col - 1] = Cell::BLANK;
        }
        if line
            .get(col + width)
            .is_some_and(|cell| cell.ch() == WIDE_TAIL)
        {
            line[col + width] = Cell::BLANK;
        }
        line[col] = Cell::new(ch, pen);
        if width == 2 {
            line[col + 1] = Cell::new(WIDE_TAIL, pen);
        }
        self.col += width;
    }

    fn line_feed(&mut self) {
        if let Some((_, low)) = self.margins {
            let top = self.screen_top();
            if self.row == top + low {
                self.scroll_up(1);
                return;
            }
            if self.row >= top + self.rows - 1 {
                return;
            }
        }
        self.row += 1;
        self.ensure_row();
    }

    /// ESC M: up a line, scrolling the region down at its top.
    fn reverse_index(&mut self) {
        let top = self.screen_top();
        let (high, _) = self.region();
        if self.row == top + high {
            self.scroll_down(1);
        } else if self.row > top {
            self.row -= 1;
        }
    }

    fn move_to(&mut self, row: usize, col: usize) {
        let top = self.top();
        self.row = top + row.min(self.rows - 1);
        self.col = col.min(self.cols - 1);
        self.ensure_row();
    }

    fn erase_line(&mut self, mode: u16) {
        let col = self.col;
        let line = self.line();
        match mode {
            0 => line.truncate(col),
            1 => {
                for cell in line.iter_mut().take(col + 1) {
                    *cell = Cell::BLANK;
                }
            }
            _ => line.clear(),
        }
    }

    fn erase_display(&mut self, mode: u16) {
        let top = self.top();
        match mode {
            0 => {
                self.erase_line(0);
                self.lines.truncate(self.row + 1);
            }
            1 => {
                for line in &mut self.lines[top..self.row] {
                    line.clear();
                }
                self.erase_line(1);
            }
            _ => {
                for line in &mut self.lines[top..] {
                    line.clear();
                }
            }
        }
    }

    fn render(&self) -> String {
        render_lines(
            self.lines
                .iter()
                .map(|line| line_text(line, false))
                .collect(),
        )
        .0
    }
}

/// A line's text without trailing blanks; with `typed`, placeholder text
/// blanked too: faint cells, and a reverse-video cell (a drawn cursor)
/// right before one.
fn line_text(line: &[Cell], typed: bool) -> String {
    let mut text = String::with_capacity(line.len());
    for (at, cell) in line.iter().enumerate() {
        let ch = cell.ch();
        if ch == WIDE_TAIL {
            continue;
        }
        let placeholder = typed
            && (cell.style() & FAINT != 0
                || cell.style() & INVERSE != 0
                    && line[at + 1..]
                        .iter()
                        .find(|next| next.ch() != WIDE_TAIL)
                        .is_some_and(|next| next.style() & FAINT != 0));
        text.push(if placeholder { ' ' } else { ch });
    }
    text.truncate(text.trim_end_matches(' ').len());
    text
}

/// Lines as one screen text: blank last lines dropped, capped at
/// [`SCREEN_LINES`] and [`SCREEN_BYTES`]; also how many of the lines the
/// caps left out at the top.
fn render_lines(mut lines: Vec<String>) -> (String, usize) {
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    let mut dropped = lines.len().saturating_sub(SCREEN_LINES);
    let mut text = lines[dropped..].join("\n");
    if text.len() > SCREEN_BYTES {
        let mut cut = text.len() - SCREEN_BYTES;
        while !text.is_char_boundary(cut) {
            cut += 1;
        }
        // Start on a whole line.
        let cut = text[cut..].find('\n').map_or(cut, |at| cut + at + 1);
        dropped += text[..cut].matches('\n').count();
        text.drain(..cut);
    }
    (text, dropped)
}

fn param(params: &[u16], index: usize, default: u16) -> u16 {
    match params.get(index) {
        Some(0) | None => default,
        Some(value) => *value,
    }
}

/// The pen after SGR `params` (`parts`: bit i set when parameter i came
/// after a colon): faint (2, off with 22) and reverse video (7, off with
/// 27) are kept, colors skipped with their arguments.
fn sgr(mut pen: u8, params: &[u16], parts: u64) -> u8 {
    let part = |index: usize| index < 64 && parts & (1 << index) != 0;
    let mut at = 0;
    while at < params.len() {
        let code = params[at];
        at += 1;
        match code {
            0 => pen = 0,
            2 => pen |= FAINT,
            22 => pen &= !FAINT,
            7 => pen |= INVERSE,
            27 => pen &= !INVERSE,
            // Extended colors: `5;n` or `2;r;g;b` (with semicolons), or
            // their colon-separated parts.
            38 | 48 | 58 if !part(at) => {
                at += match params.get(at) {
                    Some(5) => 2,
                    Some(2) => 4,
                    _ => 0,
                }
            }
            _ => {}
        }
        while part(at) {
            at += 1;
        }
    }
    pen
}

/// Render PTY output as the plain text a `cols` x `rows` terminal would
/// show, scrollback included, capped at [`SCREEN_LINES`] lines.
pub fn render(bytes: &[u8], cols: u16, rows: u16) -> String {
    // A pane asleep inside a full-screen program shows that program.
    draw(bytes, cols, rows).render()
}

/// The `rows` lines a `cols` x `rows` terminal shows now, without
/// scrollback: what is left of a prompt drawn over earlier output.
pub fn visible(bytes: &[u8], cols: u16, rows: u16) -> String {
    let mut term = Term::new(cols, rows);
    term.apply(&String::from_utf8_lossy(bytes));
    term.visible()
}

fn draw(bytes: &[u8], cols: u16, rows: u16) -> Grid {
    let mut term = Term::new(cols, rows);
    term.apply(&String::from_utf8_lossy(bytes));
    term.grid
}

/// Most lines of scrollback a [`Term`] keeps above its screen.
const TERM_SCROLLBACK: usize = 50;
/// An escape sequence still open after this many bytes is drawn anyway.
const PENDING_MAX: usize = 4096;

/// A screen kept up to date by feeding it a pane's output as it arrives:
/// unlike [`screen_tail`] it never loses what was drawn long ago (Claude
/// Code's input box, drawn once, under a spinner that has animated for
/// minutes). Bytes are drawn once the escape sequence or character they
/// end in is complete.
#[derive(Debug, Clone)]
pub struct Term {
    grid: Grid,
    /// The main screen while the alternate one is up: lines, row, column.
    alternate: Option<(Vec<Vec<Cell>>, usize, usize)>,
    /// Bytes ending in an unfinished escape sequence or character.
    pending: Vec<u8>,
    size: (u16, u16),
}

/// How much of `bytes` ends on a whole escape sequence and character.
fn complete_prefix(bytes: &[u8]) -> usize {
    let mut end = bytes.len();
    if let Some(esc) = bytes.iter().rposition(|byte| *byte == 0x1b) {
        let seq = &bytes[esc..];
        let complete = match seq.get(1) {
            None => false,
            Some(b'[') => seq[2..].iter().any(|byte| (0x40..=0x7e).contains(byte)),
            // Ended by BEL, or by ST (ESC \), whose ESC is then the last.
            Some(b']' | b'P' | b'_' | b'^' | b'X') => seq[2..].contains(&0x07),
            Some(b'(' | b')' | b'*' | b'+') => seq.len() >= 3,
            Some(_) => true,
        };
        if !complete && seq.len() < PENDING_MAX {
            end = esc;
        }
    }
    // A UTF-8 character cut short.
    for at in (end.saturating_sub(3)..end).rev() {
        let byte = bytes[at];
        if byte & 0xC0 == 0x80 {
            continue;
        }
        let need = match byte {
            0xC0..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF7 => 4,
            _ => 1,
        };
        if end - at < need {
            end = at;
        }
        break;
    }
    end
}

impl Term {
    pub fn new(cols: u16, rows: u16) -> Self {
        Self {
            grid: Grid::new(cols, rows),
            alternate: None,
            pending: Vec::new(),
            size: (cols, rows),
        }
    }

    /// The `cols` x `rows` it was made for.
    pub fn size(&self) -> (u16, u16) {
        self.size
    }

    /// Draw more of the pane's output.
    pub fn feed(&mut self, bytes: &[u8]) {
        self.pending.extend_from_slice(bytes);
        let ready = complete_prefix(&self.pending);
        let text: Vec<u8> = self.pending.drain(..ready).collect();
        self.apply(&String::from_utf8_lossy(&text));
        // Scrollback is not wanted of a live screen: keep a little.
        let extra = self.grid.top().saturating_sub(TERM_SCROLLBACK);
        if extra > 0 {
            self.grid.lines.drain(..extra);
            self.grid.row = self.grid.row.saturating_sub(extra);
            self.grid.saved.0 = self.grid.saved.0.saturating_sub(extra);
        }
    }

    /// The lines the screen shows now, as [`visible`] renders them.
    pub fn visible(&self) -> String {
        render_lines(self.screen_lines(false)).0
    }

    /// The rows of [`Term::visible`] (one per line of it) with placeholder
    /// text blanked: faint text, and a reverse-video cursor drawn on its
    /// first letter. What is left is text that was typed (or drawn plain).
    pub fn typed_rows(&self) -> Vec<String> {
        let (_, dropped) = render_lines(self.screen_lines(false));
        let mut rows = self.screen_lines(true);
        rows.drain(..dropped.min(rows.len()));
        rows
    }

    fn screen_lines(&self, typed: bool) -> Vec<String> {
        self.grid.lines[self.grid.top()..]
            .iter()
            .map(|line| line_text(line, typed))
            .collect()
    }

    fn apply(&mut self, text: &str) {
        let grid = &mut self.grid;
        let alternate = &mut self.alternate;
        let mut chars = text.chars().peekable();
        while let Some(ch) = chars.next() {
            match ch {
                '\x1b' => match chars.next() {
                    Some('[') => {
                        let mut private = false;
                        let mut params = vec![0u16];
                        // Parameters after a colon: parts of the one before
                        // (`38:2::r:g:b`).
                        let mut parts = 0u64;
                        let mut last = None;
                        for next in chars.by_ref() {
                            match next {
                                '0'..='9' => {
                                    let digit = next as u16 - '0' as u16;
                                    let slot = params.last_mut().expect("never empty");
                                    *slot = slot.saturating_mul(10).saturating_add(digit);
                                }
                                ';' => params.push(0),
                                ':' => {
                                    parts |= 1u64.checked_shl(params.len() as u32).unwrap_or(0);
                                    params.push(0);
                                }
                                '?' | '>' | '<' | '=' => private = true,
                                '@'..='~' => {
                                    last = Some(next);
                                    break;
                                }
                                _ => {}
                            }
                        }
                        let n = |index| usize::from(param(&params, index, 1));
                        match last {
                            Some('A') => {
                                let top = grid.top();
                                grid.row = grid.row.saturating_sub(n(0)).max(top);
                            }
                            Some('B') | Some('e') => {
                                grid.row += n(0);
                                grid.ensure_row();
                            }
                            Some('C') | Some('a') => {
                                grid.col = (grid.col + n(0)).min(grid.cols - 1)
                            }
                            Some('D') => grid.col = grid.col.saturating_sub(n(0)),
                            Some('E') => {
                                grid.row += n(0);
                                grid.col = 0;
                                grid.ensure_row();
                            }
                            Some('F') => {
                                let top = grid.top();
                                grid.row = grid.row.saturating_sub(n(0)).max(top);
                                grid.col = 0;
                            }
                            Some('G') | Some('`') => grid.col = (n(0) - 1).min(grid.cols - 1),
                            Some('d') => {
                                let col = grid.col;
                                grid.move_to(n(0) - 1, col);
                            }
                            Some('H') | Some('f') => grid.move_to(n(0) - 1, n(1) - 1),
                            Some('J') if !private => grid.erase_display(params[0]),
                            Some('K') if !private => grid.erase_line(params[0]),
                            Some('X') => {
                                let (col, count) = (grid.col, n(0));
                                let line = grid.line();
                                for cell in line.iter_mut().skip(col).take(count) {
                                    *cell = Cell::BLANK;
                                }
                            }
                            Some('P') => {
                                let (col, count) = (grid.col, n(0));
                                let line = grid.line();
                                if col < line.len() {
                                    let end = (col + count).min(line.len());
                                    line.drain(col..end);
                                }
                            }
                            Some('@') => {
                                let (col, count) = (grid.col, n(0));
                                let line = grid.line();
                                if col < line.len() {
                                    line.splice(col..col, std::iter::repeat_n(Cell::BLANK, count));
                                }
                            }
                            Some('L') => grid.shift_lines(n(0), true),
                            Some('M') => grid.shift_lines(n(0), false),
                            Some('S') if !private => grid.scroll_up(n(0)),
                            // With more parameters: a mouse tracking request.
                            Some('T') if !private && params.len() == 1 => grid.scroll_down(n(0)),
                            Some('r') if !private => {
                                let high = n(0) - 1;
                                let low = usize::from(param(&params, 1, 0))
                                    .min(grid.rows)
                                    .checked_sub(1)
                                    .unwrap_or(grid.rows - 1);
                                if high < low {
                                    grid.margins =
                                        (high > 0 || low < grid.rows - 1).then_some((high, low));
                                    grid.move_to(0, 0);
                                }
                            }
                            Some('m') if !private => grid.pen = sgr(grid.pen, &params, parts),
                            Some('s') if !private => grid.saved = (grid.row, grid.col),
                            Some('u') if !private => (grid.row, grid.col) = grid.saved,
                            Some('h') | Some('l') if private => {
                                let on = last == Some('h');
                                if params.iter().any(|mode| [47, 1047, 1049].contains(mode)) {
                                    grid.margins = None;
                                    if on && alternate.is_none() {
                                        let lines =
                                            std::mem::replace(&mut grid.lines, vec![Vec::new()]);
                                        *alternate = Some((lines, grid.row, grid.col));
                                        (grid.row, grid.col) = (0, 0);
                                    } else if !on {
                                        if let Some((lines, row, col)) = alternate.take() {
                                            grid.lines = lines;
                                            (grid.row, grid.col) = (row, col);
                                            grid.ensure_row();
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    // OSC, DCS, APC, PM, SOS: skip to BEL or ST.
                    Some(']' | 'P' | '_' | '^' | 'X') => {
                        while let Some(next) = chars.next() {
                            if next == '\x07'
                                || (next == '\x1b' && chars.next_if_eq(&'\\').is_some())
                            {
                                break;
                            }
                        }
                    }
                    Some('7') => {
                        grid.saved = (grid.row, grid.col);
                        grid.saved_pen = grid.pen;
                    }
                    Some('8') => {
                        (grid.row, grid.col) = grid.saved;
                        grid.pen = grid.saved_pen;
                    }
                    Some('D') => grid.line_feed(),
                    Some('E') => {
                        grid.line_feed();
                        grid.col = 0;
                    }
                    Some('M') => grid.reverse_index(),
                    // Charset designations take one more byte.
                    Some('(' | ')' | '*' | '+') => {
                        chars.next();
                    }
                    _ => {}
                },
                '\r' => grid.col = 0,
                '\n' | '\x0b' | '\x0c' => grid.line_feed(),
                '\x08' => grid.col = grid.col.saturating_sub(1),
                '\t' => grid.col = ((grid.col / 8 + 1) * 8).min(grid.cols - 1),
                ch if ch.is_control() => {}
                ch => grid.put(ch),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_lines_and_carriage_returns() {
        assert_eq!(render(b"one\r\ntwo\r\n", 80, 24), "one\ntwo");
        assert_eq!(
            render(b"progress 10%\rprogress 99%\r\n", 80, 24),
            "progress 99%"
        );
    }

    #[test]
    fn cursor_moves_and_erases_redraw_in_place() {
        // A TUI redraws its last two lines: up two, erase, write.
        let bytes = b"> hello\r\nthinking...\r\n\x1b[2A\x1b[2K> hello\r\n\x1b[2Kdone\r\n";
        assert_eq!(render(bytes, 80, 24), "> hello\ndone");
        // Claude Code draws runs of spaces as cursor-forward.
        assert_eq!(render(b"a\x1b[3Cb", 80, 24), "a   b");
        // Absolute positioning is relative to the visible screen.
        assert_eq!(
            render(b"\x1b[2J\x1b[1;1Htop\x1b[3;5Hthird", 80, 24),
            "top\n\n    third"
        );
    }

    #[test]
    fn colors_titles_and_modes_are_dropped() {
        let bytes = b"\x1b]0;title\x07\x1b[?25l\x1b[1;32mgreen\x1b[0m text\x1b[?25h";
        assert_eq!(render(bytes, 80, 24), "green text");
    }

    #[test]
    fn long_lines_wrap_and_output_keeps_the_last_lines() {
        assert_eq!(render(b"abcdef", 4, 24), "abcd\nef");
        let many: String = (0..500).map(|i| format!("line {i}\r\n")).collect();
        let screen = render(many.as_bytes(), 80, 24);
        assert_eq!(screen.lines().count(), SCREEN_LINES);
        assert!(screen.ends_with("line 499"));
        assert!(screen.starts_with("line 300\n"));
    }

    #[test]
    fn visible_leaves_out_scrollback_and_erased_lines() {
        let many: String = (0..30).map(|i| format!("line {i}\r\n")).collect();
        let screen = visible(many.as_bytes(), 80, 10);
        assert!(screen.starts_with("line 21\n"), "{screen}");
        assert!(screen.ends_with("line 29"));
        // A prompt erased by moving up and erasing to the end is gone.
        let bytes = b"keep\r\nprompt a\r\nprompt b\r\n\x1b[2A\r\x1b[Jafter\r\n";
        assert_eq!(visible(bytes, 80, 24), "keep\nafter");
    }

    #[test]
    fn alternate_screen_restores_the_main_screen() {
        let bytes = b"shell$ less\r\n\x1b[?1049hPAGER\x1b[?1049lshell$ ";
        assert_eq!(render(bytes, 80, 24), "shell$ less\nshell$");
    }

    #[test]
    fn wide_characters_take_two_cells_and_combining_marks_none() {
        // Two wide characters fill four of five columns; the next wraps.
        assert_eq!(
            render("\u{4F60}\u{597D}ab".as_bytes(), 5, 24),
            "\u{4F60}\u{597D}a\nb"
        );
        // A cursor position after a wide character counts both cells.
        assert_eq!(
            render("\u{1F600}x\x1b[1;4Hy".as_bytes(), 80, 24),
            "\u{1F600}xy"
        );
        // Overwriting half of one blanks the other half.
        assert_eq!(render("\u{4F60}\rz".as_bytes(), 80, 24), "z");
        assert_eq!(render("e\u{301}!".as_bytes(), 80, 24), "e!");
    }

    #[test]
    fn scroll_regions_and_scroll_up_down_keep_lines_outside_in_place() {
        // A 5-row screen with a status line on row 5 and a region of 1-4.
        let mut bytes = b"\x1b[5;1Hstatus\x1b[1;4r\x1b[1;1H".to_vec();
        for i in 0..6 {
            bytes.extend(format!("line {i}\r\n").as_bytes());
        }
        assert_eq!(visible(&bytes, 80, 5), "line 3\nline 4\nline 5\n\nstatus");
        // Scroll down inserts at the region top; up takes lines away again.
        let mut down = bytes.clone();
        down.extend(b"\x1b[T");
        assert_eq!(visible(&down, 80, 5), "\nline 3\nline 4\nline 5\nstatus");
        down.extend(b"\x1b[2S");
        assert_eq!(visible(&down, 80, 5), "line 4\nline 5\n\n\nstatus");
        // Reverse index at the region top scrolls it down.
        let mut reverse = bytes.clone();
        reverse.extend(b"\x1b[1;1H\x1bMtop");
        assert_eq!(
            visible(&reverse, 80, 5),
            "top\nline 3\nline 4\nline 5\nstatus"
        );
        // Insert line pushes lines off the screen's bottom, not its top.
        let mut insert = b"a\r\nb\r\nc\r\nd\r\ne\x1b[2;1H\x1b[L".to_vec();
        assert_eq!(visible(&insert, 80, 5), "a\n\nb\nc\nd");
        insert.extend(b"\x1b[2M");
        assert_eq!(visible(&insert, 80, 5), "a\nc\nd");
    }

    #[test]
    fn the_screen_tail_starts_after_a_line_feed() {
        let mut ring = std::collections::VecDeque::new();
        // Colored lines: cut anywhere, the tail would start mid-escape.
        for i in 0..4_000 {
            ring.extend(format!("\x1b[38;2;10;20;30mline {i}\x1b[0m\r\n").as_bytes());
        }
        let tail = screen_tail(&ring, 80, 24);
        assert!(tail.len() < ring.len());
        assert!(tail.len() <= TAIL_MIN.max(80 * 24 * TAIL_BYTES_PER_CELL));
        assert!(tail.starts_with(b"\x1b[38;2;"), "{:?}", &tail[..20]);
        let whole: Vec<u8> = ring.iter().copied().collect();
        assert_eq!(visible(&tail, 80, 24), visible(&whole, 80, 24));
        // Small rings are taken whole.
        let small: std::collections::VecDeque<u8> = b"abc".iter().copied().collect();
        assert_eq!(screen_tail(&small, 80, 24), b"abc");
        assert!(screen_tail(&ring, 400, 100).len() <= TAIL_MAX);
    }

    /// What a pane's output draws, fed in pieces cut anywhere (inside an
    /// escape sequence, an OSC title, a character), is what it draws whole.
    #[test]
    fn a_term_fed_in_pieces_draws_what_the_whole_draws() {
        let mut bytes = Vec::new();
        for i in 0..300 {
            bytes.extend(
                format!("\x1b]0;\u{25D0} title {i}\x07\x1b[38;2;1;2;3m\u{276F} l\u{00E4}ne {i} \u{4E2D}\x1b[m\r\n")
                    .as_bytes(),
            );
        }
        bytes.extend("\x1b[24;1H\u{273B} Baked\x1b]0;t\x1b\\x1b[3;5Hx".as_bytes());
        let whole = visible(&bytes, 40, 24);
        for size in [1, 2, 3, 5, 7, 64, 1000] {
            let mut term = Term::new(40, 24);
            for piece in bytes.chunks(size) {
                term.feed(piece);
            }
            assert_eq!(term.visible(), whole, "pieces of {size}");
        }
        // Scrollback is dropped, the screen is not.
        let mut term = Term::new(40, 24);
        term.feed(&bytes);
        assert!(term.grid.lines.len() <= 24 + TERM_SCROLLBACK + 1);
        // An escape sequence never finished is drawn after a while.
        assert_eq!(complete_prefix(b"ab\x1b[3"), 2);
        assert_eq!(complete_prefix(b"ab\x1b]0;title"), 2);
        assert_eq!(complete_prefix(b"ab\x1b]0;title\x07"), 12);
        assert_eq!(complete_prefix("ab\u{276F}".as_bytes()), 5);
        assert_eq!(complete_prefix(&"ab\u{276F}".as_bytes()[..4]), 2);
        let mut open = b"\x1b]0;".to_vec();
        open.resize(PENDING_MAX + 10, b'a');
        assert_eq!(complete_prefix(&open), open.len());
    }

    /// Placeholder text (dim, with a reverse-video cursor on its first
    /// letter) is left out of the typed rows; colors and the rest stay text.
    #[test]
    fn typed_rows_leave_out_dim_placeholder_text() {
        let mut term = Term::new(40, 6);
        term.feed(
            concat!(
                "\u{276F} \x1b[7mr\x1b[27m\x1b[2mun it in the background\x1b[22m\r\n",
                // Colors with a 2 among their arguments are no faint.
                "\x1b[38;2;2;2;2mplain\x1b[39m \x1b[38:2::2:2:2mtoo\x1b[m \x1b[38;5;2mX\r\n",
                // Typed text, its cursor (reverse video) after it.
                "\u{276F} typed\x1b[7m \x1b[27m\r\n",
                // Typed text with a dim completion after it.
                "/he\x1b[2mlp\x1b[0m \x1b[1;2mbold dim\x1b[22m back\r\n",
                // A cursor on typed text, and a wide dim character.
                "\x1b[7ma\x1b[mb \x1b[2m\u{4F60}\x1b[0m",
            )
            .as_bytes(),
        );
        assert_eq!(
            term.visible(),
            "\u{276F} run it in the background\nplain too X\n\u{276F} typed\n/help bold dim back\nab \u{4F60}"
        );
        assert_eq!(
            term.typed_rows(),
            vec![
                "\u{276F}",
                "plain too X",
                "\u{276F} typed",
                "/he            back",
                "ab"
            ]
        );
        // ESC 8 restores the style ESC 7 saved with the cursor.
        let mut term = Term::new(40, 2);
        term.feed(b"\x1b7\x1b[2mdim\x1b8typed");
        assert_eq!(term.typed_rows(), vec!["typed"]);
        assert_eq!(sgr(FAINT | INVERSE, &[0], 0), 0);
        assert_eq!(sgr(0, &[2, 7], 0), FAINT | INVERSE);
        assert_eq!(sgr(FAINT | INVERSE, &[22, 27], 0), 0);
        assert_eq!(sgr(0, &[48, 5, 2], 0), 0);
        // `38:2:...:2` and an unknown colon part: all of it skipped.
        assert_eq!(sgr(0, &[38, 2, 0, 1, 1, 2, 2], 0b11_1110), FAINT);
        assert_eq!(sgr(0, &[4, 2], 0b10), 0);
    }

    /// A spinner that animates for minutes pushes the input box out of
    /// the screen tail; a fed term still has it.
    #[test]
    fn a_term_keeps_what_was_drawn_before_a_long_animation() {
        let mut bytes =
            b"\x1b[2J\x1b[1;1Hconversation\r\n\x1b[28;1H----------\r\n> \r\n----------".to_vec();
        for i in 0..20_000 {
            bytes.extend(format!("\x1b[24;1H\u{273B} Working\u{2026} {i}s").as_bytes());
        }
        let ring: std::collections::VecDeque<u8> = bytes.iter().copied().collect();
        let tail = visible(&screen_tail(&ring, 100, 30), 100, 30);
        assert!(!tail.contains("> "), "{tail}");
        let mut term = Term::new(100, 30);
        for piece in bytes.chunks(4096) {
            term.feed(piece);
        }
        let shown = term.visible();
        assert!(shown.contains("----------\n>\n----------"), "{shown}");
        assert!(shown.contains("Working\u{2026} 19999s"), "{shown}");
    }
}

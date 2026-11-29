//! A bounded terminal screen. OS sessions are separate from parsing/rendering.
mod directory;
pub mod pty;
use std::collections::VecDeque;
pub const MAX_HISTORY: usize = 3000;
const MAX_CELLS: usize = 300_000;
pub const FG: u32 = 0xd4d4d4;
pub const BG: u32 = 0x181818;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Style {
    pub fg: u32,
    pub bg: u32,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    pub inverse: bool,
    pub hidden: bool,
}
impl Default for Style {
    fn default() -> Self {
        Self {
            fg: FG,
            bg: BG,
            bold: false,
            dim: false,
            italic: false,
            underline: false,
            inverse: false,
            hidden: false,
        }
    }
}
#[derive(Clone, Debug)]
pub struct Cell {
    pub text: String,
    pub style: Style,
    pub width: u8,
}
impl Cell {
    fn blank(style: Style) -> Self {
        Self {
            text: String::new(),
            style,
            width: 1,
        }
    }
}
#[derive(Clone, Debug)]
pub struct Line {
    pub cells: Vec<Cell>,
    pub wrapped: bool,
}
impl Line {
    fn blank(cols: usize, style: Style) -> Self {
        Self {
            cells: vec![Cell::blank(style); cols],
            wrapped: false,
        }
    }
    pub fn text(&self) -> String {
        let mut s = String::new();
        for c in &self.cells {
            if c.width != 0 {
                s.push_str(if c.text.is_empty() { " " } else { &c.text });
            }
        }
        s.trim_end().into()
    }
}
#[derive(Clone)]
struct Grid {
    lines: Vec<Line>,
    x: usize,
    y: usize,
    saved: (usize, usize, Style),
    wrap_pending: bool,
}
impl Grid {
    fn new(cols: usize, rows: usize) -> Self {
        Self {
            lines: (0..rows)
                .map(|_| Line::blank(cols, Style::default()))
                .collect(),
            x: 0,
            y: 0,
            saved: (0, 0, Style::default()),
            wrap_pending: false,
        }
    }
}
enum Parse {
    Text,
    Escape,
    Charset(u8),
    Csi(Vec<u8>),
    Osc(Vec<u8>, bool),
    Ignore(bool),
}
pub struct Screen {
    pub cols: usize,
    pub rows: usize,
    main: Grid,
    alt: Grid,
    pub alternate: bool,
    pub history: VecDeque<Line>,
    history_cells: usize,
    pub scrolled: u64,
    style: Style,
    top: usize,
    bottom: usize,
    origin: bool,
    autowrap: bool,
    insert: bool,
    pub cursor_visible: bool,
    pub application_cursor: bool,
    pub bracketed_paste: bool,
    pub mouse_mode: u16,
    pub mouse_sgr: bool,
    pub title: String,
    tabs: Vec<bool>,
    g0: bool,
    g1: bool,
    shift: bool,
    parse: Parse,
    utf8: Vec<u8>,
    replies: Vec<u8>,
}
impl Screen {
    pub fn new(cols: usize, rows: usize) -> Self {
        let (cols, rows) = (cols.clamp(10, 300), rows.clamp(2, 120));
        Self {
            cols,
            rows,
            main: Grid::new(cols, rows),
            alt: Grid::new(cols, rows),
            alternate: false,
            history: VecDeque::new(),
            history_cells: 0,
            scrolled: 0,
            style: Style::default(),
            top: 0,
            bottom: rows - 1,
            origin: false,
            autowrap: true,
            insert: false,
            cursor_visible: true,
            application_cursor: false,
            bracketed_paste: false,
            mouse_mode: 0,
            mouse_sgr: false,
            title: String::new(),
            tabs: (0..cols).map(|x| x > 0 && x % 8 == 0).collect(),
            g0: false,
            g1: false,
            shift: false,
            parse: Parse::Text,
            utf8: Vec::new(),
            replies: Vec::new(),
        }
    }
    fn grid(&self) -> &Grid {
        if self.alternate {
            &self.alt
        } else {
            &self.main
        }
    }
    fn grid_mut(&mut self) -> &mut Grid {
        if self.alternate {
            &mut self.alt
        } else {
            &mut self.main
        }
    }
    pub fn cursor(&self) -> (usize, usize) {
        (self.grid().x, self.grid().y)
    }
    pub fn history_len(&self) -> usize {
        if self.alternate {
            0
        } else {
            self.history.len()
        }
    }
    pub fn total_lines(&self) -> usize {
        self.history_len() + self.rows
    }
    pub fn line(&self, index: usize) -> Option<&Line> {
        let h = self.history_len();
        if index < h {
            self.history.get(index)
        } else {
            self.grid().lines.get(index - h)
        }
    }
    pub fn clear_history(&mut self) {
        self.history.clear();
        self.history_cells = 0;
    }
    fn remember(&mut self, line: Line) {
        self.scrolled = self.scrolled.wrapping_add(1);
        self.history_cells += line.cells.len();
        self.history.push_back(line);
        while self.history.len() > MAX_HISTORY || self.history_cells > MAX_CELLS {
            if let Some(line) = self.history.pop_front() {
                self.history_cells -= line.cells.len();
            }
        }
    }
    pub fn resize(&mut self, cols: usize, rows: usize) {
        let (cols, rows) = (cols.clamp(10, 300), rows.clamp(2, 120));
        if (cols, rows) == (self.cols, self.rows) {
            return;
        }
        let mut removed = Vec::new();
        for (index, g) in [&mut self.main, &mut self.alt].into_iter().enumerate() {
            while g.lines.len() > rows {
                if g.y >= rows {
                    g.y -= 1;
                    let line = g.lines.remove(0);
                    if index == 0 {
                        removed.push(line);
                    }
                } else {
                    g.lines.pop();
                }
            }
            while g.lines.len() < rows {
                g.lines.push(Line::blank(cols, Style::default()));
            }
            for line in &mut g.lines {
                line.cells.resize(cols, Cell::blank(Style::default()));
                line.cells.truncate(cols);
                Self::repair(line);
            }
            g.x = g.x.min(cols - 1);
            g.y = g.y.min(rows - 1);
            g.wrap_pending = false;
        }
        for line in removed {
            self.remember(line);
        }
        self.cols = cols;
        self.rows = rows;
        self.top = 0;
        self.bottom = rows - 1;
        self.tabs = (0..cols).map(|x| x > 0 && x % 8 == 0).collect();
    }
    fn repair(line: &mut Line) {
        for x in 0..line.cells.len() {
            let w = line.cells[x].width;
            if (w == 0 && (x == 0 || line.cells[x - 1].width != 2))
                || (w == 2 && (x + 1 == line.cells.len() || line.cells[x + 1].width != 0))
            {
                line.cells[x] = Cell::blank(line.cells[x].style);
            }
        }
    }
    fn scroll_up(&mut self, count: usize) {
        for _ in 0..count.min(self.bottom - self.top + 1) {
            let (top, bottom, cols, style) = (self.top, self.bottom, self.cols, self.style);
            let line = self.grid_mut().lines.remove(top);
            self.grid_mut()
                .lines
                .insert(bottom, Line::blank(cols, style));
            if !self.alternate && top == 0 && bottom == self.rows - 1 {
                self.remember(line);
            }
        }
    }
    fn scroll_down(&mut self, count: usize) {
        for _ in 0..count.min(self.bottom - self.top + 1) {
            let (top, bottom, cols, style) = (self.top, self.bottom, self.cols, self.style);
            self.grid_mut().lines.remove(bottom);
            self.grid_mut().lines.insert(top, Line::blank(cols, style));
        }
    }
    fn newline(&mut self) {
        self.grid_mut().wrap_pending = false;
        let y = self.grid().y;
        if y == self.bottom {
            self.scroll_up(1);
        } else {
            self.grid_mut().y = (y + 1).min(self.rows - 1);
        }
    }
    fn save(&mut self) {
        let (x, y) = self.cursor();
        let style = self.style;
        self.grid_mut().saved = (x, y, style);
    }
    fn restore(&mut self) {
        let (x, y, style) = self.grid().saved;
        self.move_to(x, y);
        self.style = style;
    }
    fn move_to(&mut self, x: usize, y: usize) {
        let (cols, rows) = (self.cols, self.rows);
        let g = self.grid_mut();
        g.x = x.min(cols - 1);
        g.y = y.min(rows - 1);
        g.wrap_pending = false;
    }
    fn erase(&mut self, y: usize, start: usize, end: usize) {
        let style = self.style;
        let cols = self.cols;
        let row = &mut self.grid_mut().lines[y];
        let mut start = start.min(cols);
        let mut end = end.min(cols);
        if start < cols && row.cells[start].width == 0 {
            start = start.saturating_sub(1);
        }
        if end > 0 && end < cols && row.cells[end - 1].width == 2 {
            end += 1;
        }
        for c in &mut row.cells[start..end] {
            *c = Cell::blank(style);
        }
        row.wrapped = false;
    }
    fn put(&mut self, mut ch: char) {
        if if self.shift { self.g1 } else { self.g0 } {
            ch = match ch {
                'j' => '┘',
                'k' => '┐',
                'l' => '┌',
                'm' => '└',
                'n' => '┼',
                'q' => '─',
                't' => '├',
                'u' => '┤',
                'v' => '┴',
                'w' => '┬',
                'x' => '│',
                _ => ch,
            };
        }
        let width = width(ch);
        if width == 0 {
            let (x, y) = self.cursor();
            let x = if self.grid().wrap_pending {
                x
            } else {
                x.saturating_sub(1)
            };
            let line = &mut self.grid_mut().lines[y];
            let x = if line.cells[x].width == 0 {
                x.saturating_sub(1)
            } else {
                x
            };
            if !line.cells[x].text.is_empty() && line.cells[x].text.len() < 128 {
                line.cells[x].text.push(ch);
            }
            return;
        }
        if self.grid().wrap_pending && self.autowrap {
            let y = self.grid().y;
            self.grid_mut().lines[y].wrapped = true;
            self.grid_mut().x = 0;
            self.newline();
        }
        if width == 2 && self.grid().x == self.cols - 1 {
            if self.autowrap {
                let y = self.grid().y;
                self.grid_mut().lines[y].wrapped = true;
                self.grid_mut().x = 0;
                self.newline();
            } else {
                return;
            }
        }
        let (x, y) = self.cursor();
        if self.insert {
            let cols = self.cols;
            let style = self.style;
            let row = &mut self.grid_mut().lines[y];
            for _ in 0..width {
                row.cells.insert(x, Cell::blank(style));
                row.cells.truncate(cols);
            }
            Self::repair(row);
        }
        self.erase(y, x, x + width);
        let style = self.style;
        let line = &mut self.grid_mut().lines[y];
        line.cells[x] = Cell {
            text: ch.to_string(),
            style,
            width: width as u8,
        };
        if width == 2 {
            line.cells[x + 1] = Cell {
                text: String::new(),
                style,
                width: 0,
            };
        }
        let next = x + width;
        if next >= self.cols {
            self.grid_mut().x = self.cols - 1;
            self.grid_mut().wrap_pending = true;
        } else {
            self.grid_mut().x = next;
            self.grid_mut().wrap_pending = false;
        }
    }
    fn text_byte(&mut self, b: u8) {
        if b < 0x80 {
            if !self.utf8.is_empty() {
                self.utf8.clear();
                self.put('�');
            }
            match b {
                0x1b => self.parse = Parse::Escape,
                b'\r' => {
                    self.grid_mut().x = 0;
                    self.grid_mut().wrap_pending = false;
                }
                b'\n' | 0x0b | 0x0c => self.newline(),
                8 => {
                    let x = self.grid().x;
                    self.grid_mut().x = x.saturating_sub(1);
                    self.grid_mut().wrap_pending = false;
                }
                b'\t' => {
                    let x = self.grid().x;
                    let next = (x + 1..self.cols)
                        .find(|&x| self.tabs[x])
                        .unwrap_or(self.cols - 1);
                    let y = self.grid().y;
                    self.move_to(next, y);
                }
                0x0e => self.shift = true,
                0x0f => self.shift = false,
                0..=31 | 127 => {}
                _ => self.put(b as char),
            }
            return;
        }
        self.utf8.push(b);
        match std::str::from_utf8(&self.utf8) {
            Ok(text) => {
                let chars: Vec<_> = text.chars().collect();
                self.utf8.clear();
                for c in chars {
                    self.put(c);
                }
            }
            Err(e) if e.error_len().is_none() && self.utf8.len() < 4 => {}
            Err(_) => {
                self.utf8.clear();
                self.put('�');
            }
        }
    }
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<u8> {
        for &b in bytes {
            let state = std::mem::replace(&mut self.parse, Parse::Text);
            match state {
                Parse::Text => self.text_byte(b),
                Parse::Escape => match b {
                    b'[' => self.parse = Parse::Csi(Vec::new()),
                    b']' => self.parse = Parse::Osc(Vec::new(), false),
                    b'P' | b'_' | b'^' | b'X' => self.parse = Parse::Ignore(false),
                    b'(' | b')' => self.parse = Parse::Charset(b),
                    b'7' => self.save(),
                    b'8' => self.restore(),
                    b'D' => self.newline(),
                    b'E' => {
                        self.grid_mut().x = 0;
                        self.newline();
                    }
                    b'M' => {
                        let y = self.grid().y;
                        if y == self.top {
                            self.scroll_down(1);
                        } else {
                            self.grid_mut().y = y.saturating_sub(1);
                        }
                    }
                    b'H' => {
                        let x = self.grid().x;
                        self.tabs[x] = true;
                    }
                    b'c' => *self = Self::new(self.cols, self.rows),
                    b'=' | b'>' => {}
                    0x1b => self.parse = Parse::Escape,
                    _ => {}
                },
                Parse::Charset(which) => {
                    if which == b'(' {
                        self.g0 = b == b'0';
                    } else {
                        self.g1 = b == b'0';
                    }
                }
                Parse::Csi(mut data) => {
                    if b == 0x1b {
                        self.parse = Parse::Escape;
                    } else if (0x40..=0x7e).contains(&b) {
                        self.csi(&data, b);
                    } else if b == 0x18 || b == 0x1a {
                    } else if data.len() < 4096 {
                        data.push(b);
                        self.parse = Parse::Csi(data);
                    }
                }
                Parse::Osc(mut data, esc) => {
                    if b == 7 || (esc && b == b'\\') {
                        self.osc(&data);
                    } else if data.len() < 4096 {
                        if esc {
                            data.push(0x1b);
                        }
                        if b != 0x1b {
                            data.push(b);
                        }
                        self.parse = Parse::Osc(data, b == 0x1b);
                    } else {
                        self.parse = Parse::Ignore(b == 0x1b);
                    }
                }
                Parse::Ignore(esc) => {
                    if b != 7 && !(esc && b == b'\\') {
                        self.parse = Parse::Ignore(b == 0x1b);
                    }
                }
            }
        }
        std::mem::take(&mut self.replies)
    }
    fn osc(&mut self, data: &[u8]) {
        let text = String::from_utf8_lossy(data);
        if let Some((kind, title)) = text.split_once(';') {
            if matches!(kind, "0" | "2") {
                self.title = title
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(120)
                    .collect();
            }
        }
    }
    fn csi(&mut self, data: &[u8], command: u8) {
        let private = data.first() == Some(&b'?');
        let secondary = data.first() == Some(&b'>');
        let data = if private || secondary {
            &data[1..]
        } else {
            data
        };
        let raw = String::from_utf8_lossy(data);
        let params: Vec<usize> = raw
            .split([';', ':'])
            .take(128)
            .map(|s| s.parse::<usize>().unwrap_or(0).min(1_000_000))
            .collect();
        let p = |i: usize, default: usize| {
            params
                .get(i)
                .copied()
                .filter(|n| *n != 0)
                .unwrap_or(default)
        };
        let (x, y) = self.cursor();
        let n = p(0, 1);
        match command {
            b'A' => self.move_to(
                x,
                y.saturating_sub(n)
                    .max(if self.origin { self.top } else { 0 }),
            ),
            b'B' | b'e' => self.move_to(
                x,
                (y + n).min(if self.origin {
                    self.bottom
                } else {
                    self.rows - 1
                }),
            ),
            b'C' | b'a' => self.move_to(x + n, y),
            b'D' => self.move_to(x.saturating_sub(n), y),
            b'E' => self.move_to(0, y + n),
            b'F' => self.move_to(0, y.saturating_sub(n)),
            b'G' | b'`' => self.move_to(n - 1, y),
            b'd' => self.move_to(
                x,
                (n - 1 + if self.origin { self.top } else { 0 }).min(if self.origin {
                    self.bottom
                } else {
                    self.rows - 1
                }),
            ),
            b'H' | b'f' => self.move_to(
                p(1, 1) - 1,
                (n - 1 + if self.origin { self.top } else { 0 }).min(if self.origin {
                    self.bottom
                } else {
                    self.rows - 1
                }),
            ),
            b'J' => match params[0] {
                0 => {
                    self.erase(y, x, self.cols);
                    for row in y + 1..self.rows {
                        self.erase(row, 0, self.cols);
                    }
                }
                1 => {
                    for row in 0..y {
                        self.erase(row, 0, self.cols);
                    }
                    self.erase(y, 0, x + 1);
                }
                2 => {
                    for row in 0..self.rows {
                        self.erase(row, 0, self.cols);
                    }
                }
                3 => self.clear_history(),
                _ => {}
            },
            b'K' => match params[0] {
                0 => self.erase(y, x, self.cols),
                1 => self.erase(y, 0, x + 1),
                2 => self.erase(y, 0, self.cols),
                _ => {}
            },
            b'X' => self.erase(y, x, x.saturating_add(n)),
            b'@' | b'P' => {
                let (cols, style) = (self.cols, self.style);
                let line = &mut self.grid_mut().lines[y];
                let n = n.min(cols - x);
                if command == b'@' {
                    for _ in 0..n {
                        line.cells.insert(x, Cell::blank(style));
                    }
                    line.cells.truncate(cols);
                } else {
                    line.cells.drain(x..x + n);
                    line.cells.resize(cols, Cell::blank(style));
                }
                Self::repair(line);
            }
            b'L' | b'M' => {
                if y >= self.top && y <= self.bottom {
                    let (bottom, cols, style) = (self.bottom, self.cols, self.style);
                    for _ in 0..n.min(bottom - y + 1) {
                        let g = self.grid_mut();
                        if command == b'L' {
                            g.lines.remove(bottom);
                            g.lines.insert(y, Line::blank(cols, style));
                        } else {
                            g.lines.remove(y);
                            g.lines.insert(bottom, Line::blank(cols, style));
                        }
                    }
                }
            }
            b'S' => self.scroll_up(n),
            b'T' => self.scroll_down(n),
            b'r' if !private => {
                let top = n - 1;
                let bottom = p(1, self.rows) - 1;
                if top < bottom && bottom < self.rows {
                    self.top = top;
                    self.bottom = bottom;
                    self.move_to(0, if self.origin { top } else { 0 });
                }
            }
            b's' => self.save(),
            b'u' => self.restore(),
            b'g' => {
                if params[0] == 3 {
                    self.tabs.fill(false);
                } else {
                    self.tabs[x] = false;
                }
            }
            b'h' | b'l' => {
                let enabled = command == b'h';
                for &mode in &params {
                    if private {
                        match mode {
                            1 => self.application_cursor = enabled,
                            6 => {
                                self.origin = enabled;
                                self.move_to(0, if enabled { self.top } else { 0 });
                            }
                            7 => self.autowrap = enabled,
                            25 => self.cursor_visible = enabled,
                            47 | 1047 | 1049 => {
                                if enabled != self.alternate {
                                    if enabled {
                                        if mode == 1049 {
                                            self.save();
                                        }
                                        self.alt = Grid::new(self.cols, self.rows);
                                    }
                                    self.alternate = enabled;
                                    self.top = 0;
                                    self.bottom = self.rows - 1;
                                    if !enabled && mode == 1049 {
                                        self.restore();
                                    }
                                }
                            }
                            1048 => {
                                if enabled {
                                    self.save()
                                } else {
                                    self.restore()
                                }
                            }
                            1000 | 1002 | 1003 => {
                                self.mouse_mode = if enabled { mode as u16 } else { 0 }
                            }
                            1006 => self.mouse_sgr = enabled,
                            2004 => self.bracketed_paste = enabled,
                            _ => {}
                        }
                    } else if mode == 4 {
                        self.insert = enabled;
                    }
                }
            }
            b'm' => self.sgr(&params),
            b'n' if params[0] == 5 => self.replies.extend_from_slice(b"\x1b[0n"),
            b'n' if params[0] == 6 => self.replies.extend_from_slice(
                format!(
                    "\x1b[{};{}R",
                    y.saturating_sub(if self.origin { self.top } else { 0 }) + 1,
                    x + 1
                )
                .as_bytes(),
            ),
            b'c' => self.replies.extend_from_slice(if secondary {
                b"\x1b[>0;1;0c"
            } else {
                b"\x1b[?1;2c"
            }),
            _ => {}
        }
    }
    fn sgr(&mut self, p: &[usize]) {
        let mut i = 0;
        while i < p.len() {
            let n = p[i];
            match n {
                0 => self.style = Style::default(),
                1 => self.style.bold = true,
                2 => self.style.dim = true,
                3 => self.style.italic = true,
                4 => self.style.underline = true,
                7 => self.style.inverse = true,
                8 => self.style.hidden = true,
                22 => {
                    self.style.bold = false;
                    self.style.dim = false;
                }
                23 => self.style.italic = false,
                24 => self.style.underline = false,
                27 => self.style.inverse = false,
                28 => self.style.hidden = false,
                30..=37 => self.style.fg = color((n - 30) as u8),
                40..=47 => self.style.bg = color((n - 40) as u8),
                90..=97 => self.style.fg = color((n - 90 + 8) as u8),
                100..=107 => self.style.bg = color((n - 100 + 8) as u8),
                39 => self.style.fg = FG,
                49 => self.style.bg = BG,
                38 | 48 => {
                    let value = if p.get(i + 1) == Some(&5) {
                        let value = p.get(i + 2).map(|n| color((*n).min(255) as u8));
                        i += 2;
                        value
                    } else if p.get(i + 1) == Some(&2) && i + 4 < p.len() {
                        let value = ((p[i + 2].min(255) as u32) << 16)
                            | ((p[i + 3].min(255) as u32) << 8)
                            | p[i + 4].min(255) as u32;
                        i += 4;
                        Some(value)
                    } else {
                        None
                    };
                    if let Some(value) = value {
                        if n == 38 {
                            self.style.fg = value;
                        } else {
                            self.style.bg = value;
                        }
                    }
                }
                _ => {}
            }
            i += 1;
        }
    }
    pub fn selected_text(&self, a: (usize, usize), b: (usize, usize)) -> String {
        let (a, b) = if a <= b { (a, b) } else { (b, a) };
        let mut out = String::new();
        for y in a.0..=b.0.min(self.total_lines().saturating_sub(1)) {
            if let Some(line) = self.line(y) {
                let start = if y == a.0 { a.1 } else { 0 };
                let end = if y == b.0 { b.1 } else { line.cells.len() };
                let mut part = String::new();
                for c in line.cells.iter().take(end).skip(start) {
                    if c.width != 0 {
                        part.push_str(if c.text.is_empty() { " " } else { &c.text });
                    }
                }
                out.push_str(part.trim_end());
                if y < b.0 && !line.wrapped {
                    out.push('\n');
                }
            }
        }
        out
    }
    pub fn paste(&self, text: &str) -> Vec<u8> {
        let clean: String = text
            .chars()
            .filter(|c| *c != '\x1b' && (!c.is_control() || matches!(*c, '\n' | '\r' | '\t')))
            .collect();
        let clean = clean.replace("\r\n", "\n").replace('\r', "\n");
        if self.bracketed_paste {
            format!("\x1b[200~{clean}\x1b[201~").into_bytes()
        } else {
            clean.replace('\n', "\r").into_bytes()
        }
    }
    pub fn key(&self, key: &str, shift: bool, control: bool, alt: bool) -> Option<Vec<u8>> {
        let mods = 1 + usize::from(shift) + usize::from(alt) * 2 + usize::from(control) * 4;
        let arrow = match key {
            "up" => Some('A'),
            "down" => Some('B'),
            "right" => Some('C'),
            "left" => Some('D'),
            "home" => Some('H'),
            "end" => Some('F'),
            _ => None,
        };
        if let Some(c) = arrow {
            return Some(
                if mods != 1 {
                    format!("\x1b[1;{mods}{c}")
                } else if self.application_cursor {
                    format!("\x1bO{c}")
                } else {
                    format!("\x1b[{c}")
                }
                .into_bytes(),
            );
        }
        let tilde = match key {
            "insert" => Some(2),
            "delete" => Some(3),
            "pageup" => Some(5),
            "pagedown" => Some(6),
            "f5" => Some(15),
            "f6" => Some(17),
            "f7" => Some(18),
            "f8" => Some(19),
            "f9" => Some(20),
            "f10" => Some(21),
            "f11" => Some(23),
            "f12" => Some(24),
            _ => None,
        };
        if let Some(n) = tilde {
            return Some(
                if mods == 1 {
                    format!("\x1b[{n}~")
                } else {
                    format!("\x1b[{n};{mods}~")
                }
                .into_bytes(),
            );
        }
        if matches!(key, "f1" | "f2" | "f3" | "f4") {
            let c = (b'P' + key.as_bytes()[1] - b'1') as char;
            return Some(
                if mods == 1 {
                    format!("\x1bO{c}")
                } else {
                    format!("\x1b[1;{mods}{c}")
                }
                .into_bytes(),
            );
        }
        if control && key == "backspace" {
            return Some(vec![23]);
        }
        if control && (key.chars().count() == 1 || key == "space") {
            let c = if key == "space" {
                ' '
            } else {
                key.chars().next()?
            };
            let byte = match c {
                'a'..='z' => (c as u8 - b'a') + 1,
                'A'..='Z' => (c as u8 - b'A') + 1,
                ' ' | '@' => 0,
                '[' => 27,
                '\\' => 28,
                ']' => 29,
                '^' => 30,
                '_' => 31,
                '?' => 127,
                _ => return None,
            };
            return Some(vec![byte]);
        }
        match key {
            "enter" => Some(vec![b'\r']),
            "tab" => Some(if shift {
                b"\x1b[Z".to_vec()
            } else {
                vec![b'\t']
            }),
            "backspace" => Some(if alt { vec![27, 127] } else { vec![127] }),
            "escape" => Some(vec![27]),
            _ if alt && key.chars().count() == 1 => {
                let mut b = vec![27];
                b.extend_from_slice(key.as_bytes());
                Some(b)
            }
            _ => None,
        }
    }
    pub fn mouse(
        &self,
        button: u8,
        x: usize,
        y: usize,
        release: bool,
        shift: bool,
        alt: bool,
        control: bool,
    ) -> Vec<u8> {
        let b = button + u8::from(shift) * 4 + u8::from(alt) * 8 + u8::from(control) * 16;
        if self.mouse_sgr {
            format!(
                "\x1b[<{b};{};{}{}",
                x + 1,
                y + 1,
                if release { 'm' } else { 'M' }
            )
            .into_bytes()
        } else {
            vec![
                27,
                b'[',
                b'M',
                32 + if release { 3 } else { b },
                32 + (x + 1).min(223) as u8,
                32 + (y + 1).min(223) as u8,
            ]
        }
    }
}
pub fn color(n: u8) -> u32 {
    const BASIC: [u32; 16] = [
        0x0c0c0c, 0xc50f1f, 0x13a10e, 0xc19c00, 0x0037da, 0x881798, 0x3a96dd, 0xcccccc, 0x767676,
        0xe74856, 0x16c60c, 0xf9f1a5, 0x3b78ff, 0xb4009e, 0x61d6d6, 0xf2f2f2,
    ];
    if n < 16 {
        BASIC[n as usize]
    } else if n >= 232 {
        let c = 8 + (u32::from(n) - 232) * 10;
        (c << 16) | (c << 8) | c
    } else {
        let n = u32::from(n) - 16;
        let level = |v: u32| if v == 0 { 0 } else { 55 + 40 * v };
        (level(n / 36) << 16) | (level(n / 6 % 6) << 8) | level(n % 6)
    }
}
fn width(ch: char) -> usize {
    use std::ffi::{c_int, c_void};
    unsafe extern "C" {
        fn newlocale(mask: c_int, name: *const std::ffi::c_char, base: *mut c_void) -> *mut c_void;
        fn wcwidth_l(ch: c_int, locale: *mut c_void) -> c_int;
    }
    static LOCALE: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    let locale = *LOCALE.get_or_init(|| unsafe {
        newlocale(4, c"en_US.UTF-8".as_ptr(), std::ptr::null_mut()) as usize
    });
    if locale != 0 {
        let width = unsafe { wcwidth_l(ch as c_int, locale as *mut c_void) };
        if width >= 0 {
            return (width as usize).min(2);
        }
    }
    if matches!(ch as u32,0x300..=0x36f|0xfe00..=0xfe0f|0x200d) {
        0
    } else if matches!(ch as u32,0x1100..=0x115f|0x2e80..=0xa4cf|0xac00..=0xd7a3|0xf900..=0xfaff|0xfe10..=0xfe6f|0xff01..=0xff60|0x1f000..=0x1faff)
    {
        2
    } else {
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn carriage_return_erase_and_fragmented_sequences_render_prompt_redraws() {
        let mut s = Screen::new(20, 3);
        for byte in b"abcdef\r\x1b[2Kxy\x1b[1D!" {
            s.feed(&[*byte]);
        }
        assert_eq!(s.line(0).unwrap().text(), "x!");
        assert_eq!(s.cursor(), (2, 0));
    }
    #[test]
    fn utf8_combining_and_wide_characters_survive_arbitrary_byte_boundaries() {
        let mut s = Screen::new(20, 3);
        for byte in "e\u{301}猫😀".as_bytes() {
            s.feed(&[*byte]);
        }
        assert_eq!(s.line(0).unwrap().text(), "e\u{301}猫😀");
        assert_eq!(s.cursor(), (5, 0));
        assert_eq!(s.line(0).unwrap().cells[2].width, 0);
    }
    #[test]
    fn scrolling_is_bounded_and_alternate_screen_restores_main_buffer() {
        let mut s = Screen::new(10, 2);
        s.feed(b"a\r\nb\r\nc");
        assert_eq!(s.history_len(), 1);
        assert_eq!(s.line(0).unwrap().text(), "a");
        s.feed(b"\x1b[?1049hALT\r\nFULL\x1b[?1049l");
        assert_eq!(s.line(1).unwrap().text(), "b");
        assert_eq!(s.line(2).unwrap().text(), "c");
        assert_eq!(s.cursor(), (1, 1));
        for _ in 0..MAX_HISTORY + 30 {
            s.feed(b"x\r\n");
        }
        assert!(s.history.len() <= MAX_HISTORY);
        assert!(s.history_cells <= MAX_CELLS);
    }
    #[test]
    fn ansi_16_256_and_true_colors_and_style_reset_are_preserved() {
        let mut s = Screen::new(20, 3);
        s.feed(b"\x1b[1;31mA\x1b[38;2;1;2;3mB\x1b[48;5;196mC\x1b[0mD");
        let c = &s.line(0).unwrap().cells;
        assert!(c[0].style.bold);
        assert_eq!(c[0].style.fg, color(1));
        assert_eq!(c[1].style.fg, 0x010203);
        assert_eq!(c[2].style.bg, 0xff0000);
        assert_eq!(c[3].style, Style::default());
    }
    #[test]
    fn cursor_queries_margins_save_restore_and_scroll_regions_are_bounded() {
        let mut s = Screen::new(10, 4);
        s.feed(b"\x1b7\x1b[2;4r\x1b[?6h\x1b8");
        assert_eq!(s.feed(b"\x1b[6n"), b"\x1b[1;1R");
        s.feed(b"\x1b[999999999999;9999999999H");
        let (x, y) = s.cursor();
        assert!(x < 10 && y < 4);
        assert_eq!(s.feed(b"\x1b[5n"), b"\x1b[0n");
    }
    #[test]
    fn insert_delete_and_erase_do_not_leave_half_a_wide_character() {
        let mut s = Screen::new(10, 3);
        s.feed("猫AB".as_bytes());
        s.feed(b"\x1b[2G\x1b[X");
        assert_eq!(s.line(0).unwrap().cells[0].width, 1);
        assert_eq!(s.line(0).unwrap().cells[1].width, 1);
        s.feed(b"\x1b[3G\x1b[@Z\x1b[P");
        assert_eq!(s.line(0).unwrap().text(), "  ZB");
    }
    #[test]
    fn wrapped_text_copies_without_artificial_newlines() {
        let mut s = Screen::new(10, 3);
        s.feed(b"0123456789abc\r\nnext");
        assert_eq!(s.selected_text((0, 0), (1, 3)), "0123456789abc");
        assert_eq!(s.selected_text((2, 4), (0, 0)), "0123456789abc\nnext");
    }
    #[test]
    fn escape_output_cannot_change_clipboard_and_oversized_strings_are_bounded() {
        let mut s = Screen::new(10, 3);
        s.feed(b"\x1b]52;c;not-a-clipboard\x07\x1b]2;hello\x1b\\X");
        assert_eq!(s.title, "hello");
        assert_eq!(s.line(0).unwrap().text(), "X");
        s.feed(b"\x1b]2;");
        s.feed(&vec![b'a'; 50_000]);
        s.feed(b"\x07Y");
        assert_eq!(s.title, "hello");
        assert!(s.line(0).unwrap().text().ends_with('Y'));
    }
    #[test]
    fn bracketed_paste_filters_control_sequences_and_preserves_unicode() {
        let mut s = Screen::new(10, 3);
        s.feed(b"\x1b[?2004h");
        assert_eq!(
            s.paste("猫\r\n\x1b[201~bad\x03"),
            "\x1b[200~猫\n[201~bad\x1b[201~".as_bytes()
        );
        s.feed(b"\x1b[?2004l");
        assert_eq!(s.paste("one\ntwo"), b"one\rtwo");
    }
    #[test]
    fn keyboard_supports_interrupt_eof_arrows_function_keys_and_modifiers() {
        let mut s = Screen::new(10, 3);
        assert_eq!(s.key("c", false, true, false).unwrap(), [3]);
        assert_eq!(s.key("d", false, true, false).unwrap(), [4]);
        assert_eq!(s.key("space", false, true, false).unwrap(), [0]);
        assert_eq!(s.key("enter", false, true, false).unwrap(), [13]);
        assert_eq!(s.key("up", false, false, false).unwrap(), b"\x1b[A");
        s.feed(b"\x1b[?1h");
        assert_eq!(s.key("up", false, false, false).unwrap(), b"\x1bOA");
        assert_eq!(s.key("left", false, true, false).unwrap(), b"\x1b[1;5D");
        assert_eq!(s.key("f12", false, false, false).unwrap(), b"\x1b[24~");
    }
    #[test]
    fn resize_and_reset_keep_cursors_and_wide_cells_valid() {
        let mut s = Screen::new(20, 5);
        s.feed(b"line\r\nlast");
        s.resize(10, 3);
        assert_eq!(s.history_len(), 0);
        assert_eq!(s.cursor(), (4, 1));
        s.feed(b"\x1b[?1049h\x1b[999;999H");
        s.resize(30, 8);
        s.feed(b"\x1b[?1049l\x1b[6n");
        assert!(s.cursor().1 < 8);
        s.feed(b"\x1bc");
        assert_eq!(s.cursor(), (0, 0));
        assert!(s.line(0).unwrap().text().is_empty());
    }
    #[test]
    fn sgr_mouse_mode_encodes_press_release_and_wheel() {
        let mut s = Screen::new(10, 3);
        s.feed(b"\x1b[?1000h\x1b[?1006h");
        assert_eq!(s.mouse_mode, 1000);
        assert_eq!(
            s.mouse(0, 2, 1, false, false, false, false),
            b"\x1b[<0;3;2M"
        );
        assert_eq!(s.mouse(0, 2, 1, true, false, false, false), b"\x1b[<0;3;2m");
        assert_eq!(
            s.mouse(64, 2, 1, false, false, false, false),
            b"\x1b[<64;3;2M"
        );
    }
    #[test]
    fn malformed_and_random_control_streams_cannot_escape_grid_bounds() {
        let mut s = Screen::new(10, 4);
        let mut seed = 7u64;
        for _ in 0..10_000 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            s.feed(&[(seed >> 32) as u8]);
            let (x, y) = s.cursor();
            assert!(x < s.cols && y < s.rows);
        }
        assert!(s.history.len() <= MAX_HISTORY);
    }
}

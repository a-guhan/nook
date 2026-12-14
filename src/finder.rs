//! The finder: every Markdown file below a folder, narrowed by a fuzzy
//! query as it's typed, in a panel over the screen. `enter` opens the
//! file picked; `esc` puts the finder away.

use std::cmp::Reverse;
use std::path::{Path, PathBuf};

use ratatui::Frame;
use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::{Position, Rect};
use ratatui::style::{Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Padding, Paragraph};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::{fuzzy, theme};

/// The most files the finder lists, so a home folder doesn't stall it.
const MOST_FILES: usize = 20_000;

/// Folders never looked in: tools' caches and dependencies, not notes.
const SKIPPED: [&str; 4] = ["node_modules", "target", "vendor", "__pycache__"];

const EXTENSIONS: [&str; 3] = ["md", "markdown", "mdx"];

/// What a key or click in the finder asks for.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    Stay,
    Open(PathBuf),
    Close,
}

/// A file the query matched, and where.
struct Shown {
    file: usize,
    positions: Vec<usize>,
}

pub struct Finder {
    root: PathBuf,
    /// Paths below the root, with `/` between folders.
    files: Vec<String>,
    /// More files were there than [`MOST_FILES`].
    cut_short: bool,
    query: String,
    shown: Vec<Shown>,
    selected: usize,
    /// The first listed row on screen.
    offset: usize,
    /// The list's rows on screen as last drawn, for the mouse.
    list: Rect,
    pub error: Option<String>,
}

impl Finder {
    pub fn new(root: &Path) -> Finder {
        let (files, cut_short) = discover(root);
        Finder::with_files(root, files, cut_short)
    }

    fn with_files(root: &Path, files: Vec<String>, cut_short: bool) -> Finder {
        let mut finder = Finder {
            root: root.to_path_buf(),
            files,
            cut_short,
            query: String::new(),
            shown: Vec::new(),
            selected: 0,
            offset: 0,
            list: Rect::default(),
            error: None,
        };
        finder.refilter();
        finder
    }

    /// The file the selection is on.
    fn selected(&self) -> Option<PathBuf> {
        let file = &self.files[self.shown.get(self.selected)?.file];
        // Files below the current folder are named from it, as typed.
        Some(if self.root == Path::new(".") {
            file.into()
        } else {
            self.root.join(file)
        })
    }

    fn open(&self) -> Outcome {
        self.selected().map_or(Outcome::Stay, Outcome::Open)
    }

    fn refilter(&mut self) {
        let mut scored: Vec<(i64, Shown)> = self
            .files
            .iter()
            .enumerate()
            .filter_map(|(file, path)| {
                let fuzzy::Match { score, positions } = fuzzy::matches(&self.query, path)?;
                Some((score, Shown { file, positions }))
            })
            .collect();
        // Best first; equal scores keep the files' own order.
        scored.sort_by_key(|(score, _)| Reverse(*score));
        self.shown = scored.into_iter().map(|(_, shown)| shown).collect();
        self.selected = 0;
        self.offset = 0;
        self.error = None;
    }

    fn step(&mut self, by: isize) {
        let last = self.shown.len().saturating_sub(1);
        self.selected = self.selected.saturating_add_signed(by).min(last);
    }

    pub fn key(&mut self, key: KeyEvent) -> Outcome {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let page = self.list.height.max(1) as isize;
        match key.code {
            KeyCode::Esc => return Outcome::Close,
            KeyCode::Enter => return self.open(),
            KeyCode::Up => self.step(-1),
            KeyCode::Down => self.step(1),
            KeyCode::Char('p' | 'k') if ctrl => self.step(-1),
            KeyCode::Char('n' | 'j') if ctrl => self.step(1),
            KeyCode::PageUp => self.step(-page),
            KeyCode::PageDown => self.step(page),
            KeyCode::Char('u') if ctrl => {
                self.query.clear();
                self.refilter();
            }
            KeyCode::Char('w') if ctrl => {
                let kept = self.query.trim_end().rfind([' ', '/']).map_or(0, |i| i + 1);
                self.query.truncate(kept);
                self.refilter();
            }
            KeyCode::Backspace => {
                if self.query.pop().is_some() {
                    self.refilter();
                }
            }
            KeyCode::Char(c) if !ctrl && !key.modifiers.contains(KeyModifiers::ALT) => {
                self.query.push(c);
                self.refilter();
            }
            _ => {}
        }
        Outcome::Stay
    }

    pub fn mouse(&mut self, mouse: MouseEvent) -> Outcome {
        match mouse.kind {
            MouseEventKind::ScrollUp => self.step(-1),
            MouseEventKind::ScrollDown => self.step(1),
            MouseEventKind::Down(MouseButton::Left) => {
                let inside = self.list.contains(Position::new(mouse.column, mouse.row));
                let row = self.offset + mouse.row.saturating_sub(self.list.y) as usize;
                if inside && row < self.shown.len() {
                    self.selected = row;
                    return self.open();
                }
            }
            _ => {}
        }
        Outcome::Stay
    }

    /// The panel, centered over `area`, with the cursor in its query.
    pub fn draw(&mut self, f: &mut Frame, area: Rect) {
        let width = area.width.saturating_sub(4).min(96);
        let height = area.height.saturating_sub(2).min(30);
        if width < 20 || height < 6 {
            return;
        }
        let panel = Rect {
            x: area.x + (area.width - width) / 2,
            y: area.y + (area.height - height) / 3,
            width,
            height,
        };
        let keys = " ↑↓ move · enter open · esc close ".fg(theme::MUTED);
        let block = Block::bordered()
            .border_type(BorderType::Rounded)
            .border_style(theme::MUTED)
            .padding(Padding::horizontal(1))
            .title(" find ".fg(theme::ACCENT).bold())
            .title_bottom(Line::from(keys).right_aligned());
        let inner = block.inner(panel);
        f.render_widget(Clear, panel);
        f.render_widget(block, panel);

        // The query, with the count of what it matches on the right.
        let room = inner.width as usize;
        let more = if self.cut_short { "+" } else { "" };
        let count = format!("{}/{}{more} ", self.shown.len(), self.files.len());
        let query = tail_to_width(&self.query, room.saturating_sub(3 + count.width()));
        let gap = room.saturating_sub(2 + query.width() + count.width());
        let input = Line::from(vec![
            "❯ ".fg(theme::ACCENT).bold(),
            query.into(),
            " ".repeat(gap).into(),
            count.fg(theme::MUTED),
        ]);
        let rule = Line::from("─".repeat(room).fg(theme::MUTED));
        f.render_widget(Paragraph::new(vec![input, rule]), inner);
        f.set_cursor_position((inner.x + 2 + query.width() as u16, inner.y));

        self.list = Rect {
            y: inner.y + 2,
            height: inner.height.saturating_sub(2),
            ..inner
        };
        let rows = self.list.height as usize;
        let first = (self.selected + 1).saturating_sub(rows);
        self.offset = self.offset.clamp(first, self.selected);

        let message = if let Some(error) = &self.error {
            error.clone().fg(theme::ERROR)
        } else if self.files.is_empty() {
            format!("no Markdown files under {}", self.root.display()).fg(theme::MUTED)
        } else if self.shown.is_empty() {
            format!("nothing matches “{}”", self.query).fg(theme::MUTED)
        } else {
            let shown = self.shown.iter().enumerate().skip(self.offset).take(rows);
            let lines: Vec<Line> = shown
                .map(|(index, shown)| {
                    let path = &self.files[shown.file];
                    row(path, &shown.positions, index == self.selected, room)
                })
                .collect();
            f.render_widget(Paragraph::new(lines), self.list);
            return;
        };
        f.render_widget(Paragraph::new(message).centered(), self.list);
    }
}

/// One file in the list: its folder quiet, its name plain, the characters
/// the query matched picked out, and a bar beside the one selected.
fn row(path: &str, positions: &[usize], selected: bool, width: usize) -> Line<'static> {
    let chars: Vec<char> = path.chars().collect();
    let name_start = chars.iter().rposition(|&c| c == '/').map_or(0, |i| i + 1);
    let mut spans = vec![if selected {
        "▌ ".fg(theme::ACCENT)
    } else {
        "  ".into()
    }];
    // A path too long for the row loses its start, where the folders are.
    let room = width.saturating_sub(2);
    let mut skip = 0;
    let mut used: usize = chars.iter().filter_map(|c| c.width()).sum();
    if used > room {
        spans.push("…".fg(theme::MUTED));
        while used >= room && skip < chars.len() {
            used -= chars[skip].width().unwrap_or(0);
            skip += 1;
        }
    }
    for (i, c) in chars.iter().enumerate().skip(skip) {
        let style = match (positions.contains(&i), i >= name_start, selected) {
            (true, ..) => Style::new().fg(theme::ACCENT).bold(),
            (_, true, true) => Style::new().bold(),
            (_, false, false) => Style::new().fg(theme::MUTED),
            _ => Style::new(),
        };
        spans.push(Span::styled(c.to_string(), style));
    }
    Line::from(spans)
}

/// The end of `text` that fits in `width` cells: the end of a long query
/// is where the typing is.
pub fn tail_to_width(text: &str, width: usize) -> &str {
    let mut used = 0;
    let start = text
        .char_indices()
        .rev()
        .take_while(|(_, c)| {
            used += c.width().unwrap_or(0);
            used <= width
        })
        .last()
        .map_or(text.len(), |(i, _)| i);
    &text[start..]
}

/// The Markdown files below `root`, as paths from it, sorted; and whether
/// the walk stopped at [`MOST_FILES`]. Hidden folders and those in
/// [`SKIPPED`] aren't entered.
fn discover(root: &Path) -> (Vec<String>, bool) {
    let mut files = Vec::new();
    let mut folders = vec![root.to_path_buf()];
    let mut cut_short = false;
    'walk: while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if name.starts_with('.') {
                continue;
            } else if kind.is_dir() {
                if !SKIPPED.contains(&name.as_ref()) {
                    folders.push(path);
                }
            } else if is_markdown(&path) {
                if files.len() == MOST_FILES {
                    cut_short = true;
                    break 'walk;
                }
                let parts: Vec<_> = path
                    .strip_prefix(root)
                    .unwrap_or(&path)
                    .iter()
                    .map(|part| part.to_string_lossy())
                    .collect();
                files.push(parts.join("/"));
            }
        }
    }
    files.sort_by_cached_key(|file| (file.to_lowercase(), file.clone()));
    (files, cut_short)
}

fn is_markdown(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| EXTENSIONS.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::crossterm::event::{KeyEventKind, KeyEventState};

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        }
    }

    fn finder(files: &[&str]) -> Finder {
        let files = files.iter().map(|f| f.to_string()).collect();
        Finder::with_files(Path::new("/notes"), files, false)
    }

    fn typed(finder: &mut Finder, text: &str) {
        for c in text.chars() {
            finder.key(key(KeyCode::Char(c)));
        }
    }

    #[test]
    fn discover_lists_markdown_below_the_root_and_skips_hidden_and_tool_folders() {
        let root = std::env::temp_dir().join(format!("nook-discover-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for dir in ["docs/deep", ".git", "node_modules/pkg", "target"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        for file in [
            "README.md",
            "docs/plan.markdown",
            "docs/deep/Notes.MD",
            "docs/image.png",
            ".git/x.md",
            "node_modules/pkg/readme.md",
            "target/out.md",
        ] {
            std::fs::write(root.join(file), "x").unwrap();
        }
        let (files, cut_short) = discover(&root);
        assert_eq!(
            files,
            ["docs/deep/Notes.MD", "docs/plan.markdown", "README.md"]
        );
        assert!(!cut_short);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn typing_narrows_the_list_to_the_best_match_first() {
        let mut f = finder(&["archive/old.md", "notes/plan.md", "plan-b.md"]);
        assert_eq!(f.shown.len(), 3);
        typed(&mut f, "plan");
        let names: Vec<&str> = f.shown.iter().map(|s| f.files[s.file].as_str()).collect();
        assert_eq!(names, ["notes/plan.md", "plan-b.md"]);
        assert_eq!(f.selected(), Some(PathBuf::from("/notes/notes/plan.md")));
    }

    #[test]
    fn q_and_f_are_typed_into_the_query_not_taken_as_commands() {
        let mut f = finder(&["faq.md"]);
        assert_eq!(f.key(key(KeyCode::Char('f'))), Outcome::Stay);
        assert_eq!(f.key(key(KeyCode::Char('q'))), Outcome::Stay);
        assert_eq!(f.query, "fq");
    }

    #[test]
    fn the_selection_moves_and_stays_within_the_list() {
        let mut f = finder(&["a.md", "b.md", "c.md"]);
        f.key(key(KeyCode::Up));
        assert_eq!(f.selected, 0);
        for _ in 0..5 {
            f.key(key(KeyCode::Down));
        }
        assert_eq!(f.selected, 2);
        assert_eq!(
            f.key(key(KeyCode::Enter)),
            Outcome::Open("/notes/c.md".into())
        );
    }

    #[test]
    fn backspace_and_ctrl_u_widen_the_list_again() {
        let mut f = finder(&["alpha.md", "beta.md"]);
        typed(&mut f, "alx");
        assert!(f.shown.is_empty());
        assert_eq!(f.key(key(KeyCode::Enter)), Outcome::Stay, "nothing to open");
        f.key(key(KeyCode::Backspace));
        assert_eq!(f.shown.len(), 1);
        f.key(KeyEvent {
            modifiers: KeyModifiers::CONTROL,
            ..key(KeyCode::Char('u'))
        });
        assert_eq!(f.shown.len(), 2);
    }

    #[test]
    fn esc_closes() {
        assert_eq!(finder(&[]).key(key(KeyCode::Esc)), Outcome::Close);
    }

    fn screen(f: &mut Finder, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| f.draw(frame, frame.area())).unwrap();
        let buffer = terminal.backend().buffer();
        (0..height)
            .map(|y| {
                (0..width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn the_panel_shows_the_query_count_and_files() {
        let mut f = finder(&["docs/plan.md", "readme.md"]);
        typed(&mut f, "pl");
        let shown = screen(&mut f, 60, 14);
        assert!(shown.contains("❯ pl"), "{shown}");
        assert!(shown.contains("1/2"), "{shown}");
        assert!(shown.contains("▌ docs/plan.md"), "{shown}");
        assert!(!shown.contains("readme.md"), "{shown}");
    }

    #[test]
    fn an_empty_search_says_so() {
        let mut f = finder(&["a.md"]);
        typed(&mut f, "zzz");
        assert!(screen(&mut f, 60, 14).contains("nothing matches “zzz”"));
    }

    #[test]
    fn a_long_path_keeps_its_end_where_the_name_is() {
        let long = format!("{}/name.md", "folder/".repeat(20));
        let line = row(&long, &[], false, 30);
        let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(text.ends_with("name.md") && text.contains('…'), "{text}");
        assert!(line.width() <= 30);
    }

    #[test]
    fn the_list_scrolls_to_keep_the_selection_on_screen() {
        let files: Vec<String> = (0..50).map(|i| format!("note-{i:02}.md")).collect();
        let refs: Vec<&str> = files.iter().map(String::as_str).collect();
        let mut f = finder(&refs);
        for _ in 0..30 {
            f.key(key(KeyCode::Down));
        }
        let shown = screen(&mut f, 60, 14);
        assert!(shown.contains("▌ note-30.md"), "{shown}");
    }
}

//! nook: read Markdown in the terminal.
//!
//! `nook FILE.md` opens a file; `nook` or `nook FOLDER` opens the finder
//! on the Markdown files below that folder. In the reader `f` finds another
//! file and `q` quits.

mod finder;
mod fuzzy;
mod markdown;
mod theme;

use std::io::{self, stdout};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use ratatui::Frame;
use ratatui::crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind,
    KeyModifiers, MouseEvent, MouseEventKind,
};
use ratatui::crossterm::execute;
use ratatui::layout::Rect;
use ratatui::style::Stylize;
use ratatui::text::Line;
use ratatui::widgets::Paragraph;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use finder::{Finder, Outcome};

/// The widest the text gets, so lines stay easy to read on a wide screen.
const MAX_COLUMN: u16 = 100;
/// How often the open file is checked for changes on disk.
const TICK: Duration = Duration::from_millis(500);
const WHEEL_LINES: isize = 3;

/// The file being read.
struct Document {
    path: PathBuf,
    text: String,
    modified: Option<SystemTime>,
    /// The text laid out for the width it was last drawn at.
    laid: Option<(u16, markdown::Rendered)>,
}

impl Document {
    fn open(path: &Path) -> io::Result<Document> {
        Ok(Document {
            path: path.to_path_buf(),
            text: std::fs::read_to_string(path)?,
            modified: modified(path),
            laid: None,
        })
    }
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

struct App {
    /// Where the finder looks.
    root: PathBuf,
    doc: Option<Document>,
    /// The first line of the document on screen.
    scroll: usize,
    finder: Option<Finder>,
    /// The text's rows on screen as last drawn.
    page: usize,
    /// The last line the document can be scrolled to, as last drawn.
    bottom: usize,
    quit: bool,
}

impl App {
    fn new(root: PathBuf, doc: Option<Document>) -> App {
        App {
            finder: doc.is_none().then(|| Finder::new(&root)),
            root,
            doc,
            scroll: 0,
            page: 1,
            bottom: 0,
            quit: false,
        }
    }

    /// Reads the open file again if it changed on disk, keeping the place.
    fn reload_if_changed(&mut self) {
        if let Some(doc) = &mut self.doc
            && let now @ Some(_) = modified(&doc.path)
            && now != doc.modified
            && let Ok(fresh) = Document::open(&doc.path)
        {
            *doc = fresh;
        }
    }

    fn scroll_by(&mut self, by: isize) {
        self.scroll = self.scroll.saturating_add_signed(by).min(self.bottom);
    }

    fn key(&mut self, key: KeyEvent) {
        if key.kind == KeyEventKind::Release {
            return;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && key.code == KeyCode::Char('c') {
            self.quit = true;
            return;
        }
        if let Some(finder) = &mut self.finder {
            let outcome = finder.key(key);
            self.finder_did(outcome);
            return;
        }
        let half = (self.page / 2).max(1) as isize;
        let page = self.page.saturating_sub(2).max(1) as isize;
        match key.code {
            KeyCode::Char('q') | KeyCode::Esc => self.quit = true,
            KeyCode::Char('f') if !ctrl => self.finder = Some(Finder::new(&self.root)),
            KeyCode::Char('j') | KeyCode::Down => self.scroll_by(1),
            KeyCode::Char('k') | KeyCode::Up => self.scroll_by(-1),
            KeyCode::Char('d') => self.scroll_by(half),
            KeyCode::Char('u') => self.scroll_by(-half),
            KeyCode::Char(' ') | KeyCode::PageDown => self.scroll_by(page),
            KeyCode::Char('b') | KeyCode::PageUp => self.scroll_by(-page),
            KeyCode::Char('g') | KeyCode::Home => self.scroll = 0,
            KeyCode::Char('G') | KeyCode::End => self.scroll = self.bottom,
            _ => {}
        }
    }

    fn mouse(&mut self, mouse: MouseEvent) {
        if let Some(finder) = &mut self.finder {
            let outcome = finder.mouse(mouse);
            self.finder_did(outcome);
            return;
        }
        match mouse.kind {
            MouseEventKind::ScrollDown => self.scroll_by(WHEEL_LINES),
            MouseEventKind::ScrollUp => self.scroll_by(-WHEEL_LINES),
            _ => {}
        }
    }

    fn finder_did(&mut self, outcome: Outcome) {
        match outcome {
            Outcome::Stay => {}
            // With nothing to go back to, closing the finder leaves.
            Outcome::Close if self.doc.is_none() => self.quit = true,
            Outcome::Close => self.finder = None,
            Outcome::Open(path) => match Document::open(&path) {
                Ok(doc) => {
                    self.doc = Some(doc);
                    self.scroll = 0;
                    self.finder = None;
                }
                Err(error) => {
                    if let Some(finder) = &mut self.finder {
                        finder.error = Some(format!("can't open {}: {error}", path.display()));
                    }
                }
            },
        }
    }

    fn draw(&mut self, f: &mut Frame) {
        let area = f.area();
        let body = Rect {
            height: area.height.saturating_sub(1),
            ..area
        };
        let status = Rect {
            y: area.bottom().saturating_sub(1),
            height: area.height.min(1),
            ..area
        };
        if let Some(doc) = &mut self.doc {
            let width = body.width.saturating_sub(4).min(MAX_COLUMN);
            let column = Rect {
                x: body.x + (body.width - width) / 2,
                width,
                ..body
            };
            if doc.laid.as_ref().is_none_or(|(w, _)| *w != width) {
                doc.laid = Some((width, markdown::render(&doc.text, width)));
            }
            let (_, rendered) = doc.laid.as_ref().expect("just laid out");
            let total = rendered.lines.len();
            let rows = column.height as usize;
            self.page = rows.max(1);
            self.bottom = total.saturating_sub(rows);
            self.scroll = self.scroll.min(self.bottom);
            let end = (self.scroll + rows).min(total);
            let shown = rendered.lines[self.scroll..end].to_vec();
            f.render_widget(Paragraph::new(shown), column);
            let path = doc.path.display().to_string();
            let name = rendered.title.clone().unwrap_or_else(|| {
                let name = doc.path.file_name();
                name.map_or_else(|| path.clone(), |n| n.to_string_lossy().into_owned())
            });
            let place = if total <= rows {
                "all".to_owned()
            } else {
                format!("{}%", end * 100 / total)
            };
            f.render_widget(
                status_line(status.width.into(), &name, &path, &place),
                status,
            );
        } else {
            let line = "f find a file · q quit".fg(theme::MUTED);
            f.render_widget(Paragraph::new(line).centered(), status);
        }
        if let Some(finder) = &mut self.finder {
            finder.draw(f, area);
        }
    }
}

/// The bottom line: the document's name and path on the left; how far
/// through it is and the keys on the right.
fn status_line(width: usize, name: &str, path: &str, place: &str) -> Line<'static> {
    let right = format!(" {place} · f find · q quit ");
    let room = width.saturating_sub(right.width() + 1);
    let name = clip(name, room);
    let path_room = room.saturating_sub(name.width() + 2);
    let mut line = Line::from(vec![" ".into(), name.bold()]);
    if path_room > 8 {
        line.push_span(format!("  {}", clip_start(path, path_room)).fg(theme::MUTED));
    }
    let gap = width.saturating_sub(line.width() + right.width());
    line.push_span(" ".repeat(gap));
    line.push_span(right.fg(theme::MUTED));
    line
}

/// `text` cut to `width` cells, with `…` where it was cut.
fn clip(text: &str, width: usize) -> String {
    if text.width() <= width {
        return text.to_owned();
    }
    let mut used = 1;
    let kept = text.chars().take_while(|c| {
        used += c.width().unwrap_or(0);
        used <= width
    });
    kept.chain(['…']).collect()
}

/// `text` cut to `width` cells from its start, keeping its end.
fn clip_start(text: &str, width: usize) -> String {
    if text.width() <= width {
        return text.to_owned();
    }
    format!("…{}", finder::tail_to_width(text, width.saturating_sub(1)))
}

const USAGE: &str = "usage: nook [FILE.md | FOLDER]

  Reads a Markdown file. With a folder, or nothing (the current folder),
  it opens the finder on the Markdown files below it.

  in the reader   j k ↑ ↓ scroll · space b page · d u half page · g G ends
                  f find a file · q quit
  in the finder   type to narrow · ↑ ↓ move · enter open · esc close";

fn main() {
    let mut args = std::env::args().skip(1);
    let arg = args.next();
    if args.next().is_some() || matches!(arg.as_deref(), Some("-h" | "--help")) {
        println!("{USAGE}");
        return;
    }
    if matches!(arg.as_deref(), Some("-V" | "--version")) {
        println!("nook {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    if let Err(error) = start(arg.unwrap_or_else(|| ".".into()).into()) {
        eprintln!("nook: {error}");
        std::process::exit(1);
    }
}

fn start(target: PathBuf) -> Result<(), String> {
    let app = if target.is_dir() {
        App::new(target, None)
    } else {
        let doc = Document::open(&target)
            .map_err(|error| format!("can't open {}: {error}", target.display()))?;
        let parent = target.parent().filter(|p| !p.as_os_str().is_empty());
        App::new(parent.unwrap_or(Path::new(".")).into(), Some(doc))
    };
    run(app).map_err(|error| error.to_string())
}

fn run(mut app: App) -> io::Result<()> {
    let mut terminal = ratatui::init();
    execute!(stdout(), EnableMouseCapture)?;
    let result = (|| {
        while !app.quit {
            terminal.draw(|f| app.draw(f))?;
            if !event::poll(TICK)? {
                app.reload_if_changed();
                continue;
            }
            match event::read()? {
                Event::Key(key) => app.key(key),
                Event::Mouse(mouse) => app.mouse(mouse),
                _ => {}
            }
        }
        Ok(())
    })();
    let _ = execute!(stdout(), DisableMouseCapture);
    ratatui::restore();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::crossterm::event::KeyEventState;

    fn press(code: KeyCode) -> KeyEvent {
        KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        }
    }

    fn folder(name: &str, files: &[(&str, &str)]) -> PathBuf {
        let root = std::env::temp_dir().join(format!("nook-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for (file, text) in files {
            let path = root.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        root
    }

    fn screen(app: &mut App, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|f| app.draw(f)).unwrap();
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

    fn typed(app: &mut App, text: &str) {
        for c in text.chars() {
            app.key(press(KeyCode::Char(c)));
        }
    }

    #[test]
    fn f_finds_a_file_and_enter_opens_it() {
        let root = folder(
            "find",
            &[
                ("a.md", "# Alpha\n\nfirst"),
                ("notes/beta.md", "# Beta\n\nsecond"),
            ],
        );
        let mut app = App::new(
            root.clone(),
            Some(Document::open(&root.join("a.md")).unwrap()),
        );
        assert!(screen(&mut app, 60, 16).contains("Alpha"));
        app.key(press(KeyCode::Char('f')));
        typed(&mut app, "beta");
        assert!(screen(&mut app, 60, 16).contains("notes/beta.md"));
        app.key(press(KeyCode::Enter));
        assert!(app.finder.is_none());
        let shown = screen(&mut app, 60, 16);
        assert!(shown.contains("second"), "{shown}");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn q_typed_in_the_finder_searches_and_q_in_the_reader_quits() {
        let root = folder("quit", &[("q.md", "q")]);
        let mut app = App::new(
            root.clone(),
            Some(Document::open(&root.join("q.md")).unwrap()),
        );
        app.key(press(KeyCode::Char('f')));
        app.key(press(KeyCode::Char('q')));
        assert!(!app.quit);
        app.key(press(KeyCode::Esc));
        assert!(app.finder.is_none() && !app.quit);
        app.key(press(KeyCode::Char('q')));
        assert!(app.quit);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn started_on_a_folder_the_finder_opens_and_esc_leaves() {
        let root = folder("start", &[("x.md", "x")]);
        let mut app = App::new(root.clone(), None);
        assert!(app.finder.is_some());
        app.key(press(KeyCode::Esc));
        assert!(app.quit);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn scrolling_stops_at_the_ends() {
        let text: String = (0..100).map(|i| format!("line {i}\n\n")).collect();
        let root = folder("scroll", &[("long.md", &text)]);
        let mut app = App::new(
            root.clone(),
            Some(Document::open(&root.join("long.md")).unwrap()),
        );
        screen(&mut app, 40, 11);
        app.key(press(KeyCode::Char('k')));
        assert_eq!(app.scroll, 0);
        app.key(press(KeyCode::Char('G')));
        let shown = screen(&mut app, 40, 11);
        assert!(
            shown.contains("line 99") && shown.contains("100%"),
            "{shown}"
        );
        app.key(press(KeyCode::Char('j')));
        assert_eq!(app.scroll, app.bottom);
        app.key(press(KeyCode::Char('g')));
        assert_eq!(app.scroll, 0);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_column_is_centered_and_no_wider_than_the_limit() {
        let root = folder("column", &[("w.md", &"word ".repeat(200))]);
        let mut app = App::new(
            root.clone(),
            Some(Document::open(&root.join("w.md")).unwrap()),
        );
        let shown = screen(&mut app, 160, 10);
        let first = shown.lines().next().unwrap();
        let start = first.find("word").unwrap();
        assert_eq!(start, (160 - MAX_COLUMN as usize) / 2);
        assert!(first.trim_end().width() <= start + MAX_COLUMN as usize);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_edit_on_disk_shows_without_losing_the_place() {
        let root = folder("reload", &[("r.md", "before")]);
        let path = root.join("r.md");
        let mut app = App::new(root.clone(), Some(Document::open(&path).unwrap()));
        assert!(screen(&mut app, 40, 6).contains("before"));
        // Some file systems keep modification times to the second.
        std::thread::sleep(Duration::from_millis(1100));
        std::fs::write(&path, "after").unwrap();
        app.reload_if_changed();
        assert!(screen(&mut app, 40, 6).contains("after"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_status_line_names_the_document_and_the_keys() {
        let root = folder("status", &[("doc.md", "# My notes\n\nhello")]);
        let mut app = App::new(
            root.clone(),
            Some(Document::open(&root.join("doc.md")).unwrap()),
        );
        let shown = screen(&mut app, 70, 8);
        let last = shown.lines().last().unwrap();
        assert!(
            last.contains("My notes") && last.contains("f find · q quit"),
            "{last}"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn clipping_keeps_within_the_width() {
        assert_eq!(clip("hello world", 6), "hello…");
        assert_eq!(clip_start("/a/b/c/notes.md", 10), "…/notes.md");
        assert_eq!(clip("短い", 10), "短い");
    }
}

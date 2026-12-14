//! Markdown laid out as styled terminal lines for one column width.
//!
//! pulldown-cmark reads the text; [`render`] turns its events into lines:
//! headings with a rule under them, paragraphs wrapped at word boundaries,
//! nested lists and task lists, quotes with a bar, code in a box, tables
//! with their columns fitted to the width, and rules. Blocks sit one blank
//! line apart. Nothing here knows about the screen beyond its width, so
//! the reader lays a document out once per width and scrolls the lines.

use pulldown_cmark::{Alignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use ratatui::style::{Style, Stylize};
use ratatui::text::{Line, Span};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::theme;

type Spans = Vec<Span<'static>>;

/// A document laid out for one width.
#[derive(Debug)]
pub struct Rendered {
    pub lines: Vec<Line<'static>>,
    /// The text of the first top-level heading.
    pub title: Option<String>,
}

/// Lays out `text` for a column `width` cells wide.
pub fn render(text: &str, width: u16) -> Rendered {
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_SMART_PUNCTUATION;
    let mut renderer = Renderer {
        width: width.max(MIN_WIDTH) as usize,
        ..Renderer::default()
    };
    for event in Parser::new_ext(text, options) {
        renderer.event(event);
    }
    renderer.flush();
    let Renderer {
        mut lines, title, ..
    } = renderer;
    while lines.last().is_some_and(is_blank) {
        lines.pop();
    }
    Rendered { lines, title }
}

/// Narrower than this, nothing lays out sensibly; the column is clipped instead.
const MIN_WIDTH: u16 = 20;

/// The widest a code block's tab stops are.
const TAB: &str = "    ";

/// A block that indents or marks the lines inside it.
enum Container {
    Quote,
    /// The next item's number, if the list is ordered.
    List(Option<u64>),
    /// What goes before the item's next line: its marker, then blanks.
    Item(Span<'static>),
}

struct Table {
    alignments: Vec<Alignment>,
    rows: Vec<Vec<Spans>>,
}

#[derive(Default)]
struct Renderer {
    width: usize,
    lines: Vec<Line<'static>>,
    /// The text of the block being read, laid out when the block ends.
    inline: Spans,
    /// The style inside each inline tag open now, outer styles included.
    styles: Vec<Style>,
    containers: Vec<Container>,
    /// A code block being read: its language and its text so far.
    code: Option<(String, String)>,
    table: Option<Table>,
    title: Option<String>,
}

impl Renderer {
    fn event(&mut self, event: Event<'_>) {
        let style = self.style();
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(text) => match &mut self.code {
                Some((_, code)) => code.push_str(&text),
                None => self.text(&text, style),
            },
            Event::Code(text) => self.text(&text, style.fg(theme::CODE)),
            Event::Html(html) | Event::InlineHtml(html) => {
                if !html.trim().is_empty() {
                    self.text(html.trim_end_matches('\n'), style.fg(theme::MUTED));
                }
            }
            Event::SoftBreak => self.text(" ", style),
            Event::HardBreak => self.inline.push("\n".into()),
            Event::Rule => {
                self.begin_block();
                let (first, _) = self.prefixes();
                let room = self.width.saturating_sub(spans_width(&first));
                self.push(first, ["─".repeat(room).fg(theme::MUTED)]);
            }
            Event::TaskListMarker(true) => self.inline.push("☑ ".fg(theme::DONE)),
            Event::TaskListMarker(false) => self.inline.push("☐ ".fg(theme::MUTED)),
            // Math and footnotes aren't enabled.
            _ => {}
        }
    }

    fn start(&mut self, tag: Tag<'_>) {
        let style = self.style();
        match tag {
            Tag::Paragraph | Tag::Heading { .. } => self.begin_block(),
            Tag::BlockQuote(_) => {
                self.begin_block();
                self.containers.push(Container::Quote);
            }
            Tag::CodeBlock(kind) => {
                self.begin_block();
                let language = match &kind {
                    CodeBlockKind::Fenced(info) => info.split_whitespace().next().unwrap_or(""),
                    CodeBlockKind::Indented => "",
                };
                self.code = Some((language.to_owned(), String::new()));
            }
            Tag::List(first) => {
                self.flush();
                // A list inside an item follows its text directly; others stand apart.
                if !matches!(self.containers.last(), Some(Container::Item(_))) {
                    self.gap();
                }
                self.containers.push(Container::List(first));
            }
            Tag::Item => {
                self.flush();
                let lists = self.containers.iter();
                let depth = lists.filter(|c| matches!(c, Container::List(_))).count();
                let marker = match self.containers.last_mut() {
                    Some(Container::List(Some(n))) => {
                        *n += 1;
                        format!("{}. ", *n - 1)
                    }
                    _ => ["• ", "◦ ", "▪ "][(depth.max(1) - 1) % 3].to_owned(),
                };
                self.containers
                    .push(Container::Item(marker.fg(theme::ACCENT)));
            }
            Tag::Table(alignments) => {
                self.begin_block();
                self.table = Some(Table {
                    alignments,
                    rows: Vec::new(),
                });
            }
            Tag::TableHead | Tag::TableRow => {
                if let Some(table) = &mut self.table {
                    table.rows.push(Vec::new());
                }
            }
            Tag::Emphasis => self.styles.push(style.italic()),
            Tag::Strong => self.styles.push(style.bold()),
            Tag::Strikethrough => self.styles.push(style.crossed_out()),
            Tag::Link { .. } => self.styles.push(style.fg(theme::LINK).underlined()),
            Tag::Image { .. } => {
                self.styles.push(style.fg(theme::MUTED).italic());
                self.inline.push("▣ ".fg(theme::MUTED));
            }
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph => self.flush(),
            TagEnd::Heading(level) => self.heading(level),
            TagEnd::BlockQuote(_) | TagEnd::List(_) | TagEnd::Item => {
                self.flush();
                self.containers.pop();
            }
            TagEnd::CodeBlock => {
                if let Some((language, code)) = self.code.take() {
                    self.code_block(&language, &code);
                }
            }
            TagEnd::TableCell => {
                let cell = std::mem::take(&mut self.inline);
                if let Some(row) = self.table.as_mut().and_then(|t| t.rows.last_mut()) {
                    row.push(cell);
                }
            }
            TagEnd::Table => {
                if let Some(table) = self.table.take() {
                    self.table_block(table);
                }
            }
            TagEnd::Emphasis
            | TagEnd::Strong
            | TagEnd::Strikethrough
            | TagEnd::Link
            | TagEnd::Image => {
                self.styles.pop();
            }
            _ => {}
        }
    }

    /// The style of text read now, from the styles around it.
    fn style(&self) -> Style {
        let style = self.styles.last().copied().unwrap_or_default();
        // A table's first row is its head.
        match &self.table {
            Some(table) if table.rows.len() == 1 => style.bold(),
            _ => style,
        }
    }

    fn text(&mut self, text: &str, style: Style) {
        self.inline.push(Span::styled(text.to_owned(), style));
    }

    fn push(&mut self, mut prefix: Spans, spans: impl IntoIterator<Item = Span<'static>>) {
        prefix.extend(spans);
        self.lines.push(prefix.into());
    }

    /// The marks in front of the next line, and in front of the lines after
    /// it, equally wide: quote bars, and a list item's marker or the space
    /// it takes. Taking them uses up the marker of any item not yet marked.
    fn prefixes(&mut self) -> (Spans, Spans) {
        let (mut first, mut rest) = (Vec::new(), Vec::new());
        for container in &mut self.containers {
            let (now, later) = match container {
                Container::Quote => ("▌ ".fg(theme::MUTED), "▌ ".fg(theme::MUTED)),
                Container::List(_) => continue,
                Container::Item(marker) => {
                    let pad = Span::raw(" ".repeat(marker.width()));
                    (std::mem::replace(marker, pad.clone()), pad)
                }
            };
            first.push(now);
            rest.push(later);
        }
        (first, rest)
    }

    /// Lays out the text read so far as wrapped lines.
    fn flush(&mut self) {
        let spans = std::mem::take(&mut self.inline);
        if spans.iter().any(|span| !span.content.trim().is_empty()) {
            let (first, rest) = self.prefixes();
            self.lines.extend(wrap(&spans, self.width, &first, &rest));
        }
    }

    /// One blank line before a block, unless one is there already. Inside a
    /// quote the blank line keeps the quote's bar.
    fn gap(&mut self) {
        if self.lines.last().is_some_and(|line| !is_blank(line)) {
            let quotes = self.containers.iter();
            let quotes = quotes.filter(|c| matches!(c, Container::Quote)).count();
            self.lines.push(vec!["▌".fg(theme::MUTED); quotes].into());
        }
    }

    fn begin_block(&mut self) {
        self.flush();
        self.gap();
    }

    fn heading(&mut self, level: HeadingLevel) {
        if level == HeadingLevel::H1 && self.title.is_none() {
            let text: String = self.inline.iter().map(|s| s.content.as_ref()).collect();
            self.title = Some(text.trim().to_owned());
        }
        let (color, rule) = match level {
            HeadingLevel::H1 => (Some(theme::ACCENT), Some(("━", theme::ACCENT))),
            HeadingLevel::H2 => (Some(theme::HEADING_2), Some(("─", theme::MUTED))),
            HeadingLevel::H3 => (Some(theme::HEADING_3), None),
            _ => (None, None),
        };
        for span in &mut self.inline {
            span.style = span.style.bold();
            span.style.fg = span.style.fg.or(color);
        }
        let before = self.lines.len();
        self.flush();
        if let Some((mark, color)) = rule {
            let widest = self.lines[before..].iter().map(Line::width).max();
            let (first, _) = self.prefixes();
            let under = widest.unwrap_or(0).saturating_sub(spans_width(&first));
            self.push(first, [mark.repeat(under.max(1)).fg(color)]);
        }
    }

    fn code_block(&mut self, language: &str, code: &str) {
        let border = |text: String| text.fg(theme::MUTED);
        let (first, rest) = self.prefixes();
        let inner = self.width.saturating_sub(spans_width(&first) + 4).max(1);
        let label = match language {
            "" => String::new(),
            _ => format!(" {language} "),
        };
        let fill = "─".repeat((inner + 1).saturating_sub(label.width()));
        let top = [
            "╭─".fg(theme::MUTED),
            border(label).italic(),
            border(fill + "╮"),
        ];
        self.push(first, top);
        let code = code.strip_suffix('\n').unwrap_or(code).replace('\t', TAB);
        for piece in code.split('\n').flat_map(|l| split_to_width(l, inner)) {
            let pad = " ".repeat(inner.saturating_sub(piece.width()));
            let (left, right) = ("│ ".fg(theme::MUTED), " │".fg(theme::MUTED));
            self.push(rest.clone(), [left, piece.into(), pad.into(), right]);
        }
        self.push(rest, [border(format!("╰{}╯", "─".repeat(inner + 2)))]);
    }

    fn table_block(&mut self, table: Table) {
        let columns = table.rows.iter().map(Vec::len).max().unwrap_or(0);
        if columns == 0 {
            return;
        }
        let (first, rest) = self.prefixes();
        // Each column takes its widest cell, then the widest columns give
        // way, a cell at a time, until the table fits.
        let mut widths = vec![1; columns];
        for row in &table.rows {
            for (width, cell) in widths.iter_mut().zip(row) {
                *width = spans_width(cell).max(*width);
            }
        }
        let taken = spans_width(&first) + 3 * columns + 1;
        let room = self.width.saturating_sub(taken);
        while widths.iter().sum::<usize>() > room {
            match widths.iter_mut().max() {
                Some(widest) if *widest > 3 => *widest -= 1,
                _ => break,
            }
        }
        let rule = |left: &str, mid: &str, right: &str| {
            let middle: Vec<String> = widths.iter().map(|w| "─".repeat(w + 2)).collect();
            [format!("{left}{}{right}", middle.join(mid)).fg(theme::MUTED)]
        };
        self.push(first, rule("┌", "┬", "┐"));
        for (index, row) in table.rows.iter().enumerate() {
            let cells: Vec<Vec<Line>> = widths
                .iter()
                .enumerate()
                .map(|(column, &width)| {
                    wrap(row.get(column).map_or(&[], Vec::as_slice), width, &[], &[])
                })
                .collect();
            for line in 0..cells.iter().map(Vec::len).max().unwrap_or(1) {
                let mut spans = vec!["│".fg(theme::MUTED)];
                for (column, cell) in cells.iter().enumerate() {
                    let content = cell.get(line).cloned().unwrap_or_default();
                    let free = widths[column].saturating_sub(content.width());
                    let left = match table.alignments.get(column) {
                        Some(Alignment::Right) => free,
                        Some(Alignment::Center) => free / 2,
                        _ => 0,
                    };
                    spans.push(" ".repeat(left + 1).into());
                    spans.extend(content.spans);
                    spans.push(" ".repeat(free - left + 1).into());
                    spans.push("│".fg(theme::MUTED));
                }
                self.push(rest.clone(), spans);
            }
            if index == 0 && table.rows.len() > 1 {
                self.push(rest.clone(), rule("├", "┼", "┤"));
            }
        }
        self.push(rest, rule("└", "┴", "┘"));
    }
}

fn is_blank(line: &Line<'_>) -> bool {
    line.spans
        .iter()
        .all(|span| matches!(span.content.trim(), "" | "▌"))
}

fn spans_width(spans: &[Span<'_>]) -> usize {
    spans.iter().map(Span::width).sum()
}

/// `text` cut into pieces no wider than `width`, keeping whole characters.
fn split_to_width(text: &str, width: usize) -> Vec<String> {
    let mut pieces = Vec::new();
    let mut piece = String::new();
    let mut used = 0;
    for c in text.chars() {
        let w = c.width().unwrap_or(0);
        if used + w > width && used > 0 {
            pieces.push(std::mem::take(&mut piece));
            used = 0;
        }
        piece.push(c);
        used += w;
    }
    pieces.push(piece);
    pieces
}

/// Wraps styled text at spaces into lines `width` wide, starting the first
/// line with `first` and the rest with `rest`, which are equally wide. A
/// word wider than a line is broken where it reaches the edge. A span of
/// `"\n"` ends a line.
fn wrap(
    spans: &[Span<'static>],
    width: usize,
    first: &[Span<'static>],
    rest: &[Span<'static>],
) -> Vec<Line<'static>> {
    let indent = spans_width(first);
    let mut lines = Vec::new();
    let mut line = first.to_vec();
    let mut used = indent;
    let mut has_text = false;
    let mut space: Option<Style> = None;
    let mut end_line = |line: &mut Spans, used: &mut usize| {
        lines.push(Line::from(std::mem::replace(line, rest.to_vec())));
        *used = indent;
    };

    for span in spans {
        if span.content == "\n" {
            end_line(&mut line, &mut used);
            has_text = false;
            space = None;
            continue;
        }
        for (is_space, word) in words(&span.content) {
            if is_space {
                if has_text {
                    space = Some(span.style);
                }
                continue;
            }
            let word_width = word.width();
            if has_text && used + usize::from(space.is_some()) + word_width > width {
                end_line(&mut line, &mut used);
                space = None;
            }
            if let Some(style) = space.take() {
                line.push(Span::styled(" ", style));
                used += 1;
            }
            let room = width.saturating_sub(indent).max(1);
            let pieces = if word_width > room {
                split_to_width(word, room)
            } else {
                vec![word.to_owned()]
            };
            for piece in pieces {
                let piece_width = piece.width();
                if used + piece_width > width && used > indent {
                    end_line(&mut line, &mut used);
                }
                used += piece_width;
                line.push(Span::styled(piece, span.style));
            }
            has_text = true;
        }
    }
    if has_text || lines.is_empty() {
        lines.push(line.into());
    }
    lines
}

/// `text` split into runs of spaces and runs of everything else.
fn words(mut text: &str) -> impl Iterator<Item = (bool, &str)> {
    std::iter::from_fn(move || {
        let is_space = text.chars().next()?.is_whitespace();
        let end = text.find(|c: char| c.is_whitespace() != is_space);
        let (word, after) = text.split_at(end.unwrap_or(text.len()));
        text = after;
        Some((is_space, word))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::style::Modifier;

    fn plain(rendered: &Rendered) -> Vec<String> {
        rendered
            .lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .collect()
    }

    fn text_of(markdown: &str, width: u16) -> Vec<String> {
        plain(&render(markdown, width))
    }

    #[test]
    fn headings_show_their_text_with_a_rule_and_no_hashes() {
        let lines = text_of("# Title\n\n## Part\n\n### Small", 40);
        assert_eq!(lines[0], "Title");
        assert_eq!(lines[1], "━━━━━");
        assert_eq!(lines[3], "Part");
        assert_eq!(lines[4], "────");
        assert_eq!(lines[6], "Small");
        assert!(lines.iter().all(|l| !l.contains('#')));
    }

    #[test]
    fn the_first_top_heading_is_the_title() {
        assert_eq!(
            render("intro\n\n# One\n\n# Two", 40).title.as_deref(),
            Some("One")
        );
    }

    #[test]
    fn paragraphs_wrap_at_spaces_within_the_width() {
        let text = "the quick brown fox jumps over the lazy dog ".repeat(6);
        let rendered = render(&text, 30);
        assert!(rendered.lines.len() > 5);
        assert!(rendered.lines.iter().all(|l| l.width() <= 30));
        let joined = plain(&rendered).join(" ");
        assert_eq!(
            joined.split_whitespace().collect::<Vec<_>>(),
            text.split_whitespace().collect::<Vec<_>>()
        );
    }

    #[test]
    fn a_word_wider_than_the_column_is_broken_at_the_edge() {
        let long = "x".repeat(70);
        let rendered = render(&long, 30);
        assert!(rendered.lines.iter().all(|l| l.width() <= 30));
        assert_eq!(plain(&rendered).concat(), long);
    }

    #[test]
    fn wide_characters_count_two_cells() {
        let rendered = render(&"日本語のテキスト ".repeat(10), 24);
        assert!(rendered.lines.iter().all(|l| l.width() <= 24));
    }

    #[test]
    fn blocks_are_one_blank_line_apart() {
        let lines = text_of("one\n\n\n\ntwo\n\n---\n\nthree", 20);
        assert_eq!(
            lines,
            ["one", "", "two", "", "─".repeat(20).as_str(), "", "three"]
        );
    }

    #[test]
    fn lists_mark_each_item_and_indent_what_wraps() {
        let lines = text_of("- first item that is long enough to wrap\n- second", 20);
        assert!(lines[0].starts_with("• first"));
        assert!(lines[1].starts_with("  "), "{lines:?}");
        assert!(lines.iter().any(|l| l.starts_with("• second")));
    }

    #[test]
    fn nested_lists_indent_under_their_item_with_their_own_bullet() {
        let lines = text_of("- outer\n  - inner\n- next", 40);
        assert_eq!(lines, ["• outer", "  ◦ inner", "• next"]);
    }

    #[test]
    fn ordered_lists_count_from_their_start() {
        let lines = text_of("3. three\n4. four", 40);
        assert_eq!(lines, ["3. three", "4. four"]);
    }

    #[test]
    fn task_lists_show_boxes() {
        let lines = text_of("- [ ] todo\n- [x] done", 40);
        assert_eq!(lines, ["• ☐ todo", "• ☑ done"]);
    }

    #[test]
    fn quotes_keep_their_bar_on_every_line() {
        let lines = text_of(
            "> a quote long enough that it has to wrap around\n>\n> again",
            20,
        );
        assert!(lines.iter().all(|l| l.starts_with('▌')), "{lines:?}");
    }

    #[test]
    fn code_sits_in_a_box_with_its_language_and_keeps_its_spacing() {
        let lines = text_of("```rust\nfn main() {\n    go();\n}\n```", 30);
        assert!(lines[0].starts_with("╭─ rust ") && lines[0].ends_with('╮'));
        assert_eq!(lines[2], format!("│     go();{} │", " ".repeat(17)));
        assert!(lines.last().unwrap().starts_with('╰'));
        let widths: Vec<usize> = lines.iter().map(|l| l.width()).collect();
        assert!(widths.iter().all(|&w| w == 30), "{widths:?}");
    }

    #[test]
    fn long_code_lines_wrap_inside_the_box() {
        let code = format!("```\n{}\n```", "y".repeat(60));
        let rendered = render(&code, 30);
        assert!(rendered.lines.iter().all(|l| l.width() <= 30));
        assert_eq!(rendered.lines.len(), 2 + 3);
    }

    #[test]
    fn tables_draw_their_grid_with_columns_aligned() {
        let lines = text_of(
            "| Name | Age |\n|:-----|----:|\n| Ann | 7 |\n| Bob | 42 |",
            40,
        );
        assert_eq!(lines[0], "┌──────┬─────┐");
        assert_eq!(lines[1], "│ Name │ Age │");
        assert_eq!(lines[2], "├──────┼─────┤");
        assert_eq!(lines[3], "│ Ann  │   7 │");
        assert_eq!(lines[5], "└──────┴─────┘");
    }

    #[test]
    fn a_wide_table_shrinks_its_columns_and_wraps_cells() {
        let wide = "word ".repeat(20);
        let rendered = render(&format!("| a | b |\n|---|---|\n| {wide} | short |"), 30);
        assert!(
            rendered.lines.iter().all(|l| l.width() <= 30),
            "{:?}",
            plain(&rendered)
        );
    }

    #[test]
    fn inline_styles_carry_through() {
        let rendered = render("plain **bold** *it* `code` [link](x)", 60);
        let style_of = |word: &str| {
            rendered.lines[0]
                .spans
                .iter()
                .find(|s| s.content == word)
                .map(|s| s.style)
                .unwrap()
        };
        assert!(style_of("bold").add_modifier.contains(Modifier::BOLD));
        assert!(style_of("it").add_modifier.contains(Modifier::ITALIC));
        assert_eq!(style_of("code").fg, Some(theme::CODE));
        assert!(style_of("link").add_modifier.contains(Modifier::UNDERLINED));
    }

    #[test]
    fn images_show_their_alt_text() {
        let lines = text_of("![join shapes](a.png)", 40);
        assert_eq!(lines, ["▣ join shapes"]);
    }

    #[test]
    fn an_empty_document_has_no_lines() {
        assert!(render("", 40).lines.is_empty());
        assert!(render("\n\n  \n", 40).lines.is_empty());
    }
}

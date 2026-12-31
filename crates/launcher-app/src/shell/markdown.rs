//! Markdown の装飾描画 (段3スライスB)。iced 版 `screen/markdown.rs` の
//! 装飾を contixion `View` で再現する。
//!
//! 方式: `pulldown-cmark` でブロック列 (`Block`) へパースし、行内は
//! スタイル付きラン (`Run`) の列として保持する。contixion の
//! `View::text` は単一スタイル・単一行で、レイアウトに折り返し
//! (flex-wrap 相当) が無いため、ランを語・文字単位のアトムへ割り、
//! 文字幅の概算で自前に行へ詰めて折り返す。概算が実測より小さいと
//! 行末が切り取られるので、幅はやや大きめに見積もる。
//!
//! 表現できない装飾: `TextRun` は斜体・打ち消し線・字体を持たない。
//! 斜体はウェイト +100、打ち消しは sub 色、インラインコードと
//! コードブロックは背景色 (等幅字体なし) で代用する。リンクは
//! accent 色で示し、開く操作は従来どおりブロック後のボタン列。
//! 画像は alt 文を sub 色で示す (alt が空なら URL)。

use contixion::widgets::Palette;
use contixion::widgets::view::View;
use pulldown_cmark::{
    Alignment, BlockQuoteKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd,
};
use rust_i18n::t;

/// 行内スタイル。`link` は `Run` 側に持つ。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct Style {
    pub(super) strong: bool,
    pub(super) emphasis: bool,
    pub(super) strike: bool,
    pub(super) code: bool,
    pub(super) image: bool,
}

/// 同じスタイルが続く行内の文字列。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Run {
    pub(super) text: String,
    pub(super) style: Style,
    pub(super) link: Option<String>,
}

#[cfg(test)]
impl Run {
    fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            style: Style::default(),
            link: None,
        }
    }
}

/// 描画単位のブロック。
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Block {
    Heading {
        level: u8,
        runs: Vec<Run>,
    },
    Paragraph {
        runs: Vec<Run>,
    },
    Item {
        depth: usize,
        marker: String,
        runs: Vec<Run>,
    },
    Quote {
        kind: Option<BlockQuoteKind>,
        paragraphs: Vec<Vec<Run>>,
    },
    Code {
        lines: Vec<String>,
    },
    Table {
        aligns: Vec<Alignment>,
        rows: Vec<Vec<Vec<Run>>>,
    },
    Rule,
}

impl Block {
    /// ボタン列にするリンク (ラベル, URL)。見出し・表の中は色だけ。
    fn links(&self) -> Vec<(String, String)> {
        let runs: Vec<&Run> = match self {
            Self::Paragraph { runs } | Self::Item { runs, .. } => runs.iter().collect(),
            Self::Quote { paragraphs, .. } => paragraphs.iter().flatten().collect(),
            _ => return Vec::new(),
        };
        let mut links: Vec<(String, String)> = Vec::new();
        for run in runs {
            let Some(url) = &run.link else { continue };
            match links.last_mut() {
                Some((label, last_url)) if last_url == url => label.push_str(&run.text),
                _ => links.push((run.text.clone(), url.clone())),
            }
        }
        links
    }
}

struct ItemFrame {
    depth: usize,
    marker: String,
    /// 入れ子リストの前で既に出したか。
    flushed: bool,
}

struct QuoteState {
    kind: Option<BlockQuoteKind>,
    paragraphs: Vec<Vec<Run>>,
}

#[derive(Default)]
struct TableState {
    aligns: Vec<Alignment>,
    rows: Vec<Vec<Vec<Run>>>,
    row: Vec<Vec<Run>>,
}

#[derive(Default)]
struct Builder {
    blocks: Vec<Block>,
    runs: Vec<Run>,
    style: Style,
    link: Option<String>,
    image: Option<(String, usize)>,
    heading: Option<u8>,
    lists: Vec<Option<u64>>,
    items: Vec<ItemFrame>,
    quote: Option<QuoteState>,
    code: Option<String>,
    table: Option<TableState>,
}

impl Builder {
    fn push_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let style = self.style;
        let link = self.link.clone();
        match self.runs.last_mut() {
            Some(last) if last.style == style && last.link == link => {
                last.text.push_str(text);
            }
            _ => self.runs.push(Run {
                text: text.to_owned(),
                style,
                link,
            }),
        }
    }

    /// 前後の空白だけのランを落として現在のラン列を取り出す。
    fn take_runs(&mut self) -> Vec<Run> {
        let mut runs = std::mem::take(&mut self.runs);
        trim_runs(&mut runs);
        runs
    }

    fn runs_blank(&self) -> bool {
        self.runs.iter().all(|run| run.text.trim().is_empty())
    }

    fn flush_paragraph(&mut self) {
        if self.runs_blank() {
            self.runs.clear();
            return;
        }
        let runs = self.take_runs();
        self.blocks.push(Block::Paragraph { runs });
    }

    fn flush_item(&mut self) {
        if self.items.is_empty() {
            return;
        }
        if self.runs_blank() {
            self.runs.clear();
            return;
        }
        let runs = self.take_runs();
        let Some(frame) = self.items.last_mut() else {
            return;
        };
        let marker = if frame.flushed {
            String::new()
        } else {
            frame.marker.clone()
        };
        frame.flushed = true;
        let depth = frame.depth;
        self.blocks.push(Block::Item {
            depth,
            marker,
            runs,
        });
    }

    fn end_paragraph(&mut self) {
        if self.quote.is_some() {
            if !self.runs_blank() {
                let runs = self.take_runs();
                if let Some(quote) = &mut self.quote {
                    quote.paragraphs.push(runs);
                }
            } else {
                self.runs.clear();
            }
        } else if !self.items.is_empty() {
            // 項目内の段落境界は改行として残す。
            if !self.runs_blank() {
                self.push_text("\n");
            }
        } else if self.table.is_none() && self.heading.is_none() {
            self.flush_paragraph();
        }
    }

    fn finish_quote(&mut self) {
        let Some(mut quote) = self.quote.take() else {
            return;
        };
        if !self.runs_blank() {
            let runs = self.take_runs();
            quote.paragraphs.push(runs);
        } else {
            self.runs.clear();
        }
        // パーサが種別を返さない場合の `[!NOTE]` 等のマーカー。
        if quote.kind.is_none()
            && let Some(first) = quote.paragraphs.first_mut()
            && let Some(run) = first.first_mut()
        {
            for (marker, kind) in [
                ("[!NOTE]", BlockQuoteKind::Note),
                ("[!TIP]", BlockQuoteKind::Tip),
                ("[!IMPORTANT]", BlockQuoteKind::Important),
                ("[!WARNING]", BlockQuoteKind::Warning),
                ("[!CAUTION]", BlockQuoteKind::Caution),
            ] {
                if let Some(rest) = run.text.trim_start().strip_prefix(marker) {
                    run.text = rest.trim_start_matches(['\n', ' ']).to_owned();
                    quote.kind = Some(kind);
                    break;
                }
            }
            trim_runs(first);
        }
        quote
            .paragraphs
            .retain(|runs| runs.iter().any(|run| !run.text.trim().is_empty()));
        if quote.kind.is_some() || !quote.paragraphs.is_empty() {
            self.blocks.push(Block::Quote {
                kind: quote.kind,
                paragraphs: quote.paragraphs,
            });
        }
    }

    fn event(&mut self, event: Event<'_>) {
        match event {
            Event::Start(Tag::Heading { level, .. }) => {
                self.flush_paragraph();
                self.heading = Some(match level {
                    HeadingLevel::H1 => 1,
                    HeadingLevel::H2 => 2,
                    HeadingLevel::H3 => 3,
                    HeadingLevel::H4 => 4,
                    HeadingLevel::H5 => 5,
                    HeadingLevel::H6 => 6,
                });
            }
            Event::End(TagEnd::Heading(_)) => {
                let level = self.heading.take().unwrap_or(1);
                let runs = self.take_runs();
                if !runs.is_empty() {
                    self.blocks.push(Block::Heading { level, runs });
                }
            }
            Event::End(TagEnd::Paragraph) => self.end_paragraph(),
            Event::Start(Tag::CodeBlock(_)) => {
                self.flush_paragraph();
                self.code = Some(String::new());
            }
            Event::End(TagEnd::CodeBlock) => {
                let code = self.code.take().unwrap_or_default();
                let mut lines: Vec<String> = code.lines().map(str::to_owned).collect();
                while lines.last().is_some_and(|line| line.trim().is_empty()) {
                    lines.pop();
                }
                if self.quote.is_some() {
                    // 引用内のコードは段落として落とす。
                    for line in lines {
                        self.runs.push(Run {
                            text: line,
                            style: Style {
                                code: true,
                                ..Style::default()
                            },
                            link: None,
                        });
                        self.end_paragraph();
                    }
                } else if !lines.is_empty() {
                    self.blocks.push(Block::Code { lines });
                }
            }
            Event::Start(Tag::BlockQuote(kind)) => {
                self.flush_paragraph();
                self.quote = Some(QuoteState {
                    kind,
                    paragraphs: Vec::new(),
                });
            }
            Event::End(TagEnd::BlockQuote(_)) => self.finish_quote(),
            Event::Start(Tag::List(start)) => {
                if self.quote.is_some() {
                    self.lists.push(start);
                } else {
                    // 入れ子リストの前に親項目を出す。
                    self.flush_item();
                    if self.items.is_empty() {
                        self.flush_paragraph();
                    }
                    self.lists.push(start);
                }
            }
            Event::End(TagEnd::List(_)) => {
                self.lists.pop();
            }
            Event::Start(Tag::Item) => {
                let depth = self.lists.len().max(1);
                let marker = match self.lists.last_mut() {
                    Some(Some(number)) => {
                        let marker = format!("{number}.");
                        *number += 1;
                        marker
                    }
                    _ => "•".to_owned(),
                };
                if self.quote.is_some() {
                    self.push_text(&format!("{marker} "));
                } else {
                    self.items.push(ItemFrame {
                        depth,
                        marker,
                        flushed: false,
                    });
                }
            }
            Event::End(TagEnd::Item) => {
                if self.quote.is_some() {
                    self.end_paragraph();
                } else {
                    self.flush_item();
                    self.items.pop();
                }
            }
            Event::TaskListMarker(checked) => {
                self.push_text(if checked { "☑ " } else { "☐ " });
            }
            Event::Start(Tag::Table(aligns)) => {
                self.flush_paragraph();
                self.table = Some(TableState {
                    aligns,
                    ..TableState::default()
                });
            }
            Event::Start(Tag::TableRow) => {
                if let Some(table) = &mut self.table {
                    table.row.clear();
                }
            }
            Event::Start(Tag::TableCell) => self.runs.clear(),
            Event::End(TagEnd::TableCell) => {
                let cell = self.take_runs();
                if let Some(table) = &mut self.table {
                    table.row.push(cell);
                }
            }
            Event::End(TagEnd::TableHead | TagEnd::TableRow) => {
                if let Some(table) = &mut self.table
                    && !table.row.is_empty()
                {
                    table.rows.push(std::mem::take(&mut table.row));
                }
            }
            Event::End(TagEnd::Table) => {
                if let Some(table) = self.table.take()
                    && !table.rows.is_empty()
                {
                    self.blocks.push(Block::Table {
                        aligns: table.aligns,
                        rows: table.rows,
                    });
                }
            }
            Event::Start(Tag::Strong) => self.style.strong = true,
            Event::End(TagEnd::Strong) => self.style.strong = false,
            Event::Start(Tag::Emphasis) => self.style.emphasis = true,
            Event::End(TagEnd::Emphasis) => self.style.emphasis = false,
            Event::Start(Tag::Strikethrough) => self.style.strike = true,
            Event::End(TagEnd::Strikethrough) => self.style.strike = false,
            Event::Start(Tag::Link { dest_url, .. }) => {
                self.link = Some(dest_url.to_string());
            }
            Event::End(TagEnd::Link) => self.link = None,
            Event::Start(Tag::Image { dest_url, .. }) => {
                self.image = Some((dest_url.to_string(), self.runs.len()));
                self.style.image = true;
            }
            Event::End(TagEnd::Image) => {
                self.style.image = false;
                if let Some((url, start)) = self.image.take()
                    && self.runs[start..]
                        .iter()
                        .all(|run| run.text.trim().is_empty())
                {
                    self.runs.truncate(start);
                    self.runs.push(Run {
                        text: url,
                        style: Style {
                            image: true,
                            ..Style::default()
                        },
                        link: self.link.clone(),
                    });
                }
            }
            Event::Text(text) => {
                if let Some(code) = &mut self.code {
                    code.push_str(&text);
                } else {
                    self.push_text(&text);
                }
            }
            Event::Code(text) => {
                if let Some(code) = &mut self.code {
                    code.push_str(&text);
                } else {
                    let saved = self.style;
                    self.style.code = true;
                    self.push_text(&text);
                    self.style = saved;
                }
            }
            Event::SoftBreak => {
                if let Some(code) = &mut self.code {
                    code.push('\n');
                } else {
                    self.push_text(" ");
                }
            }
            Event::HardBreak => {
                if let Some(code) = &mut self.code {
                    code.push('\n');
                } else {
                    self.push_text("\n");
                }
            }
            Event::Rule => {
                self.flush_paragraph();
                self.blocks.push(Block::Rule);
            }
            Event::FootnoteReference(label) => {
                self.push_text(&format!("[^{label}]"));
            }
            _ => {}
        }
    }
}

/// 前後の空白ランを落とし、端のランの空白を削る。
fn trim_runs(runs: &mut Vec<Run>) {
    while runs.first().is_some_and(|run| run.text.trim().is_empty()) {
        runs.remove(0);
    }
    while runs.last().is_some_and(|run| run.text.trim().is_empty()) {
        runs.pop();
    }
    if let Some(first) = runs.first_mut() {
        first.text = first.text.trim_start().to_owned();
    }
    if let Some(last) = runs.last_mut() {
        last.text = last.text.trim_end().to_owned();
    }
    runs.retain(|run| !run.text.is_empty());
}

/// Markdown をブロック列へパースする。
pub(super) fn parse(markdown: &str) -> Vec<Block> {
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_GFM;
    let mut builder = Builder::default();
    for event in Parser::new_ext(markdown, options) {
        builder.event(event);
    }
    if builder.quote.is_some() {
        builder.finish_quote();
    }
    builder.flush_item();
    builder.flush_paragraph();
    builder.blocks
}

/// 描画の色。`accent` はリンク色 (Palette に無いので呼び出し側が渡す)。
#[derive(Debug, Clone, Copy)]
pub(super) struct Colors {
    pub(super) palette: Palette,
    pub(super) accent: [f32; 4],
}

/// 文字幅の概算 (px)。全角は `size`、半角は字形で粗く分ける。
fn char_width(ch: char, size: f32) -> f32 {
    let factor = match ch {
        ' ' => 0.30,
        'i' | 'l' | 'j' | '.' | ',' | ':' | ';' | '\'' | '|' | '!' | '(' | ')' | '[' | ']' => 0.34,
        'm' | 'w' | 'M' | 'W' => 0.92,
        'A'..='Z' => 0.70,
        _ if is_wide(ch) => 1.0,
        _ => 0.56,
    };
    size * factor
}

/// 東アジアの全角・かな・漢字など、概ね `size` 幅の文字か。
fn is_wide(ch: char) -> bool {
    matches!(ch,
        '\u{1100}'..='\u{11ff}'
        | '\u{2e80}'..='\u{a4cf}'
        | '\u{ac00}'..='\u{d7a3}'
        | '\u{f900}'..='\u{faff}'
        | '\u{fe30}'..='\u{fe4f}'
        | '\u{ff00}'..='\u{ff60}'
        | '\u{ffe0}'..='\u{ffe6}'
        | '\u{1f300}'..='\u{1faff}'
        | '\u{20000}'..='\u{3fffd}')
}

fn text_width(text: &str, size: f32, strong: bool) -> f32 {
    let width: f32 = text.chars().map(|ch| char_width(ch, size)).sum();
    if strong { width * 1.04 } else { width }
}

/// 折り返しの最小単位。コードは背景を割らないようラン全体で1つ。
struct Atom {
    text: String,
    style: Style,
    link: Option<String>,
    width: f32,
}

fn atomize(runs: &[Run], size: f32) -> Vec<Atom> {
    let mut atoms = Vec::new();
    for run in runs {
        if run.style.code {
            atoms.push(Atom {
                width: text_width(&run.text, size, run.style.strong) + 8.0,
                text: run.text.clone(),
                style: run.style,
                link: run.link.clone(),
            });
            continue;
        }
        let mut word = String::new();
        let flush_word = |word: &mut String, atoms: &mut Vec<Atom>| {
            if !word.is_empty() {
                atoms.push(Atom {
                    width: text_width(word, size, run.style.strong),
                    text: std::mem::take(word),
                    style: run.style,
                    link: run.link.clone(),
                });
            }
        };
        for ch in run.text.chars() {
            if ch == '\n' {
                flush_word(&mut word, &mut atoms);
                atoms.push(Atom {
                    text: "\n".to_owned(),
                    style: run.style,
                    link: None,
                    width: 0.0,
                });
            } else if ch.is_whitespace() {
                flush_word(&mut word, &mut atoms);
                if atoms.last().is_none_or(|atom: &Atom| atom.text != " ") {
                    atoms.push(Atom {
                        text: " ".to_owned(),
                        style: run.style,
                        link: run.link.clone(),
                        width: char_width(' ', size),
                    });
                }
            } else if is_wide(ch) {
                flush_word(&mut word, &mut atoms);
                atoms.push(Atom {
                    text: ch.to_string(),
                    style: run.style,
                    link: run.link.clone(),
                    width: char_width(ch, size),
                });
            } else {
                word.push(ch);
            }
        }
        flush_word(&mut word, &mut atoms);
    }
    atoms
}

/// アトム列を `avail` 幅の行へ詰める。行頭の空白は落とす。
fn pack(atoms: Vec<Atom>, avail: f32, size: f32) -> Vec<Vec<Atom>> {
    let avail = avail.max(size * 2.0);
    let mut lines: Vec<Vec<Atom>> = Vec::new();
    let mut line: Vec<Atom> = Vec::new();
    let mut used = 0.0_f32;
    let mut queue: std::collections::VecDeque<Atom> = atoms.into();
    while let Some(atom) = queue.pop_front() {
        if atom.text == "\n" {
            lines.push(std::mem::take(&mut line));
            used = 0.0;
            continue;
        }
        if line.is_empty() && atom.text == " " {
            continue;
        }
        if used + atom.width > avail {
            if atom.width > avail && atom.text.chars().count() > 1 {
                // 1行に収まらない語・コードは文字単位へ割る。
                let mut rest = atom.text.chars();
                let head: String = rest.by_ref().take(1).collect();
                let tail: String = rest.collect();
                let head_width = text_width(&head, size, atom.style.strong)
                    + if atom.style.code { 8.0 } else { 0.0 };
                queue.push_front(Atom {
                    text: tail,
                    style: atom.style,
                    link: atom.link.clone(),
                    width: atom.width - head_width,
                });
                queue.push_front(Atom {
                    text: head,
                    style: atom.style,
                    link: atom.link,
                    width: head_width,
                });
                continue;
            }
            if !line.is_empty() {
                lines.push(std::mem::take(&mut line));
                used = 0.0;
                if atom.text == " " {
                    continue;
                }
            }
        }
        used += atom.width;
        line.push(atom);
    }
    if !line.is_empty() || lines.is_empty() {
        lines.push(line);
    }
    lines
}

fn run_weight(style: Style, base: f32) -> f32 {
    if style.strong {
        base.max(700.0) + if base >= 700.0 { 100.0 } else { 0.0 }
    } else if style.emphasis {
        base + 100.0
    } else {
        base
    }
}

fn run_color(atom: &Atom, base: [f32; 4], colors: Colors) -> [f32; 4] {
    if atom.link.is_some() {
        colors.accent
    } else if atom.style.image || atom.style.strike {
        colors.palette.sub
    } else {
        base
    }
}

/// 1行分のアトムを、同じスタイル同士をまとめて描く。
fn line_view(line: Vec<Atom>, size: f32, base_weight: f32, base: [f32; 4], colors: Colors) -> View {
    let mut row = View::row().align_center();
    let mut merged: Vec<Atom> = Vec::new();
    for atom in line {
        match merged.last_mut() {
            Some(last)
                if last.style == atom.style && last.link == atom.link && !atom.style.code =>
            {
                last.text.push_str(&atom.text);
            }
            _ => merged.push(atom),
        }
    }
    if let Some(last) = merged.last_mut() {
        last.text = last.text.trim_end().to_owned();
    }
    for atom in merged.into_iter().filter(|atom| !atom.text.is_empty()) {
        let weight = run_weight(atom.style, base_weight);
        let color = run_color(&atom, base, colors);
        let view = if atom.style.code {
            View::boxed()
                .fill(colors.palette.card_bg)
                .radius(4.0)
                .pad(4.0, 1.0, 4.0, 1.0)
                .with(View::text(atom.text, size - 1.0, weight, color))
        } else {
            View::text(atom.text, size, weight, color)
        };
        row = row.with(view);
    }
    row
}

/// ラン列を折り返して行の列にする。
fn wrapped_lines(
    runs: &[Run],
    size: f32,
    base_weight: f32,
    base: [f32; 4],
    colors: Colors,
    avail: f32,
) -> Vec<View> {
    pack(atomize(runs, size), avail, size)
        .into_iter()
        .map(|line| line_view(line, size, base_weight, base, colors))
        .collect()
}

fn lines_column(lines: Vec<View>, gap: f32) -> View {
    View::column().gap(gap).with_all(lines)
}

fn alert_label(kind: BlockQuoteKind) -> String {
    match kind {
        BlockQuoteKind::Note => t!("alert_note"),
        BlockQuoteKind::Tip => t!("alert_tip"),
        BlockQuoteKind::Important => t!("alert_important"),
        BlockQuoteKind::Warning => t!("alert_warning"),
        BlockQuoteKind::Caution => t!("alert_caution"),
    }
    .into_owned()
}

fn block_view(block: &Block, colors: Colors, width: f32) -> View {
    let palette = colors.palette;
    match block {
        Block::Heading { level, runs } => {
            let size = match level {
                1 => 22.0,
                2 => 18.0,
                3 => 16.0,
                4 => 15.0,
                _ => 14.0,
            };
            let lines = wrapped_lines(runs, size, 700.0, palette.text, colors, width);
            let column = lines_column(lines, 2.0).width(width.max(0.0));
            if *level <= 2 {
                column
                    .pad(0.0, 4.0, 0.0, 4.0)
                    .border_bottom(1.0, palette.card_border)
            } else {
                column
            }
        }
        Block::Paragraph { runs } => lines_column(
            wrapped_lines(runs, 14.0, 400.0, palette.text, colors, width),
            3.0,
        ),
        Block::Item {
            depth,
            marker,
            runs,
        } => {
            #[expect(
                clippy::cast_precision_loss,
                reason = "list depth is a small nesting count"
            )]
            let indent = (*depth - 1) as f32 * 18.0;
            let marker_w = 22.0;
            let lines = wrapped_lines(
                runs,
                14.0,
                400.0,
                palette.text,
                colors,
                width - indent - marker_w,
            );
            View::row()
                .pad(indent, 0.0, 0.0, 0.0)
                .with(View::text(marker.clone(), 14.0, 600.0, palette.sub).width(marker_w))
                .with(lines_column(lines, 3.0))
        }
        Block::Quote { kind, paragraphs } => {
            let inner = width - 11.0;
            let mut body = View::column().gap(6.0);
            if let Some(kind) = kind {
                body = body.with(View::text(alert_label(*kind), 13.0, 700.0, colors.accent));
            }
            for runs in paragraphs {
                body = body.with(lines_column(
                    wrapped_lines(runs, 13.0, 400.0, palette.sub, colors, inner),
                    3.0,
                ));
            }
            View::row()
                .gap(8.0)
                .stretch()
                .with(View::row().width(3.0).fill(palette.card_border))
                .with(body)
        }
        Block::Code { lines } => {
            let mut column = View::column()
                .gap(2.0)
                .width(width.max(0.0))
                .pad(12.0, 8.0, 12.0, 8.0)
                .fill(palette.card_bg)
                .radius(6.0);
            for line in lines {
                let shown = if line.is_empty() { " " } else { line };
                column = column.with(View::text(shown.to_owned(), 12.5, 400.0, palette.text));
            }
            column
        }
        Block::Table { aligns, rows } => {
            let columns = rows.iter().map(Vec::len).max().unwrap_or(1).max(1);
            #[expect(
                clippy::cast_precision_loss,
                reason = "table column counts are far below f32 exact integers"
            )]
            let cell_w = width.max(0.0) / columns as f32;
            let mut table = View::column().width(width.max(0.0));
            for (index, cells) in rows.iter().enumerate() {
                let header = index == 0;
                let mut row = View::row()
                    .stretch()
                    .border_bottom(1.0, palette.card_border);
                for column_index in 0..columns {
                    let empty: &[Run] = &[];
                    let runs = cells.get(column_index).map_or(empty, Vec::as_slice);
                    let lines = wrapped_lines(
                        runs,
                        13.0,
                        if header { 700.0 } else { 400.0 },
                        palette.text,
                        colors,
                        cell_w - 16.0,
                    );
                    let align = aligns.get(column_index).copied().unwrap_or(Alignment::None);
                    let lines: Vec<View> = lines
                        .into_iter()
                        .map(|line| match align {
                            Alignment::Center => line.justify_center(),
                            Alignment::Right => line.justify_end(),
                            Alignment::Left | Alignment::None => line,
                        })
                        .collect();
                    let mut cell = lines_column(lines, 2.0)
                        .width(cell_w)
                        .pad(8.0, 4.0, 8.0, 4.0);
                    if header {
                        cell = cell.fill(palette.card_bg);
                    }
                    row = row.with(cell);
                }
                table = table.with(row);
            }
            table
        }
        Block::Rule => View::row()
            .height(1.0)
            .width(width.max(0.0))
            .fill(palette.card_border),
    }
}

/// Markdown を描く。リンクのボタン列は `link_buttons` が作り、
/// 各ブロックの直後へ挟む。空なら「説明はありません」。
pub(super) fn views(
    markdown: &str,
    colors: Colors,
    width: f32,
    link_buttons: &mut dyn FnMut(Vec<(String, String)>) -> Vec<View>,
) -> Vec<View> {
    let blocks = parse(markdown);
    if blocks.is_empty() {
        return vec![
            View::text(
                t!("no_description").into_owned(),
                13.0,
                400.0,
                colors.palette.sub,
            )
            .width(width.max(0.0)),
        ];
    }
    let mut views = Vec::new();
    for block in &blocks {
        views.push(block_view(block, colors, width));
        let links = block.links();
        if !links.is_empty() {
            views.extend(link_buttons(links));
        }
    }
    views
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(runs: &[Run]) -> String {
        runs.iter().map(|run| run.text.as_str()).collect()
    }

    #[test]
    fn inline_styles_are_kept_per_run() {
        let blocks =
            parse("a **bold** *em* ~~gone~~ `code` [link](https://example.com) ![alt](img.png)\n");
        let [Block::Paragraph { runs }] = blocks.as_slice() else {
            panic!("expected one paragraph: {blocks:?}");
        };
        let find = |text: &str| runs.iter().find(|run| run.text == text).expect(text);
        assert!(find("bold").style.strong);
        assert!(find("em").style.emphasis);
        assert!(find("gone").style.strike);
        assert!(find("code").style.code);
        assert_eq!(find("link").link.as_deref(), Some("https://example.com"));
        assert!(find("alt").style.image);
        assert_eq!(
            blocks[0].links(),
            vec![("link".to_owned(), "https://example.com".to_owned())]
        );
    }

    #[test]
    fn heading_list_quote_code_table_and_rule() {
        let md = "# Title\n\n- one\n  - nested\n- two\n\n1. first\n2. second\n\n> quoted **text**\n\n```rust\nlet x = 1;\n```\n\n| A | B |\n| :- | -: |\n| 1 | 2 |\n\n---\n";
        let blocks = parse(md);
        assert!(matches!(&blocks[0], Block::Heading { level: 1, runs } if plain(runs) == "Title"));
        let items: Vec<(&usize, &str, String)> = blocks
            .iter()
            .filter_map(|block| match block {
                Block::Item {
                    depth,
                    marker,
                    runs,
                } => Some((depth, marker.as_str(), plain(runs))),
                _ => None,
            })
            .collect();
        assert_eq!(
            items,
            vec![
                (&1, "•", "one".to_owned()),
                (&2, "•", "nested".to_owned()),
                (&1, "•", "two".to_owned()),
                (&1, "1.", "first".to_owned()),
                (&1, "2.", "second".to_owned()),
            ]
        );
        assert!(blocks.iter().any(|block| matches!(
            block,
            Block::Quote { kind: None, paragraphs }
                if paragraphs.len() == 1 && plain(&paragraphs[0]) == "quoted text"
        )));
        assert!(blocks.iter().any(|block| matches!(
            block,
            Block::Code { lines } if lines == &vec!["let x = 1;".to_owned()]
        )));
        assert!(blocks.iter().any(|block| matches!(
            block,
            Block::Table { aligns, rows }
                if aligns == &vec![Alignment::Left, Alignment::Right]
                    && rows.len() == 2
                    && plain(&rows[1][0]) == "1"
        )));
        assert!(matches!(blocks.last(), Some(Block::Rule)));
    }

    #[test]
    fn alert_marker_and_task_list() {
        let blocks = parse("> [!WARNING]\n> careful\n\n- [x] done\n- [ ] todo\n");
        assert!(matches!(
            &blocks[0],
            Block::Quote { kind: Some(BlockQuoteKind::Warning), paragraphs }
                if plain(&paragraphs[0]) == "careful"
        ));
        let items: Vec<String> = blocks
            .iter()
            .filter_map(|block| match block {
                Block::Item { runs, .. } => Some(plain(runs)),
                _ => None,
            })
            .collect();
        assert_eq!(items, vec!["☑ done".to_owned(), "☐ todo".to_owned()]);
    }

    #[test]
    fn empty_alt_shows_url_and_empty_input_has_no_blocks() {
        let blocks = parse("![](https://example.com/a.png)\n");
        let [Block::Paragraph { runs }] = blocks.as_slice() else {
            panic!("expected one paragraph: {blocks:?}");
        };
        assert_eq!(plain(runs), "https://example.com/a.png");
        assert!(runs[0].style.image);
        assert!(parse("").is_empty());
        assert!(parse("  \n\n").is_empty());
    }

    #[test]
    fn wrapping_packs_atoms_within_width() {
        let runs = vec![
            Run::plain("hello world this is a long paragraph "),
            Run {
                text: "強調".to_owned(),
                style: Style {
                    strong: true,
                    ..Style::default()
                },
                link: None,
            },
            Run::plain(" tail"),
        ];
        let lines = pack(atomize(&runs, 14.0), 120.0, 14.0);
        assert!(lines.len() > 1);
        for line in &lines {
            let width: f32 = line.iter().map(|atom| atom.width).sum();
            assert!(width <= 120.0, "line width {width}");
            assert_ne!(line.first().map(|atom| atom.text.as_str()), Some(" "));
        }
        // 強調ランは割れずにどこかの行へ残る。
        assert!(lines.iter().flatten().any(|atom| atom.style.strong));
    }

    #[test]
    fn wrapping_splits_overlong_word_and_honors_hard_break() {
        let runs = vec![Run::plain("abcdefghij\nkl")];
        let lines = pack(atomize(&runs, 14.0), 40.0, 14.0);
        let texts: Vec<String> = lines
            .iter()
            .map(|line| line.iter().map(|atom| atom.text.as_str()).collect())
            .collect();
        assert_eq!(texts.concat(), "abcdefghijkl");
        assert_eq!(texts.last().map(String::as_str), Some("kl"));
    }
}

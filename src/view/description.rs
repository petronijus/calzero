//! An event's description as Google keeps it: plain text, or HTML when it
//! was written in Google Calendar's own editor (`<p dir="ltr">…</p>`,
//! `<br>`, `<b>`, lists, links) or by a mail program's invitation.
//!
//! The card edits it as [`Rich`] text: the text as Google Calendar shows
//! it (paragraphs and breaks as lines, list items with a bullet or their
//! number, entities decoded, styles and scripts dropped) and the marks on
//! it: bold, italic, underline, strikethrough and links. [`parse`] reads
//! Google's HTML into it, [`Rich::to_html`] writes it back (lines as
//! `<br>`, lists as `<ul>`/`<ol>`, marks as `<b>`, `<i>`, `<u>`, `<s>`,
//! `<a href>`, plain web addresses as links), and the two agree: what is
//! written reads back as the same text and marks. [`written`] keeps a plain
//! description plain until it gets a mark; an unchanged description is
//! never written.

use std::ops::Range;

/// Tags that make a description HTML. Text with a `<` and none of them
/// (`a<b`, `<3`) stays plain.
const TAGS: &[&str] = &[
    "a",
    "b",
    "blockquote",
    "br",
    "code",
    "del",
    "div",
    "em",
    "font",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "hr",
    "html",
    "html-blob",
    "i",
    "li",
    "ol",
    "p",
    "pre",
    "s",
    "span",
    "strike",
    "strong",
    "table",
    "td",
    "tr",
    "u",
    "ul",
];

/// Tags whose start and end break the line.
const BLOCKS: &[&str] = &[
    "blockquote",
    "div",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "hr",
    "li",
    "ol",
    "p",
    "pre",
    "table",
    "tr",
    "ul",
];

/// Tags whose content is not text.
const HIDDEN: &[&str] = &["head", "script", "style", "title"];

/// Tags that never close.
const VOID: &[&str] = &["br", "hr"];

/// A mark on a stretch of a description's text.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Mark {
    Bold,
    Italic,
    Underline,
    Strike,
    /// A link to this address.
    Link(String),
}

impl Mark {
    /// Its kind, which is also the order its tag opens in (a link
    /// outermost).
    fn rank(&self) -> u8 {
        match self {
            Mark::Link(_) => 0,
            Mark::Bold => 1,
            Mark::Italic => 2,
            Mark::Underline => 3,
            Mark::Strike => 4,
        }
    }

    /// The same kind of mark: any link is a link.
    pub fn same_kind(&self, other: &Mark) -> bool {
        self.rank() == other.rank()
    }

    fn open_tag(&self) -> String {
        match self {
            Mark::Link(url) => format!("<a href=\"{}\">", escape_attr(url)),
            Mark::Bold => "<b>".into(),
            Mark::Italic => "<i>".into(),
            Mark::Underline => "<u>".into(),
            Mark::Strike => "<s>".into(),
        }
    }

    fn close_tag(&self) -> &'static str {
        match self {
            Mark::Link(_) => "</a>",
            Mark::Bold => "</b>",
            Mark::Italic => "</i>",
            Mark::Underline => "</u>",
            Mark::Strike => "</s>",
        }
    }
}

/// A mark over a byte range of the text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub range: Range<usize>,
    pub mark: Mark,
}

/// A description as the card edits it: text and the marks on it, each
/// kind's spans apart, sorted and merged.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Rich {
    text: String,
    spans: Vec<Span>,
}

impl Rich {
    /// `text` without marks.
    pub fn plain(text: &str) -> Self {
        Self {
            text: text.to_owned(),
            spans: Vec::new(),
        }
    }

    /// `text` with `spans` (any order, overlaps merged).
    pub fn new(text: &str, spans: Vec<Span>) -> Self {
        let mut r = Self {
            text: text.to_owned(),
            spans,
        };
        r.normalize();
        r
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn spans(&self) -> &[Span] {
        &self.spans
    }

    /// The same text and marks, spaces and empty lines around them aside.
    pub fn same_as(&self, other: &Rich) -> bool {
        self.trimmed() == other.trimmed()
    }

    /// Without any mark.
    pub fn is_plain(&self) -> bool {
        self.spans.is_empty()
    }

    /// The marks on the character before `offset`: what typing there
    /// continues.
    pub fn marks_before(&self, offset: usize) -> Vec<Mark> {
        if offset == 0 {
            return Vec::new();
        }
        self.spans
            .iter()
            .filter(|s| s.range.start < offset && offset <= s.range.end)
            .map(|s| s.mark.clone())
            .collect()
    }

    /// Whether every character of `range` has a mark of `kind`'s kind (an
    /// empty range: the character before it).
    pub fn has(&self, range: Range<usize>, kind: &Mark) -> bool {
        if range.is_empty() {
            return self
                .marks_before(range.start)
                .iter()
                .any(|m| m.same_kind(kind));
        }
        let parts = self.markable(range);
        !parts.is_empty()
            && parts.iter().all(|part| {
                self.spans.iter().any(|s| {
                    s.mark.same_kind(kind) && s.range.start <= part.start && s.range.end >= part.end
                })
            })
    }

    /// The parts of `range` a mark can be on: not a line break, not a list
    /// item's bullet or number (HTML has no mark for those).
    fn markable(&self, range: Range<usize>) -> Vec<Range<usize>> {
        within(&self.contents(), range)
    }

    /// Each line's text after its bullet or number: where marks can be.
    fn contents(&self) -> Vec<Range<usize>> {
        let mut out = Vec::new();
        let mut at = 0;
        for line in self.text.split('\n') {
            let start = at + list_item(line).map_or(0, |i| i.content);
            out.push(start..at + line.len());
            at += line.len() + 1;
        }
        out
    }

    /// `kind` taken off `range`.
    pub fn remove(&mut self, range: Range<usize>, kind: &Mark) {
        if range.is_empty() {
            return;
        }
        let mut kept = Vec::with_capacity(self.spans.len() + 1);
        for s in self.spans.drain(..) {
            if !s.mark.same_kind(kind) || s.range.end <= range.start || s.range.start >= range.end {
                kept.push(s);
                continue;
            }
            if s.range.start < range.start {
                kept.push(Span {
                    range: s.range.start..range.start,
                    mark: s.mark.clone(),
                });
            }
            if s.range.end > range.end {
                kept.push(Span {
                    range: range.end..s.range.end,
                    mark: s.mark,
                });
            }
        }
        self.spans = kept;
        self.normalize();
    }

    /// `mark` put on `range` (a link replaces the links there).
    pub fn add(&mut self, range: Range<usize>, mark: Mark) {
        if range.is_empty() {
            return;
        }
        if matches!(mark, Mark::Link(_)) {
            self.remove(range.clone(), &mark);
        }
        self.spans.push(Span { range, mark });
        self.normalize();
    }

    /// `mark` on `range` when some of it lacks it, else off: what `Ctrl+B`
    /// does to a selection. Whether it is on now.
    pub fn toggle(&mut self, range: Range<usize>, mark: Mark) -> bool {
        if self.has(range.clone(), &mark) {
            self.remove(range, &mark);
            false
        } else {
            self.add(range, mark);
            true
        }
    }

    /// Every link in the text with where it goes: the link marks, then the
    /// web addresses outside them, which open as they read.
    pub fn links(&self) -> Vec<(Range<usize>, String)> {
        let mut links: Vec<(Range<usize>, String)> = self
            .spans
            .iter()
            .filter_map(|s| match &s.mark {
                Mark::Link(url) => Some((s.range.clone(), url.clone())),
                _ => None,
            })
            .collect();
        for r in web_addresses(&self.text) {
            if !links
                .iter()
                .any(|(l, _)| l.start < r.end && r.start < l.end)
            {
                links.push((r.clone(), self.text[r].to_owned()));
            }
        }
        links
    }

    /// The link at `offset`: a link mark, or a web address in the text
    /// (which Google shows as a link). Its range and address.
    pub fn link_at(&self, offset: usize) -> Option<(Range<usize>, String)> {
        let marked = self.spans.iter().find(|s| {
            matches!(s.mark, Mark::Link(_)) && s.range.start <= offset && offset <= s.range.end
        });
        if let Some(Span {
            range,
            mark: Mark::Link(url),
        }) = marked
        {
            return Some((range.clone(), url.clone()));
        }
        web_addresses(&self.text)
            .into_iter()
            .find(|r| r.start <= offset && offset <= r.end)
            .map(|r| (r.clone(), self.text[r].to_owned()))
    }

    /// `range` replaced by `new`. The new text gets `marks` when given (a
    /// mark switched on or off before typing), else the marks of the
    /// character before it; a link only when typed inside one.
    pub fn edit(&mut self, range: Range<usize>, new: &str, marks: Option<&[Mark]>) {
        // Only what changes: an input method replaces the whole text to
        // commit one composed letter (a dead key's `ť`), and the marks of
        // what stays must stay.
        let old = &self.text[range.clone()];
        let prefix = common_prefix(old, new);
        let suffix = common_suffix(&old[prefix..], &new[prefix..]);
        if prefix == old.len() && prefix == new.len() {
            return;
        }
        let (start, end) = (range.start + prefix, range.end - suffix);
        let new = &new[prefix..new.len() - suffix];
        let given: Vec<Mark> = match marks {
            Some(m) => m
                .iter()
                .filter(|m| !matches!(m, Mark::Link(_)))
                .cloned()
                .collect(),
            None => {
                let inside_link = |m: &Mark| {
                    self.spans
                        .iter()
                        .any(|s| &s.mark == m && s.range.start < start && s.range.end > end)
                };
                self.marks_before(start)
                    .into_iter()
                    .filter(|m| !matches!(m, Mark::Link(_)) || inside_link(m))
                    .collect()
            }
        };
        let moved = |at: usize| {
            if at <= start {
                at
            } else if at >= end {
                at - (end - start) + new.len()
            } else {
                start
            }
        };
        for s in &mut self.spans {
            s.range = moved(s.range.start)..moved(s.range.end);
        }
        self.text.replace_range(start..end, new);
        let inserted = start..start + new.len();
        if !inserted.is_empty() {
            // The new text has exactly the marks given: cut out of every
            // span in one pass, then marked.
            let mut kept = Vec::with_capacity(self.spans.len() + 1);
            for s in self.spans.drain(..) {
                if s.range.end <= inserted.start || s.range.start >= inserted.end {
                    kept.push(s);
                    continue;
                }
                if s.range.start < inserted.start {
                    kept.push(Span {
                        range: s.range.start..inserted.start,
                        mark: s.mark.clone(),
                    });
                }
                if s.range.end > inserted.end {
                    kept.push(Span {
                        range: inserted.end..s.range.end,
                        mark: s.mark,
                    });
                }
            }
            self.spans = kept;
            for mark in given {
                self.spans.push(Span {
                    range: inserted.clone(),
                    mark,
                });
            }
        }
        self.normalize();
    }

    /// The text made `new` by one edit ending at `cursor` (the editor's
    /// cursor after it, which places an edit among repeated characters):
    /// [`Rich::edit`] with the edit found by comparing the two.
    pub fn edit_to(&mut self, new: &str, cursor: usize, marks: Option<&[Mark]>) {
        let old = self.text.as_str();
        if old == new {
            return;
        }
        let prefix = common_prefix(old, new);
        let suffix = common_suffix(&old[prefix..], &new[prefix..]);
        let deleted = old.len() - prefix - suffix;
        let inserted = new.len() - prefix - suffix;
        // Among repeated characters the edit can sit further left; the
        // cursor ends the inserted text.
        let mut start = prefix;
        if cursor < prefix + inserted {
            let at = cursor.saturating_sub(inserted);
            let same = |a: Option<&str>, b: Option<&str>| a.is_some() && a == b;
            if same(old.get(..at), new.get(..at))
                && same(old.get(at + deleted..), new.get(at + inserted..))
                && new.get(at..at + inserted).is_some()
            {
                start = at;
            }
        }
        let piece = new[start..start + inserted].to_owned();
        self.edit(start..start + deleted, &piece, marks);
    }

    /// Without spaces and empty lines around the text.
    fn trimmed(&self) -> Rich {
        let lead = self.text.len() - self.text.trim_start().len();
        let text = self.text.trim();
        let spans = self
            .spans
            .iter()
            .map(|s| Span {
                range: s.range.start.saturating_sub(lead).min(text.len())
                    ..s.range.end.saturating_sub(lead).min(text.len()),
                mark: s.mark.clone(),
            })
            .collect();
        Rich::new(text, spans)
    }

    /// Each kind's spans in order, inside the text, empty ones gone and
    /// touching ones of the same mark merged; overlapping links cut.
    fn normalize(&mut self) {
        let len = self.text.len();
        let text = &self.text;
        let boundary = |mut at: usize| {
            at = at.min(len);
            while !text.is_char_boundary(at) {
                at -= 1;
            }
            at
        };
        for s in &mut self.spans {
            s.range = boundary(s.range.start)..boundary(s.range.end);
        }
        let contents = self.contents();
        let cut: Vec<Span> = self
            .spans
            .iter()
            .flat_map(|s| {
                within(&contents, s.range.clone())
                    .into_iter()
                    .map(|part| Span {
                        range: part,
                        mark: s.mark.clone(),
                    })
            })
            .collect();
        self.spans = cut;
        self.spans
            .sort_by_key(|s| (s.mark.rank(), s.range.start, s.range.end));
        let mut out: Vec<Span> = Vec::with_capacity(self.spans.len());
        for mut s in self.spans.drain(..) {
            if let Some(last) = out.last_mut() {
                if last.mark == s.mark && s.range.start <= last.range.end {
                    last.range.end = last.range.end.max(s.range.end);
                    continue;
                }
                if last.mark.same_kind(&s.mark) && s.range.start < last.range.end {
                    // Two different links over one stretch: the first keeps it.
                    if s.range.end <= last.range.end {
                        continue;
                    }
                    s.range.start = last.range.end;
                }
            }
            out.push(s);
        }
        self.spans = out;
    }

    /// The description as HTML for Google, which [`parse`] reads back as
    /// the same text and marks: lines joined by `<br>`, list lines as
    /// `<ul>`/`<ol>`, marks as tags, spaces HTML would merge as `&nbsp;`,
    /// plain web addresses as links, and in a `<span>` when nothing else
    /// would say it is HTML.
    pub fn to_html(&self) -> String {
        let r = self.trimmed();
        let mut out = String::new();
        // Open lists, innermost last: whether each is numbered, and the
        // number its next item has.
        let mut lists: Vec<(bool, u32)> = Vec::new();
        // The line before: none yet, a list item, or text (empty or not).
        #[derive(PartialEq)]
        enum Before {
            Nothing,
            Item,
            Text { empty: bool },
        }
        let mut before = Before::Nothing;
        let mut at = 0;
        for line in r.text.split('\n') {
            let range = at..at + line.len();
            at = range.end + 1;
            match list_item(line) {
                Some(item) => {
                    if before == (Before::Text { empty: true }) {
                        // An empty line before a list is a break of its own.
                        out.push_str("<br>");
                    }
                    let depth = item.depth;
                    while lists.len() > depth + 1 {
                        close_list(&mut out, &mut lists);
                    }
                    // Another kind of list, or numbers that do not go on
                    // (`8. 12.` after `1. 12.`, a date): a list of its own.
                    if lists.len() == depth + 1
                        && (lists[depth].0 != item.numbered
                            || (item.numbered && lists[depth].1 != item.number))
                    {
                        close_list(&mut out, &mut lists);
                    }
                    if lists.len() == depth + 1 {
                        out.push_str("</li>");
                    }
                    while lists.len() < depth + 1 {
                        let own = lists.len() == depth;
                        match (item.numbered, own && item.number != 1) {
                            (true, true) => {
                                out.push_str(&format!("<ol start=\"{}\">", item.number))
                            }
                            (true, false) => out.push_str("<ol>"),
                            (false, _) => out.push_str("<ul>"),
                        }
                        lists.push((item.numbered, item.number));
                    }
                    lists[depth].1 = item.number.saturating_add(1);
                    out.push_str("<li>");
                    r.inline(&mut out, range.start + item.content..range.end);
                    before = Before::Item;
                }
                None => {
                    while !lists.is_empty() {
                        close_list(&mut out, &mut lists);
                    }
                    if matches!(before, Before::Text { .. }) {
                        out.push_str("<br>");
                    }
                    r.inline(&mut out, range);
                    before = Before::Text {
                        empty: line.is_empty(),
                    };
                }
            }
        }
        while !lists.is_empty() {
            close_list(&mut out, &mut lists);
        }
        if is_html(&out) {
            out
        } else {
            format!("<span>{out}</span>")
        }
    }

    /// `range` of the text (within one line) as HTML, its marks as tags.
    fn inline(&self, out: &mut String, range: Range<usize>) {
        let mut cuts: Vec<usize> = vec![range.start, range.end];
        for s in &self.spans {
            for at in [s.range.start, s.range.end] {
                if range.start < at && at < range.end {
                    cuts.push(at);
                }
            }
        }
        cuts.sort_unstable();
        cuts.dedup();
        let mut open: Vec<Mark> = Vec::new();
        let mut after_space = true;
        for piece in cuts.windows(2) {
            let (a, b) = (piece[0], piece[1]);
            let mut want: Vec<Mark> = self
                .spans
                .iter()
                .filter(|s| s.range.start <= a && s.range.end >= b)
                .map(|s| s.mark.clone())
                .collect();
            want.sort_by_key(Mark::rank);
            let keep = open.iter().zip(&want).take_while(|(o, w)| o == w).count();
            while open.len() > keep {
                if let Some(m) = open.pop() {
                    out.push_str(m.close_tag());
                }
            }
            for m in &want[keep..] {
                out.push_str(&m.open_tag());
                open.push(m.clone());
            }
            let text = &self.text[a..b];
            let line_end = b == range.end;
            if want.iter().any(|m| matches!(m, Mark::Link(_))) {
                out.push_str(&escape(text, &mut after_space, line_end));
            } else {
                out.push_str(&linked(text, &mut after_space, line_end));
            }
        }
        while let Some(m) = open.pop() {
            out.push_str(m.close_tag());
        }
    }
}

fn close_list(out: &mut String, lists: &mut Vec<(bool, u32)>) {
    if let Some((numbered, _)) = lists.pop() {
        out.push_str(if numbered { "</li></ol>" } else { "</li></ul>" });
    }
}

/// A line of a list: `  • text` or `  2. text`, two spaces a level.
struct ListItem {
    depth: usize,
    numbered: bool,
    number: u32,
    /// Where its text starts in the line.
    content: usize,
}

/// Not one when HTML could not give it back as written: an odd indent, a
/// number with a leading zero.
fn list_item(line: &str) -> Option<ListItem> {
    let indent = line.len() - line.trim_start_matches(' ').len();
    if !indent.is_multiple_of(2) {
        return None;
    }
    let rest = &line[indent..];
    if let Some(text) = rest.strip_prefix("• ") {
        return Some(ListItem {
            depth: indent / 2,
            numbered: false,
            number: 1,
            content: line.len() - text.len(),
        });
    }
    let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    if (1..=9).contains(&digits) && !rest.starts_with('0') {
        let text = rest[digits..].strip_prefix(". ")?;
        return Some(ListItem {
            depth: indent / 2,
            numbered: true,
            number: rest[..digits].parse().ok()?,
            content: line.len() - text.len(),
        });
    }
    None
}

/// The parts of `range` inside `contents` (sorted, apart).
fn within(contents: &[Range<usize>], range: Range<usize>) -> Vec<Range<usize>> {
    let first = contents.partition_point(|c| c.end <= range.start);
    contents[first..]
        .iter()
        .take_while(|c| c.start < range.end)
        .map(|c| c.start.max(range.start)..c.end.min(range.end))
        .filter(|r| r.start < r.end)
        .collect()
}

/// How long the start `a` and `b` share is, in bytes, on whole characters.
fn common_prefix(a: &str, b: &str) -> usize {
    a.char_indices()
        .zip(b.chars())
        .find(|((_, x), y)| x != y)
        .map_or(a.len().min(b.len()), |((i, _), _)| i)
}

/// How long the end `a` and `b` share is, in bytes, on whole characters.
fn common_suffix(a: &str, b: &str) -> usize {
    a.chars()
        .rev()
        .zip(b.chars().rev())
        .take_while(|(x, y)| x == y)
        .map(|(x, _)| x.len_utf8())
        .sum()
}

/// `s` escaped for HTML text; a space after a space (or at the line's
/// start, `after_space` on) or at its end (`line_end`) as `&nbsp;`, so HTML
/// keeps it.
fn escape(s: &str, after_space: &mut bool, line_end: bool) -> String {
    let mut out = String::with_capacity(s.len());
    let trailing = if line_end {
        s.trim_end_matches([' ', '\t', '\u{a0}']).len()
    } else {
        s.len()
    };
    for (i, c) in s.char_indices() {
        match c {
            ' ' | '\t' | '\u{a0}' if i >= trailing => out.push_str("&nbsp;"),
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            ' ' | '\t' | '\u{a0}' if *after_space => out.push_str("&nbsp;"),
            '\u{a0}' => out.push_str("&nbsp;"),
            '\t' => out.push(' '),
            c => out.push(c),
        }
        *after_space = matches!(c, ' ' | '\t' | '\u{a0}');
    }
    out
}

fn escape_attr(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// The web addresses (`http://`, `https://`) in `text`, without the
/// punctuation that ends a sentence or closes a bracket around them.
fn web_addresses(text: &str) -> Vec<Range<usize>> {
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(i) = ["https://", "http://"]
        .iter()
        .filter_map(|p| text[from..].find(p))
        .min()
    {
        let start = from + i;
        let end = text[start..]
            .find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"'))
            .map_or(text.len(), |e| start + e);
        let mut url = text[start..end]
            .trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']', '\''])
            .len();
        if text[start..start + url].contains('(') && text[start + url..end].starts_with(')') {
            url += 1;
        }
        found.push(start..start + url);
        from = (start + url).max(start + 1);
    }
    found
}

/// `text` as HTML with its web addresses as links.
fn linked(text: &str, after_space: &mut bool, line_end: bool) -> String {
    let mut out = String::new();
    let mut at = 0;
    for r in web_addresses(text) {
        out.push_str(&escape(&text[at..r.start], after_space, false));
        let url = &text[r.clone()];
        out.push_str(&format!(
            "<a href=\"{}\">{}</a>",
            escape_attr(url),
            escape(url, after_space, false)
        ));
        at = r.end;
    }
    out.push_str(&escape(&text[at..], after_space, line_end));
    out
}

/// One tag: its lowercase name, whether it closes, its attributes.
#[derive(Debug, PartialEq)]
struct Tag {
    name: String,
    closing: bool,
    attrs: String,
}

/// The tag in `s` starting at its `<`, and the byte length it takes; `None`
/// when `<` does not start one (`a < b`, `<3`).
fn tag_at(s: &str) -> Option<(Tag, usize)> {
    let rest = s.strip_prefix('<')?;
    let (closing, rest) = match rest.strip_prefix('/') {
        Some(r) => (true, r),
        None => (false, rest),
    };
    let name_len = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
        .unwrap_or(rest.len());
    if name_len == 0 || !rest.starts_with(|c: char| c.is_ascii_alphabetic()) {
        return None;
    }
    let name = rest[..name_len].to_ascii_lowercase();
    // The end: the first `>` outside a quoted attribute value.
    let mut quote = None;
    let mut end = None;
    for (i, c) in rest[name_len..].char_indices() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '>') => {
                end = Some(name_len + i);
                break;
            }
            (None, '<') => return None,
            _ => {}
        }
    }
    let end = end?;
    let attrs = &rest[name_len..end];
    if !attributes_ok(attrs) {
        return None;
    }
    let taken = 1 + usize::from(closing) + end + 1;
    Some((
        Tag {
            name,
            closing,
            attrs: attrs.to_owned(),
        },
        taken,
    ))
}

/// Whether `attrs` reads as a tag's attributes: none, or each one
/// `name="value"` (quoted or not), with an optional closing `/`. Bare
/// words (`<b and c>` in plain text) are not attributes.
fn attributes_ok(attrs: &str) -> bool {
    let mut rest = attrs.trim_end().trim_end_matches('/');
    if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
        return false;
    }
    loop {
        rest = rest.trim_start();
        if rest.is_empty() {
            return true;
        }
        let name = rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':')))
            .unwrap_or(rest.len());
        if name == 0 {
            return false;
        }
        rest = rest[name..].trim_start();
        let Some(value) = rest.strip_prefix('=') else {
            return false;
        };
        rest = value.trim_start();
        rest = match rest.chars().next() {
            Some(q @ ('"' | '\'')) => match rest[1..].find(q) {
                Some(e) => &rest[e + 2..],
                None => return false,
            },
            Some(_) => {
                let e = rest.find(char::is_whitespace).unwrap_or(rest.len());
                &rest[e..]
            }
            None => return false,
        };
    }
}

/// The value of attribute `name` in a tag's attributes, entities decoded.
fn attribute(attrs: &str, name: &str) -> Option<String> {
    let lower = attrs.to_ascii_lowercase();
    let mut from = 0;
    while let Some(i) = lower[from..].find(name) {
        let at = from + i;
        from = at + name.len();
        let before_ok = at == 0 || lower[..at].ends_with(|c: char| c.is_whitespace());
        let after = attrs[from..].trim_start();
        if !before_ok || !after.starts_with('=') {
            continue;
        }
        let value = after[1..].trim_start();
        let raw = match value.chars().next() {
            Some(q @ ('"' | '\'')) => value[1..].split(q).next().unwrap_or(""),
            _ => value
                .split(|c: char| c.is_whitespace() || c == '>')
                .next()
                .unwrap_or(""),
        };
        return Some(decode(raw));
    }
    None
}

/// The marks an inline `style` attribute sets, and whether it says the
/// weight is normal (Google Docs wraps a paste in `<b style="font-weight:
/// normal">`).
fn style_marks(style: &str) -> (Vec<Mark>, bool) {
    let mut marks = Vec::new();
    let mut normal_weight = false;
    for decl in style.split(';') {
        let Some((prop, value)) = decl.split_once(':') else {
            continue;
        };
        let (prop, value) = (
            prop.trim().to_ascii_lowercase(),
            value.trim().to_ascii_lowercase(),
        );
        match prop.as_str() {
            "font-weight" => match value.as_str() {
                "bold" | "bolder" => marks.push(Mark::Bold),
                "normal" | "lighter" => normal_weight = true,
                v => match v.parse::<u32>() {
                    Ok(w) if w >= 600 => marks.push(Mark::Bold),
                    Ok(_) => normal_weight = true,
                    Err(_) => {}
                },
            },
            "font-style" if value.starts_with("italic") || value.starts_with("oblique") => {
                marks.push(Mark::Italic)
            }
            "text-decoration" | "text-decoration-line" => {
                if value.contains("underline") {
                    marks.push(Mark::Underline);
                }
                if value.contains("line-through") {
                    marks.push(Mark::Strike);
                }
            }
            _ => {}
        }
    }
    (marks, normal_weight)
}

/// Whether `s` is HTML: it has a tag calzero knows that is plainly one, a
/// `<br>`, a tag with attributes, or one closed later. A bare `<b>` in a
/// sentence about tags is text.
pub fn is_html(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    s.match_indices('<').any(|(i, _)| {
        tag_at(&s[i..]).is_some_and(|(t, len)| {
            TAGS.contains(&t.name.as_str())
                && (t.closing
                    || VOID.contains(&t.name.as_str())
                    || s[i..i + len].contains('=')
                    || lower[i + len..].contains(&format!("</{}", t.name)))
        })
    })
}

/// `s` with its character references decoded (`&amp;`, `&nbsp;`, `&#39;`,
/// `&#x2014;`); an unknown one stays as it is.
pub fn decode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let end = rest[1..]
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '#'))
            .map(|e| e + 1);
        let named = match end {
            Some(e) if rest[e..].starts_with(';') => Some(&rest[1..e]),
            _ => None,
        };
        let ch = named.and_then(|n| match n {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some('\u{a0}'),
            "ndash" => Some('–'),
            "mdash" => Some('—'),
            "hellip" => Some('…'),
            "rsquo" => Some('’'),
            "lsquo" => Some('‘'),
            "rdquo" => Some('”'),
            "ldquo" => Some('“'),
            "bull" => Some('•'),
            "copy" => Some('©'),
            "euro" => Some('€'),
            _ => {
                let num = n.strip_prefix('#')?;
                let code = match num.strip_prefix(['x', 'X']) {
                    Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                    None => num.parse().ok()?,
                };
                // A control character (`&#0;`) is no text.
                char::from_u32(code).map(|c| {
                    if c.is_control() && !matches!(c, '\n' | '\t') {
                        '\u{fffd}'
                    } else {
                        c
                    }
                })
            }
        });
        match (ch, named) {
            (Some(c), Some(n)) => {
                out.push(c);
                rest = &rest[n.len() + 2..];
            }
            _ => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Reads HTML into text and marks, as it goes.
#[derive(Default)]
struct Reader {
    out: String,
    spans: Vec<Span>,
    /// Open inline elements, innermost last: the tag and the marks it
    /// started, each with where.
    open: Vec<(String, Vec<(Mark, usize)>)>,
    /// Open lists, innermost last: `None` bulleted, `Some(n)` numbered at n.
    lists: Vec<Option<u32>>,
    /// The end of a list item's bullet: a block right after it starts no
    /// new line (`<li><p>…`).
    bullet_end: Option<usize>,
    /// Spaces before here stay at a line's end: written as `&nbsp;`, or a
    /// bullet's.
    keep: usize,
}

impl Reader {
    fn at_line_start(&self) -> bool {
        self.out.is_empty() || self.out.ends_with('\n') || self.bullet_end == Some(self.out.len())
    }

    /// The text cut to `len`; marks that reached past it end there.
    fn truncate(&mut self, len: usize) {
        self.out.truncate(len);
        for (_, marks) in &mut self.open {
            for (_, start) in marks {
                *start = (*start).min(len);
            }
        }
        for s in &mut self.spans {
            s.range.end = s.range.end.min(len);
            s.range.start = s.range.start.min(len);
        }
    }

    /// The line ended with `with`, its trailing spaces gone.
    fn end_line(&mut self) {
        let kept = self
            .out
            .trim_end_matches([' ', '\t'])
            .len()
            .max(self.keep.min(self.out.len()));
        self.truncate(kept);
        self.out.push('\n');
        // A mark that has no text on this line starts on the next.
        let next = self.out.len();
        for (_, marks) in &mut self.open {
            for (_, start) in marks {
                if *start >= kept {
                    *start = next;
                }
            }
        }
    }

    /// `<br>`: a line break, always (but none before any text).
    fn hard_break(&mut self) {
        if !self.out.is_empty() {
            self.end_line();
        }
    }

    /// A block's start: a new line, unless at one (or right after a
    /// bullet: `<li><p>`).
    fn block_break(&mut self) {
        if !self.at_line_start() {
            self.end_line();
        }
    }

    /// A block's end: a new line, unless at one (an empty item's bullet
    /// ends its line too).
    fn block_end(&mut self) {
        if !self.out.is_empty() && !self.out.ends_with('\n') {
            self.end_line();
        }
    }

    /// A line break in the markup's text: at most one empty line in a row.
    fn markup_break(&mut self) {
        if self.out.is_empty() {
            return;
        }
        let trailing = self.out.len() - self.out.trim_end_matches('\n').len();
        if trailing < 2 {
            self.end_line();
        }
    }

    fn text(&mut self, s: &str) {
        for ch in decode(s).chars() {
            match ch {
                '\n' => self.markup_break(),
                '\r' => {}
                // A no-break space is how Google's editor keeps two
                // spaces; in a text field it is a space.
                '\u{a0}' => {
                    self.out.push(' ');
                    self.keep = self.out.len();
                }
                c if c.is_whitespace() => {
                    if !self.at_line_start() && !self.out.ends_with(' ') {
                        self.out.push(' ');
                    }
                }
                c => self.out.push(c),
            }
        }
    }

    fn open_inline(&mut self, tag: &Tag) {
        let style = attribute(&tag.attrs, "style").unwrap_or_default();
        let (mut marks, normal_weight) = style_marks(&style);
        match tag.name.as_str() {
            "b" | "strong" if !normal_weight => marks.push(Mark::Bold),
            "i" | "em" => marks.push(Mark::Italic),
            "u" => marks.push(Mark::Underline),
            "s" | "strike" | "del" => marks.push(Mark::Strike),
            "a" => {
                if let Some(href) = attribute(&tag.attrs, "href").filter(|h| !h.trim().is_empty()) {
                    marks.push(Mark::Link(href.trim().to_owned()));
                }
            }
            _ => {}
        }
        let at = self.out.len();
        self.open.push((
            tag.name.clone(),
            marks.into_iter().map(|m| (m, at)).collect(),
        ));
    }

    fn close_inline(&mut self, name: &str) {
        let Some(i) = self.open.iter().rposition(|(n, _)| n == name) else {
            return;
        };
        let (_, marks) = self.open.remove(i);
        self.marked(marks);
    }

    fn marked(&mut self, marks: Vec<(Mark, usize)>) {
        let end = self.out.len();
        for (mark, start) in marks {
            if start >= end {
                continue;
            }
            if let Mark::Link(url) = &mark {
                // A link that shows its own address is the address: Google
                // links those by itself.
                let shown = self.out[start..end].trim();
                let bare = url.strip_prefix("mailto:").unwrap_or(url);
                if shown == url
                    || shown == bare
                    || shown.trim_end_matches('/') == url.trim_end_matches('/')
                {
                    continue;
                }
            }
            self.spans.push(Span {
                range: start..end,
                mark,
            });
        }
    }

    fn list_item(&mut self) {
        self.block_end();
        let depth = self.lists.len().saturating_sub(1);
        self.out.push_str(&"  ".repeat(depth));
        match self.lists.last_mut() {
            Some(Some(n)) => {
                self.out.push_str(&format!("{n}. "));
                *n += 1;
            }
            _ => self.out.push_str("• "),
        }
        self.bullet_end = Some(self.out.len());
        self.keep = self.out.len();
    }

    fn finish(mut self) -> Rich {
        let kept = self.out.trim_end().len();
        self.truncate(kept);
        let open = std::mem::take(&mut self.open);
        for (_, marks) in open {
            self.marked(marks);
        }
        Rich::new(&self.out, self.spans)
    }
}

/// A description read: plain text as it is, HTML as Google Calendar shows
/// it, with its marks.
pub fn parse(s: &str) -> Rich {
    if !is_html(s) {
        return Rich::plain(s);
    }
    let mut r = Reader::default();
    let mut hidden: Option<String> = None;
    let mut rest = s;
    while !rest.is_empty() {
        if rest.starts_with("<!--") {
            rest = rest.find("-->").map_or("", |e| &rest[e + 3..]);
            continue;
        }
        if rest.starts_with('<')
            && let Some((tag, len)) = tag_at(rest)
        {
            rest = &rest[len..];
            let name = tag.name.as_str();
            if let Some(h) = &hidden {
                if tag.closing && name == h {
                    hidden = None;
                }
                continue;
            }
            if HIDDEN.contains(&name) && !tag.closing {
                hidden = Some(tag.name.clone());
                continue;
            }
            match (name, tag.closing) {
                ("br", _) => r.hard_break(),
                ("ul", false) => {
                    r.block_break();
                    r.lists.push(None);
                }
                ("ol", false) => {
                    r.block_break();
                    let start = attribute(&tag.attrs, "start").and_then(|s| s.trim().parse().ok());
                    r.lists.push(Some(start.unwrap_or(1)));
                }
                ("ul" | "ol", true) => {
                    r.lists.pop();
                    r.block_end();
                }
                ("li", false) => r.list_item(),
                ("td", true) => r.out.push(' '),
                (
                    "a" | "b" | "strong" | "i" | "em" | "u" | "s" | "strike" | "del" | "span"
                    | "font",
                    false,
                ) => r.open_inline(&tag),
                (
                    "a" | "b" | "strong" | "i" | "em" | "u" | "s" | "strike" | "del" | "span"
                    | "font",
                    true,
                ) => r.close_inline(name),
                (n, false) if BLOCKS.contains(&n) => r.block_break(),
                (n, true) if BLOCKS.contains(&n) => r.block_end(),
                _ => {}
            }
            continue;
        }
        // Text up to the next `<` (or the one that starts no tag).
        let first = rest.chars().next().map_or(1, char::len_utf8);
        let end = rest[first..].find('<').map_or(rest.len(), |e| e + first);
        if hidden.is_none() {
            r.text(&rest[..end]);
        }
        rest = &rest[end..];
    }
    r.finish()
}

/// The text a description shows: [`parse`]'s text.
pub fn to_text(s: &str) -> String {
    parse(s).text
}

/// What an edit of the description writes: plain text while the event's
/// `original` description is plain and `edited` has no marks (nor text
/// Google would take for HTML), else HTML.
pub fn written(original: &str, edited: &Rich) -> String {
    if edited.is_plain() && !is_html(&edited.text) {
        if !is_html(original) {
            return edited.text.trim().to_owned();
        }
        // One plain line has no markup to keep: plain text, not a
        // `<span>` Google might drop (and show `&amp;` for `&`).
        let html = edited.to_html();
        if html.starts_with("<span>") {
            return edited.text.trim().to_owned();
        }
        return html;
    }
    edited.to_html()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The description of the report: Google Calendar's editor, a
    /// paragraph per line.
    const GOOGLE: &str = "<p dir=\"ltr\">Hi everyone,</p><p dir=\"ltr\">as the \
        Agentic Platform will soon be part of the daily business, Martin \
        will give a first introduction.</p><p dir=\"ltr\">Thanks to Martin!</p>\
        <p dir=\"ltr\">Best,<br>Felix</p>";

    fn span(range: Range<usize>, mark: Mark) -> Span {
        Span { range, mark }
    }

    fn link(url: &str) -> Mark {
        Mark::Link(url.into())
    }

    #[test]
    fn google_paragraphs_read_as_lines() {
        assert!(is_html(GOOGLE));
        assert_eq!(
            to_text(GOOGLE),
            "Hi everyone,\nas the Agentic Platform will soon be part of the daily \
             business, Martin will give a first introduction.\nThanks to Martin!\n\
             Best,\nFelix"
        );
    }

    #[test]
    fn plain_text_stays_as_it_is() {
        for s in [
            "a<b and c>d",
            "I <3 it",
            "Line one\n\n  indented",
            "x < y > z",
            "",
        ] {
            assert!(!is_html(s), "{s}");
            assert_eq!(parse(s), Rich::plain(s));
        }
    }

    #[test]
    fn breaks_entities_and_inline_tags() {
        let r = parse("<b>Agenda</b><br>1&nbsp;&amp;&nbsp;2 &lt;draft&gt; &#39;x&#x27; &unknown;");
        assert_eq!(r.text(), "Agenda\n1 & 2 <draft> 'x' &unknown;");
        assert_eq!(r.spans(), &[span(0..6, Mark::Bold)]);
        assert_eq!(to_text("<u>a</u>   b\n<i>c</i>"), "a b\nc");
    }

    #[test]
    fn marks_are_read_from_tags_and_styles() {
        let r = parse(
            "<p><strong>B</strong> <em>I</em> <u>U</u> <del>S</del> \
             <span style=\"font-weight:700;font-style:italic\">BI</span> \
             <a href=\"https://example.com/doc\">doc</a></p>",
        );
        assert_eq!(r.text(), "B I U S BI doc");
        assert_eq!(
            r.spans(),
            &[
                span(11..14, link("https://example.com/doc")),
                span(0..1, Mark::Bold),
                span(8..10, Mark::Bold),
                span(2..3, Mark::Italic),
                span(8..10, Mark::Italic),
                span(4..5, Mark::Underline),
                span(6..7, Mark::Strike),
            ]
        );
        // Google Docs wraps a paste in a bold of normal weight.
        let docs =
            parse("<b style=\"font-weight:normal\" id=\"docs-internal-guid-1\"><span>x</span></b>");
        assert_eq!(docs, Rich::plain("x"));
    }

    #[test]
    fn an_empty_paragraph_is_an_empty_line_and_markup_lines_merge() {
        // Google's editor: an empty paragraph holds a `<br>`, one line each.
        assert_eq!(
            to_text("<p>a</p><p><br></p><p><br></p><p>b</p>"),
            "a\n\n\nb"
        );
        // A `<br>` that ends a paragraph adds no line.
        assert_eq!(to_text("<p>a<br></p><p>b</p>"), "a\nb");
        // Line breaks in the markup itself merge into one empty line.
        assert_eq!(to_text("<div>a</div>\n\n\n\n<div>b</div>"), "a\n\nb");
    }

    #[test]
    fn a_link_showing_its_own_address_is_plain_text() {
        assert_eq!(
            parse("<a href=\"https://example.com/\">https://example.com</a>"),
            Rich::plain("https://example.com")
        );
        assert_eq!(
            parse("<a href='mailto:alex@example.com'>alex@example.com</a>"),
            Rich::plain("alex@example.com")
        );
        assert_eq!(
            parse("<a>bare</a> <a href=\"\">empty</a>"),
            Rich::plain("bare empty")
        );
    }

    #[test]
    fn lists_get_bullets_and_numbers() {
        assert_eq!(
            to_text("<p>Agenda</p><ul><li>One</li><li>Two</li></ul><ol><li>A</li><li>B</li></ol>"),
            "Agenda\n• One\n• Two\n1. A\n2. B"
        );
        assert_eq!(
            to_text("<ul><li>One<ul><li>Inner</li></ul></li><li>Two</li></ul>"),
            "• One\n  • Inner\n• Two"
        );
        assert_eq!(to_text("<ol start=\"3\"><li><p>C</p></li></ol>"), "3. C");
    }

    #[test]
    fn styles_scripts_and_comments_are_not_text() {
        let outlook = "<html><head><style>p { margin: 0 }</style></head>\
            <body><!-- converted --><div>Join   the\n   call</div>\
            <script>alert(1)</script></body></html>";
        assert_eq!(to_text(outlook), "Join the\ncall");
    }

    #[test]
    fn czech_and_emoji_next_to_tags_do_not_break_it() {
        assert_eq!(
            to_text("<p>Čau všem</p><p>🎉 party</p>"),
            "Čau všem\n🎉 party"
        );
        assert_eq!(to_text("Čau<br>všem"), "Čau\nvšem");
        let r = parse("<li>&nbsp;<a href=\"https://x.cz\"><br></a></li>");
        assert_eq!(r.text(), "•");
        // No-break spaces stay, even at a line's end.
        let r = parse("ab&nbsp;&nbsp;<a href=\"https://x.cz\"><br>Č</a>");
        assert_eq!(r.text(), "ab  \nČ");
        assert_eq!(r.spans(), &[span(5..7, link("https://x.cz"))]);
    }

    #[test]
    fn a_bare_tag_name_in_a_sentence_is_text() {
        assert!(!is_html("Use the <b> tag here"));
        assert!(is_html("<b>bold</b>"));
        assert!(is_html("one<br>two"));
        assert!(is_html("<span style=\"x\">a"));
    }

    #[test]
    fn a_control_character_is_no_text() {
        assert_eq!(to_text("<p>a&#0;b</p>"), "a\u{fffd}b");
    }

    #[test]
    fn a_quoted_gt_does_not_end_a_tag() {
        let r = parse("<a href=\"https://x.example/?q=a>b\">x</a>");
        assert_eq!(r.spans(), &[span(0..1, link("https://x.example/?q=a>b"))]);
    }

    #[test]
    fn marks_and_lists_go_out_as_html() {
        let r = Rich::new(
            "Hi <all> & you\nsee the doc, https://example.com/a?x=1&y=2.\n\n• One\n  • Inner\n1. A",
            vec![
                span(0..2, Mark::Bold),
                span(1..2, Mark::Italic),
                span(19..26, link("https://example.com/doc")),
            ],
        );
        assert_eq!(
            r.to_html(),
            "<b>H<i>i</i></b> &lt;all&gt; &amp; you<br>see \
             <a href=\"https://example.com/doc\">the doc</a>, \
             <a href=\"https://example.com/a?x=1&amp;y=2\">https://example.com/a?x=1&amp;y=2</a>.\
             <br><br><ul><li>One<ul><li>Inner</li></ul></li></ul><ol><li>A</li></ol>"
        );
    }

    #[test]
    fn plain_text_without_tags_goes_out_in_a_span() {
        assert_eq!(Rich::plain("A & B").to_html(), "<span>A &amp; B</span>");
    }

    /// Text and marks written read back as themselves.
    #[test]
    fn written_html_reads_back_as_written() {
        let cases = [
            Rich::plain("A & B"),
            Rich::plain("x < y > z"),
            Rich::plain("Čau & ahoj 🎉"),
            Rich::plain("two  spaces and   three"),
            Rich::plain("• One\n  • Inner\n• Two"),
            Rich::plain("Text\n\n• One\n\n• Two\n\nafter\n1. A\n2. B\n• C"),
            Rich::plain("3. third\n4. fourth"),
            Rich::plain("a\n\n\n\nb"),
            Rich::plain("see https://example.com/a?x=1&y=2 now"),
            Rich::plain("<b>not a tag</b>"),
            Rich::new(
                "bold and italic",
                vec![span(0..4, Mark::Bold), span(0..15, Mark::Italic)],
            ),
            Rich::new(
                "Čau, see the doc\n• with a link",
                vec![
                    // "the doc", "see", "with a link".
                    span(10..17, link("https://example.com/?a=1&b=\"2\"")),
                    span(6..9, Mark::Underline),
                    span(22..33, Mark::Strike),
                ],
            ),
            Rich::new("across\nlines", vec![span(2..9, Mark::Bold)]),
        ];
        for rich in cases {
            let html = written(GOOGLE, &rich);
            assert_eq!(parse(&html), rich, "{html}");
        }
        // A no-break space reads back as the space it shows.
        assert_eq!(parse(&Rich::plain("a\u{a0} b").to_html()).text(), "a  b");
    }

    #[test]
    fn a_plain_description_stays_plain_until_it_gets_a_mark() {
        // One plain line from an HTML one: plain, not wrapped.
        assert_eq!(written(GOOGLE, &Rich::plain("A & B")), "A & B");
        assert_eq!(written("plain", &Rich::plain("  new\ntext ")), "new\ntext");
        assert_eq!(written(GOOGLE, &Rich::plain("new\ntext")), "new<br>text");
        assert_eq!(
            written("plain", &Rich::new("new", vec![span(0..3, Mark::Bold)])),
            "<b>new</b>"
        );
        // Text that reads as HTML goes as HTML, escaped, or Google would
        // show it bold.
        assert_eq!(
            written("x", &Rich::plain("<b>x</b>")),
            "<span>&lt;b&gt;x&lt;/b&gt;</span>"
        );
    }

    #[test]
    fn toggling_a_mark_on_a_selection() {
        let mut r = Rich::plain("one two three");
        assert!(r.toggle(4..7, Mark::Bold));
        assert_eq!(r.spans(), &[span(4..7, Mark::Bold)]);
        // Wider than what has it: all of it gets it.
        assert!(r.toggle(0..7, Mark::Bold));
        assert_eq!(r.spans(), &[span(0..7, Mark::Bold)]);
        // All of it has it: off, the rest keeps it.
        assert!(!r.toggle(2..5, Mark::Bold));
        assert_eq!(r.spans(), &[span(0..2, Mark::Bold), span(5..7, Mark::Bold)]);
        assert!(r.has(5..7, &Mark::Bold) && !r.has(1..6, &Mark::Bold));
    }

    #[test]
    fn a_link_replaces_the_links_under_it() {
        let mut r = Rich::plain("see the doc here");
        r.add(4..11, link("https://a.example"));
        r.add(8..16, link("https://b.example"));
        assert_eq!(
            r.spans(),
            &[
                span(4..8, link("https://a.example")),
                span(8..16, link("https://b.example"))
            ]
        );
        assert_eq!(r.link_at(9), Some((8..16, "https://b.example".into())));
        r.remove(0..16, &link(""));
        assert!(r.is_plain());
        let r = Rich::plain("go to https://example.com/x, now");
        assert_eq!(r.link_at(10), Some((6..27, "https://example.com/x".into())));
        assert_eq!(r.link_at(2), None);
        let r = Rich::new(
            "doc https://a.example and https://b.example",
            vec![span(0..3, link("https://doc.example"))],
        );
        assert_eq!(
            r.links(),
            [
                (0..3, "https://doc.example".to_owned()),
                (4..21, "https://a.example".to_owned()),
                (26..43, "https://b.example".to_owned()),
            ]
        );
        // An address under a link mark is that link, not a second one.
        let r = Rich::new(
            "https://a.example",
            vec![span(0..17, link("https://b.example"))],
        );
        assert_eq!(r.links(), [(0..17, "https://b.example".to_owned())]);
    }

    #[test]
    fn typing_continues_the_marks_before_it() {
        let mut r = Rich::new("bold plain", vec![span(0..4, Mark::Bold)]);
        // At the end of the bold word: bold.
        r.edit(4..4, "er", None);
        assert_eq!(r.text(), "bolder plain");
        assert_eq!(r.spans(), &[span(0..6, Mark::Bold)]);
        // At its start: not.
        r.edit(0..0, "A ", None);
        assert_eq!(r.spans(), &[span(2..8, Mark::Bold)]);
        // A mark switched off before typing: the new text has none.
        r.edit(8..8, "x", Some(&[]));
        assert_eq!(r.text(), "A bolderx plain");
        assert_eq!(r.spans(), &[span(2..8, Mark::Bold)]);
        // A selection typed over takes the marks before it.
        r.edit(3..7, "ULLE", None);
        assert_eq!(r.text(), "A bULLErx plain");
        assert_eq!(r.spans(), &[span(2..8, Mark::Bold)]);
        // Deleting shrinks and removes.
        r.edit(1..9, "", None);
        assert_eq!(r, Rich::plain("A plain"));
    }

    #[test]
    fn a_link_grows_only_from_inside() {
        let mut r = Rich::new("see doc now", vec![span(4..7, link("https://d.example"))]);
        r.edit(7..7, "s", None);
        assert_eq!(r.spans(), &[span(4..7, link("https://d.example"))]);
        r.edit(5..5, "o", None);
        assert_eq!(r.text(), "see doocs now");
        assert_eq!(r.spans(), &[span(4..8, link("https://d.example"))]);
    }

    #[test]
    fn an_edit_is_found_from_the_text_and_cursor() {
        let mut r = Rich::new("aa bb", vec![span(0..2, Mark::Bold)]);
        // An `a` typed after the first one (cursor 2): inside the bold.
        r.edit_to("aaa bb", 2, None);
        assert_eq!(r.spans(), &[span(0..3, Mark::Bold)]);
        // Typed after the space, which has no mark.
        r.edit_to("aaa xbb", 5, None);
        assert_eq!(r.spans(), &[span(0..3, Mark::Bold)]);
        // A paste over a selection, with Czech.
        r.edit_to("aaa čau", 7, None);
        assert_eq!(r.text(), "aaa čau");
        assert_eq!(r.spans(), &[span(0..3, Mark::Bold)]);
        // A deletion.
        r.edit_to("aa čau", 1, None);
        assert_eq!(r.spans(), &[span(0..2, Mark::Bold)]);
    }

    /// Random descriptions of the pieces the card can type (lists only
    /// bulleted, two spaces a level), with random marks: each reads back
    /// as itself once written.
    #[test]
    fn random_descriptions_read_back_as_written() {
        const PIECES: &[&str] = &[
            "word",
            "Čau",
            "🎉",
            " ",
            "  ",
            "&",
            "<",
            ">",
            "\"",
            "x.",
            "\n",
            "\n",
            "\n• ",
            "\n  • ",
            "\n    • ",
            "https://x.cz/a?b=1&c=2",
            "(",
            ")",
            "ok",
            "\n1. ",
            "\n8. 12. ",
            "\n3. ",
            "\n  2. ",
            "\n   • ",
            "\n • ",
            "\n01. ",
            "5",
            ". ",
        ];
        let mut seed: u64 = 0x5eed;
        let mut next = |n: usize| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((seed >> 33) as usize) % n
        };
        for _ in 0..3000 {
            let mut text = String::new();
            for _ in 0..next(14) {
                text.push_str(PIECES[next(PIECES.len())]);
            }
            let bounds: Vec<usize> = (0..=text.len())
                .filter(|&i| text.is_char_boundary(i))
                .collect();
            let mut spans = Vec::new();
            for _ in 0..next(4) {
                let (a, b) = (bounds[next(bounds.len())], bounds[next(bounds.len())]);
                let mark = match next(5) {
                    0 => Mark::Bold,
                    1 => Mark::Italic,
                    2 => Mark::Underline,
                    3 => Mark::Strike,
                    _ => link(&format!("https://l{}.example/?q=\"&", next(3))),
                };
                spans.push(span(a.min(b)..a.max(b), mark));
            }
            let rich = Rich::new(&text, spans).trimmed();
            let html = rich.to_html();
            assert_eq!(parse(&html), rich, "{html}");
        }
    }

    /// An input method commits a composed letter (a dead key's `ť`) as a
    /// replacement of the whole text: the marks of what stays, stay.
    #[test]
    fn a_whole_text_replaced_keeps_the_marks_of_what_stays() {
        let mut r = Rich::new("bold and plain", vec![span(0..4, Mark::Bold)]);
        r.edit(0..14, "bold and plaiť", None);
        assert_eq!(r.text(), "bold and plaiť");
        assert_eq!(r.spans(), &[span(0..4, Mark::Bold)]);
        // A mark switched on for typing goes on the letter only.
        r.edit(0..r.text().len(), "bold and plaiťť", Some(&[Mark::Italic]));
        assert_eq!(
            r.spans(),
            &[span(0..4, Mark::Bold), span(15..17, Mark::Italic)]
        );
    }

    #[test]
    fn numbers_and_indents_go_out_as_written() {
        for text in [
            "1. 12. kickoff\n8. 12. review",
            "5. five\n3. three",
            "1. a\n1. b",
            "x\n   • three spaces\n • one",
            "01. leading zero",
            "1. a\n  • b\n2. c",
        ] {
            let rich = Rich::plain(text);
            assert_eq!(parse(&written(GOOGLE, &rich)), rich, "{text}");
        }
    }

    #[test]
    fn an_edit_with_a_cursor_away_from_it_does_not_panic() {
        let mut r = Rich::plain("éaa");
        r.edit_to("éa", 0, None);
        assert_eq!(r.text(), "éa");
    }

    /// What HTML cannot keep as typed: a tab goes as a space, a carriage
    /// return goes. The card shows the description as written afterwards.
    #[test]
    fn tabs_and_carriage_returns_go_as_html_keeps_them() {
        let rich = Rich::new("a\tb\r\nc", vec![span(0..1, Mark::Bold)]);
        let back = parse(&written(GOOGLE, &rich));
        assert_eq!(back, Rich::new("a b\nc", vec![span(0..1, Mark::Bold)]));
        // Written again, it stays so: nothing goes out a second time.
        assert_eq!(parse(&written(GOOGLE, &back)), back);
    }
}

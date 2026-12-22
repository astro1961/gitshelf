use crate::models::{InstallGuide, ReadmeBlock, ReadmeBlockKind, ReadmeDocument, ScreenshotItem};
use comrak::nodes::{AstNode, ListType, NodeValue};
use comrak::{Arena, Options, parse_document};
use scraper::{ElementRef, Html, Selector};
use std::collections::HashSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepoSourceKind {
    GitHub,
    GitLab,
    Forgejo,
    Flathub,
    Aur,
}

#[derive(Debug, Clone)]
pub struct RepoContext {
    pub owner: String,
    pub repo: String,
    pub branch: String,
    pub source: RepoSourceKind,
}

impl RepoContext {
    pub fn new(owner: &str, repo: &str, branch: &str) -> Self {
        let source = if owner == crate::sources::FLATHUB {
            RepoSourceKind::Flathub
        } else if owner == crate::aur::AUR {
            RepoSourceKind::Aur
        } else if owner.starts_with("gitlab.com/") {
            RepoSourceKind::GitLab
        } else if owner.contains('/') {
            RepoSourceKind::Forgejo
        } else {
            RepoSourceKind::GitHub
        };
        Self::with_source(owner, repo, branch, source)
    }

    pub fn with_source(owner: &str, repo: &str, branch: &str, source: RepoSourceKind) -> Self {
        Self {
            owner: owner.to_string(),
            repo: repo.to_string(),
            branch: if branch.is_empty() {
                "main".to_string()
            } else {
                branch.to_string()
            },
            source,
        }
    }

    pub fn resolve_media_url(&self, raw: &str) -> String {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return String::new();
        }
        // Convert github.com/owner/repo/blob/branch/path to raw.githubusercontent.com
        if let Some(rest) = trimmed
            .strip_prefix("https://github.com/")
            .or_else(|| trimmed.strip_prefix("http://github.com/"))
        {
            let parts: Vec<&str> = rest.splitn(5, '/').collect();
            if parts.len() == 5 && (parts[2] == "blob" || parts[2] == "raw") {
                let path = parts[4].split('?').next().unwrap_or(parts[4]);
                return format!(
                    "https://raw.githubusercontent.com/{}/{}/{}/{}",
                    parts[0], parts[1], parts[3], path
                );
            }
        }
        if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
            return trimmed.to_string();
        }
        if trimmed.starts_with("//") {
            return format!("https:{trimmed}");
        }
        let rel = trimmed.trim_start_matches("./").trim_start_matches('/');
        match self.source {
            RepoSourceKind::GitLab => {
                format!(
                    "https://{}/{}/-/raw/{}/{}",
                    self.owner, self.repo, self.branch, rel
                )
            }
            RepoSourceKind::Forgejo => {
                format!(
                    "https://{}/{}/raw/branch/{}/{}",
                    self.owner, self.repo, self.branch, rel
                )
            }
            _ => format!(
                "https://raw.githubusercontent.com/{}/{}/{}/{}",
                self.owner, self.repo, self.branch, rel
            ),
        }
    }
}

pub fn parse_readme(markdown: &str, ctx: &RepoContext) -> ReadmeDocument {
    let arena = Arena::new();
    let mut opts = Options::default();
    opts.extension.strikethrough = true;
    opts.extension.table = true;
    opts.extension.autolink = true;
    opts.extension.tasklist = true;
    opts.extension.superscript = true;
    opts.extension.footnotes = true;
    opts.render.unsafe_ = true;

    let root = parse_document(&arena, markdown, &opts);
    let mut state = ParserState::new(ctx);
    state.walk_children(root, 0);
    state.flush_pending_badges();
    state.finalize()
}

struct ParserState<'a> {
    ctx: &'a RepoContext,
    full_blocks: Vec<ReadmeBlock>,
    screenshots: Vec<ScreenshotItem>,
    seen_screenshots: HashSet<String>,
    badges: Vec<String>,
    pending_badges: Vec<String>,
    // Buffer for multi-block HTML `<details>` when markdown splits <details> and </details>
    in_details: bool,
    details_summary: String,
    details_body: Vec<String>,
}

impl<'a> ParserState<'a> {
    fn new(ctx: &'a RepoContext) -> Self {
        Self {
            ctx,
            full_blocks: Vec::new(),
            screenshots: Vec::new(),
            seen_screenshots: HashSet::new(),
            badges: Vec::new(),
            pending_badges: Vec::new(),
            in_details: false,
            details_summary: String::new(),
            details_body: Vec::new(),
        }
    }

    fn flush_pending_badges(&mut self) {
        if self.pending_badges.is_empty() {
            return;
        }
        let text = self.pending_badges.join(" · ");
        self.badges.append(&mut self.pending_badges);
        self.full_blocks.push(ReadmeBlock {
            kind: ReadmeBlockKind::BadgeStrip,
            level: 0,
            text,
            secondary: String::new(),
            url: String::new(),
            dark_url: String::new(),
            checked: -1,
            translatable: false,
        });
    }

    fn add_screenshot(&mut self, alt: String, light_url: String, dark_url: String) {
        let key = if !dark_url.is_empty() {
            dark_url.clone()
        } else {
            light_url.clone()
        };
        if key.is_empty() || self.seen_screenshots.contains(&key) {
            return;
        }
        self.seen_screenshots.insert(key);
        self.screenshots.push(ScreenshotItem {
            alt: if alt.is_empty() {
                format!("Скриншот {}", self.screenshots.len() + 1)
            } else {
                alt
            },
            light_url,
            dark_url,
        });
    }

    fn push_block(&mut self, block: ReadmeBlock) {
        if self.in_details {
            if !block.text.trim().is_empty() {
                self.details_body.push(block.text.trim().to_string());
            }
            return;
        }
        if block.kind != ReadmeBlockKind::BadgeStrip {
            self.flush_pending_badges();
        }
        self.full_blocks.push(block);
    }

    fn walk_children<'b>(&mut self, node: &'b AstNode<'b>, list_depth: i32) {
        for child in node.children() {
            self.visit_block(child, list_depth);
        }
    }

    fn visit_block<'b>(&mut self, node: &'b AstNode<'b>, list_depth: i32) {
        match &node.data.borrow().value {
            NodeValue::Heading(h) => {
                let text = collect_inline_text(node, self.ctx).trim().to_string();
                if !text.is_empty() {
                    self.push_block(ReadmeBlock {
                        kind: ReadmeBlockKind::Heading,
                        level: h.level as i32,
                        text,
                        secondary: String::new(),
                        url: String::new(),
                        dark_url: String::new(),
                        checked: -1,
                        translatable: true,
                    });
                }
            }
            NodeValue::Paragraph => {
                self.handle_paragraph(node);
            }
            NodeValue::CodeBlock(cb) => {
                let code = cb.literal.trim_end_matches('\n').to_string();
                let lang = cb.info.split_whitespace().next().unwrap_or("").to_string();
                if !code.is_empty() {
                    self.push_block(ReadmeBlock {
                        kind: ReadmeBlockKind::CodeBlock,
                        level: 0,
                        text: code,
                        secondary: lang,
                        url: String::new(),
                        dark_url: String::new(),
                        checked: -1,
                        translatable: false,
                    });
                }
            }
            NodeValue::BlockQuote => {
                let raw = collect_block_plain_text(node, self.ctx);
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return;
                }
                if let Some((alert_kind, body)) = extract_github_alert(trimmed) {
                    self.push_block(ReadmeBlock {
                        kind: ReadmeBlockKind::Callout,
                        level: 0,
                        text: body,
                        secondary: alert_kind,
                        url: String::new(),
                        dark_url: String::new(),
                        checked: -1,
                        translatable: true,
                    });
                } else {
                    self.push_block(ReadmeBlock {
                        kind: ReadmeBlockKind::Blockquote,
                        level: 0,
                        text: trimmed.to_string(),
                        secondary: String::new(),
                        url: String::new(),
                        dark_url: String::new(),
                        checked: -1,
                        translatable: true,
                    });
                }
            }
            NodeValue::List(list) => {
                let ordered = matches!(list.list_type, ListType::Ordered);
                for (idx, item) in (list.start..).zip(node.children()) {
                    self.visit_list_item(item, list_depth, ordered, idx);
                }
            }
            NodeValue::Table(_) => {
                for (row_idx, row) in node.children().enumerate() {
                    let is_header = matches!(row.data.borrow().value, NodeValue::TableRow(true))
                        || row_idx == 0;
                    let mut cells = Vec::new();
                    let mut row_images = Vec::new();
                    let mut has_non_image_text = false;
                    for cell in row.children() {
                        // Extract any images inside markdown tables too
                        let mut imgs = Vec::new();
                        collect_inline_images(cell, self.ctx, &mut imgs);
                        for img in imgs {
                            if is_badge_image(&img.url, &img.alt, img.width, img.height) {
                                let label = badge_label(&img.alt, &img.url);
                                if !label.is_empty() {
                                    self.pending_badges.push(label);
                                }
                            } else {
                                self.add_screenshot(
                                    img.alt.clone(),
                                    img.light_url.clone(),
                                    img.dark_url.clone(),
                                );
                                row_images.push(img);
                            }
                        }
                        let plain_txt = collect_inline_text_without_images(cell).trim().to_string();
                        if !plain_txt.is_empty() {
                            has_non_image_text = true;
                        }
                        let txt = collect_inline_text(cell, self.ctx).trim().to_string();
                        cells.push(txt);
                    }
                    // Emit non-image table rows (skip pure screenshot-grid rows whose text is only alt captions)
                    if (has_non_image_text || row_images.is_empty())
                        && cells.iter().any(|c| !c.is_empty())
                    {
                        self.push_block(ReadmeBlock {
                            kind: ReadmeBlockKind::TableRow,
                            level: if is_header { 1 } else { 0 },
                            text: cells.join("  │  "),
                            secondary: String::new(),
                            url: String::new(),
                            dark_url: String::new(),
                            checked: -1,
                            translatable: true,
                        });
                    }
                    // Emit extracted table images inline right where the table appears
                    for img in row_images {
                        self.push_block(ReadmeBlock {
                            kind: ReadmeBlockKind::Image,
                            level: 0,
                            text: img.alt.clone(),
                            secondary: img.alt,
                            url: img.light_url,
                            dark_url: img.dark_url,
                            checked: -1,
                            translatable: false,
                        });
                    }
                }
            }
            NodeValue::ThematicBreak => {
                self.push_block(ReadmeBlock {
                    kind: ReadmeBlockKind::HorizontalRule,
                    level: 0,
                    text: String::new(),
                    secondary: String::new(),
                    url: String::new(),
                    dark_url: String::new(),
                    checked: -1,
                    translatable: false,
                });
            }
            NodeValue::HtmlBlock(hb) => {
                self.handle_html_fragment(&hb.literal);
            }
            _ => {
                self.walk_children(node, list_depth);
            }
        }
    }

    fn visit_list_item<'b>(
        &mut self,
        item: &'b AstNode<'b>,
        depth: i32,
        ordered: bool,
        index: usize,
    ) {
        let checked = match &item.data.borrow().value {
            NodeValue::TaskItem(Some(_)) => 1,
            NodeValue::TaskItem(None) => 0,
            _ => -1,
        };
        let mut text_parts = Vec::new();
        for child in item.children() {
            match &child.data.borrow().value {
                NodeValue::List(_) => {
                    if !text_parts.is_empty() {
                        let prefix = if ordered {
                            format!("{index}.")
                        } else {
                            "•".into()
                        };
                        self.push_block(ReadmeBlock {
                            kind: ReadmeBlockKind::ListItem,
                            level: depth,
                            text: text_parts.join(" ").trim().to_string(),
                            secondary: prefix,
                            url: String::new(),
                            dark_url: String::new(),
                            checked,
                            translatable: true,
                        });
                        text_parts.clear();
                    }
                    self.visit_block(child, depth + 1);
                }
                _ => {
                    let t = collect_inline_text(child, self.ctx).trim().to_string();
                    if !t.is_empty() {
                        text_parts.push(t);
                    }
                }
            }
        }
        if !text_parts.is_empty() {
            let prefix = if ordered {
                format!("{index}.")
            } else {
                "•".into()
            };
            self.push_block(ReadmeBlock {
                kind: ReadmeBlockKind::ListItem,
                level: depth,
                text: text_parts.join(" ").trim().to_string(),
                secondary: prefix,
                url: String::new(),
                dark_url: String::new(),
                checked,
                translatable: true,
            });
        }
    }

    fn handle_paragraph<'b>(&mut self, node: &'b AstNode<'b>) {
        // Check for raw HTML inside paragraph (e.g. inline `<picture>` or `<img>` or `<details>`)
        let mut raw_html = String::new();
        for ch in node.children() {
            if let NodeValue::HtmlInline(ref s) = ch.data.borrow().value {
                raw_html.push_str(s);
            }
        }
        if raw_html.contains("<picture")
            || raw_html.contains("<img")
            || raw_html.contains("<details")
        {
            let full_inline = reconstruct_node_html(node);
            self.handle_html_fragment(&full_inline);
            return;
        }

        let mut imgs = Vec::new();
        collect_inline_images(node, self.ctx, &mut imgs);

        for img in &imgs {
            if is_badge_image(&img.url, &img.alt, img.width, img.height) {
                let label = badge_label(&img.alt, &img.url);
                if !label.is_empty() {
                    self.pending_badges.push(label);
                }
            } else {
                self.add_screenshot(img.alt.clone(), img.light_url.clone(), img.dark_url.clone());
                self.push_block(ReadmeBlock {
                    kind: ReadmeBlockKind::Image,
                    level: 0,
                    text: img.alt.clone(),
                    secondary: img.alt.clone(),
                    url: img.light_url.clone(),
                    dark_url: img.dark_url.clone(),
                    checked: -1,
                    translatable: false,
                });
            }
        }

        let text = collect_inline_text_without_images(node).trim().to_string();
        if !text.is_empty() {
            self.push_block(ReadmeBlock {
                kind: ReadmeBlockKind::Paragraph,
                level: 0,
                text,
                secondary: String::new(),
                url: String::new(),
                dark_url: String::new(),
                checked: -1,
                translatable: true,
            });
        }
    }

    fn handle_html_fragment(&mut self, html: &str) {
        let trimmed = html.trim();
        let lower = trimmed.to_lowercase();

        // Handle multi-block <details> open/close split across markdown paragraphs
        if lower.contains("<details") && !lower.contains("</details>") {
            self.in_details = true;
            self.details_summary = extract_summary(trimmed).unwrap_or_else(|| "Подробнее".into());
            self.details_body.clear();
            return;
        }
        if self.in_details && lower.contains("</details>") {
            self.in_details = false;
            let summary = std::mem::take(&mut self.details_summary);
            let body = std::mem::take(&mut self.details_body).join("\n\n");
            self.full_blocks.push(ReadmeBlock {
                kind: ReadmeBlockKind::Details,
                level: 0,
                text: summary,
                secondary: body,
                url: String::new(),
                dark_url: String::new(),
                checked: -1,
                translatable: true,
            });
            return;
        }

        let fragment = Html::parse_fragment(trimmed);

        // 1. Self-contained <details>
        if let Ok(sel) = Selector::parse("details")
            && let Some(det) = fragment.select(&sel).next()
        {
            let summary = Selector::parse("summary")
                .ok()
                .and_then(|s| det.select(&s).next())
                .map(|el| normalize_ws(&el.text().collect::<Vec<_>>().join(" ")))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Подробнее".into());
            let full_txt = normalize_ws(&det.text().collect::<Vec<_>>().join(" "));
            let body = full_txt
                .strip_prefix(&summary)
                .unwrap_or(&full_txt)
                .trim()
                .to_string();
            self.push_block(ReadmeBlock {
                kind: ReadmeBlockKind::Details,
                level: 0,
                text: summary,
                secondary: body,
                url: String::new(),
                dark_url: String::new(),
                checked: -1,
                translatable: true,
            });
            return;
        }

        // 2. <picture> with dark/light <source>
        let mut handled_picture_imgs: HashSet<String> = HashSet::new();
        if let Ok(pic_sel) = Selector::parse("picture") {
            let src_sel = Selector::parse("source").unwrap();
            let img_sel = Selector::parse("img").unwrap();
            for pic in fragment.select(&pic_sel) {
                let mut light = String::new();
                let mut dark = String::new();
                for s in pic.select(&src_sel) {
                    let media = s.value().attr("media").unwrap_or("").to_lowercase();
                    let srcset = s
                        .value()
                        .attr("srcset")
                        .unwrap_or("")
                        .split_whitespace()
                        .next()
                        .unwrap_or("");
                    let resolved = self.ctx.resolve_media_url(srcset);
                    if media.contains("dark") {
                        dark = resolved;
                    } else if media.contains("light") {
                        light = resolved;
                    }
                }
                if let Some(img) = pic.select(&img_sel).next() {
                    let raw_src = img.value().attr("src").unwrap_or("");
                    handled_picture_imgs.insert(raw_src.to_string());
                    let fallback = self.ctx.resolve_media_url(raw_src);
                    if light.is_empty() {
                        light = fallback.clone();
                    }
                    if dark.is_empty() {
                        dark = fallback.clone();
                    }
                    let alt = img.value().attr("alt").unwrap_or("").trim().to_string();
                    let w = parse_px_attr(img.value().attr("width"));
                    let h = parse_px_attr(img.value().attr("height"));
                    if is_badge_image(&fallback, &alt, w, h) {
                        let label = badge_label(&alt, &fallback);
                        if !label.is_empty() {
                            self.pending_badges.push(label);
                        }
                    } else {
                        self.add_screenshot(alt.clone(), light.clone(), dark.clone());
                        self.push_block(ReadmeBlock {
                            kind: ReadmeBlockKind::Image,
                            level: 0,
                            text: alt.clone(),
                            secondary: alt,
                            url: light,
                            dark_url: dark,
                            checked: -1,
                            translatable: false,
                        });
                    }
                }
            }
        }

        // 3. HTML <table> (either screenshot gallery table or data table)
        if let Ok(tbl_sel) = Selector::parse("table")
            && let Some(tbl) = fragment.select(&tbl_sel).next()
        {
            let img_sel = Selector::parse("img").unwrap();
            let tr_sel = Selector::parse("tr").unwrap();
            let cell_sel = Selector::parse("th, td").unwrap();

            let mut table_imgs = 0usize;
            for img in tbl.select(&img_sel) {
                let raw_src = img.value().attr("src").unwrap_or("");
                if handled_picture_imgs.contains(raw_src) || raw_src.is_empty() {
                    continue;
                }
                let url = self.ctx.resolve_media_url(raw_src);
                let alt = img.value().attr("alt").unwrap_or("").trim().to_string();
                let w = parse_px_attr(img.value().attr("width"));
                let h = parse_px_attr(img.value().attr("height"));
                if is_badge_image(&url, &alt, w, h) {
                    let label = badge_label(&alt, &url);
                    if !label.is_empty() {
                        self.pending_badges.push(label);
                    }
                } else {
                    let (light, dark) = split_theme_urls(&url);
                    self.add_screenshot(alt.clone(), light.clone(), dark.clone());
                    self.push_block(ReadmeBlock {
                        kind: ReadmeBlockKind::Image,
                        level: 0,
                        text: alt.clone(),
                        secondary: alt,
                        url: light,
                        dark_url: dark,
                        checked: -1,
                        translatable: false,
                    });
                    table_imgs += 1;
                }
            }

            let mut rows = Vec::new();
            for (idx, tr) in tbl.select(&tr_sel).enumerate() {
                let mut cells = Vec::new();
                for cell in tr.select(&cell_sel) {
                    let txt = normalize_ws(&cell.text().collect::<Vec<_>>().join(" "));
                    cells.push(txt);
                }
                if cells.iter().any(|c| !c.is_empty()) {
                    rows.push((idx == 0, cells.join("  │  ")));
                }
            }

            // If it wasn't purely an image layout grid, emit text rows
            if !rows.is_empty() && (table_imgs == 0 || rows.iter().any(|(_, r)| r.len() > 12)) {
                for (is_hdr, line) in rows {
                    self.push_block(ReadmeBlock {
                        kind: ReadmeBlockKind::TableRow,
                        level: if is_hdr { 1 } else { 0 },
                        text: line,
                        secondary: String::new(),
                        url: String::new(),
                        dark_url: String::new(),
                        checked: -1,
                        translatable: true,
                    });
                }
            }
            return;
        }

        // 4. Standalone <img> tags
        if let Ok(img_sel) = Selector::parse("img") {
            for img in fragment.select(&img_sel) {
                let raw_src = img.value().attr("src").unwrap_or("");
                if handled_picture_imgs.contains(raw_src) || raw_src.is_empty() {
                    continue;
                }
                let url = self.ctx.resolve_media_url(raw_src);
                let alt = img.value().attr("alt").unwrap_or("").trim().to_string();
                let w = parse_px_attr(img.value().attr("width"));
                let h = parse_px_attr(img.value().attr("height"));
                if is_badge_image(&url, &alt, w, h) {
                    let label = badge_label(&alt, &url);
                    if !label.is_empty() {
                        self.pending_badges.push(label);
                    }
                } else {
                    let (light, dark) = split_theme_urls(&url);
                    self.add_screenshot(alt.clone(), light.clone(), dark.clone());
                    self.push_block(ReadmeBlock {
                        kind: ReadmeBlockKind::Image,
                        level: 0,
                        text: alt.clone(),
                        secondary: alt,
                        url: light,
                        dark_url: dark,
                        checked: -1,
                        translatable: false,
                    });
                }
            }
        }

        // 5. Headings & text inside HTML blocks (`<p align="center"><h1>...</h1></p>`)
        if let Ok(h_sel) = Selector::parse("h1, h2, h3, h4") {
            for h in fragment.select(&h_sel) {
                let lvl = h
                    .value()
                    .name()
                    .strip_prefix('h')
                    .and_then(|n| n.parse::<i32>().ok())
                    .unwrap_or(2);
                let txt = normalize_ws(&h.text().collect::<Vec<_>>().join(" "));
                if !txt.is_empty() {
                    self.push_block(ReadmeBlock {
                        kind: ReadmeBlockKind::Heading,
                        level: lvl,
                        text: txt,
                        secondary: String::new(),
                        url: String::new(),
                        dark_url: String::new(),
                        checked: -1,
                        translatable: true,
                    });
                }
            }
        }

        // Remaining plain text outside headings/scripts/styles
        let remaining = extract_non_heading_text(&fragment);
        if !remaining.is_empty() && remaining.len() > 2 {
            self.push_block(ReadmeBlock {
                kind: ReadmeBlockKind::Paragraph,
                level: 0,
                text: remaining,
                secondary: String::new(),
                url: String::new(),
                dark_url: String::new(),
                checked: -1,
                translatable: true,
            });
        }
    }

    fn finalize(self) -> ReadmeDocument {
        let overview_blocks = build_overview_blocks(&self.full_blocks);
        let install_guide = extract_install_guide(&self.full_blocks, self.ctx);
        ReadmeDocument {
            screenshots: self.screenshots,
            badges: self.badges,
            overview_blocks,
            full_blocks: self.full_blocks,
            install_guide,
        }
    }
}

/// Extracts the "Installation" / "Quick Start" section and the best one-line install
/// command (or `git clone` fallback) from parsed README blocks.
pub fn extract_install_guide(full: &[ReadmeBlock], ctx: &RepoContext) -> InstallGuide {
    let git_clone_cmd = match ctx.source {
        RepoSourceKind::GitHub => format!(
            "git clone https://github.com/{}/{}.git",
            ctx.owner, ctx.repo
        ),
        RepoSourceKind::GitLab | RepoSourceKind::Forgejo => {
            format!("git clone https://{}/{}.git", ctx.owner, ctx.repo)
        }
        RepoSourceKind::Flathub | RepoSourceKind::Aur => String::new(),
    };

    let mut blocks = Vec::new();
    let mut capture_level: Option<i32> = None;

    for block in full {
        if block.kind == ReadmeBlockKind::Heading {
            if let Some(lvl) = capture_level {
                if block.level <= lvl {
                    break;
                }
            } else if is_install_section_heading(&block.text) {
                capture_level = Some(block.level);
            }
        }
        if capture_level.is_some() && block.kind != ReadmeBlockKind::BadgeStrip {
            blocks.push(block.clone());
        }
    }

    let quick_command = find_install_command(&blocks)
        .or_else(|| find_install_command(&full[..full.len().min(35)]))
        .unwrap_or_default();

    InstallGuide {
        blocks,
        quick_command,
        git_clone_cmd,
    }
}

fn is_install_section_heading(text: &str) -> bool {
    let lower = text.trim().to_lowercase();
    let clean: String = lower
        .chars()
        .filter(|c| c.is_alphanumeric() || c.is_whitespace() || *c == '-' || *c == '/')
        .collect();
    let clean = clean.trim();
    [
        "install",
        "installation",
        "installing",
        "quick start",
        "quickstart",
        "getting started",
        "setup",
        "how to install",
        "установка",
        "быстрый старт",
        "как установить",
        "сборка",
        "build from source",
        "building from source",
    ]
    .iter()
    .any(|kw| clean == *kw || clean.starts_with(&format!("{kw} ")) || clean.contains(kw))
}

fn find_install_command(blocks: &[ReadmeBlock]) -> Option<String> {
    let install_markers = [
        "curl ",
        "wget ",
        "cargo install",
        "cargo binstall",
        "pipx install",
        "pip install",
        "uv tool install",
        "brew install",
        "paru ",
        "yay ",
        "pacman ",
        "flatpak install",
        "npm install -g",
        "npm i -g",
        "pnpm add -g",
        "go install ",
        "nix profile install",
        "nix run ",
        "git clone ",
        "mise use",
    ];
    for block in blocks {
        if block.kind != ReadmeBlockKind::CodeBlock {
            continue;
        }
        let lang = block.secondary.trim().to_lowercase();
        if !lang.is_empty()
            && !matches!(
                lang.as_str(),
                "sh" | "bash" | "zsh" | "shell" | "console" | "fish" | "text" | "plain"
            )
        {
            continue;
        }
        let cmd_lines: Vec<&str> = block
            .text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .map(|l| l.strip_prefix("$ ").unwrap_or(l).trim())
            .collect();
        if cmd_lines.is_empty() {
            continue;
        }
        let joined = cmd_lines.join(" && ");
        let lower = joined.to_lowercase();
        if install_markers.iter().any(|m| lower.contains(m)) {
            return Some(if cmd_lines.len() <= 2 {
                joined
            } else {
                cmd_lines[0].to_string()
            });
        }
    }
    None
}

/// Builds the clean Storefront "Обзор" view by stripping badge walls and developer-only
/// sections (Contributing, License, etc.) while keeping inline README images in place.
fn build_overview_blocks(full: &[ReadmeBlock]) -> Vec<ReadmeBlock> {
    let mut out = Vec::new();
    let mut skip_until_level: Option<i32> = None;

    for block in full {
        if block.kind == ReadmeBlockKind::Heading {
            if let Some(lvl) = skip_until_level {
                if block.level <= lvl {
                    skip_until_level = None;
                } else {
                    continue;
                }
            }
            if is_noise_section_heading(&block.text) {
                skip_until_level = Some(block.level);
                continue;
            }
        } else if skip_until_level.is_some() {
            continue;
        }

        // Skip raw badge strips in Overview, but keep inline README images where they appear
        if block.kind == ReadmeBlockKind::BadgeStrip {
            continue;
        }
        out.push(block.clone());
    }

    if out.is_empty() { full.to_vec() } else { out }
}

fn is_noise_section_heading(title: &str) -> bool {
    let lower = title.to_lowercase();
    let noisy = [
        "contributing",
        "contributors",
        "license",
        "building from source",
        "build from source",
        "development",
        "star history",
        "sponsors",
        "acknowledgements",
        "acknowledgments",
        "credits",
        "code of conduct",
        "лицензия",
        "участие в разработке",
        "сборка из исходников",
    ];
    noisy.iter().any(|k| lower.contains(k))
}

#[derive(Debug)]
struct ExtractedImg {
    alt: String,
    url: String,
    light_url: String,
    dark_url: String,
    width: Option<u32>,
    height: Option<u32>,
}

fn collect_inline_images<'b>(
    node: &'b AstNode<'b>,
    ctx: &RepoContext,
    out: &mut Vec<ExtractedImg>,
) {
    match &node.data.borrow().value {
        NodeValue::Image(link) => {
            let resolved = ctx.resolve_media_url(&link.url);
            let alt = collect_inline_text(node, ctx).trim().to_string();
            let (light, dark) = split_theme_urls(&resolved);
            out.push(ExtractedImg {
                alt,
                url: resolved,
                light_url: light,
                dark_url: dark,
                width: None,
                height: None,
            });
        }
        _ => {
            for ch in node.children() {
                collect_inline_images(ch, ctx, out);
            }
        }
    }
}

fn collect_inline_text<'b>(node: &'b AstNode<'b>, _ctx: &RepoContext) -> String {
    let mut s = String::new();
    match &node.data.borrow().value {
        NodeValue::Text(t) => s.push_str(t),
        NodeValue::Code(c) => {
            s.push('`');
            s.push_str(&c.literal);
            s.push('`');
        }
        NodeValue::SoftBreak | NodeValue::LineBreak => s.push(' '),
        NodeValue::HtmlInline(h) => {
            let stripped = strip_html_tags(h);
            s.push_str(&stripped);
        }
        _ => {
            for ch in node.children() {
                s.push_str(&collect_inline_text(ch, _ctx));
            }
        }
    }
    s
}

fn collect_inline_text_without_images<'b>(node: &'b AstNode<'b>) -> String {
    let mut s = String::new();
    match &node.data.borrow().value {
        NodeValue::Image(_) => {}
        NodeValue::Text(t) => s.push_str(t),
        NodeValue::Code(c) => {
            s.push('`');
            s.push_str(&c.literal);
            s.push('`');
        }
        NodeValue::SoftBreak | NodeValue::LineBreak => s.push(' '),
        NodeValue::HtmlInline(h) => {
            s.push_str(&strip_html_tags(h));
        }
        _ => {
            for ch in node.children() {
                s.push_str(&collect_inline_text_without_images(ch));
            }
        }
    }
    normalize_ws(&s)
}

fn collect_block_plain_text<'b>(node: &'b AstNode<'b>, ctx: &RepoContext) -> String {
    let mut parts = Vec::new();
    for ch in node.children() {
        let t = collect_inline_text(ch, ctx).trim().to_string();
        if !t.is_empty() {
            parts.push(t);
        }
    }
    parts.join("\n")
}

fn reconstruct_node_html<'b>(node: &'b AstNode<'b>) -> String {
    let mut s = String::new();
    match &node.data.borrow().value {
        NodeValue::HtmlInline(h) => s.push_str(h),
        NodeValue::Text(t) => s.push_str(t),
        NodeValue::SoftBreak | NodeValue::LineBreak => s.push(' '),
        _ => {
            for ch in node.children() {
                s.push_str(&reconstruct_node_html(ch));
            }
        }
    }
    s
}

fn extract_github_alert(text: &str) -> Option<(String, String)> {
    let kinds = ["NOTE", "TIP", "IMPORTANT", "WARNING", "CAUTION"];
    for k in kinds {
        let prefix = format!("[!{k}]");
        if let Some(rest) = text.strip_prefix(&prefix) {
            return Some((k.to_string(), rest.trim().to_string()));
        }
    }
    None
}

fn split_theme_urls(url: &str) -> (String, String) {
    if let Some(base) = url.strip_suffix("#gh-dark-mode-only") {
        (String::new(), base.to_string())
    } else if let Some(base) = url.strip_suffix("#gh-light-mode-only") {
        (base.to_string(), String::new())
    } else {
        (url.to_string(), url.to_string())
    }
}

fn is_badge_image(url: &str, alt: &str, width: Option<u32>, height: Option<u32>) -> bool {
    let u = url.to_lowercase();
    let a = alt.to_lowercase();
    if let Some(h) = height
        && h <= 40
    {
        return true;
    }
    if let Some(w) = width
        && w <= 56
    {
        return true;
    }
    let badge_domains = [
        "shields.io",
        "badgen.net",
        "codecov.io",
        "coveralls.io",
        "travis-ci",
        "circleci.com",
        "repology.org",
        "badge.fury.io",
        "hitsofcode.com",
        "star-history.com",
        "api.star-history.com",
        "opencollective.com",
        "buymeacoffee.com",
        "ko-fi.com",
        "github.com/sponsors",
        "flat.badgen.net",
        "img.youtube.com",
        "visitor-badge",
        "komarev.com",
    ];
    if badge_domains.iter().any(|d| u.contains(d)) {
        return true;
    }
    if u.contains("/badge.svg") || u.contains("/workflows/") && u.contains("badge") {
        return true;
    }
    if a.contains("badge") || a.contains("license") || a.contains("build status") {
        return true;
    }
    false
}

fn badge_label(alt: &str, url: &str) -> String {
    let trimmed = alt.trim();
    if !trimmed.is_empty() && trimmed.len() <= 32 {
        return trimmed.to_string();
    }
    url.rsplit('/')
        .next()
        .unwrap_or("")
        .split('?')
        .next()
        .unwrap_or("")
        .chars()
        .take(28)
        .collect()
}

fn parse_px_attr(attr: Option<&str>) -> Option<u32> {
    attr.and_then(|s| s.trim().trim_end_matches("px").parse::<u32>().ok())
}

fn extract_summary(html: &str) -> Option<String> {
    let frag = Html::parse_fragment(html);
    let sel = Selector::parse("summary").ok()?;
    let el = frag.select(&sel).next()?;
    let txt = normalize_ws(&el.text().collect::<Vec<_>>().join(" "));
    if txt.is_empty() { None } else { Some(txt) }
}

fn extract_non_heading_text(fragment: &Html) -> String {
    let mut parts = Vec::new();
    for node in fragment.root_element().children() {
        if let Some(el) = ElementRef::wrap(node) {
            let tag = el.value().name();
            if matches!(
                tag,
                "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "script" | "style" | "picture" | "img"
            ) {
                continue;
            }
            // Collect text inside element excluding nested headings
            let mut inner = Vec::new();
            collect_el_text_excluding_headings(el, &mut inner);
            let joined = normalize_ws(&inner.join(" "));
            if !joined.is_empty() {
                parts.push(joined);
            }
        } else if let Some(txt) = node.value().as_text() {
            let t = normalize_ws(txt);
            if !t.is_empty() {
                parts.push(t);
            }
        }
    }
    normalize_ws(&parts.join(" "))
}

fn collect_el_text_excluding_headings(el: ElementRef<'_>, out: &mut Vec<String>) {
    for ch in el.children() {
        if let Some(child_el) = ElementRef::wrap(ch) {
            let tag = child_el.value().name();
            if matches!(
                tag,
                "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "script" | "style"
            ) {
                continue;
            }
            if tag == "kbd" {
                let k = normalize_ws(&child_el.text().collect::<Vec<_>>().join(" "));
                if !k.is_empty() {
                    out.push(format!("[{k}]"));
                }
                continue;
            }
            collect_el_text_excluding_headings(child_el, out);
        } else if let Some(txt) = ch.value().as_text() {
            let t = normalize_ws(txt);
            if !t.is_empty() {
                out.push(t);
            }
        }
    }
}

fn strip_html_tags(input: &str) -> String {
    let frag = Html::parse_fragment(input);
    normalize_ws(&frag.root_element().text().collect::<Vec<_>>().join(" "))
}

fn normalize_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_relative_and_github_blob_urls() {
        let ctx = RepoContext::new("rtk-ai", "rtk", "main");
        assert_eq!(
            ctx.resolve_media_url("./docs/demo.png"),
            "https://raw.githubusercontent.com/rtk-ai/rtk/main/docs/demo.png"
        );
        assert_eq!(
            ctx.resolve_media_url(
                "https://github.com/rtk-ai/rtk/blob/main/assets/shot.gif?raw=true"
            ),
            "https://raw.githubusercontent.com/rtk-ai/rtk/main/assets/shot.gif"
        );
    }

    #[test]
    fn separates_badges_from_screenshots_and_parses_picture_dark_light() {
        let md = r#"
<p align="center">
  <img src="https://img.shields.io/github/stars/rtk-ai/rtk.svg" alt="Stars" />
  <img src="https://img.shields.io/badge/license-MIT-blue" alt="MIT License" />
</p>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="./docs/hero-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="./docs/hero-light.png">
  <img alt="Main Screen" src="./docs/hero-light.png">
</picture>

> [!NOTE]
> Saves up to 90% tokens automatically.

```bash
rtk init --global
```

| Command | Tokens |
| --- | --- |
| git diff | -84% |

<details>
<summary>FAQ: How does it work?</summary>
It filters noisy output before passing it to the LLM.
</details>

## Contributing
PRs welcome!

## License
MIT
"#;
        let ctx = RepoContext::new("rtk-ai", "rtk", "main");
        let doc = parse_readme(md, &ctx);

        // Badges detected & kept out of screenshots
        assert!(!doc.badges.is_empty());
        assert_eq!(doc.screenshots.len(), 1);
        assert_eq!(
            doc.screenshots[0].dark_url,
            "https://raw.githubusercontent.com/rtk-ai/rtk/main/docs/hero-dark.png"
        );
        assert_eq!(
            doc.screenshots[0].light_url,
            "https://raw.githubusercontent.com/rtk-ai/rtk/main/docs/hero-light.png"
        );

        // Callout, CodeBlock, TableRow, Details all parsed natively
        assert!(
            doc.full_blocks
                .iter()
                .any(|b| b.kind == ReadmeBlockKind::Callout && b.secondary == "NOTE")
        );
        assert!(
            doc.full_blocks
                .iter()
                .any(|b| b.kind == ReadmeBlockKind::CodeBlock
                    && !b.translatable
                    && b.secondary == "bash")
        );
        assert!(
            doc.full_blocks
                .iter()
                .any(|b| b.kind == ReadmeBlockKind::TableRow)
        );
        assert!(
            doc.full_blocks
                .iter()
                .any(|b| b.kind == ReadmeBlockKind::Details && b.text.contains("FAQ"))
        );

        // Overview strips Contributing / License noise & BadgeStrip, but keeps inline images in place
        assert!(
            !doc.overview_blocks
                .iter()
                .any(|b| b.text.contains("PRs welcome"))
        );
        assert!(
            !doc.overview_blocks
                .iter()
                .any(|b| b.kind == ReadmeBlockKind::BadgeStrip)
        );
        assert!(
            doc.overview_blocks
                .iter()
                .any(|b| b.kind == ReadmeBlockKind::Image && b.text == "Main Screen")
        );
        // Full keeps Contributing
        assert!(
            doc.full_blocks
                .iter()
                .any(|b| b.text.contains("PRs welcome"))
        );
    }

    #[test]
    fn extracts_screenshots_from_html_table_grid() {
        let md = r#"
<table>
  <tr>
    <td><img src="assets/s1.png" alt="Shot 1" width="400"/></td>
    <td><img src="assets/s2.png" alt="Shot 2" width="400"/></td>
  </tr>
</table>
"#;
        let ctx = RepoContext::new("demo", "app", "master");
        let doc = parse_readme(md, &ctx);
        assert_eq!(doc.screenshots.len(), 2);
        assert!(
            doc.screenshots[0]
                .light_url
                .ends_with("/master/assets/s1.png")
        );
        assert!(
            doc.screenshots[1]
                .light_url
                .ends_with("/master/assets/s2.png")
        );
        // Inline Image blocks are also emitted in both overview and full README
        let inline_overview: Vec<_> = doc
            .overview_blocks
            .iter()
            .filter(|b| b.kind == ReadmeBlockKind::Image)
            .collect();
        assert_eq!(inline_overview.len(), 2);
        assert!(inline_overview[0].url.ends_with("/master/assets/s1.png"));
        assert!(inline_overview[1].url.ends_with("/master/assets/s2.png"));
    }

    #[test]
    fn keeps_markdown_table_images_inline_in_place() {
        let md = r#"
## Preview

| ![First](docs/one.png) | ![Second](docs/two.png) |
| --- | --- |

After text.
"#;
        let ctx = RepoContext::new("demo", "app", "main");
        let doc = parse_readme(md, &ctx);
        let kinds: Vec<_> = doc.overview_blocks.iter().map(|b| &b.kind).collect();
        assert_eq!(
            kinds,
            vec![
                &ReadmeBlockKind::Heading,
                &ReadmeBlockKind::Image,
                &ReadmeBlockKind::Image,
                &ReadmeBlockKind::Paragraph,
            ]
        );
    }

    #[test]
    fn extracts_installation_section_and_one_liner_command() {
        let md = r#"
# CoolTool

Short summary.

## Installation

Install with one command:

```bash
# Quick installer
curl -fsSL https://example.com/install.sh | sh
```

### From Cargo
```sh
cargo install cooltool
```

## Usage
Run `cooltool`.
"#;
        let ctx = RepoContext::new("demo", "cooltool", "main");
        let doc = parse_readme(md, &ctx);
        assert!(!doc.install_guide.blocks.is_empty());
        assert_eq!(
            doc.install_guide.quick_command,
            "curl -fsSL https://example.com/install.sh | sh"
        );
        assert_eq!(
            doc.install_guide.git_clone_cmd,
            "git clone https://github.com/demo/cooltool.git"
        );
        assert!(
            !doc.install_guide
                .blocks
                .iter()
                .any(|b| b.text.contains("Usage"))
        );
    }
}

use std::collections::HashMap;
use std::path::Path;

use anyhow::Result;
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::process::Command;
use unicode_width::UnicodeWidthStr;

use crate::providers::command_exists;
use crate::store::cache_dir;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RenderedTable {
    pub unicode_lines: Vec<String>,
    pub html: String,
    pub gfm: String,
    pub aligned_codeblock: String,
    pub rows: usize,
    pub cols: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RenderedMermaid {
    pub png_path: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub ascii_lines: Vec<String>,
    pub source: String,
    pub used_mmdc: bool,
}

pub fn parse_and_render_table(markdown: &str, max_width: Option<usize>) -> RenderedTable {
    let raw_lines: Vec<&str> = markdown
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect();

    if raw_lines.len() < 2 {
        return RenderedTable {
            unicode_lines: raw_lines.iter().map(|s| s.to_string()).collect(),
            html: format!("<pre>{}</pre>", escape_html(markdown)),
            gfm: markdown.to_string(),
            aligned_codeblock: format!("```\n{}\n```", markdown),
            rows: raw_lines.len(),
            cols: 1,
        };
    }

    let headers = split_md_row(raw_lines[0]);
    let mut alignments = parse_alignments(raw_lines[1], headers.len());
    let mut body_rows: Vec<Vec<String>> = Vec::new();

    for line in &raw_lines[2..] {
        if line.contains('|') {
            body_rows.push(split_md_row(line));
        }
    }

    let num_cols = headers
        .len()
        .max(body_rows.iter().map(|r| r.len()).max().unwrap_or(0))
        .max(1);
    while alignments.len() < num_cols {
        alignments.push(Align::Left);
    }

    let mut norm_headers = headers;
    while norm_headers.len() < num_cols {
        norm_headers.push(String::new());
    }
    for row in &mut body_rows {
        while row.len() < num_cols {
            row.push(String::new());
        }
    }

    // Compute display widths (stripped of simple markdown markers for visual alignment)
    let mut col_widths = vec![1usize; num_cols];
    for (c, h) in norm_headers.iter().enumerate() {
        col_widths[c] = col_widths[c].max(strip_inline_md(h).width());
    }
    for row in &body_rows {
        for (c, cell) in row.iter().enumerate() {
            col_widths[c] = col_widths[c].max(strip_inline_md(cell).width());
        }
    }

    // Clamp column widths if max_width is given
    if let Some(limit) = max_width {
        let chrome = num_cols * 3 + 1;
        let available = limit.saturating_sub(chrome).max(num_cols * 4);
        let total: usize = col_widths.iter().sum();
        if total > available {
            let max_col = (available / num_cols).max(6);
            for w in &mut col_widths {
                if *w > max_col {
                    *w = max_col;
                }
            }
        }
    }

    // 1. Unicode box-drawing table lines
    let mut unicode_lines = Vec::new();
    unicode_lines.push(build_border(&col_widths, '┌', '┬', '┐'));
    unicode_lines.push(build_row(&norm_headers, &col_widths, &alignments));
    unicode_lines.push(build_border(&col_widths, '├', '┼', '┤'));
    for row in &body_rows {
        unicode_lines.push(build_row(row, &col_widths, &alignments));
    }
    unicode_lines.push(build_border(&col_widths, '└', '┴', '┘'));

    // 2. Semantic Slack/Notion/Docs HTML table
    let mut html = String::from(
        "<table style=\"border-collapse:collapse;border:1px solid #d0d7de;\"><thead><tr>",
    );
    for (c, h) in norm_headers.iter().enumerate() {
        let align_css = align_to_css(alignments[c]);
        html.push_str(&format!(
            "<th style=\"border:1px solid #d0d7de;padding:6px 10px;text-align:{};font-weight:600;\">{}</th>",
            align_css,
            inline_md_to_html(h)
        ));
    }
    html.push_str("</tr></thead><tbody>");
    for row in &body_rows {
        html.push_str("<tr>");
        for (c, cell) in row.iter().enumerate() {
            let align_css = align_to_css(alignments[c]);
            html.push_str(&format!(
                "<td style=\"border:1px solid #d0d7de;padding:6px 10px;text-align:{};\">{}</td>",
                align_css,
                inline_md_to_html(cell)
            ));
        }
        html.push_str("</tr>");
    }
    html.push_str("</tbody></table>");

    // 3. Clean GFM Markdown table (works natively in late-2026 Slack composer too)
    let mut gfm_lines = Vec::new();
    gfm_lines.push(format!(
        "| {} |",
        norm_headers
            .iter()
            .enumerate()
            .map(|(c, h)| pad_cell(h, col_widths[c].max(3), alignments[c]))
            .collect::<Vec<_>>()
            .join(" | ")
    ));
    gfm_lines.push(format!(
        "| {} |",
        col_widths
            .iter()
            .enumerate()
            .map(|(c, w)| {
                let n = (*w).max(3);
                match alignments[c] {
                    Align::Left => "-".repeat(n),
                    Align::Center => format!(":{}:", "-".repeat(n.saturating_sub(2).max(1))),
                    Align::Right => format!("{}:", "-".repeat(n.saturating_sub(1).max(2))),
                }
            })
            .collect::<Vec<_>>()
            .join(" | ")
    ));
    for row in &body_rows {
        gfm_lines.push(format!(
            "| {} |",
            row.iter()
                .enumerate()
                .map(|(c, cell)| pad_cell(cell, col_widths[c].max(3), alignments[c]))
                .collect::<Vec<_>>()
                .join(" | ")
        ));
    }
    let gfm = gfm_lines.join("\n");

    // 4. Aligned monospace codeblock fallback
    let aligned_codeblock = format!("```\n{}\n```", unicode_lines.join("\n"));

    RenderedTable {
        unicode_lines,
        html,
        gfm,
        aligned_codeblock,
        rows: body_rows.len() + 1,
        cols: num_cols,
    }
}

fn split_md_row(line: &str) -> Vec<String> {
    let trimmed = line.trim();
    let stripped = trimmed
        .strip_prefix('|')
        .unwrap_or(trimmed)
        .strip_suffix('|')
        .unwrap_or(trimmed.strip_prefix('|').unwrap_or(trimmed));

    let mut cells = Vec::new();
    let mut cur = String::new();
    let mut chars = stripped.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' && chars.peek() == Some(&'|') {
            chars.next();
            cur.push('|');
        } else if ch == '|' {
            cells.push(cur.trim().to_string());
            cur.clear();
        } else {
            cur.push(ch);
        }
    }
    cells.push(cur.trim().to_string());
    cells
}

fn parse_alignments(sep_line: &str, count: usize) -> Vec<Align> {
    let parts = split_md_row(sep_line);
    let mut out = Vec::with_capacity(count);
    for p in parts {
        let t = p.trim();
        let left = t.starts_with(':');
        let right = t.ends_with(':');
        out.push(match (left, right) {
            (true, true) => Align::Center,
            (false, true) => Align::Right,
            _ => Align::Left,
        });
    }
    while out.len() < count {
        out.push(Align::Left);
    }
    out
}

fn build_border(widths: &[usize], left: char, mid: char, right: char) -> String {
    let mut s = String::new();
    s.push(left);
    for (idx, w) in widths.iter().enumerate() {
        if idx > 0 {
            s.push(mid);
        }
        s.push_str(&"─".repeat(*w + 2));
    }
    s.push(right);
    s
}

fn build_row(cells: &[String], widths: &[usize], aligns: &[Align]) -> String {
    let mut s = String::from("│");
    for (c, w) in widths.iter().enumerate() {
        let clean = strip_inline_md(cells.get(c).map(|v| v.as_str()).unwrap_or(""));
        let fitted = truncate_display(&clean, *w);
        let padded = pad_cell(&fitted, *w, aligns[c]);
        s.push(' ');
        s.push_str(&padded);
        s.push_str(" │");
    }
    s
}

fn truncate_display(s: &str, max_w: usize) -> String {
    if s.width() <= max_w {
        return s.to_string();
    }
    let mut out = String::new();
    let mut cur = 0;
    let target = max_w.saturating_sub(1);
    for ch in s.chars() {
        let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if cur + cw > target {
            break;
        }
        out.push(ch);
        cur += cw;
    }
    out.push('…');
    out
}

fn pad_cell(text: &str, width: usize, align: Align) -> String {
    let w = text.width();
    if w >= width {
        return text.to_string();
    }
    let pad = width - w;
    match align {
        Align::Left => format!("{}{}", text, " ".repeat(pad)),
        Align::Right => format!("{}{}", " ".repeat(pad), text),
        Align::Center => {
            let left = pad / 2;
            let right = pad - left;
            format!("{}{}{}", " ".repeat(left), text, " ".repeat(right))
        }
    }
}

fn strip_inline_md(s: &str) -> String {
    s.replace("**", "")
        .replace("__", "")
        .replace('`', "")
}

fn align_to_css(a: Align) -> &'static str {
    match a {
        Align::Left => "left",
        Align::Center => "center",
        Align::Right => "right",
    }
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn inline_md_to_html(s: &str) -> String {
    let escaped = escape_html(s);
    let bold_re = Regex::new(r"\*\*(.+?)\*\*").unwrap();
    let code_re = Regex::new(r"`([^`]+)`").unwrap();
    let ital_re = Regex::new(r"\*([^*]+)\*").unwrap();
    let step1 = bold_re.replace_all(&escaped, "<strong>$1</strong>");
    let step2 = code_re.replace_all(&step1, "<code>$1</code>");
    ital_re.replace_all(&step2, "<em>$1</em>").to_string()
}

pub fn has_mmdc() -> bool {
    let bin = std::env::var("NEOAGENT_MMDC_BIN").unwrap_or_else(|_| "mmdc".to_string());
    command_exists(&bin)
}

/// Renders a Mermaid diagram to a cached PNG via `mmdc` (when installed) AND always
/// produces a crisp Unicode/ASCII diagram fallback so diagrams work instantly in every terminal.
pub async fn render_mermaid(source: &str, prefer_png: bool) -> Result<RenderedMermaid> {
    let ascii_lines = mermaid_to_unicode(source);
    let mut png_path: Option<String> = None;
    let mut width: Option<u32> = None;
    let mut height: Option<u32> = None;
    let mut used_mmdc = false;

    if prefer_png && has_mmdc() {
        let mut hasher = Sha256::new();
        hasher.update(source.as_bytes());
        let hash = hex::encode(hasher.finalize());
        let dir = cache_dir()?.join("mermaid");
        tokio::fs::create_dir_all(&dir).await?;
        let in_file = dir.join(format!("{}.mmd", hash));
        let out_file = dir.join(format!("{}.png", hash));

        if !out_file.exists() {
            tokio::fs::write(&in_file, source).await?;
            let bin = std::env::var("NEOAGENT_MMDC_BIN").unwrap_or_else(|_| "mmdc".to_string());
            let status = Command::new(&bin)
                .args([
                    "-i",
                    in_file.to_string_lossy().as_ref(),
                    "-o",
                    out_file.to_string_lossy().as_ref(),
                    "-b",
                    "transparent",
                    "-s",
                    "2",
                ])
                .status()
                .await;
            if let Ok(s) = status {
                if s.success() && out_file.exists() {
                    used_mmdc = true;
                }
            }
        } else {
            used_mmdc = true;
        }

        if out_file.exists() {
            if let Some((w, h)) = read_image_dimensions(&out_file) {
                width = Some(w);
                height = Some(h);
            }
            png_path = Some(out_file.to_string_lossy().to_string());
            used_mmdc = true;
        }
    }

    Ok(RenderedMermaid {
        png_path,
        width,
        height,
        ascii_lines,
        source: source.to_string(),
        used_mmdc,
    })
}

/// Fast native Rust Mermaid-to-Unicode diagram renderer for flowcharts and sequence diagrams.
pub fn mermaid_to_unicode(source: &str) -> Vec<String> {
    let lines: Vec<&str> = source
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty() && !l.starts_with("%%"))
        .collect();
    if lines.is_empty() {
        return vec!["(empty mermaid diagram)".to_string()];
    }

    let first = lines[0].to_lowercase();
    if first.starts_with("sequencediagram") {
        return render_sequence_unicode(&lines[1..]);
    }
    if first.starts_with("graph") || first.starts_with("flowchart") {
        let horizontal = first.contains(" lr") || first.contains(" rl");
        return render_flowchart_unicode(&lines[1..], horizontal);
    }

    // Clean framed diagram fallback for state/class/gantt/er diagrams
    let max_w = lines.iter().map(|l| l.width()).max().unwrap_or(20).max(20);
    let mut out = vec![format!("┌─ Mermaid {}┐", "─".repeat(max_w.saturating_sub(8)))];
    for l in lines {
        out.push(format!("│ {}{} │", l, " ".repeat(max_w.saturating_sub(l.width()))));
    }
    out.push(format!("└{}┘", "─".repeat(max_w + 2)));
    out
}

fn render_flowchart_unicode(lines: &[&str], horizontal: bool) -> Vec<String> {
    let edge_re =
        Regex::new(r"^([A-Za-z0-9_]+)(?:[\[\(\{]+([^\]\)\}]+)[\]\)\}]+)?\s*(?:-->|==>|-.->|---)(?:\|([^|]+)\|)?\s*([A-Za-z0-9_]+)(?:[\[\(\{]+([^\]\)\}]+)[\]\)\}]+)?")
            .unwrap();
    let mut labels: HashMap<String, String> = HashMap::new();
    let mut edges: Vec<(String, Option<String>, String)> = Vec::new();

    for l in lines {
        if let Some(caps) = edge_re.captures(l) {
            let from_id = caps[1].to_string();
            if let Some(lbl) = caps.get(2) {
                labels.insert(from_id.clone(), lbl.as_str().trim().trim_matches('"').to_string());
            } else {
                labels.entry(from_id.clone()).or_insert_with(|| from_id.clone());
            }
            let edge_lbl = caps.get(3).map(|m| m.as_str().trim().to_string());
            let to_id = caps[4].to_string();
            if let Some(lbl) = caps.get(5) {
                labels.insert(to_id.clone(), lbl.as_str().trim().trim_matches('"').to_string());
            } else {
                labels.entry(to_id.clone()).or_insert_with(|| to_id.clone());
            }
            edges.push((from_id, edge_lbl, to_id));
        }
    }

    if edges.is_empty() {
        let max_w = lines.iter().map(|l| l.width()).max().unwrap_or(20);
        let mut out = vec![format!("┌─ Flowchart {}┐", "─".repeat(max_w.saturating_sub(10)))];
        for l in lines {
            out.push(format!("│ {}{} │", l, " ".repeat(max_w.saturating_sub(l.width()))));
        }
        out.push(format!("└{}┘", "─".repeat(max_w + 2)));
        return out;
    }

    let mut out = Vec::new();
    if horizontal {
        for (from, lbl, to) in &edges {
            let fl = labels.get(from).map(|s| s.as_str()).unwrap_or(from);
            let tl = labels.get(to).map(|s| s.as_str()).unwrap_or(to);
            let arrow = match lbl {
                Some(t) => format!(" ── {} ──▶ ", t),
                None => " ────▶ ".to_string(),
            };
            let fw = fl.width() + 2;
            let tw = tl.width() + 2;
            let sp = " ".repeat(arrow.width());
            out.push(format!("┌{}┐{}┌{}┐", "─".repeat(fw), sp, "─".repeat(tw)));
            out.push(format!("│ {} │{}│ {} │", fl, arrow, tl));
            out.push(format!("└{}┘{}└{}┘", "─".repeat(fw), sp, "─".repeat(tw)));
        }
    } else {
        for (idx, (from, lbl, to)) in edges.iter().enumerate() {
            let fl = labels.get(from).map(|s| s.as_str()).unwrap_or(from);
            let tl = labels.get(to).map(|s| s.as_str()).unwrap_or(to);
            if idx == 0 || edges[idx - 1].2 != *from {
                let fw = fl.width() + 2;
                out.push(format!("┌{}┐", "─".repeat(fw)));
                out.push(format!("│ {} │", fl));
                out.push(format!("└{}┘", "─".repeat(fw)));
            }
            match lbl {
                Some(t) => out.push(format!("   │ ({})", t)),
                None => out.push("   │".to_string()),
            }
            out.push("   ▼".to_string());
            let tw = tl.width() + 2;
            out.push(format!("┌{}┐", "─".repeat(tw)));
            out.push(format!("│ {} │", tl));
            out.push(format!("└{}┘", "─".repeat(tw)));
        }
    }
    out
}

fn render_sequence_unicode(lines: &[&str]) -> Vec<String> {
    let msg_re = Regex::new(r"^([A-Za-z0-9_ ]+?)\s*(->>|-->>|->|-->)\s*([A-Za-z0-9_ ]+?)\s*:\s*(.*)$")
        .unwrap();
    let mut actors: Vec<String> = Vec::new();
    let mut msgs: Vec<(String, String, String, String)> = Vec::new();

    for l in lines {
        if let Some(caps) = msg_re.captures(l) {
            let a = caps[1].trim().to_string();
            let arrow = caps[2].to_string();
            let b = caps[3].trim().to_string();
            let text = caps[4].trim().to_string();
            if !actors.contains(&a) {
                actors.push(a.clone());
            }
            if !actors.contains(&b) {
                actors.push(b.clone());
            }
            msgs.push((a, arrow, b, text));
        }
    }

    if msgs.is_empty() {
        return lines.iter().map(|s| format!("│ {}", s)).collect();
    }

    let mut out = Vec::new();
    let header: Vec<String> = actors.iter().map(|a| format!("[ {} ]", a)).collect();
    out.push(header.join("    "));
    out.push("─".repeat(header.join("    ").width().max(24)));
    for (a, arrow, b, text) in msgs {
        let sym = if arrow.starts_with("--") { "┄┄▶" } else { "──▶" };
        out.push(format!("  {} {} {} : {}", a, sym, b, text));
    }
    out
}

/// Lightweight zero-dependency PNG/JPEG/GIF dimension reader.
pub fn read_image_dimensions(path: &Path) -> Option<(u32, u32)> {
    let bytes = std::fs::read(path).ok()?;
    // PNG: 8-byte signature + IHDR chunk (width @ 16..20, height @ 20..24)
    if bytes.len() >= 24 && &bytes[0..8] == b"\x89PNG\r\n\x1a\n" {
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        return Some((w, h));
    }
    // GIF: 6-byte header + little-endian u16 w/h
    if bytes.len() >= 10 && (&bytes[0..6] == b"GIF89a" || &bytes[0..6] == b"GIF87a") {
        let w = u16::from_le_bytes([bytes[6], bytes[7]]) as u32;
        let h = u16::from_le_bytes([bytes[8], bytes[9]]) as u32;
        return Some((w, h));
    }
    // JPEG SOF0/SOF2 scan
    if bytes.len() >= 4 && bytes[0] == 0xFF && bytes[1] == 0xD8 {
        let mut i = 2;
        while i + 9 < bytes.len() {
            if bytes[i] != 0xFF {
                i += 1;
                continue;
            }
            let marker = bytes[i + 1];
            if marker == 0xC0 || marker == 0xC2 {
                let h = u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]) as u32;
                let w = u16::from_be_bytes([bytes[i + 7], bytes[i + 8]]) as u32;
                return Some((w, h));
            }
            if i + 3 >= bytes.len() {
                break;
            }
            let seg_len = u16::from_be_bytes([bytes[i + 2], bytes[i + 3]]) as usize;
            if seg_len < 2 {
                break;
            }
            i += 2 + seg_len;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_markdown_table_to_unicode_and_slack_html() {
        let md = "| Provider | Auth | Status |\n| :--- | :---: | ---: |\n| **agy** | `ACP` | Ready |\n| codex | App Server | Ready |";
        let rendered = parse_and_render_table(md, Some(80));
        assert_eq!(rendered.cols, 3);
        assert_eq!(rendered.rows, 3);
        assert!(rendered.unicode_lines[0].starts_with('┌'));
        assert!(rendered.unicode_lines.last().unwrap().starts_with('└'));
        assert!(rendered.html.contains("<table"));
        assert!(rendered.html.contains("<strong>agy</strong>"));
        assert!(rendered.html.contains("<code>ACP</code>"));
        assert!(rendered.gfm.contains("| Provider"));
    }

    #[test]
    fn renders_mermaid_flowchart_and_sequence_to_unicode() {
        let flow = "flowchart LR\nA[Neovim UI] --> B[Rust Core]\nB -->|ACP| C[agy]";
        let lines = mermaid_to_unicode(flow);
        let joined = lines.join("\n");
        assert!(joined.contains("Neovim UI"));
        assert!(joined.contains("Rust Core"));
        assert!(joined.contains("ACP"));

        let seq = "sequenceDiagram\nUser->>NeoAgent: Prompt\nNeoAgent-->>User: Table";
        let slines = mermaid_to_unicode(seq);
        assert!(slines.join("\n").contains("User ──▶ NeoAgent : Prompt"));
    }
}

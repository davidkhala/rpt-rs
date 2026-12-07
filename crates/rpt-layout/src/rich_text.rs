//! Pure-Rust rich-text (`TextFormat::HTMLText` and `TextFormat::RTFText`) interpretation.
//!
//! Crystal Reports string fields with `TextInterpretation` set to HTML or RTF store markup in
//! their field value. This module parses the supported HTML and RTF subsets into plain
//! `\n`-delimited text plus parallel [`Paragraph`] metadata (per-paragraph font style, alignment,
//! and indentation) so the existing paragraph layout engine in [`crate::paginate`] renders styled
//! paragraphs instead of literal markup tags.

use rpt_model::{Alignment, Font, FontColor, IndentAndSpacingFormat, Paragraph, TextRun, Twips};

/// Parse an HTML snippet into `(plain_text, paragraphs)` inheriting defaults from `base`.
pub(crate) fn parse_html(input: &str, base: &FontColor) -> (String, Vec<Paragraph>) {
    let mut paragraphs: Vec<Paragraph> = Vec::new();
    let mut cur_text = String::new();
    let mut cur_align = Alignment::DefaultAlign;
    let mut cur_indent = IndentAndSpacingFormat::default();
    let mut cur_para_font: Option<Font> = None;

    let mut font_stack: Vec<Font> = vec![base.font.clone()];
    let mut list_stack: Vec<Option<usize>> = Vec::new(); // None = <ul>, Some(n) = <ol> counter
    let mut skip_until: Option<&'static str> = None;

    let flush_para = |paragraphs: &mut Vec<Paragraph>,
                      cur_text: &mut String,
                      cur_align: Alignment,
                      cur_indent: IndentAndSpacingFormat,
                      cur_para_font: &mut Option<Font>| {
        let trimmed = cur_text.trim_end_matches(' ').to_string();
        let font = cur_para_font.take();
        paragraphs.push(Paragraph {
            runs: vec![TextRun {
                text: trimmed,
                font,
                ..Default::default()
            }],
            indent: cur_indent,
            horizontal_alignment: cur_align,
        });
        cur_text.clear();
    };

    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if let Some(end_tag) = skip_until {
            if let Some(rel) = input[i..].to_ascii_lowercase().find(end_tag) {
                i += rel + end_tag.len();
                skip_until = None;
                continue;
            } else {
                break;
            }
        }

        if bytes[i] == b'<' {
            if input[i..].starts_with("<!--") {
                if let Some(end) = input[i + 4..].find("-->") {
                    i += 4 + end + 3;
                } else {
                    break;
                }
                continue;
            }
            if let Some(close) = input[i + 1..].find('>') {
                let raw_tag = input[i + 1..i + 1 + close].trim();
                i += close + 2;
                let closing = raw_tag.starts_with('/');
                let body = raw_tag.trim_start_matches('/').trim_end_matches('/').trim();
                let mut parts = body.splitn(2, |c: char| c.is_ascii_whitespace());
                let name = parts.next().unwrap_or("").to_ascii_lowercase();
                let attrs = parts.next().unwrap_or("");

                match name.as_str() {
                    "script" if !closing => skip_until = Some("</script>"),
                    "style" if !closing => skip_until = Some("</style>"),
                    "br" => {
                        flush_para(
                            &mut paragraphs,
                            &mut cur_text,
                            cur_align,
                            cur_indent,
                            &mut cur_para_font,
                        );
                    }
                    "p" | "div" => {
                        if !cur_text.is_empty() {
                            flush_para(
                                &mut paragraphs,
                                &mut cur_text,
                                cur_align,
                                cur_indent,
                                &mut cur_para_font,
                            );
                        }
                        if closing {
                            cur_align = Alignment::DefaultAlign;
                        } else if let Some(a) = html_attr(attrs, "align") {
                            cur_align = parse_html_align(&a);
                        }
                    }
                    "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                        if !cur_text.is_empty() {
                            flush_para(
                                &mut paragraphs,
                                &mut cur_text,
                                cur_align,
                                cur_indent,
                                &mut cur_para_font,
                            );
                        }
                        if closing {
                            if font_stack.len() > 1 {
                                font_stack.pop();
                            }
                            cur_align = Alignment::DefaultAlign;
                        } else {
                            let mut f = font_stack
                                .last()
                                .cloned()
                                .unwrap_or_else(|| base.font.clone());
                            f.bold = true;
                            f.weight = 700;
                            let scale = match name.as_str() {
                                "h1" => 1.6,
                                "h2" => 1.4,
                                "h3" => 1.2,
                                _ => 1.05,
                            };
                            if f.size_pt > 0.0 {
                                f.size_pt = (f.size_pt * scale).round();
                            }
                            font_stack.push(f);
                            if let Some(a) = html_attr(attrs, "align") {
                                cur_align = parse_html_align(&a);
                            }
                        }
                    }
                    "ul" => {
                        if closing {
                            list_stack.pop();
                            if list_stack.is_empty() {
                                cur_indent.left_indent = Twips(0);
                            }
                        } else {
                            list_stack.push(None);
                        }
                    }
                    "ol" => {
                        if closing {
                            list_stack.pop();
                            if list_stack.is_empty() {
                                cur_indent.left_indent = Twips(0);
                            }
                        } else {
                            list_stack.push(Some(0));
                        }
                    }
                    "li" => {
                        if !cur_text.is_empty() {
                            flush_para(
                                &mut paragraphs,
                                &mut cur_text,
                                cur_align,
                                cur_indent,
                                &mut cur_para_font,
                            );
                        }
                        if !closing {
                            let depth = list_stack.len().max(1) as i32;
                            cur_indent.left_indent = Twips(360 * depth);
                            let prefix = match list_stack.last_mut() {
                                Some(Some(n)) => {
                                    *n += 1;
                                    format!("{n}. ")
                                }
                                _ => "• ".to_string(),
                            };
                            cur_text.push_str(&prefix);
                            cur_para_font = font_stack.last().cloned();
                        }
                    }
                    "b" | "strong" => {
                        if closing {
                            if font_stack.len() > 1 {
                                font_stack.pop();
                            }
                        } else {
                            let mut f = font_stack
                                .last()
                                .cloned()
                                .unwrap_or_else(|| base.font.clone());
                            f.bold = true;
                            f.weight = 700;
                            font_stack.push(f);
                        }
                    }
                    "i" | "em" => {
                        if closing {
                            if font_stack.len() > 1 {
                                font_stack.pop();
                            }
                        } else {
                            let mut f = font_stack
                                .last()
                                .cloned()
                                .unwrap_or_else(|| base.font.clone());
                            f.italic = true;
                            font_stack.push(f);
                        }
                    }
                    "u" => {
                        if closing {
                            if font_stack.len() > 1 {
                                font_stack.pop();
                            }
                        } else {
                            let mut f = font_stack
                                .last()
                                .cloned()
                                .unwrap_or_else(|| base.font.clone());
                            f.underline = true;
                            font_stack.push(f);
                        }
                    }
                    "s" | "strike" | "del" => {
                        if closing {
                            if font_stack.len() > 1 {
                                font_stack.pop();
                            }
                        } else {
                            let mut f = font_stack
                                .last()
                                .cloned()
                                .unwrap_or_else(|| base.font.clone());
                            f.strikethrough = true;
                            font_stack.push(f);
                        }
                    }
                    "font" | "span" => {
                        if closing {
                            if font_stack.len() > 1 {
                                font_stack.pop();
                            }
                        } else {
                            let mut f = font_stack
                                .last()
                                .cloned()
                                .unwrap_or_else(|| base.font.clone());
                            if let Some(face) = html_attr(attrs, "face") {
                                if !face.is_empty() {
                                    f.name = face;
                                }
                            }
                            if let Some(sz) = html_attr(attrs, "size") {
                                if let Some(pt) = parse_html_font_size(&sz) {
                                    f.size_pt = pt;
                                }
                            }
                            if let Some(style) = html_attr(attrs, "style") {
                                apply_inline_css(&style, &mut f);
                            }
                            font_stack.push(f);
                        }
                    }
                    _ => {}
                }
                continue;
            }
            // Unclosed `<` (e.g. `"x < 5"`): emit it literally and advance so we never loop.
            if cur_para_font.is_none() {
                cur_para_font = font_stack.last().cloned();
            }
            cur_text.push('<');
            i += 1;
            continue;
        }

        // Plain text / entity until next '<'.
        let start = i;
        while i < bytes.len() && bytes[i] != b'<' {
            i += 1;
        }
        let decoded = decode_html_entities(&input[start..i]);
        for ch in decoded.chars() {
            if ch.is_ascii_whitespace() {
                if !cur_text.is_empty() && !cur_text.ends_with(' ') {
                    cur_text.push(' ');
                }
            } else {
                if cur_para_font.is_none() {
                    cur_para_font = font_stack.last().cloned();
                }
                cur_text.push(ch);
            }
        }
    }

    if !cur_text.is_empty() || paragraphs.is_empty() {
        flush_para(
            &mut paragraphs,
            &mut cur_text,
            cur_align,
            cur_indent,
            &mut cur_para_font,
        );
    }

    let plain = paragraphs
        .iter()
        .map(|p| p.runs.first().map(|r| r.text.as_str()).unwrap_or(""))
        .collect::<Vec<_>>()
        .join("\n");
    (plain, paragraphs)
}

fn parse_html_align(v: &str) -> Alignment {
    match v.trim().to_ascii_lowercase().as_str() {
        "left" => Alignment::LeftAlign,
        "center" => Alignment::HorizontalCenterAlign,
        "right" => Alignment::RightAlign,
        "justify" => Alignment::Justified,
        _ => Alignment::DefaultAlign,
    }
}

fn parse_html_font_size(v: &str) -> Option<f32> {
    let s = v.trim().to_ascii_lowercase();
    if let Some(pt) = s.strip_suffix("pt") {
        return pt.trim().parse::<f32>().ok().filter(|&x| x > 0.0);
    }
    if let Some(px) = s.strip_suffix("px") {
        return px
            .trim()
            .parse::<f32>()
            .ok()
            .filter(|&x| x > 0.0)
            .map(|x| x * 0.75);
    }
    match s.as_str() {
        "1" => Some(8.0),
        "2" => Some(10.0),
        "3" => Some(12.0),
        "4" => Some(14.0),
        "5" => Some(18.0),
        "6" => Some(24.0),
        "7" => Some(36.0),
        _ => None,
    }
}

fn apply_inline_css(style: &str, f: &mut Font) {
    for decl in style.split(';') {
        let Some((k, v)) = decl.split_once(':') else {
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        let val = v.trim().to_ascii_lowercase();
        match key.as_str() {
            "font-weight" if val == "bold" || val.parse::<i32>().is_ok_and(|w| w >= 600) => {
                f.bold = true;
                f.weight = 700;
            }
            "font-style" if val == "italic" || val == "oblique" => f.italic = true,
            "text-decoration" => {
                if val.contains("underline") {
                    f.underline = true;
                }
                if val.contains("line-through") {
                    f.strikethrough = true;
                }
            }
            "font-size" => {
                if let Some(pt) = parse_html_font_size(&val) {
                    f.size_pt = pt;
                }
            }
            "font-family" => {
                let first = v
                    .split(',')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .trim_matches(|c| c == '\'' || c == '"');
                if !first.is_empty() {
                    f.name = first.to_string();
                }
            }
            _ => {}
        }
    }
}

fn html_attr(attrs: &str, name: &str) -> Option<String> {
    let lower = attrs.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let needle = format!("{name}=");
    let mut from = 0;
    while let Some(rel) = lower[from..].find(&needle) {
        let pos = from + rel;
        let boundary_ok = pos == 0
            || !(bytes[pos - 1].is_ascii_alphanumeric()
                || bytes[pos - 1] == b'-'
                || bytes[pos - 1] == b'_');
        if !boundary_ok {
            from = pos + needle.len();
            continue;
        }
        let rest = attrs[pos + needle.len()..].trim_start();
        if let Some(quoted) = rest.strip_prefix('"') {
            let end = quoted.find('"')?;
            return Some(quoted[..end].to_string());
        } else if let Some(quoted) = rest.strip_prefix('\'') {
            let end = quoted.find('\'')?;
            return Some(quoted[..end].to_string());
        } else {
            let end = rest
                .find(|c: char| c.is_ascii_whitespace())
                .unwrap_or(rest.len());
            return Some(rest[..end].to_string());
        }
    }
    None
}

fn decode_html_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        if let Some(semi) = after.find(';') {
            let ent = &after[..semi];
            let decoded = match ent {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some(' '),
                "ndash" => Some('–'),
                "mdash" => Some('—'),
                "bull" => Some('•'),
                "copy" => Some('©'),
                "reg" => Some('®'),
                _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                    u32::from_str_radix(&ent[2..], 16)
                        .ok()
                        .and_then(char::from_u32)
                }
                _ if ent.starts_with('#') => ent[1..].parse::<u32>().ok().and_then(char::from_u32),
                _ => None,
            };
            if let Some(ch) = decoded {
                out.push(ch);
                rest = &after[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    out
}

#[derive(Clone)]
struct RtfState {
    font: Font,
    align: Alignment,
    left_indent: Twips,
    uc: usize,
    skip: bool,
}

/// Parse an RTF document into `(plain_text, paragraphs)` inheriting defaults from `base`.
/// Non-RTF strings (not starting with `{`) are returned as-is.
pub(crate) fn parse_rtf(input: &str, base: &FontColor) -> (String, Vec<Paragraph>) {
    let trimmed = input.trim_start();
    if !trimmed.starts_with('{') {
        return (
            input.to_string(),
            vec![Paragraph {
                runs: vec![TextRun {
                    text: input.to_string(),
                    ..Default::default()
                }],
                ..Default::default()
            }],
        );
    }

    let mut stack: Vec<RtfState> = vec![RtfState {
        font: base.font.clone(),
        align: Alignment::DefaultAlign,
        left_indent: Twips(0),
        uc: 1,
        skip: false,
    }];
    let mut paragraphs: Vec<Paragraph> = Vec::new();
    let mut cur_text = String::new();
    let mut cur_para_font: Option<Font> = None;

    let flush_para = |paragraphs: &mut Vec<Paragraph>,
                      cur_text: &mut String,
                      state: &RtfState,
                      cur_para_font: &mut Option<Font>| {
        paragraphs.push(Paragraph {
            runs: vec![TextRun {
                text: std::mem::take(cur_text),
                font: cur_para_font.take(),
                ..Default::default()
            }],
            indent: IndentAndSpacingFormat {
                left_indent: state.left_indent,
                ..Default::default()
            },
            horizontal_alignment: state.align,
        });
    };

    let bytes = trimmed.as_bytes();
    let mut i = 0;
    let mut skip_chars = 0usize;

    while i < bytes.len() {
        let b = bytes[i];
        match b {
            b'{' => {
                let top = stack.last().cloned().unwrap_or(RtfState {
                    font: base.font.clone(),
                    align: Alignment::DefaultAlign,
                    left_indent: Twips(0),
                    uc: 1,
                    skip: false,
                });
                stack.push(top);
                i += 1;
            }
            b'}' => {
                if stack.len() > 1 {
                    stack.pop();
                }
                i += 1;
            }
            b'\r' | b'\n' => {
                i += 1;
            }
            b'\\' => {
                i += 1;
                if i >= bytes.len() {
                    break;
                }
                let next = bytes[i];
                let st = stack.last_mut().expect("rtf stack non-empty");
                match next {
                    b'\\' | b'{' | b'}' => {
                        i += 1;
                        if !st.skip {
                            if skip_chars > 0 {
                                skip_chars -= 1;
                            } else {
                                if cur_para_font.is_none() {
                                    cur_para_font = Some(st.font.clone());
                                }
                                cur_text.push(next as char);
                            }
                        }
                    }
                    b'*' => {
                        st.skip = true;
                        i += 1;
                    }
                    b'~' => {
                        i += 1;
                        if !st.skip {
                            if cur_para_font.is_none() {
                                cur_para_font = Some(st.font.clone());
                            }
                            cur_text.push(' ');
                        }
                    }
                    b'_' => {
                        i += 1;
                        if !st.skip {
                            if cur_para_font.is_none() {
                                cur_para_font = Some(st.font.clone());
                            }
                            cur_text.push('-');
                        }
                    }
                    b'\'' => {
                        i += 1;
                        if i + 2 <= bytes.len()
                            && bytes[i].is_ascii_hexdigit()
                            && bytes[i + 1].is_ascii_hexdigit()
                        {
                            if let Ok(hex_str) = std::str::from_utf8(&bytes[i..i + 2]) {
                                if let Ok(byte) = u8::from_str_radix(hex_str, 16) {
                                    if !st.skip {
                                        if skip_chars > 0 {
                                            skip_chars -= 1;
                                        } else {
                                            if cur_para_font.is_none() {
                                                cur_para_font = Some(st.font.clone());
                                            }
                                            cur_text.push(win1252_to_char(byte));
                                        }
                                    }
                                }
                            }
                            i += 2;
                        }
                    }
                    b'a'..=b'z' | b'A'..=b'Z' => {
                        let start = i;
                        while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                            i += 1;
                        }
                        let word = &trimmed[start..i];
                        let neg = if i < bytes.len() && bytes[i] == b'-' {
                            i += 1;
                            true
                        } else {
                            false
                        };
                        let num_start = i;
                        while i < bytes.len() && bytes[i].is_ascii_digit() {
                            i += 1;
                        }
                        let param: Option<i32> = if i > num_start {
                            trimmed[num_start..i]
                                .parse::<i32>()
                                .ok()
                                .map(|n| if neg { -n } else { n })
                        } else {
                            None
                        };
                        // A single space delimiter after a control word is consumed.
                        if i < bytes.len() && bytes[i] == b' ' {
                            i += 1;
                        }

                        if st.skip {
                            continue;
                        }
                        match word {
                            "fonttbl" | "colortbl" | "stylesheet" | "info" | "pict" | "header"
                            | "footer" | "headerl" | "headerr" | "footerl" | "footerr"
                            | "listtable" | "listoverridetable" | "generator" => {
                                st.skip = true;
                            }
                            "par" | "line" => {
                                let snap = st.clone();
                                flush_para(
                                    &mut paragraphs,
                                    &mut cur_text,
                                    &snap,
                                    &mut cur_para_font,
                                );
                            }
                            "tab" => {
                                if cur_para_font.is_none() {
                                    cur_para_font = Some(st.font.clone());
                                }
                                cur_text.push('\t');
                            }
                            "plain" => {
                                st.font = base.font.clone();
                            }
                            "pard" => {
                                st.align = Alignment::DefaultAlign;
                                st.left_indent = Twips(0);
                            }
                            "ql" => st.align = Alignment::LeftAlign,
                            "qc" => st.align = Alignment::HorizontalCenterAlign,
                            "qr" => st.align = Alignment::RightAlign,
                            "qj" => st.align = Alignment::Justified,
                            "li" => st.left_indent = Twips(param.unwrap_or(0).max(0)),
                            "b" => {
                                let on = param.unwrap_or(1) != 0;
                                st.font.bold = on;
                                st.font.weight = if on { 700 } else { 400 };
                            }
                            "i" => st.font.italic = param.unwrap_or(1) != 0,
                            "ul" => st.font.underline = param.unwrap_or(1) != 0,
                            "ulnone" => st.font.underline = false,
                            "strike" => st.font.strikethrough = param.unwrap_or(1) != 0,
                            "fs" => {
                                if let Some(half_pt) = param.filter(|&n| n > 0) {
                                    st.font.size_pt = half_pt as f32 / 2.0;
                                }
                            }
                            "uc" => {
                                if let Some(n) = param.filter(|&n| n >= 0) {
                                    st.uc = n as usize;
                                }
                            }
                            "u" => {
                                if let Some(n) = param.filter(|&n| (-32768..=65535).contains(&n)) {
                                    let code = if n < 0 { (n + 65536) as u32 } else { n as u32 };
                                    if let Some(ch) = char::from_u32(code) {
                                        if cur_para_font.is_none() {
                                            cur_para_font = Some(st.font.clone());
                                        }
                                        cur_text.push(ch);
                                    }
                                    skip_chars = st.uc;
                                }
                            }
                            _ => {}
                        }
                    }
                    _ => {
                        i += 1;
                    }
                }
            }
            _ => {
                let st = stack.last().expect("rtf stack non-empty");
                let Some(ch) = trimmed[i..].chars().next() else {
                    break;
                };
                i += ch.len_utf8();
                if !st.skip {
                    if skip_chars > 0 {
                        skip_chars -= 1;
                    } else {
                        if cur_para_font.is_none() {
                            cur_para_font = Some(st.font.clone());
                        }
                        cur_text.push(ch);
                    }
                }
            }
        }
    }

    if !cur_text.is_empty() || paragraphs.is_empty() {
        let snap = stack.last().expect("rtf stack non-empty").clone();
        flush_para(&mut paragraphs, &mut cur_text, &snap, &mut cur_para_font);
    }

    let plain = paragraphs
        .iter()
        .map(|p| p.runs.first().map(|r| r.text.as_str()).unwrap_or(""))
        .collect::<Vec<_>>()
        .join("\n");
    (plain, paragraphs)
}

fn win1252_to_char(b: u8) -> char {
    match b {
        0x80 => '€',
        0x85 => '…',
        0x91 => '‘',
        0x92 => '’',
        0x93 => '“',
        0x94 => '”',
        0x95 => '•',
        0x96 => '–',
        0x97 => '—',
        0x99 => '™',
        other => other as char,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_fc() -> FontColor {
        FontColor {
            font: Font {
                name: "Arial".into(),
                size_pt: 10.0,
                weight: 400,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn html_parses_formatting_blocks_entities_and_lists() {
        let html = r#"<p align="center"><b>Hello &amp; Welcome</b></p><ul><li>First &mdash; item</li><li>Second</li></ul>"#;
        let (plain, paras) = parse_html(html, &base_fc());
        assert_eq!(plain, "Hello & Welcome\n• First — item\n• Second");
        assert_eq!(paras.len(), 3);
        assert_eq!(
            paras[0].horizontal_alignment,
            Alignment::HorizontalCenterAlign
        );
        assert!(paras[0].runs[0].font.as_ref().unwrap().bold);
        assert_eq!(paras[1].indent.left_indent, Twips(360));
    }

    #[test]
    fn rtf_parses_formatting_alignment_and_escapes() {
        let rtf = r#"{\rtf1\ansi{\fonttbl{\f0 Arial;}}\qc\b\fs28 Title\par\pard\ql\plain\i Note \'96 \u8364?100}"#;
        let (plain, paras) = parse_rtf(rtf, &base_fc());
        assert_eq!(plain, "Title\nNote – €100");
        assert_eq!(paras.len(), 2);
        assert_eq!(
            paras[0].horizontal_alignment,
            Alignment::HorizontalCenterAlign
        );
        let f0 = paras[0].runs[0].font.as_ref().unwrap();
        assert!(f0.bold);
        assert_eq!(f0.size_pt, 14.0);
        let f1 = paras[1].runs[0].font.as_ref().unwrap();
        assert!(f1.italic);
        assert!(!f1.bold);
    }

    #[test]
    fn html_unclosed_less_than_emits_literally_without_looping() {
        let (plain, paras) = parse_html("x < 5", &base_fc());
        assert_eq!(plain, "x < 5");
        assert_eq!(paras.len(), 1);
    }

    #[test]
    fn html_attr_respects_attribute_name_boundaries() {
        let (plain, paras) = parse_html(r#"<p valign="top">Hi</p>"#, &base_fc());
        assert_eq!(plain, "Hi");
        assert_eq!(paras[0].horizontal_alignment, Alignment::DefaultAlign);

        let (_, paras2) = parse_html(r#"<p valign="top" align="right">Hi</p>"#, &base_fc());
        assert_eq!(paras2[0].horizontal_alignment, Alignment::RightAlign);
    }

    #[test]
    fn rtf_malformed_hex_escape_before_multibyte_utf8_does_not_panic() {
        let (plain, paras) = parse_rtf(r#"{\rtf1 \'€}"#, &base_fc());
        assert_eq!(plain, "€");
        assert_eq!(paras.len(), 1);
    }
}

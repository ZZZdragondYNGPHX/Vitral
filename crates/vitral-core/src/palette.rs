//! Cursor-native slash commands and local calculations. Display labels are never execution payloads.

use crate::entities::{
    cursor_back, extract_entities, rank_entities_for_field, render_template, url_prefix, uuid_v4,
    EntityKind, FieldKind, SnippetTemplate,
};
use crate::ret::is_cjk;
use crate::shortcuts::ShortcutAction;
use crate::sync::{base64_decode, base64_encode};
use chrono::{DateTime, Local, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hash, Hasher};

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CandidateEffect {
    CommitText {
        #[serde(default)]
        from_clipboard: bool,
        text: String,
        cursor_delta: i32,
    },
    PatchSpan {
        span_id: u64,
        replacement: String,
    },
    RunShortcut {
        action: ShortcutAction,
    },
    InsertEntity {
        kind: EntityKind,
        text: String,
    },
    InsertTemplate {
        #[serde(default)]
        from_clipboard: bool,
        template_id: String,
        rendered: String,
        cursor_delta: i32,
    },
    EvalResult {
        expr: String,
        text: String,
    },
    AiTransform {
        mode: String,
        instruction: Option<String>,
    },
    InsertHole {
        hint: Option<String>,
    },
    OpenContinuum {
        capability: String,
    },
    /// Complete the palette input in preedit, without sending a slash command to the application.
    CompleteCommand {
        command: String,
    },
}

impl CandidateEffect {
    pub fn is_committable_text(&self) -> bool {
        matches!(
            self,
            Self::CommitText { .. }
                | Self::InsertEntity { .. }
                | Self::InsertTemplate { .. }
                | Self::EvalResult { .. }
        )
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PaletteCandidate {
    pub id: u64,
    pub label: String,
    pub detail: String,
    pub badge: String,
    pub effect: CandidateEffect,
    pub score: f64,
}

impl PaletteCandidate {
    fn new(label: impl Into<String>, detail: &str, badge: &str, effect: CandidateEffect) -> Self {
        let mut hash = DefaultHasher::new();
        (badge, detail, &effect).hash(&mut hash);
        Self {
            id: hash.finish(),
            label: label.into(),
            detail: detail.into(),
            badge: badge.into(),
            effect,
            score: 100.0,
        }
    }

    fn text(text: String, badge: &str, cursor_delta: i32) -> Self {
        Self::text_from(text, badge, cursor_delta, false)
    }

    fn text_from(text: String, badge: &str, cursor_delta: i32, from_clipboard: bool) -> Self {
        Self::new(
            text.clone(),
            "",
            badge,
            CandidateEffect::CommitText { text, cursor_delta, from_clipboard },
        )
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PaletteContext {
    pub field_kind: FieldKind,
    pub selection: Option<String>,
    pub clipboard_text: Option<String>,
    pub clipboard_items: Vec<(String, String, Option<String>)>,
    pub memory_items: Vec<(String, String, String)>,
    pub templates: Vec<SnippetTemplate>,
    pub is_sensitive: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MathEvalOutput {
    pub value: f64,
    pub plain: String,
    pub grouped: String,
    pub cny_upper: String,
    pub equation: String,
}

// Precedence climbing. Unary signs bind less tightly than exponentiation, so -2^2 == -(2^2).
struct MathParser<'a> {
    rest: &'a str,
}

impl MathParser<'_> {
    fn peek(&mut self) -> Option<u8> {
        self.rest = self.rest.trim_start();
        self.rest.as_bytes().first().copied()
    }

    fn take(&mut self, c: u8) -> bool {
        if self.peek() != Some(c) {
            return false;
        }
        self.rest = &self.rest[1..];
        true
    }

    fn number(&mut self) -> Option<f64> {
        let start = self.rest;
        self.rest = self.rest.trim_start_matches(|c: char| c.is_ascii_digit());
        if let Some(fraction) = self.rest.strip_prefix('.') {
            self.rest = fraction.trim_start_matches(|c: char| c.is_ascii_digit());
        }
        if let Some(exp) = self.rest.strip_prefix(['e', 'E']) {
            self.rest = exp
                .strip_prefix(['+', '-'])
                .unwrap_or(exp)
                .trim_start_matches(|c: char| c.is_ascii_digit());
        }
        start[..start.len() - self.rest.len()].parse().ok()
    }

    fn function(&mut self, depth: usize) -> Option<f64> {
        let start = self.rest;
        self.rest = start.trim_start_matches(|c: char| c.is_ascii_alphanumeric());
        let name = &start[..start.len() - self.rest.len()];
        match name {
            "pi" => return Some(std::f64::consts::PI),
            "e" => return Some(std::f64::consts::E),
            _ => {}
        }
        if !self.take(b'(') {
            return None;
        }
        let x = self.expression(0, depth + 1)?;
        let result = match name {
            "sqrt" => x.sqrt(),
            "abs" => x.abs(),
            "round" => x.round(),
            "floor" => x.floor(),
            "ceil" => x.ceil(),
            "sin" => x.sin(),
            "cos" => x.cos(),
            "ln" => x.ln(),
            "log10" => x.log10(),
            "min" | "max" => {
                let mut value = x;
                while self.take(b',') {
                    let y = self.expression(0, depth + 1)?;
                    value = if name == "min" {
                        value.min(y)
                    } else {
                        value.max(y)
                    };
                }
                value
            }
            _ => return None,
        };
        self.take(b')').then_some(result)
    }

    fn expression(&mut self, min_prec: u8, depth: usize) -> Option<f64> {
        if depth > 48 {
            return None;
        }
        let mut lhs = match self.peek()? {
            b'+' | b'-' => {
                let negative = self.take(b'-');
                if !negative {
                    self.take(b'+');
                }
                let v = self.expression(3, depth + 1)?;
                if negative {
                    -v
                } else {
                    v
                }
            }
            b'(' => {
                self.take(b'(');
                let v = self.expression(0, depth + 1)?;
                if !self.take(b')') {
                    return None;
                }
                v
            }
            b'0'..=b'9' | b'.' => self.number()?,
            b'a'..=b'z' => self.function(depth)?,
            _ => return None,
        };
        if !lhs.is_finite() {
            return None;
        }
        while let Some(op) = self.peek() {
            let prec = match op {
                b'+' | b'-' => 1,
                b'*' | b'/' => 2,
                // A following operand makes % a binary remainder operator.
                b'%' if !self.rest[1..]
                    .trim_start()
                    .starts_with(|c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '(')) =>
                {
                    self.rest = &self.rest[1..];
                    lhs /= 100.0;
                    continue;
                }
                b'%' => 2,
                b'^' => 4,
                _ => break,
            };
            if prec < min_prec {
                break;
            }
            self.rest = &self.rest[1..];
            let rhs = self.expression(prec + u8::from(op != b'^'), depth + 1)?;
            lhs = match op {
                b'+' => lhs + rhs,
                b'-' => lhs - rhs,
                b'*' => lhs * rhs,
                b'/' if rhs != 0.0 => lhs / rhs,
                b'%' if rhs != 0.0 => lhs % rhs,
                b'^' => lhs.powf(rhs),
                _ => return None,
            };
            if !lhs.is_finite() {
                return None;
            }
        }
        Some(lhs)
    }
}

fn decimal(value: f64) -> String {
    if value == 0.0 {
        return "0".into();
    }
    if value.fract() == 0.0 {
        return value.to_string();
    }
    // Suppress floating point noise without rounding small, non-zero values down to zero.
    format!("{value:.14e}")
        .parse::<f64>()
        .unwrap_or(value)
        .to_string()
}

fn cny(integer: &str, cents: u8, negative: bool) -> String {
    const DIGITS: [&str; 10] = ["零", "壹", "贰", "叁", "肆", "伍", "陆", "柒", "捌", "玖"];
    const UNITS: [&str; 4] = ["", "拾", "佰", "仟"];
    const GROUPS: [&str; 10] = ["", "万", "亿", "兆", "京", "垓", "秭", "穰", "沟", "涧"];
    if integer.len() > GROUPS.len() * 4 {
        return String::new();
    }
    let mut out = String::from(if negative { "负" } else { "" });
    let mut zero = false;
    let mut group_nonzero = false;
    if integer == "0" {
        out.push('零');
    }
    for (i, d) in integer.bytes().enumerate() {
        let pos = integer.len() - i - 1;
        if d == b'0' {
            zero = true;
        } else {
            if zero {
                out.push('零');
            }
            zero = false;
            group_nonzero = true;
            out.push_str(DIGITS[(d - b'0') as usize]);
            out.push_str(UNITS[pos % 4]);
        }
        if pos % 4 == 0 && group_nonzero {
            out.push_str(GROUPS[pos / 4]);
            group_nonzero = false;
        }
    }
    out.push('元');
    if cents >= 10 {
        out.push_str(DIGITS[(cents / 10) as usize]);
        out.push('角');
    } else if cents != 0 && integer != "0" {
        out.push('零');
    }
    if cents % 10 == 0 {
        out.push('整');
    } else {
        out.push_str(DIGITS[(cents % 10) as usize]);
        out.push('分');
    }
    out
}

// Round the decimal representation once for both currency views, including carry into yuan.
fn currency_views(plain: &str) -> Option<(String, String)> {
    let abs = plain.trim_start_matches('-');
    let (whole, fraction) = abs.split_once('.').unwrap_or((abs, ""));
    let mut integer = whole.to_owned();
    let digit = |i: usize| fraction.as_bytes().get(i).copied().unwrap_or(b'0') - b'0';
    let mut cents = digit(0) * 10 + digit(1) + u8::from(digit(2) >= 5);
    if cents == 100 {
        integer = whole.parse::<u128>().ok()?.checked_add(1)?.to_string();
        cents = 0;
    }
    let negative = plain.starts_with('-') && (integer != "0" || cents != 0);
    let mut grouped = String::from(if negative { "-" } else { "" });
    for (i, d) in integer.char_indices() {
        if i > 0 && (integer.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(d);
    }
    grouped.push_str(&format!(".{cents:02}"));
    Some((grouped, cny(&integer, cents, negative)))
}

pub fn eval_math_expression(expr: &str) -> Option<MathEvalOutput> {
    if expr.len() > 1024 {
        return None;
    }
    let expr = expr.trim();
    let ascii: String = expr
        .chars()
        .map(|c| match c {
            '×' => '*',
            '÷' => '/',
            '（' => '(',
            '）' => ')',
            c => c.to_ascii_lowercase(),
        })
        .collect();
    let mut parser = MathParser { rest: &ascii };
    let value = parser.expression(0, 0)?;
    if parser.peek().is_some() {
        return None;
    }
    let plain = decimal(value);
    let (grouped, cny_upper) = currency_views(&plain)?;
    let equation = format!("{expr} = {plain}");
    Some(MathEvalOutput {
        value,
        plain,
        grouped,
        cny_upper,
        equation,
    })
}

fn radix_candidates(cmd: &str, arg: &str, from_clipboard: bool) -> Option<Vec<PaletteCandidate>> {
    let raw = arg.trim();
    let sign = if raw.starts_with('-') { "-" } else { "" };
    let digits = raw.strip_prefix(['-', '+']).unwrap_or(raw);
    let (base, digits) = if digits.starts_with("0x") || digits.starts_with("0X") {
        (16, &digits[2..])
    } else if digits.starts_with("0b") || digits.starts_with("0B") {
        (2, &digits[2..])
    } else {
        (10, digits)
    };
    let n = u128::from_str_radix(digits, base).ok()?;
    let sign = if n == 0 { "" } else { sign };
    let mut results = Vec::new();
    match cmd {
        "hex" => {
            let lower = format!("{sign}0x{n:x}");
            let upper = format!("{sign}0x{n:X}");
            if lower == upper {
                results.push(PaletteCandidate::text_from(lower, "十六进制", 0, from_clipboard));
            } else {
                results.push(PaletteCandidate::text_from(lower, "十六进制小写", 0, from_clipboard));
                results.push(PaletteCandidate::text_from(upper, "十六进制大写", 0, from_clipboard));
            }
        }
        "bin" => results.push(PaletteCandidate::text_from(
            format!("{sign}0b{n:b}"),
            "二进制",
            0,
            from_clipboard,
        )),
        "dec" => results.push(PaletteCandidate::text_from(
            format!("{sign}{n}"),
            "十进制",
            0,
            from_clipboard,
        )),
        _ => return None,
    }
    Some(results)
}

fn convert_unit(arg: &str) -> Option<String> {
    // Quantities in each row share a base unit. Storage uses 1024 steps.
    const UNITS: &[&[(&str, f64)]] = &[
        &[
            ("cm", 0.01),
            ("m", 1.0),
            ("km", 1000.0),
            ("in", 0.0254),
            ("ft", 0.3048),
            ("mi", 1609.344),
        ],
        &[
            ("g", 1.0),
            ("kg", 1000.0),
            ("lb", 453.59237),
            ("oz", 28.349523125),
        ],
        &[
            ("kb", 1.0),
            ("mb", 1024.0),
            ("gb", 1048576.0),
            ("tb", 1073741824.0),
        ],
    ];
    let arg = arg.trim().to_ascii_lowercase().replace('°', "");
    let (num, units) = arg.split_at(arg.find(|c: char| c.is_ascii_alphabetic())?);
    let value = num.trim().parse::<f64>().ok()?;
    let (from, to) = units.split_once(char::is_whitespace)?;
    let to = to.trim().strip_prefix("to ").unwrap_or(to.trim()).trim();
    let result = if matches!(from, "c" | "f" | "k") {
        let c = match from {
            "f" => (value - 32.0) * 5.0 / 9.0,
            "k" => value - 273.15,
            _ => value,
        };
        match to {
            "c" => c,
            "f" => c * 9.0 / 5.0 + 32.0,
            "k" => c + 273.15,
            _ => return None,
        }
    } else {
        UNITS.iter().find_map(|group| {
            let factor = |name: &str| group.iter().find(|(unit, _)| *unit == name).map(|u| u.1);
            Some(value * (factor(from)? / factor(to)?))
        })?
    };
    if !result.is_finite() {
        return None;
    }
    let quantity = decimal(result);
    Some(match to {
        "c" | "f" => format!("{quantity}°{}", to.to_ascii_uppercase()),
        "k" | "kb" | "mb" | "gb" | "tb" => format!("{quantity} {}", to.to_ascii_uppercase()),
        _ => format!("{quantity} {to}"),
    })
}

fn timestamp_candidates(arg: &str) -> Option<Vec<PaletteCandidate>> {
    let ts = if arg.trim().is_empty() {
        Utc::now()
    } else {
        let n = arg.trim().parse::<i64>().ok()?;
        if n.unsigned_abs() >= 100_000_000_000 {
            DateTime::from_timestamp_millis(n)?
        } else {
            DateTime::from_timestamp(n, 0)?
        }
    };
    let iso = ts.to_rfc3339_opts(SecondsFormat::AutoSi, true);
    let local = ts
        .with_timezone(&Local)
        .format("%Y年%m月%d日 %H:%M:%S")
        .to_string();
    Some(vec![
        PaletteCandidate::text(ts.timestamp().to_string(), "Unix 秒", 0),
        PaletteCandidate::text(ts.timestamp_millis().to_string(), "Unix 毫秒", 0),
        PaletteCandidate::text(iso, "ISO 8601", 0),
        PaletteCandidate::text(local, "本地时间", 0),
    ])
}

fn naming(cmd: &str, input: &str) -> String {
    let mut result = String::new();
    let mut chars = input.chars().peekable();
    let mut previous = None::<char>;
    while let Some(c) = chars.next() {
        if !c.is_alphanumeric() {
            previous = None;
            continue;
        }
        let boundary = previous.is_none_or(|last| {
            c.is_uppercase()
                && (!last.is_uppercase() || chars.peek().is_some_and(|next| next.is_lowercase()))
        });
        if boundary && !result.is_empty() {
            match cmd {
                "snake" => result.push('_'),
                "kebab" => result.push('-'),
                _ => {}
            }
        }
        if boundary && (cmd == "pascal" || (cmd == "camel" && !result.is_empty())) {
            result.extend(c.to_uppercase());
        } else {
            result.extend(c.to_lowercase());
        }
        previous = Some(c);
    }
    result
}

fn pangu(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut rest = input;
    let mut previous = None::<char>;
    while let Some(c) = rest.chars().next() {
        if previous.is_some_and(|p| {
            (is_cjk(p) && c.is_ascii_alphanumeric()) || (is_cjk(c) && p.is_ascii_alphanumeric())
        }) {
            output.push(' ');
        }
        // Preserve URLs (including non-ASCII paths) and inline/fenced Markdown code verbatim.
        let token = if c == '`' {
            let delimiter = if rest.starts_with("```") { "```" } else { "`" };
            rest[delimiter.len()..]
                .find(delimiter)
                .map(|i| &rest[..i + delimiter.len() * 2])
        } else if matches!(c, 'h' | 'H' | 'w' | 'W' | 'f' | 'F') {
            url_prefix(rest)
        } else {
            None
        };
        let token = token.unwrap_or(&rest[..c.len_utf8()]);
        output.push_str(token);
        previous = token.chars().next_back();
        rest = &rest[token.len()..];
    }
    output
}

fn tidy_lines(input: &str, join: bool) -> String {
    let mut output = String::new();
    let mut blank = false;
    for line in input.trim().lines() {
        if line.trim().is_empty() {
            blank = true;
            continue;
        }
        let line = if join { line.trim() } else { line.trim_end() };
        if !output.is_empty() {
            if !join {
                output.push_str(if blank { "\n\n" } else { "\n" });
            } else if !(output.ends_with(is_cjk) && line.starts_with(is_cjk)) {
                output.push(' ');
            }
        }
        output.push_str(line);
        blank = false;
    }
    output
}

fn percent_encode(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut result = String::new();
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            result.push(char::from(b));
        } else {
            result.push('%');
            result.push(char::from(HEX[(b >> 4) as usize]));
            result.push(char::from(HEX[(b & 15) as usize]));
        }
    }
    result
}

fn percent_decode(input: &str) -> Option<String> {
    let mut bytes = input.bytes();
    let mut out = Vec::new();
    while let Some(b) = bytes.next() {
        out.push(if b == b'%' {
            let hi = char::from(bytes.next()?).to_digit(16)?;
            let lo = char::from(bytes.next()?).to_digit(16)?;
            (hi * 16 + lo) as u8
        } else {
            b
        });
    }
    String::from_utf8(out).ok()
}

// Validate first, then change only whitespace. Re-serializing a Value can round large
// integers, reorder keys or discard a repeated key.
fn json_candidates(source: &str, from_clipboard: bool) -> Vec<PaletteCandidate> {
    if serde_json::from_str::<serde_json::Value>(source).is_err() {
        return Vec::new();
    }
    let mut compact = String::with_capacity(source.len());
    let mut pretty = String::with_capacity(source.len());
    let mut quoted = false;
    let mut escaped = false;
    let mut indent = 0;
    let mut previous = None;
    for c in source.chars() {
        if quoted {
            if !escaped && c == '"' {
                quoted = false;
            }
            escaped = !escaped && c == '\\';
        } else {
            if c.is_ascii_whitespace() {
                continue;
            }
            quoted = c == '"';
            let close = matches!(c, '}' | ']');
            if close {
                indent -= 2;
            }
            let open = matches!(previous, Some('{' | '['));
            if open != close || previous == Some(',') {
                pretty.push('\n');
                pretty.extend(std::iter::repeat_n(' ', indent));
            } else if previous == Some(':') {
                pretty.push(' ');
            }
            if matches!(c, '{' | '[') {
                indent += 2;
            }
        }
        previous = Some(c);
        compact.push(c);
        pretty.push(c);
    }
    vec![
        PaletteCandidate::text_from(pretty, "JSON 格式化", 0, from_clipboard),
        PaletteCandidate::text_from(compact, "JSON 压缩", 0, from_clipboard),
    ]
}

fn markdown_link(source: &str, clipboard: Option<&str>, source_from_clipboard: bool) -> Option<PaletteCandidate> {
    let source = source.trim();
    let (label, url, from_clipboard) = if url_prefix(source) == Some(source) {
        ("", source, source_from_clipboard)
    } else {
        (
            source,
            clipboard
                .map(str::trim)
                .filter(|s| url_prefix(s) == Some(*s))?,
            true,
        )
    };
    let label = label
        .replace('\\', "\\\\")
        .replace('[', "\\[")
        .replace(']', "\\]");
    let text = format!("[{label}]({url})");
    let delta = if label.is_empty() {
        cursor_back(&text[1..])
    } else {
        0
    };
    Some(PaletteCandidate::text_from(text, "Markdown 链接", delta, from_clipboard))
}

pub fn eval_conversion_and_transform(
    cmd: &str,
    arg: &str,
    selection: Option<&str>,
    clipboard: Option<&str>,
) -> Vec<PaletteCandidate> {
    let cmd = cmd.trim().trim_start_matches('/').to_ascii_lowercase();
    let cmd = cmd.as_str();
    match cmd {
        "ts" => return timestamp_candidates(arg).unwrap_or_default(),
        "uuid" => {
            return uuid_v4()
                .map(|uuid| PaletteCandidate::text(uuid, "UUID v4", 0))
                .into_iter()
                .collect()
        }
        _ => {}
    }
    let Some((source, from_clipboard)) = [
        Some((arg, false)),
        selection.map(|s| (s, false)),
        clipboard.map(|s| (s, true)),
    ]
    .into_iter()
    .flatten()
    .find(|(s, _)| !s.trim().is_empty())
    else {
        return Vec::new();
    };
    let text = match cmd {
        "hex" | "bin" | "dec" => {
            return radix_candidates(cmd, source, from_clipboard).unwrap_or_default()
        }
        "u" => convert_unit(source),
        "camel" | "pascal" | "snake" | "kebab" => Some(naming(cmd, source)),
        "upper" => Some(source.to_uppercase()),
        "lower" => Some(source.to_lowercase()),
        "pangu" => Some(pangu(source)),
        "join" | "trim" => Some(tidy_lines(source, cmd == "join")),
        "b64" => Some(base64_encode(source.as_bytes())),
        "unb64" => base64_decode(source)
            .ok()
            .and_then(|v| String::from_utf8(v).ok()),
        "urlenc" => Some(percent_encode(source)),
        "urldec" => percent_decode(source),
        "md" => return markdown_link(source, clipboard, from_clipboard).into_iter().collect(),
        "json" => return json_candidates(source, from_clipboard),
        _ => None,
    };
    text.filter(|t| !t.is_empty())
        .map(|text| PaletteCandidate::text_from(text, cmd, 0, from_clipboard))
        .into_iter()
        .collect()
}

const OFFLINE_COMMANDS: &[(&str, &str)] = &[
    ("hex", "转十六进制"),
    ("bin", "转二进制"),
    ("dec", "转十进制"),
    ("u", "单位换算"),
    ("ts", "时间戳"),
    ("uuid", "生成 UUID"),
    ("camel", "小驼峰命名"),
    ("snake", "下划线命名"),
    ("kebab", "连字符命名"),
    ("pascal", "大驼峰命名"),
    ("upper", "转大写"),
    ("lower", "转小写"),
    ("pangu", "中英文间距"),
    ("join", "合并为一行"),
    ("trim", "清理空行"),
    ("b64", "Base64 编码"),
    ("unb64", "Base64 解码"),
    ("urlenc", "URL 编码"),
    ("urldec", "URL 解码"),
    ("json", "格式化或压缩 JSON"),
    ("md", "Markdown 链接"),
];
const CONTEXT_COMMANDS: &[(&str, &str)] = &[
    ("clip", "搜索剪贴板"),
    ("ocr", "搜索图片文字"),
    ("mem", "搜索个人记忆"),
    ("tpl", "搜索模板"),
    ("ent", "选择剪贴板实体"),
    ("fix", "纠错"),
    ("hole", "插入留空槽位"),
    ("phone", "手机协同输入"),
    ("ai", "自定义 AI 指令"),
];

fn match_score(value: &str, query: &str) -> Option<f64> {
    let value = value.to_ascii_lowercase();
    if value == query {
        return Some(100.0);
    }
    if value.starts_with(query) {
        return Some(90.0);
    }
    if value.contains(query) {
        return Some(75.0);
    }
    let mut chars = value.chars();
    query.chars().all(|c| chars.any(|v| v == c)).then_some(60.0)
}

fn template_matches(ctx: &PaletteContext, query: &str) -> Vec<PaletteCandidate> {
    let mut entries = Vec::new();
    let mut entities = None;
    for tpl in &ctx.templates {
        let trigger = tpl.trigger.trim_start_matches('/');
        let Some(score) = [trigger, &tpl.name]
            .into_iter()
            .chain(tpl.tags.iter().map(String::as_str))
            .filter_map(|key| match_score(key, query))
            .max_by(f64::total_cmp)
        else {
            continue;
        };
        let entities = entities.get_or_insert_with(|| {
            extract_entities(ctx.clipboard_text.as_deref().unwrap_or_default())
        });
        let rendered = render_template(
            tpl,
            &BTreeMap::new(),
            ctx.clipboard_text.as_deref(),
            ctx.selection.as_deref(),
            entities,
        );
        let mut candidate = PaletteCandidate::new(
            if tpl.name.is_empty() {
                trigger
            } else {
                &tpl.name
            },
            &rendered.text,
            "模板",
            CandidateEffect::InsertTemplate {
                from_clipboard: rendered.used_clipboard,
                template_id: tpl.id.clone(),
                rendered: rendered.text.clone(),
                cursor_delta: rendered.cursor_delta_chars,
            },
        );
        candidate.score = score;
        entries.push(candidate);
    }
    entries
}

fn completions(query: &str, ctx: Option<&PaletteContext>) -> Vec<PaletteCandidate> {
    let contextual = if ctx.is_some() { CONTEXT_COMMANDS } else { &[] };
    let mut out: Vec<_> = OFFLINE_COMMANDS
        .iter()
        .chain(contextual)
        .filter_map(|(key, desc)| {
            let score = match_score(key, query).or_else(|| match_score(desc, query))?;
            let command = format!("/{key}");
            let mut candidate = PaletteCandidate::new(
                &command,
                desc,
                "命令",
                CandidateEffect::CompleteCommand {
                    command: format!("{command} "),
                },
            );
            candidate.score = score;
            Some(candidate)
        })
        .collect();
    if let Some(ctx) = ctx {
        out.extend(template_matches(ctx, query));
    }
    out.sort_by(|a, b| b.score.total_cmp(&a.score));
    out
}

fn context_results(cmd: &str, arg: &str, ctx: &PaletteContext) -> Vec<PaletteCandidate> {
    let query = arg.to_ascii_lowercase();
    let contains = |s: &str| query.is_empty() || s.to_ascii_lowercase().contains(&query);
    let argument = (!arg.is_empty()).then(|| arg.to_owned());
    let mut results = Vec::new();
    match cmd {
        "clip" | "ocr" => {
            let ocr = cmd == "ocr";
            let current = ctx
                .clipboard_text
                .as_deref()
                .filter(|s| !ocr && !s.is_empty() && contains(s));
            if let Some(text) = current {
                results.push(PaletteCandidate::new(text, "", "当前剪贴板",
                    CandidateEffect::CommitText { text: text.into(), cursor_delta: 0, from_clipboard: true }));
            }
            for (id, content, image_text) in &ctx.clipboard_items {
                let text = if ocr {
                    image_text.as_deref().unwrap_or_default()
                } else {
                    content
                };
                if text.is_empty() || Some(text) == current || !contains(text) {
                    continue;
                }
                results.push(PaletteCandidate::new(
                    text,
                    id,
                    if ocr { "OCR" } else { "剪贴板" },
                    CandidateEffect::CommitText {
                        from_clipboard: true,
                        text: text.into(),
                        cursor_delta: 0,
                    },
                ));
            }
        }
        "mem" => {
            for (canonical, scope, detail) in &ctx.memory_items {
                if contains(canonical) || contains(scope) || contains(detail) {
                    results.push(PaletteCandidate::new(
                        canonical,
                        detail,
                        scope,
                        CandidateEffect::CommitText {
                            from_clipboard: false,
                            text: canonical.clone(),
                            cursor_delta: 0,
                        },
                    ));
                }
            }
        }
        "tpl" => {
            results = template_matches(ctx, &query);
            results.sort_by(|a, b| b.score.total_cmp(&a.score));
        }
        "ent" => {
            let Some(text) = ctx
                .clipboard_text
                .as_deref()
                .filter(|t| !t.is_empty())
                .or_else(|| ctx.clipboard_items.first().map(|entry| entry.1.as_str()))
            else {
                return results;
            };
            for e in rank_entities_for_field(&extract_entities(text), ctx.field_kind) {
                if contains(&e.normalized) || contains(&e.original) || contains(&e.label) {
                    results.push(PaletteCandidate::new(
                        &e.normalized,
                        &e.original,
                        &e.label,
                        CandidateEffect::InsertEntity {
                            kind: e.kind,
                            text: e.normalized.clone(),
                        },
                    ));
                }
            }
        }
        "fix" => results.push(PaletteCandidate::new(
            "纠错",
            arg,
            "修订",
            CandidateEffect::AiTransform {
                mode: "fix_grammar".into(),
                instruction: argument,
            },
        )),
        "hole" => results.push(PaletteCandidate::new(
            "插入留空槽位",
            arg,
            "留空",
            CandidateEffect::InsertHole { hint: argument },
        )),
        "phone" => results.push(PaletteCandidate::new(
            "手机协同输入",
            arg,
            "跨设备",
            CandidateEffect::OpenContinuum {
                capability: argument.unwrap_or_else(|| "voice_mic".into()),
            },
        )),
        "ai" => {
            if let Some(instruction) = argument {
                results.push(PaletteCandidate::new(
                    "自定义 AI 指令",
                    arg,
                    "AI",
                    CandidateEffect::AiTransform {
                        mode: "custom".into(),
                        instruction: Some(instruction),
                    },
                ));
            } else {
                results.push(PaletteCandidate::new(
                    "/ai",
                    "输入空格后键入自定义 AI 指令",
                    "AI",
                    CandidateEffect::CompleteCommand {
                        command: "/ai ".into(),
                    },
                ));
            }
        }
        _ => {}
    }
    results
}

/// The caller supplies only templates in scope for the active application.
pub fn query_palette(input: &str, ctx: &PaletteContext) -> Vec<PaletteCandidate> {
    let input = input.trim_start();
    if let Some(expr) = input.strip_prefix('=') {
        let Some(result) = eval_math_expression(expr) else {
            return Vec::new();
        };
        let expr = expr.trim();
        return [
            (result.plain, "计算"),
            (result.grouped, "千分位"),
            (result.cny_upper, "人民币大写"),
            (result.equation, "算式"),
        ]
        .into_iter()
        .filter(|(text, _)| !text.is_empty())
        .map(|(text, badge)| {
            PaletteCandidate::new(
                text.clone(),
                expr,
                badge,
                CandidateEffect::EvalResult {
                    expr: expr.into(),
                    text,
                },
            )
        })
        .collect();
    }
    let Some(input) = input.strip_prefix('/') else {
        return Vec::new();
    };
    let (cmd, arg) = input.split_once(char::is_whitespace).unwrap_or((input, ""));
    let cmd = cmd.to_ascii_lowercase();
    let cmd = cmd.as_str();
    let arg = arg.trim_start();
    // Remove access to the context before command lookup, including fallback sources and suggestions.
    let allowed = (!ctx.is_sensitive && ctx.field_kind != FieldKind::Password).then_some(ctx);
    if CONTEXT_COMMANDS.iter().any(|(key, _)| *key == cmd) {
        return allowed
            .map(|ctx| context_results(cmd, arg.trim(), ctx))
            .unwrap_or_default();
    }
    if OFFLINE_COMMANDS.iter().any(|(key, _)| *key == cmd) {
        let hits = eval_conversion_and_transform(
            cmd,
            arg,
            allowed.and_then(|c| c.selection.as_deref()),
            allowed.and_then(|c| c.clipboard_text.as_deref()),
        );
        if !hits.is_empty() || cmd != "u" || !arg.is_empty() {
            return hits;
        }
    }
    if !arg.is_empty() {
        return Vec::new();
    }
    completions(cmd, allowed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(input: &str) -> Vec<String> {
        query_palette(input, &PaletteContext::default())
            .into_iter()
            .map(|c| c.label)
            .collect()
    }

    #[test]
    fn math_precedence_unary_percent_and_functions() {
        for (expr, expected) in [
            ("（1200 + 194）× 2 ÷ 2", "1394"),
            ("2^3^2", "512"),
            ("-2^2", "-4"),
            ("(-2)^2", "4"),
            ("2^-2", "0.25"),
            ("-(-.5)+.1", "0.6"),
            ("5%2", "1"),
            ("15%", "0.15"),
            ("200*15%+5", "35"),
            ("max(min(5, 8),2,3) + sqrt(81)", "14"),
            ("abs(-2)+ceil(.1)+floor(4.9)+round(1.6)", "9"),
            ("sin(pi/2) + cos(0) + ln(e) + log10(100)", "5"),
            ("0.1+0.2", "0.3"),
            ("1e-7", "0.0000001"),
        ] {
            assert_eq!(
                eval_math_expression(expr).expect(expr).plain,
                expected,
                "{expr}"
            );
        }
        assert_eq!(
            labels("=1200+194"),
            ["1394", "1,394.00", "壹仟叁佰玖拾肆元整", "1200+194 = 1394"]
        );
        assert!(query_palette("=2+2", &PaletteContext::default())
            .iter()
            .all(|c| matches!(c.effect, CandidateEffect::EvalResult { .. })
                && c.effect.is_committable_text()));
    }

    #[test]
    fn money_rounding_zeroes_groups_jiao_fen_and_negatives() {
        for (expr, grouped, upper) in [
            ("0", "0.00", "零元整"),
            ("-0", "0.00", "零元整"),
            ("0.05", "0.05", "零元伍分"),
            ("1280.50", "1,280.50", "壹仟贰佰捌拾元伍角整"),
            ("-102.03", "-102.03", "负壹佰零贰元零叁分"),
            ("10001.23", "10,001.23", "壹万零壹元贰角叁分"),
            ("100000001", "100,000,001.00", "壹亿零壹元整"),
            ("100100000", "100,100,000.00", "壹亿零壹拾万元整"),
            ("999.995", "1,000.00", "壹仟元整"),
            ("1.005", "1.01", "壹元零壹分"),
        ] {
            let result = eval_math_expression(expr).expect(expr);
            assert_eq!(result.grouped, grouped, "{expr}");
            assert_eq!(result.cny_upper, upper, "{expr}");
        }
    }

    #[test]
    fn typical_math_candidate_latency() {
        let ctx = PaletteContext::default();
        let expr = "=（1200+80.5）×1.15";
        assert_eq!(query_palette(expr, &ctx).len(), 4);
        let start = std::time::Instant::now();
        for _ in 0..1000 {
            std::hint::black_box(query_palette(expr, &ctx));
        }
        let mean = start.elapsed() / 1000;
        eprintln!("math query mean={mean:?}");
        #[cfg(not(debug_assertions))]
        assert!(mean < std::time::Duration::from_millis(1), "{mean:?}");
    }

    #[test]
    fn math_rejects_unsafe_input_and_excessive_recursion() {
        for expr in [
            "", "1/0", "1%0", "0^-1", "sqrt(-1)", "ln(0)", "1e999", "1e308*10", "10^1000", "nan",
            "inf", "1..2", "2 3", "min()", "max(1,)", "abs(2,3)", "(1+2", "1+2)", "exit(0)",
            "1; ls", "🧪", "2+中文", "3+", "1e-",
        ] {
            assert!(eval_math_expression(expr).is_none(), "{expr}");
        }
        for expr in [
            "9".repeat(1025),
            format!("{}0{}", "(".repeat(80), ")".repeat(80)),
            format!("{}1", "-".repeat(80)),
            format!("{}2", "2^".repeat(80)),
        ] {
            assert!(eval_math_expression(&expr).is_none());
        }
    }

    #[test]
    fn bases_units_timestamps_and_uuid() {
        assert_eq!(labels("/hex 255"), ["0xff", "0xFF"]);
        assert_eq!(labels("/bin 42"), ["0b101010"]);
        assert_eq!(labels("/dec 0xff"), ["255"]);
        assert_eq!(labels("/dec -0B11111"), ["-31"]);
        for (input, expected) in [
            ("/u 100c to f", "212°F"),
            ("/u 32°F c", "0°C"),
            ("/u 0 c k", "273.15 K"),
            ("/u 1mi ft", "5280 ft"),
            ("/u 100 cm to m", "1 m"),
            ("/u 1in cm", "2.54 cm"),
            ("/u 1km m", "1000 m"),
            ("/u 1lb oz", "16 oz"),
            ("/u 12kg g", "12000 g"),
            ("/u 1024mb gb", "1 GB"),
            ("/u 1tb kb", "1073741824 KB"),
        ] {
            assert_eq!(labels(input), [expected], "{input}");
        }
        assert!(labels("/u 12kg lb")[0].starts_with("26.455"));
        for input in [
            "/u 1 kg m",
            "/u invalid",
            "/dec 0xgg",
            "/ts abc",
            "/ts -9223372036854775808",
        ] {
            assert!(labels(input).is_empty(), "{input}");
        }
        assert_eq!(labels("/ts").len(), 4);
        let ts = labels("/ts 1700000000");
        assert_eq!(
            &ts[..3],
            ["1700000000", "1700000000000", "2023-11-14T22:13:20Z"]
        );
        assert_eq!(ts, labels("/ts 1700000000000"));
        assert!(ts[3].contains('年'));
        let uuid = &labels("/uuid")[0];
        assert_eq!(extract_entities(uuid)[0].kind, EntityKind::Uuid);
        assert_eq!(&uuid[14..15], "4");
        assert_ne!(uuid, &labels("/uuid")[0]);
    }

    #[test]
    fn names_spacing_and_source_precedence() {
        for (cmd, expected) in [
            ("camel", "httpServerId"),
            ("pascal", "HttpServerId"),
            ("snake", "http_server_id"),
            ("kebab", "http-server-id"),
        ] {
            assert_eq!(
                eval_conversion_and_transform(cmd, "HTTPServer_ID", Some("unused"), None)[0].label,
                expected
            );
        }
        assert_eq!(
            eval_conversion_and_transform("/upper", "", Some("first"), Some("second"))[0].label,
            "FIRST"
        );
        assert_eq!(
            eval_conversion_and_transform("/lower", "", Some(""), Some("SECOND"))[0].label,
            "second"
        );
        assert_eq!(
            labels("/pangu 使用Rust写3行 `版本v1` https://example.com/中文Foo"),
            ["使用 Rust 写 3 行 `版本v1` https://example.com/中文Foo"]
        );
        assert_eq!(
            labels("/join 你\n好\n  hello\n\n world"),
            ["你好 hello world"]
        );
        assert_eq!(labels("/trim   一 \n\n\n 二 \n  "), ["一\n\n 二"]);
    }

    #[test]
    fn encodings_and_json_reject_invalid_data() {
        let text = "中文🙂 /+?=A&";
        let encoded = &labels(&format!("/b64 {text}"))[0];
        assert_eq!(labels(&format!("/unb64 {encoded}")), [text]);
        let encoded = &labels(&format!("/urlenc {text}"))[0];
        assert!(encoded.ends_with("%20%2F%2B%3F%3DA%26"));
        assert_eq!(labels(&format!("/urldec {encoded}")), [text]);
        let json = labels("/json {\"key\": [1, \"中\"]}");
        assert!(json[0].contains('\n'));
        assert_eq!(json[1], r#"{"key":[1,"中"]}"#);
        let raw = r#"{"z":12345678901234567890123456789,"a":"a \" } b","a":[{},[]]}"#;
        let json = labels(&format!("/json {raw}"));
        assert_eq!(json[1], raw);
        assert_eq!(labels(&format!("/json {}", json[0])), json);
        for input in [
            "/json {oops}",
            "/urldec %",
            "/urldec %ff",
            "/urldec %中",
            "/unb64 @@@@",
            "/unb64 /w==",
        ] {
            assert!(labels(input).is_empty(), "{input}");
        }
    }

    #[test]
    fn markdown_cursor_uses_unicode_scalars() {
        let url = "https://example.com/路径😀";
        let link = eval_conversion_and_transform("md", "", Some("标题"), Some(url));
        assert_eq!(link[0].label, format!("[标题]({url})"));
        let link = eval_conversion_and_transform("md", "", Some(url), None);
        let CandidateEffect::CommitText { text, cursor_delta, .. } = &link[0].effect else {
            panic!("missing link")
        };
        assert_eq!(text, &format!("[]({url})"));
        assert_eq!(text.chars().count() as i32 + cursor_delta, 1);
        assert!(
            eval_conversion_and_transform("md", "", Some("title"), Some("not a URL")).is_empty()
        );
    }

    fn context() -> PaletteContext {
        PaletteContext {
            field_kind: FieldKind::Phone,
            selection: Some("selected confidential".into()),
            clipboard_text: Some("验证码 235680，电话 138-0013-8000".into()),
            clipboard_items: vec![("id".into(), "Record Alpha".into(), Some("Text Beta".into()))],
            memory_items: vec![("Vitral".into(), "Project".into(), "输入法".into())],
            templates: vec![SnippetTemplate {
                id: "my-id".into(),
                name: "回电".into(),
                trigger: "/call".into(),
                tags: vec!["工作".into()],
                body: "${phone}$|$再见".into(),
                scope_app: None,
            }],
            is_sensitive: false,
        }
    }

    #[test]
    fn context_search_template_expansion_and_preedit_completions() {
        let ctx = context();
        for (input, label) in [
            ("/clip alpha", "Record Alpha"),
            ("/ocr beTa", "Text Beta"),
            ("/mem 输入", "Vitral"),
            ("/ent", "13800138000"),
        ] {
            let hits = query_palette(input, &ctx);
            assert_eq!(hits[0].label, label, "{input}");
            assert!(hits[0].effect.is_committable_text());
            assert_eq!(hits, query_palette(input, &ctx));
        }
        assert!(query_palette("/ocr Alpha", &ctx).is_empty());
        assert!(query_palette("/clip Beta", &ctx).is_empty());
        for input in ["/tpl 工作", "/tpl 回电", "/call", "/cal", "/cll"] {
            let hits = query_palette(input, &ctx);
            assert!(hits.iter().any(|c|matches!(&c.effect,CandidateEffect::InsertTemplate{template_id,rendered,cursor_delta:-2,from_clipboard:true} if template_id=="my-id" && rendered=="13800138000再见")), "{input}");
        }
        assert!(query_palette("/clp", &ctx)
            .iter()
            .any(|c| c.label == "/clip" && !c.effect.is_committable_text()));
        assert!(query_palette("normal text", &ctx).is_empty());
    }

    #[test]
    fn non_text_effects_cannot_be_committed_with_punctuation() {
        let ctx = context();
        for action in ShortcutAction::ALL {
            assert!(!CandidateEffect::RunShortcut { action }.is_committable_text());
        }
        assert!(!CandidateEffect::PatchSpan {
            span_id: 7,
            replacement: "替换".into()
        }
        .is_committable_text());
        for cmd in ["/ai 写得更正式", "/fix", "/phone", "/hole 姓名", "/clp"] {
            let hits = query_palette(cmd, &ctx);
            assert!(!hits.is_empty() && hits.iter().all(|c| !c.effect.is_committable_text()));
            let encoded = serde_json::to_string(&hits).expect("effects to JSON");
            assert_eq!(
                serde_json::from_str::<Vec<PaletteCandidate>>(&encoded).expect("effects from JSON"),
                hits
            );
        }
        assert!(
            matches!(&query_palette("/ai 原样保留 A & B",&ctx)[0].effect,CandidateEffect::AiTransform{instruction:Some(s),..} if s=="原样保留 A & B")
        );
    }

    #[test]
    fn sensitive_context_and_password_only_allow_stateless_inputs() {
        for mut ctx in [
            PaletteContext {
                is_sensitive: true,
                ..context()
            },
            PaletteContext {
                field_kind: FieldKind::Password,
                ..context()
            },
        ] {
            for cmd in [
                "/clip",
                "/ocr Beta",
                "/mem",
                "/tpl",
                "/ent",
                "/fix",
                "/phone",
                "/hole",
                "/ai instruction",
                "/call",
                "/upper",
                "/md",
                "/json",
                "/b64",
                "/clp",
            ] {
                assert!(query_palette(cmd, &ctx).is_empty(), "{cmd}");
            }
            let suggestions = query_palette("/", &ctx);
            assert_eq!(suggestions.len(), OFFLINE_COMMANDS.len());
            assert!(suggestions
                .iter()
                .all(|c| matches!(c.effect, CandidateEffect::CompleteCommand { .. })));
            assert_eq!(query_palette("=2*3", &ctx)[0].label, "6");
            assert_eq!(query_palette("/upper explicit", &ctx)[0].label, "EXPLICIT");
            assert_eq!(query_palette("/hex 255", &ctx)[0].label, "0xff");
            ctx.clipboard_text = Some("https://secret.invalid".into());
            assert!(query_palette("/md label", &ctx).is_empty());
        }
    }
}

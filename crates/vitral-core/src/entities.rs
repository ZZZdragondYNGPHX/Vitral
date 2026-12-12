//! Structured clipboard entities and parameterized snippets. All spans are half-open UTF-8 byte ranges.

use crate::ret::is_cjk;
use chrono::{Datelike, Local, NaiveDate};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::net::IpAddr;

#[derive(Debug, Default, Copy, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldKind {
    #[default]
    General,
    Phone,
    Email,
    Url,
    Number,
    Password,
    Search,
    Code,
    Address,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntityKind {
    OtpCode,
    Phone,
    Email,
    Url,
    Money,
    Date,
    Time,
    TrackingNo,
    Address,
    PersonName,
    PostalCode,
    IpAddr,
    Uuid,
    Identifier,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Sensitivity {
    Normal,
    Personal,
    Secret,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExtractedEntity {
    pub kind: EntityKind,
    pub label: String,
    pub original: String,
    pub normalized: String,
    pub utf8_span: (usize, usize),
    pub confidence: f32,
    pub sensitivity: Sensitivity,
}

impl EntityKind {
    fn metadata(self) -> (&'static str, f32, Sensitivity) {
        use Sensitivity::*;
        match self {
            Self::OtpCode => ("验证码", 0.99, Secret),
            Self::Phone => ("电话", 0.97, Personal),
            Self::Email => ("邮箱", 0.98, Personal),
            Self::Url => ("链接", 0.98, Normal),
            Self::Money => ("金额", 0.96, Normal),
            Self::Date => ("日期", 0.94, Normal),
            Self::Time => ("时间", 0.94, Normal),
            Self::TrackingNo => ("快递单号", 0.97, Personal),
            Self::Address => ("地址", 0.93, Personal),
            Self::PersonName => ("姓名", 0.92, Personal),
            Self::PostalCode => ("邮编", 0.72, Personal),
            Self::IpAddr => ("IP 地址", 0.96, Personal),
            Self::Uuid => ("UUID", 0.98, Normal),
            Self::Identifier => ("标识符", 0.80, Normal),
        }
    }

    fn normalize(self, raw: &str) -> String {
        match self {
            Self::Phone => raw
                .chars()
                .filter(|c| c.is_ascii_digit() || *c == '+')
                .collect(),
            Self::Money => raw.replace(',', ""),
            Self::TrackingNo => raw.to_ascii_uppercase(),
            Self::Uuid => raw.to_ascii_lowercase(),
            Self::IpAddr => raw
                .parse::<IpAddr>()
                .map_or_else(|_| raw.into(), |ip| ip.to_string()),
            _ => raw.to_owned(),
        }
    }
}

fn prefix(s: &str, keep: impl Fn(char) -> bool) -> &str {
    &s[..s.len() - s.trim_start_matches(keep).len()]
}

fn digits(s: &str) -> &str {
    prefix(s, |c| c.is_ascii_digit())
}

fn starts_ascii(s: &str, pat: &str) -> bool {
    s.get(..pat.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(pat))
}

pub(crate) fn url_prefix(s: &str) -> Option<&str> {
    let www = starts_ascii(s, "www.");
    if !www
        && !["https://", "http://", "ftp://"]
            .iter()
            .any(|p| starts_ascii(s, p))
    {
        return None;
    }
    let mut url = prefix(s, |c| {
        !c.is_whitespace() && !"，。！？、；：‘’“”【】《》（）<>\"'`".contains(c)
    })
    .trim_end_matches(['.', ',', ';', '!', '?', ':']);
    for (left, right) in [('(', ')'), ('[', ']'), ('{', '}')] {
        if url.ends_with(right) && url.matches(right).count() > url.matches(left).count() {
            url = &url[..url.len() - 1];
        }
    }
    let parsed = if www {
        reqwest::Url::parse(&format!("https://{url}"))
    } else {
        reqwest::Url::parse(url)
    };
    parsed
        .ok()?
        .host_str()
        .filter(|host| !host.is_empty() && *host != "www")?;
    Some(url)
}

fn email_len(s: &str) -> Option<usize> {
    // Keep the lookahead bounded even for long dot-separated paths.
    let at = s.bytes().take(65).position(|b| b == b'@')?;
    let local = &s[..at];
    if local.is_empty()
        || !local
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".+_%'-".contains(&b))
        || local.starts_with('.')
        || local.ends_with('.')
        || local.contains("..")
    {
        return None;
    }
    let domain = prefix(s[local.len()..].strip_prefix('@')?, |c| {
        c.is_ascii_alphanumeric() || ".-".contains(c)
    })
    .trim_end_matches('.');
    let (_, suffix) = domain.rsplit_once('.')?;
    (domain.len() <= 253
        && suffix.len() >= 2
        && suffix.bytes().all(|c| c.is_ascii_alphabetic())
        && domain.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
        }))
    .then_some(local.len() + 1 + domain.len())
}

fn uuid_prefix(s: &str) -> bool {
    s.as_bytes().get(..36).is_some_and(|part| {
        part.iter().enumerate().all(|(i, c)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                *c == b'-'
            } else {
                c.is_ascii_hexdigit()
            }
        })
    }) && !s.as_bytes().get(36).is_some_and(u8::is_ascii_alphanumeric)
}

fn ip_len(s: &str) -> Option<usize> {
    let len = s
        .bytes()
        .take(46)
        .take_while(|b| b.is_ascii_hexdigit() || matches!(*b, b':' | b'.'))
        .count();
    let token = s[..len].trim_end_matches('.');
    if token.len() > 45
        || (!token.contains('.') && !token.contains(':'))
        || s[len..].starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
    {
        return None;
    }
    let host = match token.split_once(':') {
        Some((host, _)) if host.contains('.') => host,
        _ => token,
    };
    host.parse::<IpAddr>().ok().map(|_| host.len())
}

fn otp_context(before: &str, after: &str, code: &str) -> bool {
    if !(4..=8).contains(&code.len()) || after.starts_with(['年', '月', '日', '号', '元', '_'])
    {
        return false;
    }
    let gap = |c: char| " \t:：=【】[]()（）\"'为是".contains(c);
    let left = before.trim_end_matches(gap);
    let left = left
        .strip_suffix(" is")
        .or_else(|| left.strip_suffix(" IS"))
        .unwrap_or(left)
        .trim_end();
    let right = after.trim_start_matches(gap);
    let right = ["is your ", "is the ", "is ", "您的", "你的"]
        .into_iter()
        .find(|p| starts_ascii(right, p))
        .map_or(right, |p| &right[p.len()..])
        .trim_start_matches(gap);
    const MARKERS: [&str; 7] = [
        "验证码",
        "校验码",
        "动态码",
        "动态密码",
        "OTP",
        "verification code",
        "code",
    ];
    let other_code = |word: &str| {
        [
            "postal", "zip", "area", "source", "promo", "country", "tracking",
        ]
        .iter()
        .any(|v| word.eq_ignore_ascii_case(v))
    };
    if other_code(code)
        || ["code", "your", "this", "sent", "will", "valid", "expires"]
            .iter()
            .any(|v| code.eq_ignore_ascii_case(v))
    {
        return false;
    }
    let before_marker = (code.bytes().any(|c| c.is_ascii_digit())
        || code.bytes().all(|c| c.is_ascii_uppercase()))
        && !(code.len() == 4
            && code
                .parse::<u16>()
                .is_ok_and(|year| (1900..=2099).contains(&year)));
    MARKERS.iter().any(|marker| {
        let start = left.len().saturating_sub(marker.len());
        let preceding = left
            .get(start..)
            .is_some_and(|p| p.eq_ignore_ascii_case(marker))
            && (!marker.is_ascii() || !left[..start].ends_with(|c: char| c.is_ascii_alphabetic()));
        if preceding && *marker == "code" {
            let qualifier = left[..start]
                .split_whitespace()
                .next_back()
                .unwrap_or_default();
            if other_code(qualifier) {
                return false;
            }
        }
        let following = before_marker
            && starts_ascii(right, marker)
            && (!marker.is_ascii()
                || !right[marker.len()..].starts_with(|c: char| c.is_ascii_alphabetic()));
        preceding || following
    })
}

// Only accept complete digit groups. A following postal code must not extend a phone number.
fn phone_len(s: &str) -> Option<usize> {
    let international = s.starts_with('+') || s.starts_with("00");
    let tail = s.strip_prefix('+').unwrap_or(s).trim_start_matches(' ');
    let mut tail = tail.strip_prefix(['(', '（']).unwrap_or(tail);
    let first = digits(tail);
    if first.is_empty() || first.len() > 15 {
        return None;
    }
    let mut count = 0;
    let mut matched = None;
    for group in 1..=6 {
        let part = digits(tail);
        if part.is_empty() {
            break;
        }
        count += part.len();
        if count > 15 {
            break;
        }
        tail = &tail[part.len()..];
        let mobile = count == 11
            && first.starts_with('1')
            && matches!(first.as_bytes().get(1), Some(b'3'..=b'9'));
        let landline = (10..=12).contains(&count)
            && first.starts_with('0')
            && (group == 1 || (3..=4).contains(&first.len()));
        let nanp = count == 10 && group == 3 && first.len() == 3 && part.len() == 4;
        let international_number =
            (s.starts_with('+') && count >= 8) || (s.starts_with("00") && count >= 10);
        if international_number || mobile || landline || nanp {
            matched = Some(s.len() - tail.len());
            if !international || matches!(count, 11..=13) && !tail.starts_with('-') {
                break;
            }
        }
        tail = tail.trim_start_matches([' ', '\u{a0}', '-', '(', ')', '（', '）']);
    }
    matched
}

fn money_len(s: &str) -> Option<usize> {
    let currency = s.starts_with(['¥', '￥', '$', '€', '£']);
    let number = if currency {
        s.chars().next()?.len_utf8()
    } else {
        0
    };
    let mut tail = s[number..].trim_start_matches(' ');
    let whole = digits(tail);
    if whole.is_empty() {
        return None;
    }
    tail = &tail[whole.len()..];
    while let Some(rest) = tail.strip_prefix(',') {
        if s.len() - tail.len() > 52 || digits(rest).len() != 3 {
            break;
        }
        tail = &rest[3..];
    }
    if let Some(rest) = tail.strip_prefix('.') {
        let fraction = digits(rest);
        if !fraction.is_empty() {
            tail = &rest[fraction.len()..];
        }
    }
    let unit = ["万元", "亿元", "元", "块钱", "美元", "欧元"]
        .iter()
        .find(|unit| tail.starts_with(**unit));
    if !currency && unit.is_none() {
        return None;
    }
    Some(s.len() - tail.len() + unit.map_or(0, |unit| unit.len()))
}

fn date_len(s: &str) -> Option<usize> {
    for week in ["下周", "上周", "这周", "本周", "星期", "周"] {
        if let Some(rest) = s.strip_prefix(week) {
            let day = rest.chars().next()?;
            return "一二三四五六日天"
                .contains(day)
                .then_some(week.len() + day.len_utf8());
        }
    }
    let first = digits(s);
    let (year, separator, rest) = match first.len() {
        4 => {
            let sep = s[4..].chars().next()?;
            if !matches!(sep, '-' | '/' | '年') {
                return None;
            }
            (
                first.parse().ok()?,
                if sep == '年' { '月' } else { sep },
                &s[4 + sep.len_utf8()..],
            )
        }
        1..=2 => (2000, '月', s),
        _ => return None,
    };
    let month = digits(rest);
    let rest = rest[month.len()..].strip_prefix(separator)?;
    let day = digits(rest);
    if month.len() > 2 || day.len() > 2 {
        return None;
    }
    NaiveDate::from_ymd_opt(year, month.parse().ok()?, day.parse().ok()?)?;
    let mut tail = &rest[day.len()..];
    if separator == '月' {
        tail = tail.strip_prefix(['日', '号'])?;
    }
    Some(s.len() - tail.len())
}

fn time_len(s: &str) -> Option<usize> {
    let rest = ["凌晨", "上午", "中午", "下午", "傍晚", "晚上"]
        .iter()
        .find_map(|p| s.strip_prefix(p))
        .unwrap_or(s);
    let hour = digits(rest);
    if hour.len() > 2 || hour.parse::<u8>().ok()? > 23 {
        return None;
    }
    let mut rest = &rest[hour.len()..];
    if let Some(min) = rest.strip_prefix([':', '：']) {
        rest = min;
        for field in 0..2 {
            let digits = digits(rest);
            if digits.len() != 2 || digits.parse::<u8>().ok()? > 59 {
                return None;
            }
            rest = &rest[2..];
            if field == 1 || !rest.starts_with([':', '：']) {
                break;
            }
            rest = rest.strip_prefix([':', '：'])?;
        }
    } else {
        rest = rest.strip_prefix(['点', '时'])?;
        if let Some(tail) = rest.strip_prefix('半') {
            rest = tail;
        } else {
            let min = digits(rest);
            if !min.is_empty() {
                if min.len() > 2 || min.parse::<u8>().ok()? > 59 {
                    return None;
                }
                rest = rest[min.len()..]
                    .strip_prefix('分')
                    .unwrap_or(&rest[min.len()..]);
            }
        }
    }
    Some(s.len() - rest.len())
}

const NAME_MARKERS: [&str; 4] = ["收件人", "收货人", "联系人", "姓名"];
const ADDRESS_MARKERS: [&str; 7] = [
    "收件地址",
    "收货地址",
    "详细地址",
    "地址",
    "寄往",
    "寄到",
    "送至",
];

fn field_value<'a>(s: &'a str, labels: &[&str]) -> Option<&'a str> {
    labels
        .iter()
        .find_map(|label| s.strip_prefix(label))
        .map(|rest| rest.trim_start_matches([' ', '\t', ':', '：', '=', '为']))
}

fn next_field(s: &str) -> bool {
    [
        "电话",
        "手机",
        "联系",
        "邮编",
        "邮政编码",
        "地址",
        "住址",
        "收件",
        "收货",
        "姓名",
        "快递",
        "单号",
        "运单",
        "备注",
        "邮箱",
        "验证码",
        "寄到",
        "寄往",
        "送至",
    ]
    .iter()
    .any(|label| s.starts_with(label))
}

fn name_len(s: &str) -> Option<usize> {
    if s.starts_with(|c: char| c.is_ascii_alphabetic()) {
        if email_len(s).is_some() || url_prefix(s).is_some() || tracking_len(s).is_some() {
            return None;
        }
        let name = prefix(s, |c| {
            c.is_ascii_alphabetic() || matches!(c, ' ' | '-' | '\'')
        })
        .trim_end();
        return ((2..=64).contains(&name.len()) && name.split_whitespace().count() <= 4)
            .then_some(name.len());
    }
    let mut end = 0;
    let mut size = 0;
    for (i, c) in s.char_indices().take(9) {
        if (!is_cjk(c) && c != '·') || (i > 0 && next_field(&s[i..])) {
            break;
        }
        size += 1;
        end = i + c.len_utf8();
    }
    (2..=8).contains(&size).then_some(end)
}

fn address_len(s: &str, labeled: bool) -> Option<usize> {
    let mut end = 0;
    let mut area = false;
    let mut street = false;
    let mut building = false;
    let mut has_number = false;
    let mut last = ' ';
    for (i, c) in s.char_indices().take(128) {
        let rest = &s[i..];
        if i > 0 && next_field(rest) {
            break;
        }
        if c == ' ' || c == '\u{3000}' {
            if building && matches!(last, '室' | '层') {
                break;
            }
            continue;
        }
        if c.is_ascii_digit() {
            if !last.is_ascii_digit() && (digits(rest).len() >= 6 || phone_len(rest).is_some()) {
                break;
            }
            has_number = true;
        } else if c.is_ascii_alphabetic() {
            if starts_ascii(rest, "http")
                || (i > end && (email_len(rest).is_some() || tracking_len(rest).is_some()))
                || (i > end && prefix(rest, |ch| ch.is_ascii_alphabetic()).len() > 2)
            {
                break;
            }
        } else if !is_cjk(c) && !matches!(c, '-' | '#' | '－') {
            break;
        }
        if i > 0 {
            area |= matches!(c, '省' | '市' | '区' | '县' | '旗' | '州');
            street |=
                matches!(c, '路' | '街' | '巷' | '镇' | '乡' | '村') || rest.starts_with("大道");
            building |= matches!(c, '号' | '室' | '幢' | '栋' | '楼' | '层')
                && (has_number || street || area);
        }
        last = c;
        end = i + c.len_utf8();
    }
    let structured = (area && (street || building)) || (street && building);
    (end >= 9 && (structured || (labeled && (area || street || building)))).then_some(end)
}

fn tracking_len(s: &str) -> Option<usize> {
    let prefix = [
        "SF", "JD", "YT", "ZT", "ST", "YD", "ZTO", "STO", "YTO", "EMS",
    ]
    .into_iter()
    .find(|p| starts_ascii(s, p) && s.as_bytes().get(p.len()).is_some_and(u8::is_ascii_digit))?;
    let count = digits(&s[prefix.len()..]).len();
    let end = prefix.len() + count;
    ((8..=22).contains(&count)
        && !s[end..].starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_'))
    .then_some(end)
}

// Higher-specificity tokens consume their complete span before any inner word or number is considered.
fn entity_at(before: &str, s: &str, first: char) -> Option<(EntityKind, usize, usize)> {
    use EntityKind::*;
    if is_cjk(first) {
        if let Some(value) = field_value(s, &NAME_MARKERS) {
            if let Some(len) = name_len(value) {
                return Some((PersonName, s.len() - value.len(), len));
            }
        }
        if let Some(len) = date_len(s) {
            return Some((Date, 0, len));
        }
        if let Some(len) = time_len(s) {
            return Some((Time, 0, len));
        }
        let value = field_value(s, &ADDRESS_MARKERS);
        if value.is_some() || !before.ends_with(is_cjk) {
            let address = value.unwrap_or(s);
            if let Some(len) = address_len(address, value.is_some()) {
                return Some((Address, s.len() - address.len(), len));
            }
        }
        return None;
    }

    if first.is_ascii_alphanumeric() || first == '_' {
        if let Some(url) = url_prefix(s) {
            return Some((Url, 0, url.len()));
        }
        if let Some(len) = email_len(s) {
            return Some((Email, 0, len));
        }
        if uuid_prefix(s) {
            return Some((Uuid, 0, 36));
        }
    }
    if first.is_ascii_hexdigit()
        || (s.starts_with("::")
            && !before.ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_'))
    {
        if let Some(len) = ip_len(s) {
            return Some((IpAddr, 0, len));
        }
    }
    if first.is_ascii_digit() {
        if let Some(len) = date_len(s) {
            return Some((Date, 0, len));
        }
        if let Some(len) = time_len(s) {
            return Some((Time, 0, len));
        }
    }
    if first.is_ascii_digit() || "¥￥$€£".contains(first) {
        if let Some(len) = money_len(s) {
            return Some((Money, 0, len));
        }
    }
    if first.is_ascii_digit() || matches!(first, '+' | '(' | '（') {
        if let Some(len) = phone_len(s) {
            return Some((Phone, 0, len));
        }
    }

    let word = prefix(s, |c| c.is_ascii_alphanumeric() || c == '_');
    if word.is_empty() {
        return None;
    }
    if let Some(len) = tracking_len(s) {
        return Some((TrackingNo, 0, len));
    }
    if !word.contains('_') && otp_context(before, &s[word.len()..], word) {
        return Some((OtpCode, 0, word.len()));
    }
    if word.len() == 6 && word.bytes().all(|c| c.is_ascii_digit()) {
        return Some((PostalCode, 0, 6));
    }
    if !first.is_ascii_digit()
        && ((word.contains('_') && word.bytes().any(|b| b.is_ascii_alphabetic()))
            || word
                .as_bytes()
                .windows(2)
                .any(|w| w[0].is_ascii_lowercase() && w[1].is_ascii_uppercase())
            || word.as_bytes().windows(3).any(|w| {
                w[0].is_ascii_uppercase() && w[1].is_ascii_uppercase() && w[2].is_ascii_lowercase()
            }))
    {
        return Some((Identifier, 0, word.len()));
    }
    None
}

pub fn extract_entities(text: &str) -> Vec<ExtractedEntity> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut pos = 0;
    while let Some(first) = text[pos..].chars().next() {
        let tail = &text[pos..];
        if let Some((kind, offset, len)) = entity_at(&text[..pos], tail, first) {
            let start = pos + offset;
            pos = start + len;
            let original = &text[start..pos];
            let normalized = kind.normalize(original);
            if seen.insert((kind, normalized.clone())) {
                let (label, confidence, sensitivity) = kind.metadata();
                out.push(ExtractedEntity {
                    kind,
                    label: label.into(),
                    original: original.into(),
                    normalized,
                    utf8_span: (start, pos),
                    confidence,
                    sensitivity,
                });
            }
        } else if first.is_ascii_alphanumeric() || first == '_' {
            pos += prefix(tail, |c| c.is_ascii_alphanumeric() || c == '_').len();
        } else {
            pos += first.len_utf8();
        }
    }
    out.sort_by(|a, b| b.confidence.total_cmp(&a.confidence));
    out
}

pub fn rank_entities_for_field(
    entities: &[ExtractedEntity],
    field: FieldKind,
) -> Vec<ExtractedEntity> {
    use EntityKind::*;
    if field == FieldKind::Password {
        return Vec::new();
    }
    let priority: &[EntityKind] = match field {
        FieldKind::Phone => &[Phone],
        FieldKind::Email => &[Email],
        FieldKind::Url => &[Url, IpAddr],
        FieldKind::Number => &[OtpCode, Phone, Money, PostalCode],
        FieldKind::Address => &[Address, PersonName, PostalCode, Phone],
        FieldKind::Code => &[Identifier, Uuid, IpAddr],
        _ => &[],
    };
    let rank = |kind| {
        priority
            .iter()
            .position(|&k| k == kind)
            .unwrap_or(priority.len())
    };
    let mut ranked = entities.to_vec();
    ranked.sort_by(|a, b| {
        rank(a.kind)
            .cmp(&rank(b.kind))
            .then_with(|| b.confidence.total_cmp(&a.confidence))
    });
    ranked
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnippetTemplate {
    pub id: String,
    pub trigger: String,
    pub name: String,
    pub body: String,
    #[serde(default)]
    pub scope_app: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenderedTemplate {
    pub text: String,
    pub cursor_utf8: usize,
    pub cursor_delta_chars: i32,
    pub unresolved_vars: Vec<String>,
    pub filled_vars: Vec<(String, String)>,
    #[serde(default)]
    pub used_clipboard: bool,
}

pub(crate) fn uuid_v4() -> Option<String> {
    let mut bytes = [0u8; 16];
    getrandom::getrandom(&mut bytes).ok()?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex = format!("{:032x}", u128::from_be_bytes(bytes));
    Some(format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
}

fn variable_kind(key: &str) -> Option<EntityKind> {
    use EntityKind::*;
    Some(match key {
        "phone" => Phone,
        "address" => Address,
        "recipient" | "name" => PersonName,
        "email" => Email,
        "url" => Url,
        "tracking" => TrackingNo,
        "otp" => OtpCode,
        "money" => Money,
        "date" => Date,
        _ => return None,
    })
}

pub(crate) fn cursor_back(suffix: &str) -> i32 {
    -i32::try_from(suffix.chars().count()).unwrap_or(i32::MAX)
}

/// Explicit values take precedence over clipboard entities, built-ins and inline defaults.
/// Only the template source is interpreted, never the contents of a substitution.
pub fn render_template(
    tpl: &SnippetTemplate,
    explicit_vars: &BTreeMap<String, String>,
    clipboard_text: Option<&str>,
    selection_text: Option<&str>,
    entities: &[ExtractedEntity],
) -> RenderedTemplate {
    let now = Local::now();
    let mut uuid = None;
    let mut inferred = None;
    let mut used_clipboard = false;
    let mut resolve = |key: &str| {
        if let Some(value) = explicit_vars.get(key) {
            return Some(value.clone());
        }
        if let Some(kind) = variable_kind(key) {
            let source = if entities.is_empty() {
                inferred
                    .get_or_insert_with(|| extract_entities(clipboard_text.unwrap_or_default()))
                    .as_slice()
            } else {
                entities
            };
            if let Some(entity) = source.iter().find(|e| e.kind == kind) {
                used_clipboard = true;
                return Some(entity.normalized.clone());
            }
        }
        match key {
            "date" => Some(now.format("%Y年%m月%d日").to_string()),
            "iso_date" => Some(now.format("%Y-%m-%d").to_string()),
            "time" => Some(now.format("%H:%M:%S").to_string()),
            "datetime" => Some(now.format("%Y-%m-%d %H:%M:%S").to_string()),
            "weekday" => Some(format!(
                "星期{}",
                ["一", "二", "三", "四", "五", "六", "日"]
                    [now.weekday().num_days_from_monday() as usize]
            )),
            "clipboard" => clipboard_text.filter(|s| !s.is_empty()).map(|s| {
                used_clipboard = true;
                s.to_owned()
            }),
            "selection" => selection_text.filter(|s| !s.is_empty()).map(str::to_owned),
            "uuid" => uuid.get_or_insert_with(uuid_v4).clone(),
            _ => None,
        }
    };
    let mut text = String::with_capacity(tpl.body.len());
    let mut cursor = None;
    let mut unresolved_vars = Vec::new();
    let mut filled_vars = Vec::new();
    let mut recorded = HashSet::new();
    let mut body = tpl.body.as_str();
    while let Some(i) = body.find('$') {
        text.push_str(&body[..i]);
        body = &body[i..];
        if let Some(rest) = body.strip_prefix("$|$") {
            cursor.get_or_insert(text.len());
            body = rest;
        } else if let Some(rest) = body.strip_prefix("${") {
            let Some((expr, rest)) = rest.split_once('}') else {
                break;
            };
            let (key, default) = expr
                .split_once(':')
                .map_or((expr, None), |(k, v)| (k, Some(v)));
            if let Some(value) = resolve(key).or_else(|| default.map(str::to_owned)) {
                text.push_str(&value);
                if recorded.insert((key, true)) {
                    filled_vars.push((key.to_owned(), value));
                }
            } else {
                text.push_str(&body[..body.len() - rest.len()]);
                if recorded.insert((key, false)) {
                    unresolved_vars.push(key.to_owned());
                }
            }
            body = rest;
        } else {
            text.push('$');
            body = &body[1..];
        }
    }
    text.push_str(body);
    let cursor_utf8 = cursor.unwrap_or(text.len());
    let cursor_delta_chars = cursor_back(&text[cursor_utf8..]);
    RenderedTemplate {
        text,
        cursor_utf8,
        cursor_delta_chars,
        unresolved_vars,
        filled_vars,
        used_clipboard,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use EntityKind::*;

    const PARCEL: &str = "📦收件人：张三 电话：138 0013-8000，收货地址：广东省深圳市南山区粤海街道科技路18号A栋301室，邮编：012345，单号：SF123456789012";

    fn assert_entity(source: &str, kind: EntityKind, expected: &str) {
        let all = extract_entities(source);
        assert!(
            all.iter().any(|e| e.kind == kind && e.original == expected),
            "{expected} in {all:?}"
        );
        for e in all {
            assert_eq!(
                source.get(e.utf8_span.0..e.utf8_span.1),
                Some(e.original.as_str())
            );
            assert!((0.0..=1.0).contains(&e.confidence));
        }
    }

    #[test]
    fn parcel_spans_are_complete_and_disjoint() {
        let mut found = extract_entities(PARCEL);
        assert_eq!(found.len(), 5, "{found:?}");
        found.sort_by_key(|e| e.utf8_span);
        assert!(found
            .windows(2)
            .all(|p| p[0].utf8_span.1 <= p[1].utf8_span.0));
        for (entity, (kind, normalized)) in found.iter().zip([
            (PersonName, "张三"),
            (Phone, "13800138000"),
            (Address, "广东省深圳市南山区粤海街道科技路18号A栋301室"),
            (PostalCode, "012345"),
            (TrackingNo, "SF123456789012"),
        ]) {
            assert_eq!(
                (entity.kind, entity.normalized.as_str()),
                (kind, normalized)
            );
            assert_eq!(entity.sensitivity, Sensitivity::Personal);
            assert_eq!(
                &PARCEL[entity.utf8_span.0..entity.utf8_span.1],
                entity.original
            );
        }
        assert_entity(
            "姓名：李明地址：北京市海淀区中关村大街27号电话：010-12345678",
            Address,
            "北京市海淀区中关村大街27号",
        );
        assert_entity(
            "浙江省 杭州市 西湖区 文三路 90号 2栋501室 310000",
            Address,
            "浙江省 杭州市 西湖区 文三路 90号 2栋501室",
        );
        for prefix in ["JD", "YT", "ZT", "ST", "YD"] {
            let tracking = format!("{prefix}12345678901");
            assert_entity(&tracking, TrackingNo, &tracking);
        }
        let mixed = "请寄到上海市浦东新区世纪大道88号 138 0013 8000 SF1234567890";
        assert_entity(mixed, Address, "上海市浦东新区世纪大道88号");
        assert_entity(mixed, Phone, "138 0013 8000");
        assert_entity(mixed, TrackingNo, "SF1234567890");
        assert_entity(
            "联系人：Alice Chen，电话 +1 (415) 555-2671",
            PersonName,
            "Alice Chen",
        );
    }

    #[test]
    fn typical_clipboard_extraction_latency() {
        let input = format!("{PARCEL}\n验证码：035716，费用 ¥1,280.50，日期 2026-12-11 下午3点半\nhttps://example.org/a_b me@example.org");
        let expected = extract_entities(&input);
        assert_eq!(expected.len(), 11, "{expected:?}");
        let start = std::time::Instant::now();
        for _ in 0..100 {
            std::hint::black_box(extract_entities(&input));
        }
        let mean = start.elapsed() / 100;
        eprintln!("extract_entities mean={mean:?}, bytes={}", input.len());
        #[cfg(not(debug_assertions))]
        assert!(mean < std::time::Duration::from_millis(1), "{mean:?}");
    }

    #[test]
    fn otp_is_contextual_and_never_part_of_a_phone_or_date() {
        for (text, otp) in [
            (
                "【Vitral】验证码为 007521，5分钟内有效，请勿转发。",
                "007521",
            ),
            ("校验码：A2C6", "A2C6"),
            ("动态码【ABCD】", "ABCD"),
            ("Your OTP is 00a3bC89.", "00a3bC89"),
            ("812345 is your verification code", "812345"),
            ("001230是您的验证码", "001230"),
            ("动态码：aBcD", "aBcD"),
            ("验证码：00123456", "00123456"),
            ("Your verification code is abcd", "abcd"),
            ("code: 6543", "6543"),
        ] {
            let list = extract_entities(text);
            assert_eq!(list.len(), 1, "{list:?}");
            assert_eq!(list[0].kind, OtpCode, "{text}");
            assert_eq!(list[0].normalized, otp);
            assert_eq!(list[0].sensitivity, Sensitivity::Secret);
        }
        for text in [
            "2026年12月11日",
            "验证码发送至13800138000",
            "code: 138 0013 8000",
            "验证码 123456789",
            "decode 6789",
            "2026-12-11 14:30",
            "验证码：2026年",
            "postal code: 012345",
            "area code 0123",
        ] {
            assert!(
                !extract_entities(text).iter().any(|e| e.kind == OtpCode),
                "{text}"
            );
        }
        assert_entity("postal code: 012345", PostalCode, "012345");
    }

    #[test]
    fn network_and_code_tokens_do_not_emit_embedded_identifiers() {
        let url = "https://example.org:8443/abc_def/13800138000?key=fooBar#top";
        let mail = "hello_World+post@example.com";
        let input = format!("邮箱{mail}，网址：{url}。");
        assert_entity(&input, Url, url);
        assert_entity(&input, Email, mail);
        assert_eq!(extract_entities(&input).len(), 2);
        for value in ["192.168.0.1", "2001:db8::1", "::1", "::ffff:192.0.2.10"] {
            assert_entity(value, IpAddr, value);
        }
        for value in ["snake_case", "myValue", "CamelCase", "HTTPClient"] {
            assert_entity(value, Identifier, value);
        }
        let uuid = uuid_v4().expect("random source");
        assert_eq!(&uuid[14..15], "4");
        assert!(matches!(uuid.as_bytes()[19], b'8' | b'9' | b'a' | b'b'));
        assert_entity(&uuid, Uuid, &uuid);
        for invalid in [
            "999.1.1.1",
            "test@bad",
            "test@a..com",
            "plain text",
            "std::bar",
            "std::io",
            "192.168.0.1xyz",
        ] {
            assert!(extract_entities(invalid).is_empty(), "{invalid}");
        }
    }

    #[test]
    fn phones_money_and_calendar_tokens() {
        for phone in [
            "13800138000",
            "010-12345678",
            "0755 1234 5678",
            "+86 138 0013 8000",
            "+1 (415) 555-2671",
            "+44 20 7946 0958",
            "(415) 555-2671",
        ] {
            assert_entity(phone, Phone, phone);
        }
        assert_eq!(extract_entities("138-0013-8000 13800138000").len(), 1);
        for value in ["¥1,280.50", "$99.9", "1394元", "2.5万元"] {
            assert_entity(value, Money, value);
        }
        for value in ["2026-12-11", "2026年12月11日", "12月11日", "下周四"] {
            assert_entity(value, Date, value);
        }
        for value in ["14:30", "下午3点半", "08:05:07"] {
            assert_entity(value, Time, value);
        }
        assert!(extract_entities("2025-02-29 24:61").is_empty());
    }

    #[test]
    fn field_affinity_and_password_isolation() {
        let list = extract_entities(&format!(
            "{PARCEL} 验证码：123456 a@b.co https://example.org fooBar"
        ));
        for (field, kind) in [
            (FieldKind::Phone, Phone),
            (FieldKind::Email, Email),
            (FieldKind::Url, Url),
            (FieldKind::Address, Address),
            (FieldKind::Code, Identifier),
            (FieldKind::Number, OtpCode),
        ] {
            assert_eq!(rank_entities_for_field(&list, field)[0].kind, kind);
        }
        assert!(rank_entities_for_field(&list, FieldKind::Password).is_empty());
    }

    #[test]
    fn template_substitutions_are_literal_and_cursor_counts_scalars() {
        let tpl = SnippetTemplate {body:"${name}（${recipient}）${phone} ${tracking} ${address} ${city:深圳} ${extra}${extra}$|$你好😀e\u{301}".into(),..Default::default()};
        let explicit = BTreeMap::from([("name".to_owned(), "${city}$|$".to_owned())]);
        let result = render_template(
            &tpl,
            &explicit,
            Some(PARCEL),
            None,
            &extract_entities(PARCEL),
        );
        let prefix = "${city}$|$（张三）13800138000 SF123456789012 广东省深圳市南山区粤海街道科技路18号A栋301室 深圳 ${extra}${extra}";
        assert_eq!(result.text, format!("{prefix}你好😀e\u{301}"));
        assert_eq!(result.cursor_utf8, prefix.len());
        assert_eq!(result.cursor_delta_chars, -5);
        assert_eq!(result.unresolved_vars, ["extra"]);
        assert_eq!(result.filled_vars.len(), 6);
    }

    #[test]
    fn dynamic_vars_share_one_snapshot_and_clipboard_date_wins() {
        let tpl = SnippetTemplate {
            body: "${email} ${url} ${otp} ${money} ${date} ${selection} ${uuid} ${uuid}".into(),
            ..Default::default()
        };
        let clip = "name@example.com https://example.com 验证码 0099 ¥222 2026-12-11";
        let result = render_template(&tpl, &BTreeMap::new(), Some(clip), Some("选区"), &[]);
        assert!(
            result
                .text
                .starts_with("name@example.com https://example.com 0099 ¥222 2026-12-11 选区 "),
            "{result:?}"
        );
        let mut parts = result.text.rsplit(' ');
        assert_eq!(parts.next(), parts.next());
        let tpl = SnippetTemplate {
            body: "${date} ${iso_date} ${time} ${datetime} ${weekday} ${clipboard} ${selection:空}"
                .into(),
            ..Default::default()
        };
        let result = render_template(&tpl, &BTreeMap::new(), Some("内容"), None, &[]);
        assert!(result.unresolved_vars.is_empty());
        assert!(result.text.contains("星期") && result.text.ends_with("内容 空"));
        assert_eq!(result.cursor_utf8, result.text.len());
        assert_eq!(result.cursor_delta_chars, 0);
    }
}

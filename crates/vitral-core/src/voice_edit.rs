//! Reversible voice editing commands.
pub use crate::ai::speech::*;
use serde::{Deserialize, Serialize};
use std::ops::Range;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceEditOp {
    UndoLast,
    DeleteLastChars(usize),
    ReplaceText { target: String, replacement: String },
    SetPunctuation(char),
    InsertNewline,
    KeepFirstParagraph,
    TransformTone(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposedEdit {
    pub op: VoiceEditOp,
    pub expected_source: String,
    pub result_text: String,
    pub description: String,
    pub inverse_text: String,
}

fn deletion_count(text: &str) -> Option<usize> {
    if text.bytes().all(|c| c.is_ascii_digit()) {
        return text.parse().ok().filter(|&n| n > 0);
    }
    if text == "两" {
        return Some(2);
    }
    [
        "一", "二", "三", "四", "五", "六", "七", "八", "九", "十", "十一", "十二", "十三", "十四",
        "十五", "十六", "十七", "十八", "十九", "二十",
    ]
    .iter()
    .position(|&n| n == text)
    .map(|i| i + 1)
}

fn draft_name(text: &str) -> Option<&str> {
    let end = text.trim_end_matches(pause);
    let labeled = [
        "名字叫",
        "名字是",
        "姓名是",
        "姓名",
        "名字",
        "联系人",
        "收件人",
        "发给",
        "交给",
        "转给",
        "通知",
        "联系",
        "叫",
    ]
    .into_iter()
    .filter_map(|label| end.rsplit_once(label).map(|(_, tail)| tail))
    .min_by_key(|tail| tail.len());
    let name = if let Some(tail) = labeled {
        tail.trim_start_matches([' ', ':', '：'])
            .split(pause)
            .next()?
    } else {
        // Without an explicit label, only accept a standalone short name.
        if end.chars().count() > 3 {
            return None;
        }
        end
    };
    short_name(name).then_some(name)
}

fn parse_op(command: &str, draft: &str) -> Option<VoiceEditOp> {
    use VoiceEditOp::*;
    let command = command.trim().trim_end_matches('。').trim_end();
    match command {
        "撤回刚才那句" => Some(UndoLast),
        "改成问句" => Some(SetPunctuation('？')),
        "改成感叹句" => Some(SetPunctuation('！')),
        "另起一行" => Some(InsertNewline),
        "只保留第一段" => Some(KeepFirstParagraph),
        "改得正式一点" => Some(TransformTone("正式".into())),
        "改得简短一点" => Some(TransformTone("简短".into())),
        _ => {
            if let Some(n) = command
                .strip_prefix("删除最后")
                .or_else(|| command.strip_prefix("删掉最后"))
            {
                return Some(DeleteLastChars(deletion_count(
                    n.strip_suffix("个字")?.trim(),
                )?));
            }
            let (target, replacement) = if let Some(rest) = command.strip_prefix('把') {
                rest.split_once("改成")
                    .or_else(|| rest.split_once("换成"))?
            } else {
                let replacement = command.strip_prefix("名字换成")?;
                (draft_name(draft)?, replacement)
            };
            let (target, replacement) = (target.trim(), replacement.trim());
            if target.is_empty()
                || replacement.is_empty()
                || target == replacement
                || [target, replacement].iter().any(|s| {
                    s.contains(['，', '。', '？', '?', '！', '!', ';', '；', '\n'])
                        || s.contains("换成")
                        || s.contains("改成")
                })
                || replacement.ends_with(['吗', '呢', '吧'])
                || replacement.ends_with("好不好")
            {
                return None;
            }
            Some(ReplaceText {
                target: target.into(),
                replacement: replacement.into(),
            })
        }
    }
}

fn last_sentence_start(draft: &str) -> usize {
    let body = draft.trim_end_matches(|c: char| c.is_whitespace() || "。.!！?？".contains(c));
    body.char_indices()
        .rev()
        .find_map(|(at, c)| {
            let after = at + c.len_utf8();
            ("。！？!?\n".contains(c)
                || (c == '.' && body[after..].starts_with(char::is_whitespace)))
            .then_some(after)
        })
        .unwrap_or(0)
}

fn intersects_lock(text: &str, range: &Range<usize>, locks: &[String]) -> bool {
    locks.iter().filter(|s| !s.is_empty()).any(|lock| {
        // Include overlapping occurrences (for example "aaa" within "aaaa").
        text[..range.end]
            .char_indices()
            .rev()
            .take_while(|(at, _)| at.saturating_add(lock.len()) > range.start)
            .any(|(at, _)| text[at..].starts_with(lock))
    })
}

/// Only whole commands produce a proposal. The host must compare
/// expected_source before applying it and guard the eventual AI response
/// for TransformTone, which deliberately has no speculative result.
pub fn parse_and_plan_voice_edit(
    command: &str,
    current_draft: &str,
    locked_spans: &[String],
) -> Option<ProposedEdit> {
    use VoiceEditOp::*;
    let draft = current_draft;
    let op = parse_op(command, draft)?;
    let end = draft.len();
    let (range, replacement, description) = match &op {
        UndoLast => (
            last_sentence_start(draft)..end,
            String::new(),
            "撤回末句".into(),
        ),
        DeleteLastChars(n) => {
            let (start, _) = draft.char_indices().rev().nth(n - 1)?;
            (start..end, String::new(), format!("删除最后{n}个字"))
        }
        ReplaceText {
            target,
            replacement,
        } => {
            let mut matches = draft.match_indices(target);
            let (at, _) = matches.next()?;
            if matches.next().is_some() {
                return None;
            }
            (
                at..at + target.len(),
                replacement.clone(),
                format!("把{target}改成{replacement}"),
            )
        }
        SetPunctuation(mark) => {
            let trimmed = draft.trim_end();
            let body = trimmed.trim_end_matches(['。', '！', '？', '.', '?', '!', ',', '，']);
            if body.is_empty() {
                return None;
            }
            (
                body.len()..trimmed.len(),
                mark.to_string(),
                format!("句末改为{mark}"),
            )
        }
        InsertNewline => (end..end, "\n".into(), "另起一行".into()),
        KeepFirstParagraph => {
            let first = draft.lines().next()?;
            if first.trim().is_empty() {
                return None;
            }
            (first.len()..end, String::new(), "只保留第一段".into())
        }
        TransformTone(tone) => {
            if draft.trim().is_empty() {
                return None;
            }
            (end..end, String::new(), format!("改得{tone}一点"))
        }
    };
    if intersects_lock(draft, &range, locked_spans) {
        return None;
    }
    let mut result_text = draft.to_owned();
    result_text.replace_range(range, &replacement);
    if result_text == draft && !matches!(op, TransformTone(_)) {
        return None;
    }
    Some(ProposedEdit {
        op,
        expected_source: draft.into(),
        result_text,
        description,
        inverse_text: draft.into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edit_commands_keep_a_reversible_snapshot() {
        for (command, source, expected) in [
            ("撤回刚才那句", "第一句。第二句！", "第一句。"),
            ("撤回刚才那句", "使用v1.2.3。", ""),
            ("删除最后2个字", "中文🙂字", "中文"),
            ("删掉最后三个字", "再说一遍吧", "再说"),
            (
                "删除最后二十个字",
                "一二三四五六七八九十一二三四五六七八九十",
                "",
            ),
            ("把周三改成周四", "周三开会", "周四开会"),
            ("把 API 换成 接口", "调用 API", "调用 接口"),
            ("名字换成林妍", "请发给小王。", "请发给林妍。"),
            ("名字换成林妍", "林言", "林妍"),
            ("改成问句", "可以。", "可以？"),
            ("改成感叹句", "可以？", "可以！"),
            ("另起一行", "开始", "开始\n"),
            ("只保留第一段", "起始\r\n\r\n次段", "起始"),
        ] {
            let Some(plan) = parse_and_plan_voice_edit(command, source, &[]) else {
                panic!("missing plan for {command}")
            };
            assert_eq!(plan.expected_source, source);
            assert_eq!(plan.inverse_text, source);
            assert_eq!(plan.result_text, expected, "{command}");
            assert!(!plan.description.is_empty());
        }
        for (command, style) in [("改得正式一点", "正式"), ("改得简短一点", "简短")]
        {
            let plan = parse_and_plan_voice_edit(command, "讨论", &[]);
            assert!(plan.is_some_and(
                |p| p.op == VoiceEditOp::TransformTone(style.into()) && p.result_text == "讨论"
            ));
        }
    }

    #[test]
    fn refuse_ambiguous_commands_and_any_destructive_overlap_with_locked_spans() {
        assert!(parse_and_plan_voice_edit("名字换成林妍", "明天开会", &[]).is_none());
        assert!(parse_and_plan_voice_edit("删除最后一个字", "aaaa", &["aaa".into()]).is_none());
        for command in [
            "把v1.2.3改成v2",
            "把1.2换成3",
            "把版本v1.2.3改成代码",
            "删除最后1个字",
            "撤回刚才那句",
            "只保留第一段",
        ] {
            assert!(
                parse_and_plan_voice_edit(command, "开头\n版本v1.2.3", &["v1.2.3".into()])
                    .is_none(),
                "{command}"
            );
        }
        for command in [
            "他说明天另起一行",
            "不要把周三改成周四",
            "把周三改成周四好吗",
            "把周三改成",
            "把改成周四",
            "删除最后0个字",
            "删除最后十个字",
            "把周五换成周四",
            "改成问句可以吗",
        ] {
            assert!(
                parse_and_plan_voice_edit(command, "周三开会", &[]).is_none(),
                "{command}"
            );
        }
        assert!(parse_and_plan_voice_edit("把周三改成周四", "周三和周三", &[]).is_none());
        assert!(
            parse_and_plan_voice_edit("把周三改成周四", "周三发v1.2.3", &["v1.2.3".into()])
                .is_some()
        );
    }
}

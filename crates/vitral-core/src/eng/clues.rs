//! Narrow an ordered candidate list with the same predicates used to count its chips.

use crate::hw::ids_exta::{canonical_radical, IdsIndex};
use crate::imp::xiaohe::{canonical_syllable_set, normalize_syllable};
use crate::ret::is_cjk;
use pinyin::ToPinyinMulti;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ClueKind {
    Radical(char),
    RadicalPinyin(String),
    Tone(u8),
    ComponentCode(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClueQuery {
    pub kind: ClueKind,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClueChip {
    pub kind: ClueKind,
    pub label: String,
    pub hint: String,
    pub match_count: usize,
    pub info_gain: f64,
}

// Common components for installations without the handwriting assets. A character
// can occur in more than one row, e.g. 明 has both 日 and 月.
const COMMON_PARTS: &[(char, &str)] = &[
    ('女', "好她妈姐妹奶姨姑娘姓婚姻妇婆媳妻妙妍嫣嬿姸妮娜娇姣姚娟媛娴娃嫂妆姿安要如妃妖妩威娶婉婷婴娱婶媒嫦姗始嫌婕姝媚嫡嫁"),
    ('木', "林森树本末李村样术条机板根校格桃桥杨柳杏松桐枫桂楼梁梅极果查相想休桌材椅杯柜标模架植权棋棉橙棵棒梳桶横析构枕杰闲某"),
    ('水', "江河湖海洋汉流清深浅汤注洗温湿波沙池游泳酒没法治消活沉泪满漠汽油洲浪淹沿演渔洪源混济渐漂液滴澡润测涨漫港沟汗涂泡淡潮涌"),
    ('火', "炎焱烟灯烧炒烤烦热煮照然烈点煎焦熟炮爆炖烂燃炉灿煤烛煌灰灾灵秋炳熊熙燕焰焉烫熬煞煽烘炭灶焊烁熄"),
    ('日', "明时晚早晨昨晓晴暖暗星春是最昌晶景显旧照阳晏暑映晕晌普易旺昏旭旷暇晒暂智旬昼昆晃晋旨昊香音旦昕曝曦"),
    ('月', "明朋服胖期脸脚脑背胸腰腿有朝望胳膊胜肚胶脱能朗肌育胡肤胆肥脉肺肝肩青阴膀腔腕胃脏"),
    ('言', "语说话讲认读请许计记让论试该谁谈谢词识译调谭证诉评诗谣设议访诚误课详诸谦订诺诵谨训谓谚诞谊谅谎诡诊警誓信"),
    ('金', "钱钟铁银铜钢铝锁错针镜锋铃链锅钻铭键铺锐销镇锦钉铅鑫锤铲钓锻锡钩锣铸锌锈铂钧鉴"),
    ('人', "你他们住什化仁信任件休体作保借但位候值做像低便使优供传伙依何似份假代仍健倒倍停今会众从价命全合付例侧伦俺修佛伴个介企仿促"),
    ('心', "想忘念思意感急总怎恐愿态必恨情怕快慢性忙懂悔惊惜惯悦愉怀恶愁悲忠忍息虑恋志恩恼悟怪怜惟愤悄慎慈慰懒忐忑您"),
    ('手', "打把找拉接担提推掉换指持握抓技报按据排投抱抬挂抽招拍搬挑摇操抄拿看拖折抢护扫探控摸掩捡揽批扶播捧擦扣扔拦扮"),
    ('艹', "草花茶菜英药落蓝黄苦劳节若芽苗艺苏荷莲董萍薄满芳范荣莫苹菲萌茂藏著藤蒸蒙蒋幕营茫萨薇艾葱葡萄蔬获莉菊蓉茹荫"),
    ('足', "跑跳路跟踏跨距跌踢踩蹲蹦跃践踪趴跪踊踮躁蹄蹈跤踹跺蹭踌踝跋"),
    ('门', "问间闻闲闭闹闷阁闪闯阔阅闺闸阎闫闽闰阀阐阙阑"),
    ('王', "现玩理球班珠环玉珍玻璃琴瑶瑞玲琳琪珊璐瑰瑛瑾玫珂旺皇碧望斑弄璇瑟玥珑琼瑕璧"),
    ('糸', "红绿线经给结约纸组级绝统编练细终续维纯纪缘绕织络绳纤缩绪绘绩纳绍绣缓纠纵绵紫累紧素系绅继纱绢绒缝缠纷"),
    ('食', "饭饮饱饿馆餐饼饺饰饲馒饥馅饶馈馋蚀馄饨馍馊"),
    ('衣', "初被裤裙补衫袖袜衬装表袋裹裳裁袁裸袭裕袍褂裴裱袄衷袅裘褐裂襟裔依"),
    ('竹', "笑笔答第算等简箱管篇篮筷笛符策笼签籍篷筒箭筋笨笺笋筑筝篱筛簿笠篡箫箩箸筹筐箍"),
    ('石', "研码破确碗硬矿碰砖砂磨础碧岩磊砍砸碑磁碎砚硕碳碌硅磷磅磕矶砌砼碍砰泵碟砥硫"),
    ('贝', "财货贵费购败账负贺贫员资贪质赏赔赚赢赞赠贷贴贾责贱赋贤贯贡贸贩赌贼则婴贮赐赎"),
    ('山', "岁岩岭峰岛岸崇岳峡岗岚峻幽密崔嵌崎崖岔屿巍崩炭岑峨岂灿仙出"),
    ('土', "地场城坏在块均坛增境坚型坡塔墙坐尘里埋垃圾域基培堆压堂墓堡圳垫垂垒坦填坊坂埠堤堵堪封幸盐坎塘址墨"),
    ('目', "眼看睡睛盯泪相直箱眉盼瞧眨眯瞎睁眸省真置盲睹睫瞪瞄盾瞬睬督瞒睦瞳瞻着值"),
    ('口', "吃喝叫吗呢吧呀啊哈听唱和回只知问品嘴叶鸣名句古员号可台喜合告右石后同别加响吸呼喊咬味吹哪售咱哦哎哇器吐唯嘻唤吊吴吟哑咽言吕如扣呈"),
    ('耳', "取联职闻聪聊耻耿聂最趣聚聘耽聋聆聒聩敢耸"),
    ('虫', "蚂蚁蛇蜂蝴蝶蛙蚊虾蛋蚕蝉蜘蛛蜜虹蚯蚓融蚀虽螺蝇蟹蜻蜓萤蝎蚤蛮蝙蝠蝗蛤蚣蚝蟑蠢"),
    ('鱼', "鲜鲤鲸鲨鲫鳄鳞渔鲁鳕鳗鳝鲍鲈鳃鳍鲑鲲鳖鳌鲶鲢鳜鲅鳟鳎"),
    ('鸟', "鸡鸭鹅鸽鸣岛鸦鹤鹰鸥鹏鹊鸳鸯鹦鹉鸿鹭鸠鹃鹌鸵莺鸾鸢鹳"),
    ('车', "转轻轮较辆输软载军轩轿轨轰辅辉轴连轧轼轶辈辐辑辙辕轲"),
    ('马', "妈吗码骂骑驶驾验驰骗驴驻骄骏骆骡驼驱骚腾驳骤骇驿骁驯驹驭骞骧"),
    ('广', "店底度座应府庭床库庆庄康廉磨庙序席唐废麻庞庐庸廊廖庚庇庶廓"),
    ('疒', "病痛疼疲疗疾症疯痒癌疫瘦痕痴痘疤痰痞瘾瘫瘤瘟痊痔疮痪疹痹瘀痉"),
    ('辵', "这过还近远进退边道通连送达选遇造运迷速适追迟逃返遮遗迫邀遍逛透递避迎逢途迪逗迁遥迈逐巡违迅遂逼逝逮遭迹逻"),
    ('邑', "那都部队阳阴院陈陆阿险除随际邮郊邻郁郑郭郎郡阻阶降陪隔防限阵邦附邓陵邹隐陶陷隆障郝耶郸邪邱阮"),
    ('宀', "安字家宁它完实室定客容害富官守宝寒宜察宫寄赛宽宇宿寂宗审宣密案宴宏宋灾"),
    ('刀', "到别利前切分刻刚则初列刘创制判刷划副刺剪割刊刑刮剧剩刹解剑删剥剂刃劈"),
    ('雨', "雪雷雾需零霜露霞霖震雹霉霄霓雯霍霆霾"),
    ('禾', "秋和种科秒积称利程移私稻香委秀税租稳秧季秘稿穆稍稀穗"),
    ('犬', "狗猫猜狂独猪猴狮犯狼狱猎猛狠状狐获狭默哭献"),
    ('开', "妍研形型刑邢弄"),
];

fn component_key(ch: char) -> char {
    match ch {
        '草' => '艹',
        '丝' | '絲' => '糸',
        '𧾷' | '⻊' => '足',
        '魚' => '鱼',
        '鳥' => '鸟',
        '貝' => '贝',
        '車' => '车',
        '馬' => '马',
        _ => canonical_radical(ch),
    }
}

fn component_label(ch: char) -> char {
    match ch {
        '糸' => '丝',
        '辵' => '辶',
        '邑' => '阝',
        _ => ch,
    }
}

/// Include intermediate components too, e.g. 想 → 相 → 木/目. Limit recursion
/// even for cyclic or malformed decompositions supplied by an external index.
pub fn extract_components(ch: char, ids: Option<&IdsIndex>) -> Vec<char> {
    components(ch, ids, 5)
}

fn components(ch: char, ids: Option<&IdsIndex>, depth: usize) -> Vec<char> {
    fn visit(ch: char, ids: Option<&IdsIndex>, parts: &mut Vec<char>, depth: usize) {
        if depth == 0 {
            return;
        }
        if let Some((_, first, last)) = ids.and_then(|index| index.char_decomposition(ch)) {
            for child in [first, last] {
                let key = component_key(child);
                if !parts.contains(&key) {
                    parts.push(key);
                    visit(child, ids, parts, depth - 1);
                }
            }
        } else {
            for &(key, members) in COMMON_PARTS {
                if (key == component_key(ch) || members.contains(ch)) && !parts.contains(&key) {
                    parts.push(key);
                }
            }
        }
    }
    let mut parts = Vec::new();
    if is_cjk(ch) {
        visit(ch, ids, &mut parts, depth);
    }
    parts
}

fn component_reading(ch: char) -> Option<&'static str> {
    match ch {
        '艹' => Some("cao"),
        '糸' => Some("si"),
        '辵' => Some("chuo"),
        '邑' => Some("er"),
        '疒' => Some("bing"),
        _ => ch.to_pinyin_multi()?.into_iter().next().map(|p| p.plain()),
    }
}

fn matches_reading(ch: char, code: &str) -> bool {
    component_reading(ch) == Some(code)
        || matches!((ch, code), ('辵', "zou") | ('邑', "fu") | ('王', "yu"))
        || ch.to_pinyin_multi().is_some_and(|readings| {
            readings
                .into_iter()
                .any(|p| p.plain() == code || normalize_syllable(p.plain()) == code)
        })
}

fn tones(ch: char) -> impl Iterator<Item = u8> {
    ch.to_pinyin_multi().into_iter().flatten().map(|reading| {
        match reading.with_tone_num_end().as_bytes().last() {
            Some(digit @ b'1'..=b'4') => digit - b'0',
            _ => 5,
        }
    })
}

impl ClueQuery {
    pub fn parse(raw: &str) -> Option<Self> {
        let raw = raw.trim();
        let mut chars = raw.chars();
        let first = chars.next()?;
        let kind = if chars.next().is_none() && matches!(first, '1'..='5') {
            ClueKind::Tone(first as u8 - b'0')
        } else if raw.len() == first.len_utf8() && (is_cjk(first) || component_key(first) != first)
        {
            ClueKind::Radical(first)
        } else {
            let code = raw.strip_prefix('`').unwrap_or(raw);
            if code.is_empty()
                || !code.chars().all(|c| {
                    c.is_ascii_alphabetic() || matches!(c, 'ü' | 'Ü' | 'ǖ' | 'ǘ' | 'ǚ' | 'ǜ')
                })
            {
                return None;
            }
            let code = normalize_syllable(code);
            if code.len() > 12 {
                return None;
            }
            if !raw.starts_with('`') && canonical_syllable_set().contains(code.as_str()) {
                ClueKind::RadicalPinyin(code)
            } else {
                ClueKind::ComponentCode(code)
            }
        };
        Some(Self { kind })
    }
}

/// A bare radical, reading or tone is also valid in a dedicated clue field.
/// Prefix an ambiguous auxiliary code with the engine's backtick marker.
pub fn parse_inline_clue(raw: &str) -> Option<(&str, ClueQuery)> {
    let (base, suffix) = raw.split_once(';').unwrap_or(("", raw));
    if !base
        .bytes()
        .all(|b| b.is_ascii_alphabetic() || matches!(b, b'\'' | b' '))
    {
        return None;
    }
    let query = ClueQuery::parse(suffix)?;
    if !raw.contains(';')
        && matches!(query.kind, ClueKind::ComponentCode(_))
        && !suffix.starts_with('`')
    {
        return None;
    }
    Some((base, query))
}

fn matches_component(part: char, clue: &ClueKind) -> bool {
    match clue {
        ClueKind::Radical(key) => part == component_key(*key),
        ClueKind::RadicalPinyin(code) => matches_reading(part, code),
        _ => false,
    }
}

fn matches_clue(ch: char, clue: &ClueKind, ids: Option<&IdsIndex>) -> bool {
    match clue {
        ClueKind::Tone(tone) => tones(ch).any(|actual| actual == *tone),
        ClueKind::Radical(_) | ClueKind::RadicalPinyin(_) => components(ch, ids, 1)
            .into_iter()
            .any(|part| matches_component(part, clue)),
        ClueKind::ComponentCode(code) => ids.is_some_and(|index| index.matches_aux_code(ch, code)),
    }
}

pub fn filter_candidates_by_clue(
    candidates: &[String],
    clue: &ClueQuery,
    ids: Option<&IdsIndex>,
) -> Vec<String> {
    let direct: Vec<_> = candidates
        .iter()
        .filter(|word| word.chars().any(|ch| matches_clue(ch, &clue.kind, ids)))
        .cloned()
        .collect();
    // Prefer an exact radical (嫣/妍/嬿). A nested 女 in 晏 → 安 is useful
    // only if the candidate list contains no direct match.
    if direct.is_empty()
        && ids.is_some()
        && matches!(clue.kind, ClueKind::Radical(_) | ClueKind::RadicalPinyin(_))
    {
        return candidates
            .iter()
            .filter(|word| {
                word.chars().any(|ch| {
                    extract_components(ch, ids)
                        .into_iter()
                        .any(|part| matches_component(part, &clue.kind))
                })
            })
            .cloned()
            .collect();
    }
    direct
}

pub fn suggest_best_clues(
    candidates: &[String],
    ids: Option<&IdsIndex>,
    max_chips: usize,
) -> Vec<ClueChip> {
    if max_chips == 0 || candidates.len() < 2 {
        return Vec::new();
    }
    let mut counts = BTreeMap::new();
    for word in candidates {
        // Count a word once even if several characters or readings share a clue.
        let mut hits = BTreeSet::new();
        for ch in word.chars() {
            hits.extend(components(ch, ids, 1).into_iter().map(ClueKind::Radical));
            hits.extend(tones(ch).map(ClueKind::Tone));
        }
        for kind in hits {
            *counts.entry(kind).or_insert(0) += 1;
        }
    }
    let mut chips = Vec::new();
    for (kind, match_count) in counts {
        if match_count == candidates.len() {
            continue;
        }
        // Binary entropy of the split for a uniform prior over the candidates.
        let p = match_count as f64 / candidates.len() as f64;
        let info_gain = -p * p.log2() - (1.0 - p) * (1.0 - p).log2();
        let (label, hint) = match kind {
            ClueKind::Radical(ch) => (
                component_label(ch).to_string(),
                component_reading(ch).unwrap_or_default().to_owned(),
            ),
            ClueKind::Tone(tone) => (
                if tone == 5 {
                    "轻声".into()
                } else {
                    format!("{tone}声")
                },
                tone.to_string(),
            ),
            _ => continue,
        };
        chips.push(ClueChip {
            kind,
            label,
            hint,
            match_count,
            info_gain,
        });
    }
    // Break equal-gain ties using the common radical list before Unicode order.
    let radical_rank = |chip: &ClueChip| match chip.kind {
        ClueKind::Radical(ch) => COMMON_PARTS
            .iter()
            .position(|&(key, _)| key == ch)
            .unwrap_or(usize::MAX),
        _ => usize::MAX,
    };
    let by_gain = |a: &ClueChip, b: &ClueChip| {
        b.info_gain
            .total_cmp(&a.info_gain)
            .then_with(|| radical_rank(a).cmp(&radical_rank(b)))
            .then_with(|| a.kind.cmp(&b.kind))
    };
    chips.sort_by(by_gain);
    // Reserve space for recognizable radicals: several tone buttons or
    // uncommon phonetic components can otherwise occupy the entire strip.
    let limit = max_chips.min(6);
    let mut tone_seen = false;
    let (mut preferred, spare): (Vec<_>, Vec<_>) =
        chips.into_iter().partition(|chip| match chip.kind {
            ClueKind::Tone(_) => !std::mem::replace(&mut tone_seen, true),
            ClueKind::Radical(_) => radical_rank(chip) != usize::MAX,
            _ => false,
        });
    preferred.extend(
        spare
            .into_iter()
            .take(limit.saturating_sub(preferred.len())),
    );
    preferred.truncate(limit);
    preferred.sort_by(by_gain);
    preferred
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_and_standalone_clues_keep_the_decode_prefix() {
        for (raw, code, kind) in [
            ("yan;nv", "yan", ClueKind::RadicalPinyin("nv".into())),
            ("linyan;女", "linyan", ClueKind::Radical('女')),
            ("yj;2", "yj", ClueKind::Tone(2)),
            (";女", "", ClueKind::Radical('女')),
            ("nü", "", ClueKind::RadicalPinyin("nv".into())),
            ("2", "", ClueKind::Tone(2)),
            ("ming;ry", "ming", ClueKind::ComponentCode("ry".into())),
        ] {
            assert_eq!(parse_inline_clue(raw), Some((code, ClueQuery { kind })));
        }
        for invalid in [
            "",
            ";;",
            "nihao",
            "yan;",
            "yan;6",
            "yan;1;2",
            "yan;女女",
            "https://x;nv",
        ] {
            assert!(parse_inline_clue(invalid).is_none(), "{invalid}");
        }
    }

    #[test]
    fn yan_narrows_without_external_assets_including_words() {
        let words = [
            "言", "嫣", "岩", "研", "妍", "严", "嬿", "林妍", "妍妍", "眼",
        ]
        .map(String::from);
        for clue in ["女", "nv", "nü"] {
            let query = ClueQuery::parse(clue).expect("valid clue");
            for ids in [None, Some(&IdsIndex::default())] {
                assert_eq!(
                    filter_candidates_by_clue(&words, &query, ids),
                    ["嫣", "妍", "嬿", "林妍", "妍妍"]
                );
            }
        }
    }

    #[test]
    fn common_radicals_and_variants_match_without_ids() {
        for (key, ch) in "女妍 木树 水江 氵河 火炎 日晴 讠说 金银 人你 心情 手把 草花 足跑 门间 王玲 丝红 食饭 衣被 竹笔 石研 贝财 山峰 土地 目眼 口吃 耳闻 虫蛇 鱼鲜 鸟鸣 车转 马骑 广店 疒病 辶这 阝陈".split_whitespace().filter_map(|pair| {
            let mut chars = pair.chars();
            Some((chars.next()?, chars.next()?))
        }) {
            assert!(matches_clue(ch, &ClueKind::Radical(key), None), "{key} {ch}");
        }
        assert!(!matches_clue('研', &ClueKind::Radical('女'), None));
        assert!(!matches_clue('你', &ClueKind::Radical('女'), None));
    }

    #[test]
    fn nested_ids_and_auxiliary_codes_use_bundled_index() {
        let assets = crate::imp::polyphone::default_assets_dir_candidates();
        let ids = IdsIndex::load_cached(assets.as_deref());
        assert!(extract_components('想', Some(&ids)).contains(&'相'));
        let wood = ClueQuery {
            kind: ClueKind::Radical('木'),
        };
        assert_eq!(
            filter_candidates_by_clue(&["想".into()], &wood, Some(&ids)),
            ["想"]
        );
        assert!(matches_clue(
            '妍',
            &ClueKind::ComponentCode("nvkai".into()),
            Some(&ids)
        ));
        assert!(!matches_clue(
            '研',
            &ClueKind::ComponentCode("nvkai".into()),
            Some(&ids)
        ));
        assert!(matches_clue(
            '明',
            &ClueKind::ComponentCode("ry".into()),
            Some(&ids)
        ));
    }

    #[test]
    fn bundled_yan_candidates_offer_the_exact_female_radical() {
        let assets =
            crate::imp::polyphone::default_assets_dir_candidates().expect("bundled assets");
        let ids = IdsIndex::load_cached(Some(&assets));
        let dictionary =
            std::fs::read_to_string(assets.join("rime/cn_dicts/8105.dict.yaml")).expect("8105");
        let words: Vec<_> = dictionary
            .lines()
            .filter_map(|line| {
                let mut fields = line.split('\t');
                let text = fields.next()?;
                (fields.next()? == "yan").then(|| text.to_owned())
            })
            .collect();
        assert_eq!(words.len(), 84);
        for index in [None, Some(ids.as_ref())] {
            for input in ["女", "nv"] {
                let clue = ClueQuery::parse(input).expect("radical");
                assert_eq!(
                    filter_candidates_by_clue(&words, &clue, index),
                    ["嫣", "妍", "嬿"]
                );
            }
            let chips = suggest_best_clues(&words, index, 6);
            assert!(
                chips
                    .iter()
                    .any(|chip| chip.label == "女" && chip.match_count == 3),
                "{chips:?}"
            );
        }
    }

    #[test]
    fn tones_include_polyphonic_readings_and_ignore_non_chinese_text() {
        for tone in [2, 4] {
            assert!(matches_clue('重', &ClueKind::Tone(tone), None));
        }
        let query = ClueQuery::parse("2").expect("tone");
        assert_eq!(
            filter_candidates_by_clue(&["妍".into(), "烟".into(), "API".into()], &query, None),
            ["妍"]
        );
    }

    #[test]
    fn chips_count_distinct_words_and_rank_by_binary_entropy() {
        let words = ["林言", "林妍", "林嫣嫣", "林炎"].map(String::from);
        let chips = suggest_best_clues(&words, None, 10);
        assert!((3..=6).contains(&chips.len()));
        let female = chips
            .iter()
            .find(|chip| chip.label == "女")
            .expect("女 chip");
        assert_eq!(female.match_count, 2);
        assert_eq!(female.info_gain, 1.0);
        assert!(chips.windows(2).all(|w| w[0].info_gain >= w[1].info_gain));
        for chip in &chips {
            let query = ClueQuery {
                kind: chip.kind.clone(),
            };
            assert_eq!(
                chip.match_count,
                filter_candidates_by_clue(&words, &query, None).len()
            );
            assert!(chip.match_count < words.len());
        }
        assert_eq!(chips[..2], suggest_best_clues(&words, None, 2));
        assert!(suggest_best_clues(&words[..1], None, 6).is_empty());
        assert!(suggest_best_clues(&words, None, 0).is_empty());
    }
}

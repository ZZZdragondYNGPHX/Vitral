# Vitral v1.0 深度调研、代码体检与不可替代差异化架构蓝图

> 调研基线：`main` 分支 `fb27bce`（Vitral v0.4.25，共 91,877 行源码）。
> 综合外部 2025–2026 竞品/HCI 调研（Wispr Flow / Typeless / Superwhisper / 豆包输入法 / 微信输入法 / 搜狗 AI / Rime 万象 / 青简 / Espanso / Raycast / CHI·UIST 多模态编辑）以及 5 路源码级深度审计。

---

## 一、核心诊断：为何当前 Vitral 显得“无差异化且简陋”

### 1. 没有灵魂的“功能清单拼接”
- 仅凭「Rust + 离线词库 + Linux/Windows/Android + 局域网剪贴板 + 套壳 AI」已经无法形成壁垒（同类开源项目如青简，以及豆包输入法/微信输入法/Wispr Flow 均覆盖了单点功能）。
- Vitral 现有最珍贵的底层资产（拼音词图 `WordEdge`、部件拆字 `IdsIndex`、连续手写 Top-8 与锁字、SenseVoice/Qwen3-ASR、32 维语义记忆 `RetentionEngine`、局域网直连、三端原生输入钩子）**彼此割裂、层层扔掉上游结构信息**，用户面对的仍然是 1995 年代的“线性拼字 → 上屏死字符串 → 发现错字 → 挪光标/删半句/重打”。

### 2. 经源码证实的 P0/P1 简陋短板与信任硬伤
| 分类 | 根因问题（代码实证） | 危害 |
| :--- | :--- | :--- |
| **输入正确性 P0** | 功能候选构造为普通 `Overlay`，`setting` 后按 `,` 或 `(` 直接提交 `"打开设置，"` / `"打开设置()"`（`eng/mod.rs:2294, 3150`） | 违反产品规格，破坏正常打字 |
| **输入正确性 P0** | 纯 Rust 将 `-` / `=` 无条件当翻页，Android 数字键盘中文模式下输入 `-12` 吞掉负号（`eng/mod.rs:3120`） | 基础数字输入丢失符号 |
| **输入正确性 P0** | Unicode 字符直接强转 `u32` 与 X11 keysym 碰撞：`（`→Backspace、`；`→Escape、`－`→Return（`commands.rs:29`） | 全角符号误删/误提交 |
| **输入正确性 P0** | 部分选词后按标点清空剩余编码（`eng/mod.rs:4412`）；公开 `process_touch_key` 回车绕过英文大小写学习（`lib.rs:1627`） | 静默丢编码、学习失效 |
| **隐私与安全 P0** | Linux（`engine.cpp:817`）与 Android（`VitralIme.kt:2398`）选区 AI 未检查密码框；预测接受将最多 200 字前文写入同步 `context_bigrams`（`lib.rs:3215`）；`profile.rs:415` 落盘 48 字近期原文 | 敏感文本外泄与隐私边界击穿 |
| **数据与加密 P0** | WebDAV 文件接收在落盘前就删云端副本，且 Windows 32 MiB JSON IPC 遇大文件字节数组必炸（`dav.rs:1303`, `windows_host.rs:243`）；导入词库 CBOR 与文件中转元数据明文上传（`imp/mod.rs:944`, `dav.rs:1221`）；空密钥静默回退内置常量（`sync.rs:142`） | 真实丢件、E2EE 承诺失真 |
| **AI/语音/画像简陋 P1** | `UserProfile` 写死 `tone: "沿用日常表达"` 与 `style_traits: ["使用中文标点"]` 且自动统计覆盖用户编辑；`models.rs` 让 SenseVoice 与 Qwen3-ASR 互斥；重复过滤先清空 `111111` 再存原话；Android 语音润色无提交失败回滚；Inline AI 只有 Translate/Polish/Summary；预测遇标点 `你好，` 直接 `skipped` | 智能化停留在玩具级 |
| **解码与混输简陋 P1** | 一个大写字母接管整串预编辑（`yongRust` 变纯透传）；默认小鹤漏键只恢复单词、尾键按字母序截断；RBT3 神经重排永不帮助首次输入；`run_function` 清空当前组合 | 程序员与双拼高频挫败 |
| **三端宿主断层 P1** | Linux 忽略成对标点 `cursor_delta=-1` 且多预测只能看不能选；Windows 字号写死 `15.5f`、Quick Paste `Ctrl+7-9` 不可达、手写只显示 5 字且盲循环；Android 假正弦声波、搜剪贴板跳离键盘、剪贴板切词是每 3 字切一刀的脆弱正则；Desktop `ui.js` 全局 `busy=true` 锁死整页 | 产品观感停留在工程原型 |

---

## 二、北极星定位：活句输入法（Living Composition & Cursor-Native Intelligence）

> **核心定位**：让拼音、手写、语音、结构化实体、个人记忆与多台设备共同编辑**同一句活的表达**。
>
> **用户只需记住一句话**：
> **「别停下来改字，按思考的顺序把话说完；哪里不对，补一点线索就地改；改对一次，全模态、分场景、全设备永远懂你。」**

---

## 三、六大不可替代的核心架构支柱

### 支柱 1：活句引擎（`living.rs` + `eng/clues.rs` + `eng/segmenter.rs`）
1. **句尾免挪光标回改（Retroactive Cursorless Patch）**：在内存维护 `LivingComposition`（保留每个 `CompositionSpan` 的表面文本、原始编码/音节、词边备选、锁字标记、来源模态、编辑器版本）。在预编辑区或刚上屏的最近一句，触发纠错并给出读音/线索（如 `;yan` 或纠错热键），核心精准定位目标字词，弹出带左右文预览的替换候选，确认后原地原子修补，光标不动、其余字纹丝不动。
2. **信息熵驱动的线索收束（Clue-Narrowing）**：复用 `8105` + `radical_pinyin` + `cjkvi_ids.txt`，面对同音字海动态计算最具区分度的偏旁/声调提示芯片（如 84 个 `yan` 选「女」直收束至 `嫣/妍/嬿`），用户无需背诵辅助码，只需给出“记得的那一点线索”。
3. **非线性「先留空、后回填」槽位（Deferred Hole）**：键入 `;;` 或触发留空插入未决槽位 `〔?〕` 继续打完后半句，结合左右文 + 当前项目术语自动补齐，防止未填占位符误发。
4. **自然中英混输与代码分段解码（Multi-Segment Decoder）**：按词法将 `Pinyin / English / Identifier / Version / Url / FilePath / Math / Command` 分段联合解码，`yongRustchongxie` → `用 Rust 重写`，`zhegeAPIyoubug` → `这个 API 有 bug`，`banbenv1.2.3` → `版本 v1.2.3`；升级默认小鹤双拼支持多词长句单漏键恢复与语法概率尾键补全。

### 支柱 2：光标命令宇宙与结构化实体引擎（`entities.rs` + `palette.rs`）
1. **强类型 `CandidateEffect`**：彻底隔离 `CommitText` / `PatchSpan` / `RunCommand` / `InsertEntity` / `InsertTemplate` / `EvalResult` / `AiTransform`，根除功能候选误上屏。
2. **离线微秒级 `/` 光标命令与实时算力**：支持 `=` 数学/财务大写（`1394` / `1,394.00` / `壹仟叁佰玖拾肆元整`）、进制/单位换算、命名风格转换（`camelCase` / `snake_case` / `kebab-case`）、中英微空格、Base64/URL 编解码、Markdown 链接合成、时间戳/UUID，以及直接候选栏秒搜个人记忆、剪贴板与 OCR 内容（`/clip`、`/mem`、`/tpl`、`/ocr`）。
3. **Rust 统一剪贴板语义实体与参数化模板**：替代前端每 3 字硬切正则，确定性抽取 `Phone / Email / Url / OtpCode / Date / Time / Money / TrackingNo / Address / IpAddr / Uuid / Identifier`，结合 `FieldKind` 自动置顶当前输入框所需实体，支持带 `${var}` 与光标落点 `$|$` 的动态模板。

### 支柱 3：作用域个人记忆图谱（`memory.rs`）
1. **一等公民 `ScopedTerm` + `MemoryFact` + 真实 `AppStyleFingerprint`**。
2. **严格作用域与优先级**：`ExplicitCommand > ManualEdit > LockedTerm > ProjectTerm > AppTerm > GlobalTerm > Statistical`，项目间绝不互染（设计项目「林妍」与法务群「林言」各守边界）。
3. **全模态统一扇出**：一次纠正同步驱动拼音词图、手写重排、SenseVoice/Qwen3-ASR 热词与同音纠偏、预测与 AI 保护实体名单；零原文落盘，手工编辑永不被统计覆盖，支持 TTL 过期与单条撤销。
4. **集中式 `PrivacyPolicy`**：统一裁决上下文读取、记忆使用、学习写入、落盘和远端外发权限。

### 支柱 4：意图驱动的语音-文字混合编辑引擎（`voice_edit.rs` + `ai.rs` + `ai/inline.rs` + `predict.rs`）
1. **双语音角色解耦**：模型中心拆分 `voice_preview`（SenseVoice）与 `voice_final`（Qwen3-ASR），失败自动无缝回退，支持 `SpeechSpan`（稳定前缀 + 可修订尾部 + 置信度 + 备选 + 音频内存上限）。
2. **无标点口语自我纠正 + 事实护栏**：识别 `会议定在周三不对改成周四`、`先发给小王算了直接发给林妍` 等口语改口，并对数字、金额、日期、专名、否定词与锁定 `Verbatim` 片段做变更校验与一键复原；重复过滤发生在保存 `raw_transcript` 之后且不误杀数字串。
3. **离线确定性语音编辑指令 + 扩展光标 AI**：支持 `撤回刚才那句`、`删掉最后三个字`、`把周三改成周四`、`改成问句`、`另起一行` 输出原子 `ProposedEdit`；Inline AI 扩展支持精简/正式/口语/纠错/解释/自由指令，按 `owner_id` 隔离多窗口任务并检测截断。
4. **非跳变上下文预测**：解除遇标点即 `skipped` 限制，融合个人术语/应用短语/局部语法/本地模型，冻结已展示首选绝不乱跳，且禁止将长前文写入同步词库。

### 支柱 5：跨设备光标连续体（`continuum.rs` + `sync.rs` + `dav.rs` + `lan.rs`）
1. **P0 安全与可靠性根治**：
   - `sync.rs` 升级 v2 认证加密封装（HKDF 用途子密钥 + AAD 绑定对象类别/设备，兼容 v1 读取，明确暴露密钥安全等级）；导入词库 CBOR 与文件中转元数据全部加密；
   - WebDAV/LAN 文件接收改为**先本地原子暂存 + SHA-256 校验 → 再删远端 → 返回轻量 `transfer_id` 与本地路径**，彻底消除丢件窗口与 Windows 32 MiB JSON 上限冲突；
   - `clip.rs` 增加文本删除墓碑，防止离线修改复活已删条目；`clip_ocr.rs` 升级版面块级 `OcrResult`。
2. **目标编辑器授权的跨设备实时协同会话**：
   - 支持逐设备配对身份与细粒度能力授权（`VoiceMic` / `HandwritingPad` / `OcrScanner` / `DraftHandoff` / `ClueAssist`）；
   - 由目标电脑主动发起并绑定 `editor_epoch` 与过期时间，手机变身电脑的无线高精麦 / 手写补字板 / 拍照取字仪 / 活句草稿接力器，全程零污染系统剪贴板，焦点切换/进入密码框/按 `Esc`/纯离线开关即毫秒级作废，最终提交权永留目标宿主。

### 支柱 6：三端宿主对齐与现代级桌面管理中心
- **Linux Fcitx5**：补全密码框选区 AI 门禁、支持 `CommitStringWithCursor` 光标回移、多预测可选、流式选区动作条、活句纠错/线索与跨端光标接力。
- **Windows TSF**：候选字号与主题真接入 DirectComposition、修复 Quick Paste `Ctrl+7-9` + 实体芯片、手写突破 5 字截断并支持直接选字、接入 TSF 选区 AI 与活句/连续体会话。
- **Android IME**：修复密码框 AI 旁路、预测空选区校验与语音润色回滚；真实麦克风 RMS 电平 + 取消释放会话；动态上下文动作条、键盘内剪贴板/实体/`/`命令检索、Aeviou 统一语音光标与批量音节、手机变电脑光标外设控制器。
- **Desktop Tauri 管理中心**：移除全局 `busy` 整页锁死，重构为按域独立非阻塞状态；上线「真实活句演练沙盒」「个人记忆与作用域词库」「结构化实体与参数模板」「跨设备光标连续体」与「模型中心五态自检」。

---

## 四、核心不变量（全阶段验收红线）

1. **零静默数据丢失**：未消费编码不静默消失；接收文件必须原子落盘并校验后才删远端；语音/AI 替换失败必须无损回滚。
2. **零动作误上屏**：`CandidateEffect` 非文本动作在任何标点/快捷键路径下绝不提交展示标签。
3. **零未授权写入与隐私击穿**：密码框与敏感输入框强制关闭选区读取、学习、预测、远端 AI 与跨端协同；跨端协同失焦/切应用/`Esc`/纯离线立即作废；原始短句不落盘，长前文不进同步词库。
4. **锁定片段神圣不可侵犯**：用户已锁定字词、`Verbatim` 片段、手工编辑的记忆规则永不被自动统计或后台模型覆盖。
5. **构建与依赖纪律**：全部新能力优先复用工作区已有依赖，保持 `cargo test --workspace --locked`、`cargo test -p vitral-core --no-default-features`、`cargo clippy --workspace -- -D warnings` 全绿。

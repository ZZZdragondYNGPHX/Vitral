# Vitral 架构与模块

三端统一使用纯 Rust 拼音引擎（`PureRustEngine` + 纯 Rust 分阶段 OpenCC）与统一预编译紧凑词库（`vitral-corpus.bin`），跨端共享 `vitral-protocol` 强类型契约，Windows 宿主独立于 `vitral-host-win`，F22–F25 外围实验特性隔离在默认关闭的 `experimental-extensions` feature 中。

## 平台入口

| 平台 | 输入服务 | 设置与核心连接 |
| --- | --- | --- |
| Linux | `linux/fcitx5-vitral` 中的 Fcitx5 插件经 C ABI 驱动核心，桌面预测默认仅快捷键手动唤起；Qt 面板通过异步队列接入同步事件唤醒与自动收件提醒。 | Tauri 管理中心通过会话 D-Bus 连接输入服务。 |
| Android | `apps/android` 中的 `InputMethodService` 经 JNI 驱动核心，采用独立功能栏 + 纯打字候选栏双栏布局与事件驱动同步快慢通道。 | Kotlin / Compose 设置与键盘共用核心接口。 |
| Windows | `crates/vitral-tsf` 提供 TSF COM 类工厂、文本服务和编辑会话。DirectComposition 面板提供不抢占焦点的候选窗。 | TSF 和 Tauri 通过 `vitral-host-win` 的命名管道访问 `vitral-desktop.exe --engine`。 |

## 功能索引

| 编号 | 职责 | 主要位置 |
| --- | --- | --- |
| F01 | 工作区、工具链和平台构建 | `Cargo.toml`、`scripts/` |
| F02 | 设计令牌及各平台生成文件 | `tokens/`、`scripts/gen-tokens.py` |
| F03 | 下载、缓存、校验离线字典和模型 | `scripts/assets-manifest.json`、`scripts/fetch-assets.sh` |
| F04 | C 与 JNI 调用约定、对象生命周期 | `crates/vitral-ffi`、`crates/vitral-jni` |
| F05 | 小鹤双拼、全拼、候选及繁简转换 | `vitral-core/src/eng` |
| F06 | 全拼音节图、整句搜索与语法评分 | `eng/quanpin.rs`、`eng/gram.rs` |
| F07 | 词库格式解析、自动注音与共享索引 | `vitral-core/src/imp` |
| F08 | 单字手写、拼音和小鹤码反查 | `vitral-core/src/hw` |
| F09 | 笔迹切分、Top-8 混淆集、重排和手动锁字 | `hw/lattice.rs`、`hw/rerank.rs` |
| F10 | 个人词频、置顶、简码和按应用记忆 | `vitral-core/src/ret.rs`、`eng/` |
| F11 | 快捷粘贴、持久化历史、剪贴板同步与 WebDAV 文件盒（含 CLI API） | `clip.rs`、`filebox.rs`、`sync.rs`、`dav.rs`、`lan.rs`、`crates/vitral-cli` |
| F12 | 本地模型中心、RAM 分档、语音识别（SenseVoice / Qwen3-ASR）、本地 Qwen3、预测输入、用户画像蒸馏与纯离线开关 | `vitral-core/src/models.rs`、`ai/`、`ai.rs`、`predict.rs`、`profile.rs`、`scripts/models-catalog.json` |
| F13 | Fcitx5 输入上下文、候选窗和状态面板 | `linux/fcitx5-vitral` |
| F14 | 桌面管理中心、词库和外观设置 | `apps/desktop-tauri` |
| F15 | Android 键盘布局、手势、停靠和悬浮 | `apps/android/app/src/main` |
| F16 | Android 手写画布、设置、麦克风与 APK | `apps/android`、`scripts/build-android.sh` |
| F17 | Windows 注册、TSF 预编辑与候选窗 | `crates/vitral-tsf` |
| F18 | Windows 桌面管理中心和安装包 | `apps/desktop-tauri/src-tauri`、`scripts/package-windows.sh` |
| F19 | 选区翻译、润色、录音摘要与设备恢复 | `ai.rs`、`commands.rs`、各平台设置界面 |
| F20 | 工具链、解码、手写、语音、平台与活句蓝图说明 | `docs/research/` |
| F21 | 跨模块与平台验收 | [测试指南](TEST_INFRA.md) |
| F22 | 活句回改、信息熵线索收束与中英分段解码 | `living.rs`、`eng/clues.rs`、`eng/segmenter.rs` |
| F23 | 光标命令面板、离线算力、语义实体与参数化模板 | `entities.rs`、`palette.rs` |
| F24 | 作用域个人记忆图谱、风格指纹、隐私策略与意图语音编辑 | `memory.rs`、`voice_edit.rs` |
| F25 | 跨设备光标连续体（配对授权、票据、手写/语音协同、草稿接力）与 V2 加密分块文件盒 | `continuum.rs`、`filebox.rs`、`sync.rs`、`dav.rs`、`lan.rs` |

表中 Rust 核心模块位于 `crates/vitral-core/src/`。C ABI 的字段和缓冲区释放函数见 [vitral_core.h](../../crates/vitral-ffi/include/vitral_core.h)。拼音与手写返回预编辑内容、候选和最终提交文本。宿主只向持有焦点的编辑器提交结果。应用切换、输入法关闭以及选择快捷粘贴分别触发独立的核心操作。

配置与云端文件的用途见[产品规格](../PROPOSAL.md)。注册 Windows 文本服务及卸载时使用的命令见[Windows 指南](../windows.md)。

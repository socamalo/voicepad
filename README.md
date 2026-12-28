# voicepad

说话即输入。开着就在听，说完一句自动变成书面文字。

- 实时识别：本地按停顿切块，边说边把文字追加到编辑器末尾。
- 自动修订：停顿达标后把这一段送大语言模型，去掉语气词、口头禅、无意的重复、说到一半的改口，还原为纠正错词而做的逐字解释，然后逐字改在原来的位置。
- 完整的文本编辑器：新建 / 打开 / 保存 / 另存为、撤销重做、查找替换、字号缩放、编码与换行保持。
- 一个滑块控制「停顿多久算说完」（0.5–15 秒）。

## 配置

配置文件和程序放在同一目录，首次运行会自动生成 `config.toml`：

```toml
[asr]
base_url = "https://api.minimax.cn"
api_key  = ""
model    = "asr-1.0"

[llm]
base_url = "https://api.minimax.cn/v1"
api_key  = ""
model    = "DeepSeek-Flash"
thinking = "disabled"
system_prompt_extra = ""
```

- `api_key` 留空时读环境变量 `MINIMAX_API_KEY`。
- `base_url` 只填到域名（ASR）或 `/v1`（LLM），程序自己拼接口路径。
- 写错时启动会逐条告诉你哪个字段有问题；也可以 `voicepad --check-config` 先检查。
- 内置的修订提示词在 `src/prompt.rs` 里，只有 `system_prompt_extra` 暴露给用户。

## 修订接口

本机在用的组合，文档示例都以它为准：

| 环节 | 本机实际在跑 | 说明 |
|---|---|---|
| 识别 | `sherpa` / 预置 `zh`，`C:/models/sherpa-onnx-streaming-zipformer-ctc-multi-zh-hans-int8-2023-12-13` | 全本地，首字 20 ms、实时率 0.055，6 段实测 5 段和大模型结果完全一致 |
| 识别（中英混说） | `sherpa` / 预置 `zh-en`，`C:/models/sherpa-onnx-x-asr-480ms-streaming-zipformer-transducer-zh-en-int8-2026-06-05` | 英文认得出原样拼写，首字 44 ms、实时率 0.104 |
| 修订 | `DeepSeek-Flash`（MiniMax 平台上的 DeepSeek V4.1 Flash，`thinking = "disabled"`，`https://api.minimax.cn/v1`） | 云端，关闭思考后一段话约 1.2–1.3 秒，能把「八合里」这类逐字解释收回来 |

识别全在本机，只有文字发去修订。本机 Ollama 试过：1.5b / 3b 在纯 CPU 上只能做标点和英文大小写，删语气词、还原术语都做不到（实测见下），所以修订放云端。

`[llm]` 可以是任意 OpenAI 兼容接口，换供应商只改三行：

| 字段 | 怎么填 |
|---|---|
| `base_url` | 填到 `/v1` 这一层，程序自己接 `/chat/completions` |
| `api_key` | 必填；留空会去读环境变量 `MINIMAX_API_KEY`（Ollama 随便写 `ollama`） |
| `model` | 供应商给的模型名，照抄，不要自己拼 |
| `reasoning_effort` | 思考深度：`DeepSeek-Flash` 支持 `low`/`medium`/`high`/`xhigh`/`max`（`none` 等于关闭思考），`MiniMax-M3.1-Flash` 用 `low` 最快；`MiniMax-M3` 忽略；填 `""` 不发送 |
| `thinking` | 留空不发送；`"disabled"` 关闭思考（`DeepSeek-Flash`、`MiniMax-M3` 支持，修订快很多；`MiniMax-M3.1-Flash` 强制思考，传这个会 400） |

### 本机 Ollama（可选，能力有限）

装 [Ollama](https://ollama.com/download) 后把 `[llm]` 指过去，整条链路就不联网：

```toml
[llm]
base_url = "http://127.0.0.1:11434/v1"
api_key  = "ollama"          # Ollama 不校验，但不能留空
model    = "qwen2.5:1.5b"
reasoning_effort = ""        # 小模型不认这个字段，留空就不发，否则 Ollama 直接 400
thinking = ""                # 留空就不发
system_prompt_extra = ""
```

**实测结论：本机小模型做不了内容校准**（i7-1165G7，纯 CPU）：

| 测试 | 结果 |
|---|---|
| 60 字口述稿，三种提示词各跑一次 | 只删掉句首「呃」、补了句号；「啊」「呢」「就是说」一个没删 |
| 154 字口述稿 | 整段原样返回，等于没改 |
| 生成速度 | 1.5b 15–30 tokens/s（一句 2–3 秒）；0.5b 更快但漏字 |
| 冷启动 | 模型装载 26–28 秒（程序启动时会预热，闲置会被卸载） |

能做的只有标点、英文大小写这类机械整理；删语气词、统一术语、还原「八合里」都需要更大的模型，本机 CPU 跑不动（7B 约 3–5 tokens/s，一句十几秒）。

如果只是想全离线，建议设 `OLLAMA_KEEP_ALIVE=24h` 并保留上面的配置，接受「只整理标点」的效果。

## 运行

```
cargo build --release
target\release\voicepad.exe
```

命令行工具：

| 参数 | 作用 |
|---|---|
| `--check-config` | 检查配置文件并打印实际请求地址 |
| `--devices` | 列出麦克风并试开一次 |
| `--audio-probe [秒数]` | 打印麦克风格式、各声道电平与底噪，并保存 `audio-probe.wav` |
| `--transcribe-file <wav>` | 无界面跑一遍识别 + 修订，用来验证密钥与网络 |
| `--probe-llm "<文字>"` | 只测修订：打印首字延迟、总耗时、输出字数与结果 |
| `--bench` | 排版性能基准 |
| `--bench-asr <wav>` | 本机识别延迟基准（首字延迟、实时率、每帧最坏耗时） |

## 本机识别（sherpa-onnx）

默认走云端 MiniMax。本机当前跑的是本机识别，`voicepad --check-config` 的输出就是下面这段：

```
识别  sherpa / ctc（本机，2 线程）
模型  C:/models/sherpa-onnx-streaming-zipformer-ctc-multi-zh-hans-int8-2023-12-13/ctc-epoch-20-avg-1-chunk-16-left-128.int8.onnx
tokens  C:/models/sherpa-onnx-streaming-zipformer-ctc-multi-zh-hans-int8-2023-12-13/tokens.txt
```

换成这个配置的步骤：

1. 从 https://github.com/k2-fsa/sherpa-onnx/releases 下载流式模型，解压到 `root` 下面。
2. 在 `config.toml` 里改：

```toml
[asr]
backend = "sherpa"
# 其余字段用不到，可以留着

[sherpa]
preset      = "zh-en"             # 中英混说用 zh-en；纯中文用 zh
root        = "C:/models"
num_threads = 2
```

`preset` 选现成的模型，它会把模型族、模型目录、收尾静音一起定下来；
下面手填的 `model` / `dir` 作废。想自己指定别的模型就不写 `preset`，
直接给 `model` + `dir`：

```toml
[sherpa]
model       = "ctc"               # ctc / zipformer / paraformer
dir         = "C:/models/sherpa-onnx-streaming-zipformer-ctc-multi-zh-hans-int8-2023-12-13"
num_threads = 2
```

只填 `dir` 就够了，程序会在目录里找模型文件和 `tokens.txt`：

| `model` | 目录里的文件 | 说明 |
|---|---|---|
| `ctc` | `model*.onnx` 或 `ctc-*.onnx` + `tokens.txt` | 流式 Zipformer2 CTC，纯中文，最快 |
| `zipformer` | `encoder*.onnx` + `decoder*.onnx` + `joiner*.onnx` + `tokens.txt` | 流式 Zipformer，纯中文或中英双语 |
| `paraformer` | `encoder*.onnx` + `decoder*.onnx` + `tokens.txt` | 流式 Paraformer，可选中英双语或粤语+英语+方言 |

有 int8 版本时优先用 int8。`voicepad --check-config` 会打印实际解析到的文件路径。

本机识别走的是 sherpa-onnx 的 C API（DLL 由构建脚本自动放到 exe 旁边），
不需要联网，也不消耗云端额度。

### 两个预置

| `preset` | 模型 | 认什么 | 首字 | 实时率 |
|---|---|---|---|---|
| `zh` | `zipformer-ctc-multi-zh-hans-int8-2023-12-13` | 纯中文；英文按发音猜 | 24 ms | 0.066 |
| `zh-en` | `x-asr-480ms-streaming-zipformer-transducer-zh-en-int8-2026-06-05` | 中英混说；英文认原样拼写 | 44 ms | 0.104 |

两个数字是同一台机器、同一批音频、交替跑 5 次取的中位数，可以直接比。
`zh-en` 慢一倍多，但仍然比实时快近 10 倍。

中英混说（PowerPoint / PPT / HTML）实测各模型识别结果：

| 模型 | 识别结果（节选） | 实时率 |
|---|---|---|
| `x-asr-480ms` 非 punct（`zh-en` 预置） | POWERPOINT / PPT / HTML 均完整 | 0.087 |
| `x-asr-160ms` 非 punct | 同样完整，实时率约 0.20，比 480ms 慢 | 0.201 |
| `x-asr-*-punct` | PowerPoint 对，但把缩写拆成 P P T / H T M L | 0.056–0.196 |
| `trilingual-paraformer` | powerpoint / ppt / html 全对且小写 | 0.079 |
| `bilingual-zh-en-2023` | 英文词对，句尾有重复字 | 0.072 |
| `small-bilingual-zh-en` | 英文基本丢失 | 0.039 |

结论：中英混说默认用 `zh-en`（x-asr-480ms 非 punct）；它输出大写英文词，缩写是完整拼写，
大小写由修订提示词统一成 `PowerPoint` / `PPT` / `HTML`。`punct` 版会把缩写拆成单个字母，
不推荐用于经常说英文缩写的场景。

`zh-en` 的模型从 asr-models 发布页下，解压到 `root` 下面：

```
https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-x-asr-480ms-streaming-zipformer-transducer-zh-en-int8-2026-06-05.tar.bz2
```

解压出来是个目录，名字要和上表一致（或改 `root` 指到别处）。

改预置只要改 `preset` 一行，别的都不用动：

```toml
[sherpa]
preset = "zh-en"      # 中英混说；纯中文可改回 zh
```

### 收尾静音

一段说完后，程序要补一段静音再取最终文本：流式模型要凑够一个块
才吐出最后几个字，补不够句尾会被吞掉。补多少跟模型的分块大小有关：

| 模型 | 补多少 | 不够会怎样 |
|---|---|---|
| `zh`（160 ms 分块） | 500 ms | 够 |
| `zh-en`（480 ms 分块） | 1200 ms | 不到 1000 ms 就吞掉句尾（实测 700 / 900 ms 都丢字，1000 ms 起正常） |

预置已经带对了这个值。手动换模型时用 `tail_pad_ms` 调：

```toml
[sherpa]
dir         = "C:/models/..."
tail_pad_ms = 1200
```

### 选哪个模型（纯中文 + 拿来给输入法做矫正）

本机是 i7-1165G7（4 核 8 线程，无独显，只能跑 CPU）。
下表是 8 个候选模型的实测：首字延迟取 3 次，实时率是总耗时 ÷ 音频时长；
后两列是拿 6 段中文测试音频走完「识别 → 大模型矫正」之后，跟
「用正确文字直接喂给大模型」的结果比差多少字（差得越少越好）。

| 模型 | 首字 | 实时率 | 与理想结果平均差 | 完全一致 |
|---|---|---|---|---|
| `zipformer-zh-14M-2023-02-23` | **17 ms** | **0.028** | 1.67 字 | 3/6 |
| `zipformer-small-ctc-zh-int8-2025-04-01` | 21 ms | 0.029 | 3.50 字 | 1/6 |
| **`zipformer-ctc-multi-zh-hans-int8-2023-12-13`** | **20 ms** | **0.055** | **1.33 字** | **5/6** |
| `paraformer-trilingual-zh-cantonese-en` | 37 ms | 0.075 | 2.17 字 | 2/6 |
| `zipformer-multi-zh-hans-int8-2023-12-13` | 46 ms | 0.066 | 1.83 字 | 4/6 |
| `zipformer-ctc-zh-int8-2025-06-30` | 60 ms | 0.089 | 2.17 字 | 3/6 |
| `zipformer-zh-int8-2025-06-30` | 69 ms | 0.110 | 1.33 字 | 5/6 |

**默认给的是 `zipformer-ctc-multi-zh-hans-int8-2023-12-13`**：首字 20 ms，
跟最快的 14M 只差 3 ms，但准确度好一档——6 段里 5 段和大模型结果完全一致。

再快的模型会在**同音错词**上翻车，而且大模型救不回来（它只看到错字，
没有原音可参考）：

| 音频 | `zh-14M`（最快） | `ctc-multi`（默认） |
|---|---|---|
| 「协助的老师们」 | 写**论**的老师们 | 协助的老师们 |
| 「全球金融动荡」 | 全球金融动**量** | 全球金融动荡 |

`small-ctc` 更快一点，但它是字节级 BPE（Byte-level Byte Pair Encoding，
把词拆成字节再合并，词表小但覆盖任意字符），遇到词表外的字符就吐 `<unk>`，
大模型完全没法还原：

| 音频 | `small-ctc` | `ctc-multi` |
|---|---|---|
| 「这个人是 A」 | 这个人是 `<unk>` | 这个人是 A |
| 「价格太高的原因」 | 价格太高了（原因丢了） | 价格太高的原因 |

### 纯中文模型认不出英文

纯中文模型的词表里一个英文字母都没有（`ctc-multi` 的 2002 个 token
里拉丁字符只有两个占位符），英文全靠发音撞上汉字：

| 音频 | `ctc-multi`（纯中文） | `zh-en` 预置（中英双语） |
|---|---|---|
| 「昨天是 Monday…」 | 昨天是M的特的意零巴二只对F特T人是星期三 | 昨天是 **MONDAY** TODAY IS 礼拜二 **THE DAY AFTER TOMORROW** 是星期三 |
| 「…ALWAYS ALWAYS 什么」 | 地种第二种叫呃与**OYSO斯**什么意思啊 | 这是第一种第二种叫呃与 **ALWAYS ALWAYS** 什么意思 |
| 「…FREQUENTLY 频繁」 | 就是频凡的是静下来瑞的平凡的 | 就是平凡的啊不认识接下来 **FREQUENTLY** 频繁的 |
| 「…YES 是一般现代时」 | 一只是个什么时代加了**夜思**是一般现代是了 | 第一句是个什么时态加了 **YES** 是一般现代时 |
| 「我们用 OpenAI 的 API 测试 RTT」 | 我们用**O喷AI**的API测试RTT延迟大概两百毫秒 | 我们用 **OPENAI** 的 **API** 测试 **R T T** 延迟大概两百毫秒 |

短词（API、RTT）靠发音能蒙对，蒙对了大模型再把大小写和拼写改回去；
长词（MONDAY、FREQUENTLY）蒙出来的是一串汉字，大模型也救不回来——
它只看到错字，没有原音可参考。

`zh-en` 用的 X-ASR（https://github.com/Gilgamesh-J/X-ASR ）词表里有真英文，
认出来就是原样拼写；英文大小写和空格由修订那步统一（`OPENAI` → `OpenAI`，
`R T T` → `RTT`）。

用 `small-ctc` 更快一点，但它是字节级 BPE（Byte-level Byte Pair Encoding，
把词拆成字节再合并，词表小但覆盖任意字符），遇到词表外的字符就吐 `<unk>`，
大模型完全没法还原：

| 音频 | `small-ctc` | `ctc-multi` |
|---|---|---|
| 「这个人是 A」 | 这个人是 `<unk>` | 这个人是 A |
| 「价格太高的原因」 | 价格太高了（原因丢了） | 价格太高的原因 |

`zh-en` 也有 `160ms` / `480ms` / `960ms` / `1920ms` 四种分块和 `punct`（带标点）
两个版本，都在 asr-models 发布页上。分块越小延迟越低但越慢，480 ms 是这台机器上
速度与准确度的平衡点；`punct` 版会多给标点，但实测把 `API` 拆成 `A P I`、
把 `RTT` 拆成 `R T`，所以默认用不带标点的那个。

### 粤语只有 trilingual 模型认得出

| 音频 | `bilingual zh-en` | `trilingual zh-cantonese-en` |
|---|---|---|
| 粤语 | `姚某引知高旺在屋到海底回` | `有无人知道湾仔活道系点去` |
| 粤语 | `王海旺大兴搞农汤林海都当下楼啊` | `我喺黄大仙九龙塘联合道荡失楼` |

`trilingual` 还能认四川话、天津话、河南话这些方言，代价只比双语版慢一点点，具体数字见上面那张表。

### 基准怎么做的

`voicepad --bench-asr <wav>` 量的是真实使用方式：按 10ms 一帧喂进去，
每帧取一次整段假设，量首字延迟、实时率、每帧百分位。
上表的准确度是把 6 段中文测试音频跑完「识别 → 大模型矫正」，
再跟「用正确文字直接喂给大模型」的结果逐字比。

## 保存

开着就有文件，不用记得按保存：

- 启动时在系统「文档」目录下建 `voicepad` 文件夹，新建一个按时间命名的 `.md`（例如 `2026-12-10 0846.md`），正文直接往里写；Ctrl+N 也在同一个文件夹里新建。
- 有改动时最多隔 1 秒落一次盘；每次语音定稿、切到别的窗口、按静音、关窗口之前都会立刻写一次。
- 写入用「临时文件 + 改名」覆盖，进程被强杀也不会留下写了一半的正文。
- 程序旁边另外留一份 `autosave.txt` 和 `session.json`：目标文件写不进去（比如只读、被占用）时靠它兜底，下次启动提示「已恢复上次的内容」。
- 恢复时会一并带回上次的编码与换行风格。
- 正常退出（没有写不进去的内容）会清掉兜底文件。

## 快捷键

| 快捷键 | 作用 |
|---|---|
| Ctrl+N / Ctrl+O / Ctrl+S / Ctrl+Shift+S | 新建 / 打开 / 保存 / 另存为 |
| Ctrl+Z / Ctrl+Y | 撤销 / 重做 |
| Ctrl+F / Ctrl+H | 查找 / 替换 |
| Ctrl+= / Ctrl+- / Ctrl+滚轮 | 字号 |
| Ctrl+Q | 退出 |

## 工作方式

```
麦克风 → 16 kHz 单声道 → 语音活动检测
        ├─ 微停顿 150ms 或 2.5s 上限：切一块上传，识别结果实时上屏
        └─ 静音达到滑块时长：这一段说完
                → 整段定稿 → 大模型流式修订（去掉口水词、还原解释）
                → 逐字改在原来的位置 → 写入正文
```

- 说出来的内容先进入「实时尾区」，样式与正文一致；定稿后成为普通正文，随时可改。
- 说话中、修订中都不要打字，等那一段落定再改；已经落定的文字随时可以编辑。
- 对已经定稿的错词，直接补一句解释（例如「八是数字的八，合是合作的何，里是公里的里」），修订会把上一段一并改正。
- 语音写入也是一次撤销点：Ctrl+Z 能退回写入前的样子。

## 已知限制

- 云端 MiniMax 的识别接口只收完整音频文件，不接受音频流，所以云端模式下文字比声音滞后约 1–2 秒（连续不停说时最长约 3.5 秒）。用 `[sherpa]` 本机识别就是边说边出字，首字 20 ms。
- 编辑器基于 egui 的多行文本框，每次输入都会重排整篇文字。流式和空闲时不受文档大小影响（实测 50 万字仍 < 3 ms/帧），但大文档里打字会变慢：约 1 万字 7 ms/字，10 万字 76 ms/字。因此打开超过 2 MB 的文件会被拒绝，超过 100 KB 会提示「编辑可能变慢」。
- 本机修订用 `qwen2.5:1.5b`，逐字解释那种「八是数字的八……」收不回成一个词（0.5b / 1.5b 各测 3 次全失败），这类修订要换云端大模型。
- 修订首字延迟受模型与网络影响：本机 1.5b 常驻后每段 0.5–1.6 秒，云端 MiniMax 约 2–3 秒。
- `zh` 预置认不出英文：长一点的英文词会变成一串同音汉字（MONDAY → M的特的意零巴二只对F特T人），改 `preset = "zh-en"` 才行。`zh-en` 的代价是实时率从 0.066 涨到 0.104、首字从 24 ms 涨到 44 ms。
- `zh-en` 的英文大小写要靠修订那一步统一，识别出来是大写（`OPENAI`）。本机小模型改不了，要靠云端大模型。

## 日志与崩溃排查

程序会在自己旁边写 `voicepad.log`（超过 2 MB 自动轮转成 `voicepad.log.1`），里面按时间记录：

- 启动时的版本、识别后端与模型路径、修订接口与模型、输入设备
- 每次开段、定稿（多少字）、修订完成（多少字、是否被截断）
- 麦克风启动/失败、管线报错（含限流）
- 手动编辑正文的位置（段前改动多少字节、是否因此把这一段交还用户）
- 自动保存失败的具体路径与错误

**崩溃也会留痕**：进程里装了 panic 钩子，任何 panic 都会把位置（文件:行:列）、消息和完整调用栈写进 `voicepad.log`，然后才退出。出了问题先看这个文件最后一段。

```bash
# 直接看最近的日志
tail -n 40 target/release/voicepad.log
```

## 开发

```
cargo test                # 单元测试
cargo run --release -- --bench
set VOICEPAD_DEMO=1       # 无麦克风时模拟一段语音与修订，检查界面
set VOICEPAD_DEBUG=1      # 打印面板布局信息
```

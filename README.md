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
model    = "MiniMax-M3.1-Flash"
system_prompt_extra = ""
```

- `api_key` 留空时读环境变量 `MINIMAX_API_KEY`。
- `base_url` 只填到域名（ASR）或 `/v1`（LLM），程序自己拼接口路径。
- 写错时启动会逐条告诉你哪个字段有问题；也可以 `voicepad --check-config` 先检查。
- 内置的修订提示词在 `src/prompt.rs` 里，只有 `system_prompt_extra` 暴露给用户。

## 用 Ollama 做本地修订（全离线）

识别用本机 sherpa-onnx、修订用本机 Ollama，整条链路不联网，声音和文字都不出机器。

1. 装 [Ollama](https://ollama.com/download)，拉一个中文模型：

```
ollama pull qwen2.5:7b
```

2. 确认 OpenAI 兼容接口在跑：

```
curl http://127.0.0.1:11434/v1/models
```

3. `config.toml` 改成下面这样：

```toml
[asr]
backend = "sherpa"

[sherpa]
model       = "paraformer"
dir         = "C:/models/sherpa-onnx-streaming-paraformer-trilingual-zh-cantonese-en"
num_threads = 2

[llm]
base_url = "http://127.0.0.1:11434/v1"
api_key  = "ollama"
model    = "qwen2.5:7b"
system_prompt_extra = ""
```

| 字段 | 怎么填 |
|---|---|
| `base_url` | `http://127.0.0.1:11434/v1`，末尾要带 `/v1`，程序自己接 `/chat/completions` |
| `api_key` | Ollama 不校验，但**不能留空**（留空会去读 `MINIMAX_API_KEY`），随便写一个 `ollama` |
| `model` | `ollama list` 里的名字，例如 `qwen2.5:7b`、`qwen3:8b`、`llama3.1:8b` |

4. 验证：

```
voicepad --check-config
```

应显示 `修订  http://127.0.0.1:11434/v1/chat/completions`，再用一段 wav 跑一遍整条链路：

```
voicepad --transcribe-file test.wav
```

注意事项：

- **上下文要放大**。默认 `num_ctx` 是 2048，提示词加上下文、上一段、本段很容易超；超了模型会悄悄截掉开头，表现为修订结果跑偏。启动 Ollama 前设环境变量 `OLLAMA_CONTEXT_LENGTH=8192`，或在 Modelfile 里写 `PARAMETER num_ctx 8192` 再 `ollama create`。
- **模型越小越快**。7B 在纯 CPU 上一秒只能出几个字，首字就要一两秒；有独显（8 GB 显存以上）建议 7B–14B，没有就用 `qwen2.5:3b`。
- **首次请求慢**是模型在加载，之后 Ollama 会常驻内存约 5 分钟。
- 只想换修订、识别仍走云端：把 `[asr]` 的 `backend` 留成 `minimax`，只改 `[llm]`。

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
| `--transcribe-file <wav>` | 无界面跑一遍识别 + 修订，用来验证密钥与网络 |
| `--bench` | 排版性能基准 |
| `--bench-asr <wav>` | 本机识别延迟基准（首字延迟、实时率、每帧最坏耗时） |

## 本机识别（sherpa-onnx）

默认走云端 MiniMax。想彻底离线、而且首字更快，可以换成本机 sherpa-onnx 流式识别：

1. 从 https://github.com/k2-fsa/sherpa-onnx/releases 下载流式模型。
2. 在 `config.toml` 里改：

```toml
[asr]
backend = "sherpa"
# 其余字段用不到，可以留着

[sherpa]
model       = "ctc"               # ctc / zipformer / paraformer
dir         = "C:/models/sherpa-onnx-streaming-zipformer-ctc-multi-zh-hans-int8-2023-12-13"
num_threads = 2
```

只填 `dir` 就够了，程序会在目录里找模型文件和 `tokens.txt`：

| `model` | 目录里的文件 | 说明 |
|---|---|---|
| `ctc` | `model*.onnx` 或 `ctc-*.onnx` + `tokens.txt` | 流式 Zipformer2 CTC，纯中文，最快 |
| `zipformer` | `encoder*.onnx` + `decoder*.onnx` + `joiner*.onnx` + `tokens.txt` | 流式 Zipformer，纯中文 |
| `paraformer` | `encoder*.onnx` + `decoder*.onnx` + `tokens.txt` | 流式 Paraformer，可选中英双语或粤语+英语+方言 |

有 int8 版本时优先用 int8。`voicepad --check-config` 会打印实际解析到的文件路径。

本机识别走的是 sherpa-onnx 的 C API（DLL 由构建脚本自动放到 exe 旁边），
不需要联网，也不消耗云端额度。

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

| 音频 | `small-ctc`（纯中文） | `paraformer`（中英双语） |
|---|---|---|
| 全英文 | `<unk> <unk> <unk>…` | `hello this is a test of the open ai a p i…` |
| 中文后接英文 | `…全球金融动荡的表现<unk> <unk>…` | `…全球金融动荡的表现 hello this is a test of…` |

纯中文模型用的是字节级 BPE，遇到不在词表里的英文就吐 `<unk>`。
只要会中英混说，就得用双语模型。

### 粤语只有 trilingual 模型认得出

| 音频 | `bilingual zh-en` | `trilingual zh-cantonese-en` |
|---|---|---|
| 粤语 | `姚某引知高旺在屋到海底回` | `有无人知道湾仔活道系点去` |
| 粤语 | `王海旺大兴搞农汤林海都当下楼啊` | `我喺黄大仙九龙塘联合道荡失楼` |

`trilingual` 还能认四川话、天津话、河南话这些方言，代价只比双语版慢一点点
（首字 44 ms、实时率 0.074，对比双语的 46 ms、0.077）。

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

- MiniMax 的识别接口只收完整音频文件，不接受音频流，所以文字比声音滞后约 1–2 秒（连续不停说时最长约 3.5 秒）。毫秒级流式需要本地流式模型，本程序不含——改用 `[sherpa]` 段即可，本机流式模型的延迟见上面的实测表。
- 编辑器基于 egui 的多行文本框，每次输入都会重排整篇文字。流式和空闲时不受文档大小影响（实测 50 万字仍 < 3 ms/帧），但大文档里打字会变慢：约 1 万字 7 ms/字，10 万字 76 ms/字。因此打开超过 2 MB 的文件会被拒绝，超过 100 KB 会提示「编辑可能变慢」。
- 修订依赖模型的思考深度设置（代码内固定 `reasoning_effort = low`）；首字延迟受模型与网络影响，实测约 2–3 秒。

## 开发

```
cargo test                # 单元测试
cargo run --release -- --bench
set VOICEPAD_DEMO=1       # 无麦克风时模拟一段语音与修订，检查界面
set VOICEPAD_DEBUG=1      # 打印面板布局信息
```

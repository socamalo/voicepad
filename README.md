# voicepad

说话即输入。开着就在听，说完一句自动变成书面文字。

- 实时识别：本地按停顿切块，边说边把文字追加到编辑器末尾。
- 自动修订：停顿达标后把这一段送大语言模型，去掉语气词、口头禅、无意的重复、说到一半的改口，还原为纠正错词而做的逐字解释，然后逐字改在原来的位置。
- 完整的文本编辑器：新建 / 打开 / 保存 / 另存为、撤销重做、查找替换、字号缩放、编码与换行保持。
- 一个滑块控制「停顿多久算说完」（0.5–15 秒）。

## 配置

从零跑起来三步：装 Rust 并编译（见「运行」）、下载 tinyasr 模型到模型目录（见「本机识别（tinyasr）」）、填好 `config.toml` 的 `[llm]` 密钥。

配置文件和程序放在同一目录，首次运行会自动生成 `config.toml`。默认走本机 tinyasr 识别加云端 MiniMax 修订，照下面填就能跑：

```toml
[asr]
backend  = "tinyasr"
base_url = ""
api_key  = ""
model    = ""

[tinyasr]
preset      = "zh"                 # zh 中文（含英文术语）；en 纯英文
root        = "C:/models/tinyasr"  # 模型目录，见「本机识别（tinyasr）」
num_threads = 4

[llm]
base_url = "https://api.minimax.cn/v1"
api_key  = ""                      # 留空读环境变量 MINIMAX_API_KEY
model    = "DeepSeek-Flash"
thinking = "disabled"
reasoning_effort = ""
compact = false
system_prompt_extra = ""
```

- `[asr] backend` 决定识别走哪家：`tinyasr` 本机识别（需要 `[tinyasr]` 段和模型文件）；`minimax` 云端识别（填 `base_url = "https://api.minimax.cn"`、`api_key`、`model = "asr-1.0"`，不需要 `[tinyasr]` 段）。
- 代码里 `backend = "local"` 等同于 `"tinyasr"`。
- `[llm]` 的 `api_key` 留空时读环境变量 `MINIMAX_API_KEY`；`[asr]` 的 `api_key` 只在 `backend = "minimax"` 时用到。
- `base_url` 只填到域名（ASR）或 `/v1`（LLM），程序自己拼接口路径。
- 写错时启动会逐条告诉你哪个字段有问题；也可以 `voicepad --check-config` 先检查。
- 内置的修订提示词在 `src/prompt.rs` 里，只有 `system_prompt_extra` 暴露给用户。
- 带注释的完整样例见 `config.example.toml`。

## 修订接口

本机在用的组合，文档示例都以它为准：

| 环节 | 本机实际在跑 | 说明 |
|---|---|---|
| 识别 | `tinyasr` / 预置 `zh`，`C:/models/tinyasr/zh.tzf` | 全本地，中文含英文术语；首字 34 ms、实时率 0.35（i7-1165G7，4 线程） |
| 识别（纯英文） | `tinyasr` / 预置 `en`，`C:/models/tinyasr/en-es-it-pt.tzf` | 全本地，语言 `en`；LibriSpeech 8 段实测 WER 10% |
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

需要 Rust（edition 2024，rustc 1.85 及以上；本机用 1.99 验证）。从源码编译：

```bash
git clone https://github.com/socamalo/voicepad.git
cd voicepad
cargo build --release
```

首次运行前把样例配置复制到 exe 旁边，按上面「配置」填好：

```powershell
copy config.example.toml target\release\config.toml
```

然后在 `target\release\config.toml` 里填 `[llm]` 的 `api_key`（或设环境变量 `MINIMAX_API_KEY`），确认模型目录已按下一节放好，再运行：

```
target\release\voicepad.exe
voicepad.exe --check-config   # 启动前先检查配置与模型路径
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

## 本机识别（tinyasr）

默认走本机 tinyasr（Rust 写的轻量识别库加 INT4 量化模型，https://github.com/dkaraush/tinyasr ，源码在 `vendor/tinyasr`）。模型文件放在 `C:/models/tinyasr`（别的路径改 `[tinyasr] root` 即可）。

### 1. 下载模型

从 HuggingFace 的 [TelegramMessenger/TinyASR](https://huggingface.co/TelegramMessenger/TinyASR/tree/main/models) 下载。仓库里是 `.gz` 压缩包，模型加载器读的是解压后的文件，要解压成同名文件（去掉 `.gz` 后缀）。Windows PowerShell 一键下载并解压到默认目录：

```powershell
$dir = "C:/models/tinyasr"
New-Item -ItemType Directory -Force $dir | Out-Null
$base = "https://huggingface.co/TelegramMessenger/TinyASR/resolve/main/models"
foreach ($f in "zh.tzf.gz", "en-es-it-pt.tzf.gz", "silero_vad.onnx.gz", "tinypar.tpar.gz") {
    curl.exe -sL -o "$dir/$f" "$base/$f"
}
Add-Type -AssemblyName System.IO.Compression
Get-ChildItem "$dir/*.gz" | ForEach-Object {
    $outPath = $_.FullName.Substring(0, $_.FullName.Length - 3)
    $in  = [System.IO.File]::OpenRead($_.FullName)
    $out = [System.IO.File]::Create($outPath)
    $gz  = New-Object System.IO.Compression.GzipStream($in, [System.IO.Compression.CompressionMode]::Decompress)
    $gz.CopyTo($out); $gz.Dispose(); $out.Dispose(); $in.Dispose()
}
```

放好后的目录：

| 文件 | 大小 | 用途 | 必须 |
|---|---|---|---|
| `zh.tzf` | 47.5 MB | 中文（含英文术语），语言 `zh-Hans` | `preset = "zh"` 必选 |
| `silero_vad.onnx` | 2.1 MB | 语音活动检测 | 必选 |
| `en-es-it-pt.tzf` | 35.2 MB | 纯英文，语言 `en` | 用 `preset = "en"` 时必选 |
| `tinypar.tpar` | 0.8 MB | 长段落切分 | 可选，没有就不做段落重排 |
| `tinylid.bin` | 4.2 MB | 语种识别 | 可选，本程序未用 |

### 2. 配置

```toml
[asr]
backend = "tinyasr"

[tinyasr]
preset      = "zh"               # zh 中文（含英文术语）；en 纯英文
root        = "C:/models/tinyasr"
num_threads = 4
```

`voicepad --check-config` 的实际输出：

```
识别  tinyasr / zh.tzf（本机，4 线程，语言 zh-Hans，预置 zh）
模型   C:/models/tinyasr/zh.tzf
vad    C:/models/tinyasr/silero_vad.onnx
段落   C:/models/tinyasr/tinypar.tpar
```

- 每次识别只接受一种语言。中文语音里夹 OpenAI、GitHub、FSD、Robotaxi 这类英文词由 `zh` 模型处理；纯英文音频改 `preset = "en"`，或自己填 `model` + `lang`（如 `model = "C:/models/tinyasr/zh.tzf"`、`lang = "zh-Hans"`）。
- `preset` 会覆盖手填的 `model` / `lang`。`vad` 留空用 `root/silero_vad.onnx`；`para` 留空用 `root/tinypar.tpar`（不存在就不用），填 `off` 关闭。
- 程序以低 CPU 档运行流式会话（`Options { low_cpu: true, .. }`）：句中刷新用贪心解码，句尾与 finish 用 beam 4。
- 模型加载一次常驻内存。i7-1165G7 实测：18.8 秒中英混合音频，首字 34 ms、总耗时 6.6 秒（实时率 0.35）、峰值内存约 155 MB。旧 sherpa-onnx 的 `zh-en` 预置首字 44 ms、实时率 0.104，tinyasr 在实时听写上慢约 3 倍，但仍是实时的，模型体积和内存小很多。
- 英文大小写由模型输出保留（实测 OpenAI、Whisper、Anthropic、Claude、ChatGPT、GitHub、Rust、WebAssembly 都按原样输出）。
- 本程序不再依赖 sherpa-onnx；`voicepad.exe` 旁边原来的 `sherpa-onnx-*.dll` 和 `onnxruntime.dll` 已经不需要，可以删掉。

### 基准怎么做的

`voicepad --bench-asr <wav>` 按 10ms 一帧喂进去，每帧取一次整段假设，量首字延迟、实时率、每帧最坏耗时。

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

- 云端 MiniMax 的识别接口只收完整音频文件，不接受音频流，所以云端模式下文字比声音滞后约 1–2 秒（连续不停说时最长约 3.5 秒）。用 `[tinyasr]` 本机识别就是边说边出字，首字约 34 ms。
- 编辑器基于 egui 的多行文本框，每次输入都会重排整篇文字。流式和空闲时不受文档大小影响（实测 50 万字仍 < 3 ms/帧），但大文档里打字会变慢：约 1 万字 7 ms/字，10 万字 76 ms/字。因此打开超过 2 MB 的文件会被拒绝，超过 100 KB 会提示「编辑可能变慢」。
- 本机修订用 `qwen2.5:1.5b`，逐字解释那种「八是数字的八……」收不回成一个词（0.5b / 1.5b 各测 3 次全失败），这类修订要换云端大模型。
- 修订首字延迟受模型与网络影响：本机 1.5b 常驻后每段 0.5–1.6 秒，云端 MiniMax 约 2–3 秒。
- `zh` 预置能认中文里的常见英文术语，不保证生僻词；纯英文音频用 `preset = "en"`。每次识别只接受一种语言，没有中英混合模式。
- tinyasr 的流式会话在 i7-1165G7 上实时率约 0.35、每 2–3 秒有一次约 270 ms 的刷新停顿；采集侧有 2.5 秒缓冲不会丢音，但文字刷新会一阵一阵的。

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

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
dir         = "C:/models/sherpa-onnx-streaming-zipformer-ctc-zh-int8-2025-06-30"
num_threads = 2
```

只填 `dir` 就够了，程序会在目录里找模型文件和 `tokens.txt`：

| `model` | 目录里的文件 | 说明 |
|---|---|---|
| `ctc` | `model*.onnx` + `tokens.txt` | 流式 Zipformer2 CTC，纯中文，最快 |
| `zipformer` | `encoder*.onnx` + `decoder*.onnx` + `joiner*.onnx` + `tokens.txt` | 流式 Zipformer，纯中文 |
| `paraformer` | `encoder*.onnx` + `decoder*.onnx` + `tokens.txt` | 流式 Paraformer，可选中英双语或粤语+英语+方言 |

有 int8 版本时优先用 int8。`voicepad --check-config` 会打印实际解析到的文件路径。

本机识别走的是 sherpa-onnx 的 C API（DLL 由构建脚本自动放到 exe 旁边），
不需要联网，也不消耗云端额度。

### 速度实测

本机是 i7-1165G7（4 核 8 线程，无独显，只能跑 CPU），5.6 秒中文音频：

| 模型 | 首字延迟 | 实时率 | 每帧 p50 | 每帧最大 |
|---|---|---|---|---|
| `streaming-zipformer-small-ctc-zh-int8-2025-04-01` | 21 ms | 0.030 | 0.06 ms | 20 ms |
| `streaming-zipformer-ctc-zh-int8-2025-06-30` | 76 ms | 0.107 | 0.15 ms | 37 ms |
| `streaming-zipformer-zh-int8-2025-06-30` | 82 ms | 0.127 | — | 38 ms |
| `streaming-paraformer-bilingual-zh-en` | 46 ms | 0.077 | 0.03 ms | 52 ms |
| `streaming-paraformer-trilingual-zh-cantonese-en` | 44 ms | 0.074 | 0.02 ms | 51 ms |

「实时率」是总耗时除以音频时长，0.1 表示 10 秒音频 1 秒算完。
「每帧」是处理 10ms 音频的耗时：中位数都在 0.1 ms 以内，偶尔的几十毫秒是分块解码，
被实时率的大余量吸收掉，不会积压。
用 `voicepad --bench-asr <wav>` 在自己机器上复测。

### 纯中文模型认不出英文

中文长音频（4 分半的演讲）上，四个模型的准确度基本一致，彼此字级差异只有 2.5–4.3%。

但遇到英文就不一样了：

| 音频 | `small-ctc`（纯中文） | `paraformer`（中英双语） |
|---|---|---|
| 全英文 | `<unk> <unk> <unk>…` | `hello this is a test of the open ai a p i…` |
| 中文后接英文 | `…全球金融动荡的表现<unk> <unk>…` | `…全球金融动荡的表现 hello this is a test of…` |

纯中文模型用的是字节级 BPE（Byte-level Byte Pair Encoding，把词拆成字节再合并，
词表小但覆盖任意字符），遇到不在词表里的英文就吐 `<unk>`。
只要会中英混说，就得用双语模型。

### 粤语只有 trilingual 模型认得出

| 音频 | `bilingual zh-en` | `trilingual zh-cantonese-en` |
|---|---|---|
| 粤语 | `姚某引知高旺在屋到海底回` | `有无人知道湾仔活道系点去` |
| 粤语 | `王海旺大兴搞农汤林海都当下楼啊` | `我喺黄大仙九龙塘联合道荡失楼` |

`trilingual` 还能认四川话、天津话、河南话这些方言，代价只比双语版慢一点点
（首字 44 ms、实时率 0.074，对比双语的 46 ms、0.077）。

所以默认给的是 `paraformer` + `trilingual` 模型：中文、粤语、英语、方言都认得，
首字 44 ms 已经够快。
纯中文场景（只说普通话、且要极致速度），可以换成 `ctc` +
`streaming-zipformer-small-ctc-zh-int8-2025-04-01`，首字 21 ms、实时率 0.030。



## 保存

- 有未保存内容时每 3 秒自动落盘一次，每次语音定稿、按静音时也会立刻保存。
- 已经有文件名的文档会直接写回原文件；还没有文件名时写到程序旁边的 `autosave.txt`，下次启动自动恢复并提示「已恢复上次的内容」。
- 正常退出（关闭窗口且没有未保存内容）会清掉自动保存；强制结束进程留下的内容不会丢。
- 恢复时会一并带回上次的编码与换行风格。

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

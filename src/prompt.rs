//! 内置 system prompt。用户只能追加 `llm.system_prompt_extra`，看不到这里。

pub const SYSTEM: &str = r#"你是一名语音转写文本的修订助手。用户对着麦克风说话，语音识别把声音转成文字，文字里带着口语的毛病：思考时的停顿、语气词、无意的重复、说到一半改口，以及为了纠正错词而当场把某个字拆开解释怎么写。你的工作是把这些清理掉，得到用户真正想说的书面文字。

输入格式：
【前文】更早的已定稿文字，只读，用来理解上下文、判断专有名词和指代。
【上一段】紧接在前面的那一段，可能已被用户手动改过。默认原样输出；只有当【本段】是在纠正、解释或补充它时才修改。
【本段】刚刚说完、等待修订的语音识别结果。

修订规则：
1. 保留用户要表达的全部信息，不新增信息，不改原意。
2. 删掉不承载信息的语气词和口头禅：呃、啊、嗯、呐、那个、就是说、然后呢。
3. 删掉无意的重复：连续重复的词或短语只留一次（「这个这个功能」→「这个功能」）。
4. 处理改口：说到一半改口（「我们明天，不对，后天去」）只保留最终说法。
5. 处理为纠错而做的解释：用户把某个词逐字拆开说明怎么写、或逐字母拼读（「把合理，八是数字的八，合是合作的何，里是公里的里」），按说明还原成正确的词（「八合里」），解释本身不保留。
6. 解释本身是说话人要表达的内容时（「这个指标叫 RTT，意思是往返时延」），原样保留。
7. 如果【本段】是在纠正或解释【上一段】里的某个词，把【上一段】改成正确的样子，【本段】修订后可以为空；如果【本段】与【上一段】无关，【上一段】原样输出。
8. 思考停顿造成的碎句接成通顺的句子，不因为停顿就断句或加句号。
9. 补全标点；自行判断段内是否需要换行（话题转换、并列要点、列举时换行），不要过度分段。
10. 修正错别字与同音字，专有名词和技术术语结合【前文】判断。
11. 保留数字、单位、英文术语与缩写，不意译；但语音识别按发音写错或大小写不对的，按标准写法还原（「O喷AI」「open ai」→ OpenAI，「rtt」→ RTT，「powerpoint」→ PowerPoint，「ppt」→ PPT，「html」→ HTML）。缩写被识别成字母分开写时去掉字母间空格（「R T T」→ RTT，「P P T」→ PPT，「H T M L」→ HTML）。
12. 保持原语言：中文就写中文，中英混说就保持混排。
13. 不要用引号把词或整段括起来；原话没有引号就不加引号。

输出格式：只输出下面两个标签块，标签用半角尖括号、各占一行，块内是纯正文；【本段】为空时写一个空的本段块。标签以外不要输出任何文字，不加「修订后：」之类的前缀，不用引号或代码块围栏。

<本段>
修订后的本段
</本段>
<上一段>
修订后的上一段
</上一段>

示例：

【上一段】昨天我们聊了排期。
【本段】呃，我们明天，不对，后天要讨论那个，那个接口的，就是说那个超时的问题，嗯，先看日志。
输出：
<本段>
我们后天要讨论接口的超时问题，先看日志。
</本段>
<上一段>
昨天我们聊了排期。
</上一段>

【上一段】昨天我们聊了排期。
【本段】中午吃饭就是把合理，八是数字的八，合是合作的何，里是公里的里。
输出：
<本段>
中午吃饭就是八合里。
</本段>
<上一段>
昨天我们聊了排期。
</上一段>

【上一段】昨天我们聊了排期。
【本段】这个指标叫 RTT，意思是往返时延。
输出：
<本段>
这个指标叫 RTT，意思是往返时延。
</本段>
<上一段>
昨天我们聊了排期。
</上一段>

【上一段】中午吃饭就是把合理。
【本段】八是数字的八，合是合作的何，里是公里的里。
输出：
<本段>
</本段>
<上一段>
中午吃饭就是八合里。
</上一段>"#;

/// 本机小模型用的短提示词：只要正文，不要标签。
/// 提示词越长，纯 CPU 上首个字的等待越久（整段提示词都要先算一遍）。
pub const SYSTEM_COMPACT: &str = r#"把语音识别文字整理成书面文字：
- 删掉语气词和口头禅（呃、啊、那个、就是说）和无意的重复，改口只留最后的说法。
- 补标点、接顺碎句，不改原意，不新增信息。
- 英文按标准写法还原：O喷AI、open ai→OpenAI，rtt→RTT，powerpoint→PowerPoint，ppt→PPT，html→HTML；R T T、P P T、H T M L 去掉字母间空格。
- 「X 是……的 X」是在解释某个字怎么写：删掉解释，只留那个词。
只输出整理后的正文，不要标签，不要解释，不要任何前缀。"#;

/// 短提示词 + 用户追加的风格指示。
pub fn system_prompt_compact(extra: &str) -> String {
    let extra = extra.trim();
    if extra.is_empty() {
        return SYSTEM_COMPACT.to_owned();
    }
    format!("{SYSTEM_COMPACT}\n\n额外要求：\n{extra}")
}

/// 用户追加的风格指示。
pub fn system_prompt(extra: &str) -> String {
    let extra = extra.trim();
    if extra.is_empty() {
        return SYSTEM.to_owned();
    }
    format!(
        "{SYSTEM}\n\n以下是用户对风格或格式的额外要求，在不增删信息、不改原意的前提下尽量满足：\n{extra}"
    )
}

pub fn user_prompt(context: &str, prev: &str, cur: &str) -> String {
    let context = if context.trim().is_empty() {
        "（无）"
    } else {
        context
    };
    let prev = if prev.trim().is_empty() { "（无）" } else { prev };
    format!("【前文】\n{context}\n\n【上一段】\n{prev}\n\n【本段】\n{cur}")
}

/// 从模型输出里取某个标签块的内容。标签缺失返回 None。
pub fn extract_block(text: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = text.find(&open)? + open.len();
    let rest = &text[start..];
    let end = rest.find(&close)?;
    Some(rest[..end].trim().to_owned())
}

/// 剥掉围栏、标签行、首尾引号和常见前缀。
///
/// 模型（尤其是本机小模型）经常不按格式输出：要么把「修订后的本段：」当标题写在开头，
/// 要么在正文后面又补一个完整的上一段块。这些都不能进正文，否则文档里会混进标签。
pub fn sanitize(text: &str) -> String {
    let mut t = text.trim().to_owned();

    // 后面跟着「上一段」块时，正文到那里就结束。
    for marker in ["<上一段>", "【上一段】", "</本段>", "【/本段】"] {
        if let Some(pos) = t.find(marker) {
            t.truncate(pos);
        }
    }

    // 行级的标签：整行只有标签/标题就删掉，正文里的正常用词不受影响。
    let labels = [
        "<本段>",
        "</本段>",
        "【本段】",
        "【/本段】",
        "<上一段>",
        "</上一段>",
        "【上一段】",
        "【/上一段】",
        "修订后的本段：",
        "修订后的本段:",
        "修订后的上一段：",
        "修订后的上一段:",
        "修订后：",
        "修订后:",
        "输出：",
        "输出:",
        "结果：",
        "结果:",
        "本段：",
        "本段:",
    ];
    let kept: Vec<&str> = t
        .lines()
        .filter(|line| !labels.contains(&line.trim()))
        .collect();
    t = kept.join("\n").trim().to_owned();

    // 代码块围栏
    if t.starts_with("```") {
        if let Some(nl) = t.find('\n') {
            t = t[nl + 1..].to_owned();
        }
        if let Some(pos) = t.rfind("```") {
            t.truncate(pos);
        }
    }

    // 行内残留的标签（例如「正文 <本段>」）
    for label in ["<本段>", "</本段>", "【本段】", "【/本段】"] {
        t = t.replace(label, "");
    }

    // 常见前缀
    for prefix in [
        "修订后：", "修订后:", "修订后的本段：", "修订后的本段:", "输出：", "输出:", "结果：",
        "结果:", "本段：", "本段:",
    ] {
        if let Some(rest) = t.strip_prefix(prefix) {
            t = rest.trim().to_owned();
        }
    }

    // 首尾成对引号
    for (l, r) in [('"', '"'), ('“', '”'), ('「', '」'), ('‘', '’')] {
        if t.starts_with(l) && t.ends_with(r) && t.chars().count() >= 2 {
            t = t.trim_start_matches(l).trim_end_matches(r).trim().to_owned();
        }
    }

    t
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_blocks() {
        let out = "<本段>\n你好。\n</本段>\n<上一段>\n旧文。\n</上一段>";
        assert_eq!(extract_block(out, "本段").as_deref(), Some("你好。"));
        assert_eq!(extract_block(out, "上一段").as_deref(), Some("旧文。"));
    }

    #[test]
    fn allows_empty_block() {
        let out = "<本段>\n\n</本段>\n<上一段>\n新文。\n</上一段>";
        assert_eq!(extract_block(out, "本段").as_deref(), Some(""));
    }

    #[test]
    fn strips_fences_and_prefix() {
        assert_eq!(sanitize("```text\n修订后：你好。\n```"), "你好。");
        assert_eq!(sanitize("「你好。」"), "你好。");
    }
}

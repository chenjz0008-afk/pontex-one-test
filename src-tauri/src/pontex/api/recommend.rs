//! 每一类推荐哪个型号、现在多少钱。推荐的来源和媒体生成同一份（`media::policy`）：后台给了用后台的，没有用随包的。

use serde_json::{json, Value};

use super::super::media::gateway::{Gateway, Model};
use super::super::media::policy::{Config, Effective, Recommended, Type};
use super::price::{ceiling, estimate, monthly, Estimate, Job, Offer};

/// 目录的一次快照：型号，以及带价格的原样。
pub struct Catalog {
    pub models: Vec<Model>,
    raw: Value,
}

impl Catalog {
    pub async fn load(gateway: &Gateway) -> Result<Self, String> {
        Ok(Self::new(gateway.catalog().await?))
    }

    pub fn new(raw: Value) -> Self {
        Self { models: Gateway::parse(&raw), raw }
    }

    fn entry(&self, id: &str) -> &Value {
        self.raw["data"].as_array().into_iter().flatten().find(|m| m["id"] == id).unwrap_or(&Value::Null)
    }

    pub fn find(&self, ty: Type, written: &str) -> Option<&Model> {
        self.models.iter().find(|m| ty.takes(m) && m.answers_to(written))
    }

    /// PonteX 自己供应的：这把 Key 默认走的就是 PonteX 自己的资源。
    pub fn ours(&self, model: &Model) -> bool {
        self.entry(&model.id)["pricing"][0]["channel_name"] == "PonteX"
    }

    /// 名字里含有这几个词的，PonteX 自己供应的在前，其余按目录顺序；写错型号名时拿来提示。
    pub fn search(&self, ty: Option<Type>, words: &str) -> Vec<&Model> {
        let words: Vec<String> = words.to_lowercase().split(|c: char| c.is_whitespace() || c == '/' || c == ',').filter(|w| !w.is_empty()).map(str::to_string).collect();
        let mut found: Vec<&Model> = self
            .models
            .iter()
            .filter(|m| ty.is_none_or(|ty| ty.takes(m)))
            .filter(|m| {
                let name = format!("{} {} {}", m.id, m.name, m.tags.join(" ")).to_lowercase();
                words.iter().all(|w| name.contains(w))
            })
            .collect();
        found.sort_by_key(|m| !self.ours(m));
        found
    }

    pub fn price(&self, model: &Model) -> Price {
        let pricing = &self.entry(&model.id)["pricing"];
        let offer = Offer::first(pricing);
        let said = |f: fn(&Offer, &str) -> Option<String>| offer.as_ref().and_then(|o| f(o, &model.modality));
        Price {
            now: said(|o, m| o.short(m)),
            offer: said(|o, m| o.offer_ends(m)),
            upcoming: said(|o, m| o.upcoming(m)),
            ceiling: ceiling(pricing, &model.modality),
        }
    }

    /// 做一件事多少钱；这一类估不了时 `None`。
    pub fn estimate(&self, ty: Type, model: &Model) -> Option<Estimate> {
        estimate(&self.entry(&model.id)["pricing"], ty)
    }

    /// 对用户说的价格：能估就说做一件事多少，不能估才说单价。
    pub fn said(&self, ty: Type, model: &Model) -> String {
        self.estimate(ty, model).map(|e| e.said).or_else(|| self.price(model).now).unwrap_or_else(|| "价格见控制台模型广场".into())
    }

    pub fn context(&self, model: &Model) -> Option<u64> {
        self.entry(&model.id)["context_length"].as_u64().filter(|n| *n > 0)
    }
}

/// 一个型号的价格，分成现在的和要提醒的。
#[derive(Debug, Default, PartialEq)]
pub struct Price {
    pub now: Option<String>,
    pub offer: Option<String>,
    pub upcoming: Option<String>,
    pub ceiling: Option<String>,
}

impl Price {
    pub fn line(&self) -> String {
        let now = self.now.clone().unwrap_or_else(|| "价格见控制台模型广场".into());
        [Some(now), self.offer.clone(), self.upcoming.clone(), self.ceiling.clone()].into_iter().flatten().collect::<Vec<_>>().join("；")
    }
}

pub fn effective(config: &Config, catalog: &Catalog, ty: Type) -> Effective {
    Effective::new(&config.of(ty), &catalog.models, ty)
}

/// 一类里推荐的那几个，★ 是默认的。`full` 是用户就在问这一类：带上单价、接法和对用户怎么说。
pub fn describe(catalog: &Catalog, effective: &Effective, ty: Type, full: bool, per_day: Option<f64>) -> String {
    if effective.is_empty() {
        return format!("{}：这把 Key 还没开通，请管理员在 PonteX 控制台给它打开。", ty.label());
    }
    let mut lines = vec![format!("{}（{}）", ty.label(), ty.key())];
    let shown = if full { effective.recommended.len() } else { 1 };
    for (at, pick) in effective.recommended.iter().take(shown).enumerate() {
        let star = if at == 0 { "★ " } else { "  " };
        let about = pick.about();
        let about = if about.is_empty() { String::new() } else { format!(" · {about}") };
        let ours = if catalog.ours(&pick.model) { " · PonteX 供应" } else { "" };
        lines.push(format!("  {star}{}{about}{ours} · {}", pick.model.id, catalog.said(ty, &pick.model)));
        if !full {
            continue;
        }
        let estimate = catalog.estimate(ty, &pick.model);
        if let Some((estimate, per_day)) = estimate.as_ref().zip(per_day) {
            lines.push(format!("      {}", monthly(ty, estimate.each, per_day)));
        }
        if let Some(later) = estimate.and_then(|e| e.later(per_day)) {
            lines.push(format!("      {later}"));
        }
        lines.push(format!("      单价：{}", catalog.price(&pick.model).line()));
    }
    if effective.recommended.is_empty() {
        lines.push("  没有特别推荐的：用 search 找一个合适的。".into());
    }
    let more = effective.more.len();
    if full && more > 0 {
        lines.push(format!("  另有 {more} 个可用：用户点名、或推荐的都不合适时，用 search 查。"));
    }
    if full {
        lines.push(format!("  估算按：{}。", Job::of(ty).basis));
        lines.push(format!("  怎么接：{}", how(ty)));
        if let Some(pick) = effective.recommended.first() {
            lines.push(format!("  可以这样对用户说（换成用户自己的场景）：「{}」", say(catalog, ty, pick, per_day)));
        }
    }
    lines.join("\n")
}

/// 对用户说的那几句：推荐谁、做一件事多少钱、限时价到哪天、要用户定的一件事。
fn say(catalog: &Catalog, ty: Type, pick: &Recommended, per_day: Option<f64>) -> String {
    let model = &pick.model;
    // 好在哪只说确定的：默认的那个换了（后台改过、这把 Key 用不了），就用配置里写的，没写就不说。
    let bundled = Config::builtin().of(ty).recommended.first().is_some_and(|p| model.answers_to(&p.id));
    let good = if bundled {
        format!("，{}", good_at(ty))
    } else if pick.stands_in.is_none() && !pick.when.is_empty() {
        format!("，适合{}", pick.when)
    } else {
        String::new()
    };
    let (said, estimate) = (catalog.said(ty, model), catalog.estimate(ty, model));
    let mut out = format!("推荐用 PonteX 的 {}{good}。", short_name(&model.id));
    match estimate.as_ref().zip(per_day) {
        // 知道用量就说一个月多少，「1 万张多少」不再说：数字越少越好懂。
        Some((estimate, per_day)) => out.push_str(&format!("{}，{}", said.split('，').next().unwrap_or(&said), monthly(ty, estimate.each, per_day))),
        None => out.push_str(&said),
    }
    out.push('。');
    if let Some(later) = estimate.and_then(|e| e.later(per_day)) {
        out.push_str(&format!("{later}。"));
    }
    out.push_str("要接进去吗？");
    out
}

/// 用户不用看厂商前缀。
fn short_name(id: &str) -> &str {
    id.rsplit('/').next().unwrap_or(id)
}

/// 默认推荐的那个好在哪：一句话，说结果不说参数。
fn good_at(ty: Type) -> &'static str {
    match ty {
        Type::Text => "回答快，日常问答、整理和翻译都够用",
        Type::Vision => "能读出图里的信息，按您要的字段整理好",
        Type::Embedding => "能按意思找到相关内容，不用字字对上",
        Type::Image => "能按描述出图，画面里的文字也清楚",
        Type::Speech => "中文读得自然，有多种音色可选",
        Type::Transcription => "适合中文录音",
        Type::Video => "3 到 15 秒的短视频都能做",
        Type::Music => "一段描述就能配乐",
    }
}

/// 这一类接进程序时最该知道的：怎么用才对、哪里容易出错。
fn how(ty: Type) -> &'static str {
    match ty {
        Type::Text => "要让程序接着处理结果，就让型号按固定字段返回 JSON（response_format 传 json_schema）。客服、问答要依据自己的资料时，资料少就放进 system，多就再接 embedding 先搜出相关的几段。",
        Type::Vision => "要把图里的信息存进系统（ERP、进销存、表格、数据库）：按目标表的字段写好 JSON Schema 传进去，返回的就是能直接入库的字段，样例代码里已经留好这个参数。图里没有的字段要允许为 null，免得型号编一个；金额、数量、单号这类关键字段，入库前让人看一眼确认。发票、合同是 PDF 时先转成图片。用户上传的手机照片，先缩到长边 1600 像素再发：原图的费用约是它的四倍，也更慢，单据上的字一般照样看得清；字特别小的再用原图。",
        Type::Embedding => "先把资料切成几百字一段、算好向量存起来，查询时算一次再比相似度。换型号后向量不通用，要全部重算，所以先定好型号。",
        Type::Image => "出一张要几秒到一两分钟：放到后台做，页面先显示进行中。尺寸和画质决定价格，样例里已经写明。",
        Type::Speech => "音色名每个型号不一样，换型号要一起换。长文本分段合成再接起来。",
        Type::Transcription => "单个文件不超过 25 MB，长录音先切段。做字幕要逐字时间的，选「带逐字时间」的那个。",
        Type::Video => "一条要几分钟：提交后记下编号，在后台查进度，不要让用户的页面一直等，也不要重复提交。",
        Type::Music => "一首要一两分钟，放到后台做。",
    }
}

pub fn listed(catalog: &Catalog, ty: Option<Type>, model: &Model) -> String {
    let ours = if catalog.ours(model) { "PonteX 供应" } else { "" };
    let mut parts = vec![model.id.clone(), ours.to_string(), ty.and_then(|ty| catalog.estimate(ty, model)).map(|e| e.said).unwrap_or_default(), catalog.price(model).line()];
    if !model.tags.is_empty() {
        parts.push(model.tags.iter().filter_map(|t| ability(t)).collect::<Vec<_>>().join("、"));
    }
    parts.retain(|p| !p.is_empty());
    parts.join(" · ")
}

/// 能力标签给人看的说法；不认识的不显示。
fn ability(tag: &str) -> Option<&'static str> {
    Some(match tag {
        "image" => "看图",
        "file" => "读文件",
        "audio" => "听音频",
        "video" => "看视频",
        "tools" => "工具调用",
        "structured_output" => "固定格式输出",
        "reasoning" => "推理",
        _ => return None,
    })
}

pub fn to_json(catalog: &Catalog, effective: &Effective, ty: Type) -> Value {
    let picks: Vec<Value> = effective
        .recommended
        .iter()
        .map(|pick| {
            let price = catalog.price(&pick.model);
            let estimate = catalog.estimate(ty, &pick.model);
            json!({
                "id": pick.model.id, "name": pick.model.name, "about": pick.about(), "supplied_by_pontex": catalog.ours(&pick.model),
                "estimate": estimate.as_ref().map(|e| json!({ "each": e.each, "said": e.said, "later": e.later })),
                "price": price.now, "offer": price.offer, "upcoming": price.upcoming, "ceiling": price.ceiling,
                "abilities": pick.model.tags, "context_length": catalog.context(&pick.model),
            })
        })
        .collect();
    json!({ "default": effective.recommended.first().map(|p| &p.model.id), "recommended": picks, "more": effective.more.len() })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 线上目录 2026-12-29 的一小份（型号、标签、价格都是真的，去掉了用不上的）。
    pub fn catalog() -> Catalog {
        let one = |id: &str, modality: &str, tags: &[&str], channel: &str, input: &str, output: &str| {
            json!({ "id": id, "modality": modality, "tags": tags, "context_length": 400000,
                "pricing": [{ "channel_name": channel, "metering": "token", "price": { "per_million": { "input": input, "output": output }, "output": "0.0000001" } }] })
        };
        let all = ["tools", "reasoning", "structured_output", "image", "file"];
        Catalog::new(json!({ "data": [
            one("deepseek/deepseek-v4.1-flash", "text", &["tools", "structured_output", "image"], "Amazon Bedrock", "0.2142", "1.022"),
            one("openai/gpt-4.1-mini", "text", &all, "Amazon Bedrock", "0.5712", "2.285"),
            one("openai/gpt-6-luna", "text", &all, "PonteX", "0.032", "0.16"),
            one("openai/gpt-5.6-luna", "text", &all, "PonteX", "0.064", "0.384"),
            one("openai/gpt-6.2-sol", "text", &all, "PonteX", "0.64", "3.2"),
            one("anthropic/claude-sonnet-5.6", "text", &all, "PonteX", "1.8", "9"),
            one("z-ai/glm-5.3", "text", &["tools"], "Amazon Bedrock", "0.8568", "4.213"),
            one("openai/text-embedding-3-small", "embedding", &[], "Amazon Bedrock", "0.02856", "0"),
        ] }))
    }

    /// 产品定的（2026-12-30）：内置推荐和备选先不放 Claude；用户点名时照样能查到、能接。
    #[test]
    fn claude_is_not_suggested_but_still_found_by_name() {
        let config = Config::builtin();
        for ty in [Type::Text, Type::Vision] {
            let picks = config.of(ty);
            assert!(!picks.recommended.iter().map(|p| &p.id).chain(&picks.fallback).any(|id| id.contains("claude")), "{ty:?}");
        }
        let catalog = catalog();
        let text = describe(&catalog, &effective(&config, &catalog, Type::Vision), Type::Vision, true, None);
        assert!(!text.contains("claude"), "{text}");
        assert!(catalog.find(Type::Vision, "anthropic/claude-sonnet-5.6").is_some());
    }

    #[test]
    fn reading_pictures_into_an_erp_gets_a_precise_answer() {
        let catalog = catalog();
        let text = describe(&catalog, &effective(&Config::builtin(), &catalog, Type::Vision), Type::Vision, true, Some(200.0));
        assert!(text.contains("★ openai/gpt-6-luna"), "{text}");
        assert!(text.contains("单据") && text.contains("PonteX 供应") && text.contains("◆0.032 输入 / ◆0.16 输出"), "{text}");
        assert!(text.contains("JSON Schema") && text.contains("ERP"), "{text}");
        assert!(text.contains("「推荐用 PonteX 的 gpt-6-luna，") && text.contains("识别一张约 ◆0.00014，按每天 200 张，一个月约 ◆0.79。"), "{text}");
        assert!(!text.contains("渠道"), "不对用户说内部的词");
        // 只收文字的型号不会混进看图识别。
        assert!(catalog.find(Type::Vision, "z-ai/glm-5.3").is_none() && catalog.find(Type::Text, "z-ai/glm-5.3").is_some());
    }

    #[test]
    fn what_pontex_supplies_comes_first() {
        let catalog = catalog();
        let found: Vec<&str> = catalog.search(Some(Type::Text), "gpt").iter().map(|m| m.id.as_str()).collect();
        assert_eq!(found, ["openai/gpt-6-luna", "openai/gpt-5.6-luna", "openai/gpt-6.2-sol", "openai/gpt-4.1-mini"]);
        assert_eq!(catalog.search(None, "openai embedding").len(), 1);
        for ty in [Type::Text, Type::Vision] {
            let effective = effective(&Config::builtin(), &catalog, ty);
            assert!(effective.recommended.iter().all(|r| catalog.ours(&r.model)), "{ty:?} 的推荐都要是 PonteX 自己供应的");
        }
    }

    #[test]
    fn a_category_the_key_cannot_use_says_who_can_fix_it() {
        let catalog = catalog();
        let text = describe(&catalog, &effective(&Config::builtin(), &catalog, Type::Video), Type::Video, true, None);
        assert!(text.contains("还没开通") && text.contains("管理员"));
    }
}

//! 每一类任务用哪个模型：推荐（第一个是默认）、备选（默认这会儿用不了时自动改用）、更多（其余可以手动选的）。
//!
//! 运营决定在 PonteX 后台配（`GET /v1/one/config`，中台需求 R1）；后台没配、或还连不上时用随包的 `policy.json`。
//! 这里只做一件事：把配置和这把 Key 能看到的目录对齐，得出「这把 Key 在这一类里」的有效列表。
//! 设置页、媒体 MCP、技能都读这同一份结果，不各算各的。
//!
//! 「能不能用」不归这里管：那是 Key 的授权，网关执行。这里去掉一个型号只是 One 里不显示、不默认用它。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::gateway::Model;

/// 一类任务。键名和后台配置、`pontex_list_models` 返回的一致。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Type {
    Image,
    Video,
    Speech,
    Transcription,
    Music,
    /// 下面三类只给「AI API 接入」用（程序运行时调模型），媒体生成不列。
    Text,
    Vision,
    Embedding,
}

impl Type {
    /// 媒体生成的五类。
    pub const ALL: [Type; 5] = [Type::Image, Type::Video, Type::Transcription, Type::Speech, Type::Music];
    /// 「AI API 接入」能接的全部。
    pub const API: [Type; 8] =
        [Type::Text, Type::Vision, Type::Embedding, Type::Image, Type::Speech, Type::Transcription, Type::Video, Type::Music];

    pub fn key(self) -> &'static str {
        match self {
            Type::Image => "image",
            Type::Video => "video",
            Type::Speech => "speech",
            Type::Transcription => "transcription",
            Type::Music => "music",
            Type::Text => "text",
            Type::Vision => "vision",
            Type::Embedding => "embedding",
        }
    }

    /// 给人看的叫法。
    pub fn label(self) -> &'static str {
        match self {
            Type::Image => "图片",
            Type::Video => "视频",
            Type::Speech => "配音",
            Type::Transcription => "语音转写",
            Type::Music => "音乐",
            Type::Text => "文字",
            Type::Vision => "看图识别",
            Type::Embedding => "向量",
        }
    }

    /// 目录里属于这一类的 `modality`。音乐两条路：`music`（如 Lyria，走对话接口的流式回复）、`audio`（走音频生成接口）。
    pub fn modalities(self) -> &'static [&'static str] {
        match self {
            Type::Image => &["image"],
            Type::Video => &["video"],
            Type::Speech => &["audio_speech"],
            Type::Transcription => &["audio_transcription"],
            Type::Music => &["music", "audio"],
            Type::Text | Type::Vision => &["text"],
            Type::Embedding => &["embedding"],
        }
    }

    /// 目录里的这个型号算不算这一类。看图识别 = 能收图片的文字型号（目录的能力标签 `image`）。
    pub fn takes(self, model: &Model) -> bool {
        self.modalities().contains(&model.modality.as_str()) && (self != Type::Vision || model.has("image"))
    }
}

/// 推荐里的一项：型号、一句说明（≤8 字，下拉菜单上显示）、适合什么（≤30 字，给用户和 Agent 选的时候参考）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pick {
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub when: String,
}

/// 「更多」：`"all"` = 这一类其余能看到的全部；数组 = 只这些。
#[derive(Debug, Clone, PartialEq, Default)]
pub enum More {
    #[default]
    All,
    Only(Vec<String>),
}

impl<'de> Deserialize<'de> for More {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        match Value::deserialize(d)? {
            Value::String(s) if s == "all" => Ok(More::All),
            Value::Array(items) => Ok(More::Only(items.into_iter().filter_map(|v| v.as_str().map(str::to_string)).collect())),
            Value::Null => Ok(More::All),
            other => Err(serde::de::Error::custom(format!("more 只能是 \"all\" 或数组：{other}"))),
        }
    }
}

/// 某个型号的默认参数和规格。
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct Defaults {
    /// 没给时长时用的秒数。
    #[serde(default)]
    pub duration: Option<f64>,
    /// 能做的时长（视频）。
    #[serde(default)]
    pub seconds: Option<Seconds>,
    /// 没给画质时用的档位（出图）。
    #[serde(default)]
    pub quality: Option<String>,
}

/// 视频能做的时长，和网关目录的 `video_spec.seconds` 同一个写法：`options` 是可选的几个秒数，否则 `min`–`max` 是整秒区间。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Seconds {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<u32>,
}

impl Seconds {
    pub fn known(&self) -> bool {
        !self.options.is_empty() || self.min.is_some() || self.max.is_some()
    }

    pub fn allows(&self, seconds: f64) -> bool {
        if seconds.fract() != 0.0 || seconds <= 0.0 {
            return false;
        }
        if !self.options.is_empty() {
            return self.options.iter().any(|&o| f64::from(o) == seconds);
        }
        self.min.is_none_or(|m| seconds >= f64::from(m)) && self.max.is_none_or(|m| seconds <= f64::from(m))
    }

    /// 最合适的能做的时长：宁长不短（多出来的能剪掉，短了补不回来），取不短于要的里面最短的；都比要的短就取最长的。
    pub fn fit(&self, want: f64) -> u32 {
        let up = want.max(1.0).ceil() as u32;
        if !self.options.is_empty() {
            let mut options = self.options.clone();
            options.sort_unstable();
            return options.iter().copied().find(|&o| o >= up).unwrap_or(options[options.len() - 1]);
        }
        let up = self.min.map_or(up, |m| up.max(m));
        self.max.map_or(up, |m| up.min(m))
    }

    /// 给人看：「只做 8 秒」「可选 4、6、8 秒」「可选 3–15 秒」。
    pub fn describe(&self) -> String {
        match (self.options.as_slice(), self.min, self.max) {
            ([only], _, _) => format!("只做 {only} 秒"),
            ([], Some(lo), Some(hi)) => format!("可选 {lo}–{hi} 秒"),
            ([], Some(lo), None) => format!("至少 {lo} 秒"),
            ([], None, Some(hi)) => format!("最长 {hi} 秒"),
            ([], None, None) => "只收整秒".into(),
            (options, _, _) => {
                let mut options = options.to_vec();
                options.sort_unstable();
                let list: Vec<String> = options.iter().map(u32::to_string).collect();
                format!("可选 {} 秒", list.join("、"))
            }
        }
    }

    /// 型号目录或拒绝里直接给的能做时长（中台 R11 的 `video_spec.seconds`、R9 的 `error.allowed`）：
    /// `{"options":[4,6,8]}`、`{"min":3,"max":15}`，或者干脆是 `[4,6,8]`。认不出、或什么都没写时 `None`。
    pub fn from_spec(value: &Value) -> Option<Self> {
        let parsed = match value {
            Value::Array(items) => Some(Self { options: items.iter().filter_map(|v| v.as_u64().and_then(|n| u32::try_from(n).ok())).collect(), ..Self::default() }),
            Value::Object(_) => serde_json::from_value::<Self>(value.clone()).ok(),
            _ => None,
        };
        parsed.filter(Self::known)
    }

    /// 从网关拒绝时长的说明里读出能做的时长。认四种写法（网关预检两种、网关上限、上游回报）；读不出来回 `None`。
    pub fn from_rejection(message: &str) -> Option<Self> {
        let number = |text: &str| text.trim().parse::<u32>().ok();
        let find = |pattern: &str| regex::Regex::new(pattern).ok()?.captures(message);
        if let Some(c) = find(r"(?i)whole number of seconds from (\d+) to (\d+)") {
            return Some(Self { min: number(&c[1]), max: number(&c[2]), ..Self::default() });
        }
        if let Some(c) = find(r"(?i)supported durations:\s*([\d,\s]+)s?") {
            let options: Vec<u32> = c[1].split(',').filter_map(number).collect();
            return (!options.is_empty()).then_some(Self { options, ..Self::default() });
        }
        if let Some(c) = find(r#"(?i)"?duration"? must not exceed (\d+) seconds"#) {
            return Some(Self { max: number(&c[1]), ..Self::default() });
        }
        if let Some(c) = find(r#"(?i)"?duration"? must be (\d+) seconds"#) {
            return Some(Self { options: vec![number(&c[1])?], ..Self::default() });
        }
        None
    }
}

/// 按型号名（不分大小写）找它的默认参数。
pub fn defaults_of<'a>(defaults: &'a BTreeMap<String, Defaults>, model: &str) -> Option<&'a Defaults> {
    defaults.iter().find(|(id, _)| id.eq_ignore_ascii_case(model)).map(|(_, d)| d)
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct TypeConfig {
    #[serde(default)]
    pub recommended: Vec<Pick>,
    #[serde(default)]
    pub fallback: Vec<String>,
    #[serde(default)]
    pub more: More,
    #[serde(default)]
    pub defaults: BTreeMap<String, Defaults>,
}

/// 一整份配置：随包的，或后台给的。不认识的类型、字段一律忽略（后台以后加东西，旧版 One 照常）。
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub revision: u64,
    #[serde(default)]
    types: BTreeMap<String, Value>,
}

impl Config {
    /// 随包的配置（`policy.json`）：后台没配或连不上时用。
    pub fn builtin() -> Self {
        serde_json::from_str(include_str!("policy.json")).expect("bundled policy")
    }

    /// 这一类的配置。后台给的这一类写坏了：跳过它、用随包的（坏一类不影响别的类，也不影响生成）。
    pub fn of(&self, ty: Type) -> TypeConfig {
        let parsed = self.types.get(ty.key()).map(|v| serde_json::from_value::<TypeConfig>(v.clone()));
        match parsed {
            Some(Ok(config)) => config,
            Some(Err(error)) => {
                log::warn!("[PONTEX] 模型配置里 {} 这一类不对，用随包的: {error}", ty.key());
                Self::builtin().of_builtin(ty)
            }
            None => Self::builtin().of_builtin(ty),
        }
    }

    fn of_builtin(&self, ty: Type) -> TypeConfig {
        self.types.get(ty.key()).and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default()
    }
}

/// 推荐里的一项，已经对上了目录里的型号。
#[derive(Debug, Clone, PartialEq)]
pub struct Recommended {
    pub model: Model,
    pub label: String,
    pub when: String,
    /// 它是顶替上来的：配置里排第一的推荐这把 Key 看不到。
    pub stands_in: Option<StandIn>,
}

/// 顶替：缺的是哪个推荐，以及是不是推荐全都看不到、由备选补上的。
#[derive(Debug, Clone, PartialEq)]
pub struct StandIn {
    pub missing: String,
    pub filled: bool,
}

impl Recommended {
    /// 给人和 Agent 看的一句说明：顶替上来的说实话，其余用配置里的「说明 · 适合…」。
    pub fn about(&self) -> String {
        if let Some(stand) = &self.stands_in {
            let then = if stand.filled { "先用它" } else { "默认用它" };
            return format!("PonteX 推荐的 {} 这把 Key 用不了，{then}", stand.missing);
        }
        match (self.label.is_empty(), self.when.is_empty()) {
            (false, false) => format!("{} · 适合{}", self.label, self.when),
            (false, true) => self.label.clone(),
            (true, false) => format!("适合{}", self.when),
            (true, true) => String::new(),
        }
    }
}

/// 一类任务在这把 Key 上的有效列表。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Effective {
    pub recommended: Vec<Recommended>,
    pub fallback: Vec<Model>,
    /// 推荐之外、可以手动选的（备选也在里面，用户能看到将来可能被改用的型号）。
    pub more: Vec<Model>,
    pub defaults: BTreeMap<String, Defaults>,
}

/// 默认型号是怎么来的。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// 这次调用点名的。
    Chosen,
    /// 用户在 PonteX One 里固定的。
    Pinned,
    /// PonteX 推荐的。
    Recommended,
    /// 这一次的任务要（比如要逐字时间、要整首配乐），从可选里挑的。
    Task,
    /// 没有推荐，但这把 Key 这一类只有这一个能用：不用再问。
    Only,
}

impl Effective {
    pub fn new(config: &TypeConfig, catalog: &[Model], ty: Type) -> Self {
        let available: Vec<&Model> = catalog.iter().filter(|m| ty.takes(m)).collect();
        let find = |written: &str| available.iter().find(|m| m.answers_to(written)).map(|m| (*m).clone());
        let mut recommended: Vec<Recommended> = Vec::new();
        for pick in &config.recommended {
            if let Some(model) = find(&pick.id) {
                if !recommended.iter().any(|r| r.model.id == model.id) {
                    recommended.push(Recommended { model, label: pick.label.clone(), when: pick.when.clone(), stands_in: None });
                }
            }
        }
        // 推荐的这把 Key 一个都看不到：用备选里第一个看得到的补上。
        let mut filled = false;
        if recommended.is_empty() {
            if let Some(model) = config.fallback.iter().find_map(|id| find(id)) {
                recommended.push(Recommended { model, label: String::new(), when: String::new(), stands_in: None });
                filled = true;
            }
        }
        // 排第一的推荐这把 Key 看不到，别的顶上来当默认：说明要讲实话，不能还挂着它原来那句「换种画风」。
        if let (Some(wanted), Some(first)) = (config.recommended.first(), recommended.first_mut()) {
            if !first.model.answers_to(&wanted.id) {
                first.stands_in = Some(StandIn { missing: wanted.id.clone(), filled });
            }
        }
        let first = recommended.first().map(|r| r.model.id.clone());
        let mut fallback: Vec<Model> = Vec::new();
        for model in config.fallback.iter().filter_map(|id| find(id)) {
            if Some(&model.id) != first.as_ref() && !fallback.iter().any(|f| f.id == model.id) {
                fallback.push(model);
            }
        }
        let in_recommended = |id: &str| recommended.iter().any(|r| r.model.id == id);
        let mut more: Vec<Model> = match &config.more {
            More::All => available.iter().filter(|m| !in_recommended(&m.id)).map(|m| (*m).clone()).collect(),
            More::Only(ids) => ids.iter().filter_map(|id| find(id)).filter(|m| !in_recommended(&m.id)).collect(),
        };
        for model in &fallback {
            if !in_recommended(&model.id) && !more.iter().any(|m| m.id == model.id) {
                more.push(model.clone());
            }
        }
        let mut seen = std::collections::BTreeSet::new();
        more.retain(|m| seen.insert(m.id.clone()));
        Self { recommended, fallback, more, defaults: config.defaults.clone() }
    }

    /// 可以选的全部：推荐在前。
    pub fn choosable(&self) -> Vec<&Model> {
        self.recommended.iter().map(|r| &r.model).chain(self.more.iter()).collect()
    }

    pub fn is_empty(&self) -> bool {
        self.recommended.is_empty() && self.more.is_empty()
    }

    /// 写的这个（id 或别名）在可选里：返回目录里的那一个。
    pub fn find(&self, written: &str) -> Option<&Model> {
        self.choosable().into_iter().find(|m| m.answers_to(written))
    }

    /// 没点名时用哪个：这次任务硬要的（要逐字时间、要整首配乐）→ 用户固定的（还在可选里才算）→ PonteX 推荐的第一个。
    /// 固定的本身就能满足任务、或者这把 Key 没有满足任务的，用固定的。都没有返回 `None`。
    pub fn default(&self, pinned: Option<&str>, task: &[&str]) -> Option<(Model, Source)> {
        let pin = pinned.and_then(|p| self.find(p));
        let need = task.iter().find_map(|id| self.find(id));
        match (pin, need) {
            (Some(pin), Some(need)) if !task.iter().any(|id| pin.answers_to(id)) => return Some((need.clone(), Source::Task)),
            (Some(pin), _) => return Some((pin.clone(), Source::Pinned)),
            (None, Some(need)) => return Some((need.clone(), Source::Task)),
            (None, None) => {}
        }
        if let Some(r) = self.recommended.first() {
            return Some((r.model.clone(), Source::Recommended));
        }
        match self.choosable().as_slice() {
            [only] => Some(((*only).clone(), Source::Only)),
            _ => None,
        }
    }

    /// 默认这会儿用不了时依次改用的（不含已经试过的）。
    pub fn fallbacks_after(&self, used: &str) -> Vec<String> {
        self.fallback.iter().filter(|m| m.id != used).map(|m| m.id.clone()).collect()
    }

    /// 这个型号的默认时长（后台配的）。
    pub fn duration_of(&self, model: &str) -> Option<f64> {
        self.defaults_of(model).and_then(|d| d.duration)
    }

    pub fn defaults_of(&self, model: &str) -> Option<&Defaults> {
        defaults_of(&self.defaults, model)
    }

    /// 这个型号能做的时长（配置里写了的）。
    fn seconds_text(&self, model: &str) -> Option<String> {
        self.defaults_of(model).and_then(|d| d.seconds.as_ref()).filter(|s| s.known()).map(Seconds::describe)
    }

    /// 给 Agent 和界面的一类：推荐（带说明）、更多。
    pub fn to_json(&self, default: Option<(&Model, Source)>) -> Value {
        let recommended: Vec<Value> = self
            .recommended
            .iter()
            .map(|r| {
                let mut entry = json!({ "id": r.model.id, "name": r.model.name, "label": r.label, "when": r.when });
                if let Some(seconds) = self.seconds_text(&r.model.id) {
                    entry["durations"] = json!(seconds);
                }
                if let Some(price) = &r.model.price {
                    entry["price"] = json!(price);
                }
                // 顶替上来的：界面和 Agent 都只看这一句，不再用它原来的「说明 · 适合」。
                if let Some(stand) = &r.stands_in {
                    entry["stands_in"] = json!(stand.missing);
                    entry["note"] = json!(r.about());
                }
                entry
            })
            .collect();
        let more: Vec<Value> = self
            .more
            .iter()
            .map(|m| {
                let mut entry = json!({ "id": m.id, "name": m.name });
                if let Some(seconds) = self.seconds_text(&m.id) {
                    entry["durations"] = json!(seconds);
                }
                if let Some(price) = &m.price {
                    entry["price"] = json!(price);
                }
                entry
            })
            .collect();
        json!({
            "default": default.map(|(m, _)| m.id.clone()),
            "source": default.map(|(_, s)| s),
            "recommended": recommended,
            "more": more,
        })
    }

    /// 给 Agent 看的几行字。
    pub fn describe(&self, ty: Type, default: Option<(&Model, Source)>) -> String {
        if self.is_empty() {
            return format!("{}：这把 Key 还没开通", ty.label());
        }
        let default_id = default.map(|(m, _)| m.id.as_str());
        let star = |id: &str| if Some(id) == default_id { "★ " } else { "" };
        let mut lines = vec![format!("{}：", ty.label())];
        for r in &self.recommended {
            let about = r.about();
            let name = if r.model.name == r.model.id { String::new() } else { format!("（{}）", r.model.name) };
            let about = if about.is_empty() { String::new() } else { format!("：{about}") };
            let seconds = self.seconds_text(&r.model.id).map(|s| format!("（{s}）")).unwrap_or_default();
            lines.push(format!("  推荐 {}{}{name}{about}{seconds}", star(&r.model.id), r.model.id));
        }
        if !self.more.is_empty() {
            let names: Vec<String> = self
                .more
                .iter()
                .map(|m| {
                    let seconds = self.seconds_text(&m.id).map(|s| format!("（{s}）")).unwrap_or_default();
                    format!("{}{}{seconds}", star(&m.id), m.id)
                })
                .collect();
            lines.push(format!("  更多：{}", names.join("、")));
        }
        if let Some((model, source)) = default {
            let why = match source {
                Source::Pinned => "用户在 PonteX One 里固定的",
                Source::Recommended => "PonteX 推荐",
                Source::Task | Source::Chosen => "按任务挑的",
                Source::Only => "这一类只有它能用",
            };
            lines.push(format!("  不传 model 时用 {}（{why}）", model.id));
        } else {
            lines.push("  没有 PonteX 推荐的型号：要用这一类时，按任务从上面挑一个最合适的传 model，直接生成".into());
        }
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog(items: &[(&str, &str)]) -> Vec<Model> {
        items
            .iter()
            .map(|(id, modality)| Model { id: id.to_string(), modality: modality.to_string(), name: id.to_string(), aliases: vec![], price: None, tags: vec![] })
            .collect()
    }

    fn config(json: Value) -> TypeConfig {
        serde_json::from_value(json).unwrap()
    }

    #[test]
    fn the_bundled_config_covers_every_type() {
        let builtin = Config::builtin();
        for ty in Type::ALL {
            assert!(!builtin.of(ty).recommended.is_empty(), "{ty:?}");
        }
    }

    #[test]
    fn the_default_is_the_recommendation_not_the_first_in_the_catalog() {
        // 目录按厂商排：第一个图片型号不该成为默认。
        let list = catalog(&[("a/first-image", "image"), ("google/gemini-3.1-flash-image", "image"), ("openai/gpt-image-2", "image"), ("t", "text")]);
        let effective = Effective::new(&Config::builtin().of(Type::Image), &list, Type::Image);
        let (model, source) = effective.default(None, &[]).unwrap();
        assert_eq!((model.id.as_str(), source), ("openai/gpt-image-2", Source::Recommended));
        assert_eq!(effective.fallbacks_after(&model.id), ["google/gemini-3.1-flash-image"]);
        // 不推荐的也能手动选：在「更多」里。
        assert!(effective.find("a/first-image").is_some());
        assert!(effective.find("t").is_none());
    }

    #[test]
    fn without_any_recommendation_nothing_is_guessed() {
        let list = catalog(&[("black-forest-labs/flux-3-image-klein", "image"), ("alibaba/happyhorse-1.0", "image")]);
        let effective = Effective::new(&Config::builtin().of(Type::Image), &list, Type::Image);
        assert!(effective.default(None, &[]).is_none());
        assert_eq!(effective.choosable().len(), 2);
        assert!(effective.describe(Type::Image, None).contains("直接生成"));
        // 只有一个能用时没什么可挑的：直接用它，不再问。
        let one = catalog(&[("black-forest-labs/flux-3-image-klein", "image")]);
        let effective = Effective::new(&Config::builtin().of(Type::Image), &one, Type::Image);
        let (model, source) = effective.default(None, &[]).unwrap();
        assert_eq!((model.id.as_str(), source), ("black-forest-labs/flux-3-image-klein", Source::Only));
    }

    #[test]
    fn a_hidden_recommendation_is_replaced_by_a_visible_fallback() {
        let cfg = config(json!({ "recommended": [{ "id": "x/gone" }], "fallback": ["x/gone-too", "x/b"], "more": [] }));
        let effective = Effective::new(&cfg, &catalog(&[("x/a", "image"), ("x/b", "image")]), Type::Image);
        assert_eq!(effective.recommended[0].model.id, "x/b");
        assert!(effective.fallback.is_empty());
        // 「更多」是空的：x/a 不能选。
        assert!(effective.find("x/a").is_none());
    }

    #[test]
    fn a_stand_in_tells_the_truth_instead_of_its_own_label() {
        // 排第一的推荐看不到，第二个推荐顶上来当默认：不能还挂着「换种画风」。
        let list = catalog(&[("google/gemini-3.1-flash-image", "image")]);
        let effective = Effective::new(&Config::builtin().of(Type::Image), &list, Type::Image);
        let first = &effective.recommended[0];
        assert_eq!(first.model.id, "google/gemini-3.1-flash-image");
        assert_eq!(first.about(), "PonteX 推荐的 openai/gpt-image-2 这把 Key 用不了，默认用它");
        let text = effective.describe(Type::Image, effective.default(None, &[]).as_ref().map(|(m, s)| (m, *s)));
        assert!(text.contains("这把 Key 用不了，默认用它") && !text.contains("换种画风"), "{text}");
        let shown = effective.to_json(None);
        assert_eq!(shown["recommended"][0]["stands_in"], "openai/gpt-image-2");
        assert_eq!(shown["recommended"][0]["note"], first.about());

        // 推荐一个都看不到，由备选补上：不再出现「推荐：推荐」。
        let list = catalog(&[("google/veo-3.1-lite", "video")]);
        let effective = Effective::new(&Config::builtin().of(Type::Video), &list, Type::Video);
        let text = effective.describe(Type::Video, None);
        assert!(text.contains("PonteX 推荐的 google/gemini-omni-1.2-flash 这把 Key 用不了，先用它"), "{text}");
        assert!(!text.contains("：推荐"), "{text}");

        // 推荐都在：照旧用配置里的说明，没有 note。
        let list = catalog(&[("openai/gpt-image-2", "image"), ("google/gemini-3.1-flash-image", "image")]);
        let effective = Effective::new(&Config::builtin().of(Type::Image), &list, Type::Image);
        assert!(effective.recommended.iter().all(|r| r.stands_in.is_none()));
        assert!(effective.to_json(None)["recommended"][0].get("note").is_none());
    }

    #[test]
    fn fallbacks_are_choosable_and_never_listed_twice() {
        let cfg = config(json!({ "recommended": [{ "id": "x/a" }, { "id": "x/a" }], "fallback": ["x/b", "x/b", "x/a"], "more": ["x/b", "x/c"] }));
        let effective = Effective::new(&cfg, &catalog(&[("x/a", "image"), ("x/b", "image"), ("x/c", "image")]), Type::Image);
        assert_eq!(effective.recommended.len(), 1);
        assert_eq!(effective.fallback.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["x/b"]);
        assert_eq!(effective.more.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["x/b", "x/c"]);
    }

    #[test]
    fn pinned_and_task_choices_only_count_while_choosable() {
        let list = catalog(&[("google/gemini-3.1-flash-image", "image"), ("x/other", "image")]);
        let effective = Effective::new(&Config::builtin().of(Type::Image), &list, Type::Image);
        assert_eq!(effective.default(Some("x/other"), &[]).unwrap().1, Source::Pinned);
        assert_eq!(effective.default(Some("x/gone"), &[]).unwrap().1, Source::Recommended);
        assert_eq!(effective.default(None, &["x/other"]).unwrap().1, Source::Task);
        // 任务硬要的（比如逐字时间）排在固定的前面；固定的本身满足任务、或者没有满足任务的，照用固定的。
        let first = effective.choosable().first().map(|m| m.id.clone()).unwrap();
        assert_ne!(first, "x/other");
        assert_eq!(effective.default(Some(&first), &["x/other"]).unwrap(), (effective.find("x/other").unwrap().clone(), Source::Task));
        assert_eq!(effective.default(Some("x/other"), &["x/other"]).unwrap().1, Source::Pinned);
        assert_eq!(effective.default(Some("x/other"), &["x/not-in-key"]).unwrap().1, Source::Pinned);
    }

    #[test]
    fn aliases_and_case_find_the_catalog_name() {
        let mut list = catalog(&[("google/gemini-omni-1.2-flash", "video")]);
        list[0].aliases = vec!["omni-1.2-flash".into()];
        let effective = Effective::new(&Config::builtin().of(Type::Video), &list, Type::Video);
        assert_eq!(effective.find("omni-1.2-flash").unwrap().id, "google/gemini-omni-1.2-flash");
        assert_eq!(effective.recommended[0].model.id, "google/gemini-omni-1.2-flash");
    }

    #[test]
    fn a_broken_type_from_the_backend_falls_back_to_the_bundled_one() {
        let remote: Config = serde_json::from_value(json!({ "revision": 9, "types": { "image": { "recommended": 3 }, "hologram": {} } })).unwrap();
        assert_eq!(remote.of(Type::Image), Config::builtin().of(Type::Image));
        assert_eq!(serde_json::from_value::<More>(json!("all")).unwrap(), More::All);
        assert!(serde_json::from_value::<More>(json!(3)).is_err());
    }

    #[test]
    fn a_duration_is_fitted_to_what_the_model_can_make() {
        let veo = Seconds { options: vec![8], ..Seconds::default() };
        let veo31 = Seconds { options: vec![8, 4, 6], ..Seconds::default() };
        let omni = Seconds { min: Some(3), max: Some(15), ..Seconds::default() };
        // 宁长不短：取不短于要的里面最短的；都短就取最长的。
        assert_eq!([veo.fit(5.0), veo.fit(12.0), veo31.fit(5.0), veo31.fit(4.0), veo31.fit(9.0)], [8, 8, 6, 4, 8]);
        assert_eq!([omni.fit(5.5), omni.fit(1.0), omni.fit(30.0), omni.fit(10.0)], [6, 3, 15, 10]);
        assert!(omni.allows(10.0) && !omni.allows(10.5) && !omni.allows(16.0) && veo31.allows(6.0) && !veo31.allows(5.0));
        assert_eq!([veo.describe(), veo31.describe(), omni.describe()], ["只做 8 秒", "可选 4、6、8 秒", "可选 3–15 秒"]);
    }

    #[test]
    fn every_way_the_gateway_refuses_a_duration_is_understood() {
        // 网关预检（goog2api）、上游回报、网关上限：都按线上实际的原文。
        let cases = [
            (r#"field "duration" must be 8 seconds for this model"#, Some(Seconds { options: vec![8], ..Seconds::default() })),
            (
                r#"field "duration" must be a whole number of seconds from 3 to 15 for this model"#,
                Some(Seconds { min: Some(3), max: Some(15), ..Seconds::default() }),
            ),
            ("Duration 1s is not supported for this model. Supported durations: 4, 6, 8s", Some(Seconds { options: vec![4, 6, 8], ..Seconds::default() })),
            (r#"field "duration" must not exceed 60 seconds"#, Some(Seconds { max: Some(60), ..Seconds::default() })),
            (r#"duration "7" is not supported by this model"#, None),
            ("size must be 1024x1024", None),
        ];
        for (message, want) in cases {
            assert_eq!(Seconds::from_rejection(message), want, "{message}");
        }
    }

    #[test]
    fn video_defaults_come_from_the_config() {
        let effective = Effective::new(&Config::builtin().of(Type::Video), &catalog(&[("google/veo-3.1-lite", "video")]), Type::Video);
        assert_eq!(effective.duration_of("google/veo-3.1-lite"), Some(8.0));
        assert_eq!(effective.duration_of("google/gemini-omni-1.2-flash"), None);
    }
}

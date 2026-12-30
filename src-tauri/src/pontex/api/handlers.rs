//! 四个工具各做什么。返回给 Agent 的文字：先结果，再要转告用户的，最后下一步。任何时候都不带真实 Key。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use super::super::key::Secret;
use super::super::media::gateway::{Charge, Gateway, Model, Rejection, Sent};
use super::super::media::handlers::{extension, money, voice_for};
use super::super::media::policy::Type;
use super::super::media::Media;
use super::super::upstream;
use super::project::{self, Sdk, Shape};
use super::live::Turn;
use super::recommend::{self, Catalog};
use super::registry;
use super::snippets::{self, Need};
use super::{Project, BASE_URL, KEY};

type Outcome = Result<(String, Value), String>;

/// 试型号时一次最多回多少 token：够看效果，又不会花多。
const TRY_TOKENS: u32 = 4096;
const TRY_FILE: u64 = 10 << 20;

fn parse<T: serde::de::DeserializeOwned>(args: Value) -> Result<T, String> {
    serde_json::from_value(args).map_err(|e| format!("参数不对：{e}。"))
}

fn type_of(text: &str) -> Result<Type, String> {
    Type::API
        .into_iter()
        .find(|t| t.key() == text)
        .ok_or_else(|| format!("没有「{text}」这一类：可以是 {}。", Type::API.map(Type::key).join("、")))
}

// ---------- 看型号 ----------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ModelsArgs {
    #[serde(rename = "type")]
    ty: Option<String>,
    search: Option<String>,
    per_day: Option<f64>,
}

pub async fn models(media: &Arc<Media>, args: Value) -> Outcome {
    let args: ModelsArgs = parse(args)?;
    let ty = args.ty.as_deref().map(type_of).transpose()?;
    let catalog = Catalog::load(&media.gateway()?).await?;
    let config = media.policy();
    if let Some(words) = args.search.as_deref().map(str::trim).filter(|w| !w.is_empty()) {
        const SHOWN: usize = 20;
        let found = catalog.search(ty, words);
        if found.is_empty() {
            return Ok((format!("这把 Key 能用的型号里没有「{words}」。换个词再查，或用推荐的。"), json!({ "found": [] })));
        }
        let mut lines: Vec<String> = found.iter().take(SHOWN).map(|m| recommend::listed(&catalog, ty, m)).collect();
        if found.len() > SHOWN {
            lines.push(format!("还有 {} 个，把词写具体一点再查。", found.len() - SHOWN));
        }
        let ids: Vec<&str> = found.iter().take(SHOWN).map(|m| m.id.as_str()).collect();
        return Ok((lines.join("\n"), json!({ "found": ids, "total": found.len() })));
    }
    let wanted: Vec<Type> = ty.map_or_else(|| Type::API.to_vec(), |ty| vec![ty]);
    let per_day = args.per_day.filter(|n| n.is_finite() && *n > 0.0);
    let mut text = Vec::new();
    let mut types = Map::new();
    for ty in wanted {
        let effective = recommend::effective(&config, &catalog, ty);
        text.push(recommend::describe(&catalog, &effective, ty, args.ty.is_some(), per_day));
        types.insert(ty.key().into(), recommend::to_json(&catalog, &effective, ty));
    }
    text.push(
        "★ 是默认推荐。价格是这把 Key 现在实付的，◆ 是 PonteX 额度；「约」是估算，按实际用量扣。\n\
回答用户时先说上面「可以这样对用户说」的那几句，三四句说完就停下等用户决定：先说现在做一件事多少钱（识别一张、答一次），再说一个月多少、限时价到哪天、之后多少，这几个数一个都不能省；token、单价、其他型号、怎么实现都先不说，用户问到或同意后再讲。\n\
用户同意后调 pontex_api_setup 接进项目，型号写 recommended 就是用 ★ 的。"
            .into(),
    );
    Ok((text.join("\n"), json!({ "types": types })))
}

/// 选定一个型号：`recommended` 是推荐的第一个；点名的要这把 Key 真能用。
fn choose(media: &Media, catalog: &Catalog, ty: Type, written: &str) -> Result<Model, String> {
    let written = written.trim();
    if recommend_wanted(written) {
        return recommend::effective(&media.policy(), catalog, ty)
            .default(None, &[])
            .map(|(model, _)| model)
            .ok_or_else(|| format!("「{}」这一类这把 Key 还没开通：请管理员在 PonteX 控制台给它打开。", ty.label()));
    }
    if let Some(model) = catalog.find(ty, written) {
        return Ok(model.clone());
    }
    if let Some(other) = catalog.models.iter().find(|m| m.answers_to(written)) {
        return Err(format!("{} 不能用来做「{}」。用 pontex_api_models 传 type={} 看这一类能用的。", other.id, ty.label(), ty.key()));
    }
    // 写错名字最常见：拿最后一段的头一个词找几个像的。
    let stem = written.rsplit('/').next().unwrap_or(written).split(['-', '.', ':']).next().unwrap_or(written);
    let near: Vec<&str> = catalog.search(Some(ty), stem).iter().take(5).map(|m| m.id.as_str()).collect();
    let near = if near.is_empty() { "写 recommended 用推荐的".to_string() } else { format!("相近的有 {}", near.join("、")) };
    Err(format!("这把 Key 没有「{written}」这个型号：{near}。"))
}

/// 主型号答不了时平台自动改用的：最多两个，去掉主型号自己。
fn fallback(media: &Media, catalog: &Catalog, ty: Type, model: &str) -> Vec<String> {
    if !matches!(ty, Type::Text | Type::Vision) {
        return Vec::new();
    }
    let mut ids = recommend::effective(&media.policy(), catalog, ty).fallbacks_after(model);
    ids.truncate(2);
    ids
}

// ---------- 试型号 ----------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TryArgs {
    #[serde(rename = "type")]
    ty: String,
    prompt: String,
    #[serde(default)]
    files: Vec<String>,
    #[serde(default)]
    models: Vec<String>,
    json_schema: Option<Value>,
}

/// 一个型号试出来的结果。
struct Trial {
    model: String,
    request_id: String,
    seconds: f64,
    output: Result<String, String>,
    charge: Charge,
    /// 有内容命中了缓存（同样的图刚试过）：这次收得比平时少。
    cached: bool,
}

pub async fn try_out(media: &Arc<Media>, args: Value, workdir: Option<&Path>) -> Outcome {
    let args: TryArgs = parse(args)?;
    let ty = type_of(&args.ty)?;
    if !matches!(ty, Type::Text | Type::Vision | Type::Embedding) {
        return Err(format!("「{}」请用「PonteX 媒体生成」的工具试：用的是同一批型号。这次没有调用模型，没有扣费。", ty.label()));
    }
    if args.prompt.trim().is_empty() {
        return Err("prompt 不能为空。没有扣费。".into());
    }
    if args.models.len() > 3 {
        return Err("一次最多比 3 个型号。没有扣费。".into());
    }
    if ty == Type::Vision && args.files.is_empty() {
        return Err("看图识别要传 files：一张真实的样图效果最准。没有扣费。".into());
    }
    if args.files.len() > 4 {
        return Err("一次最多 4 个文件。没有扣费。".into());
    }
    let gateway = Arc::new(media.gateway()?);
    let catalog = Catalog::load(&gateway).await?;
    let written = if args.models.is_empty() { vec!["recommended".to_string()] } else { args.models.clone() };
    let mut chosen: Vec<Model> = Vec::new();
    for name in &written {
        let model = choose(media, &catalog, ty, name).map_err(|e| format!("{e}没有扣费。"))?;
        if !chosen.iter().any(|m| m.id == model.id) {
            chosen.push(model);
        }
    }
    let files: Vec<Value> = if ty == Type::Vision {
        args.files.iter().map(|f| file_part(f, workdir)).collect::<Result<_, _>>()?
    } else {
        Vec::new()
    };
    let has_pdf = files.iter().any(|f| f["type"] == "file");
    if let Some(blind) = chosen.iter().find(|m| has_pdf && !m.has("file")) {
        return Err(format!("{} 不收 PDF：先把要看的那几页转成图片，或换一个能读文件的型号。没有扣费。", blind.id));
    }
    let lines: Vec<String> = args.prompt.lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_string).collect();
    let (path, body) = match ty {
        Type::Embedding => ("/v1/embeddings", json!({ "input": lines })),
        _ => {
            let mut content = vec![json!({ "type": "text", "text": args.prompt })];
            content.extend(files);
            let mut body = json!({ "messages": [{ "role": "user", "content": content }], "max_tokens": TRY_TOKENS });
            if let Some(schema) = &args.json_schema {
                body["response_format"] = json!({ "type": "json_schema", "json_schema": { "name": "result", "schema": schema } });
            }
            ("/v1/chat/completions", body)
        }
    };
    let trials = futures::future::join_all(chosen.iter().map(|model| {
        let mut body = body.clone();
        body["model"] = json!(model.id);
        one_trial(gateway.clone(), ty, path, body, model.id.clone(), &lines)
    }))
    .await;
    // 一次看几张图时，摊到每一张。
    let pieces = if ty == Type::Vision { args.files.len() } else { 1 };
    Ok(report_trials(&trials, args.json_schema.as_ref(), ty, pieces))
}

/// 要看的文件：图片内联成地址，PDF 按文件块。
fn file_part(written: &str, workdir: Option<&Path>) -> Result<Value, String> {
    let written = written.trim();
    if written.starts_with("https://") {
        return Ok(json!({ "type": "image_url", "image_url": { "url": written } }));
    }
    let path = match (Path::new(written).is_absolute(), workdir) {
        (false, Some(dir)) => dir.join(written),
        _ => PathBuf::from(written),
    };
    let size = std::fs::metadata(&path).ok().filter(|m| m.is_file()).map(|m| m.len()).ok_or_else(|| format!("找不到「{written}」：请传文件的绝对路径。没有扣费。"))?;
    if size > TRY_FILE {
        return Err(format!("「{written}」超过 10 MB：先缩小再试。没有扣费。"));
    }
    let mime = match extension(&path).as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "pdf" => "application/pdf",
        _ => return Err(format!("「{written}」不是 png、jpg、webp、gif 图片或 PDF。没有扣费。")),
    };
    let bytes = std::fs::read(&path).map_err(|e| format!("读不了「{written}」：{e}。没有扣费。"))?;
    let url = format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes));
    Ok(if mime == "application/pdf" {
        let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        json!({ "type": "file", "file": { "filename": name, "file_data": url } })
    } else {
        json!({ "type": "image_url", "image_url": { "url": url } })
    })
}

async fn one_trial(gateway: Arc<Gateway>, ty: Type, path: &str, body: Value, model: String, lines: &[String]) -> Trial {
    let request_id = format!("one-api-try-{}", uuid::Uuid::new_v4().simple());
    let started = Instant::now();
    // 桥接最多等 180 秒：留出查费用的时间。
    let sent = gateway.post(path, &body, &request_id, 150).await;
    let seconds = started.elapsed().as_secs_f64();
    let mut cached = false;
    let (output, sent_out) = match sent {
        Sent::Unreached => (Err("没连上 PonteX，请求没有发出去。".to_string()), false),
        Sent::Unknown => (Err("等太久没有回复。".to_string()), true),
        Sent::Reply(response) if response.status().is_success() => {
            let reply = response.json::<Value>().await.unwrap_or_default();
            cached = reply["usage"]["prompt_tokens_details"]["cached_tokens"].as_u64().unwrap_or(0) > 0;
            (read_reply(ty, &reply, lines), true)
        }
        Sent::Reply(response) => {
            let rejection = Rejection::read(response).await;
            // 4xx 在处理之前就拒了，不会有扣费记录。
            (Err(explain(&rejection)), rejection.server_side())
        }
    };
    let charge = if sent_out { settled(&gateway, &request_id).await } else { Charge::None };
    Trial { model, request_id, seconds, output, charge, cached }
}

/// 这一次实际扣了多少：刚结束时可能还在结算，稍等几次。
async fn settled(gateway: &Gateway, request_id: &str) -> Charge {
    let mut last = Charge::Pending;
    for wait in [0, 1, 2, 3] {
        tokio::time::sleep(Duration::from_secs(wait)).await;
        match gateway.charge(request_id).await {
            // 刚答完时记录可能还没落下来：再看一眼。
            Ok(Charge::None | Charge::Pending) | Err(_) => {}
            Ok(charge) => {
                last = charge;
                break;
            }
        }
    }
    last
}

fn read_reply(ty: Type, reply: &Value, lines: &[String]) -> Result<String, String> {
    if !reply["error"].is_null() {
        return Err(format!("没有答完：{}", reply["error"]["message"].as_str().unwrap_or("模型中途出错")));
    }
    if ty == Type::Embedding {
        let vectors: Vec<Vec<f64>> = reply["data"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|d| d["embedding"].as_array().into_iter().flatten().filter_map(Value::as_f64).collect())
            .collect();
        let Some(size) = vectors.first().map(Vec::len).filter(|n| *n > 0) else { return Err("没有返回向量。".into()) };
        let mut out = vec![format!("{} 段，每段 {size} 维", vectors.len())];
        for (at, vector) in vectors.iter().enumerate().skip(1).take(5) {
            let first = lines.first().map(|l| short(l, 16)).unwrap_or_default();
            out.push(format!("「{first}」和「{}」的相似度 {:.3}", lines.get(at).map(|l| short(l, 16)).unwrap_or_default(), cosine(&vectors[0], vector)));
        }
        return Ok(out.join("\n"));
    }
    let choice = &reply["choices"][0];
    let content = &choice["message"]["content"];
    let text = content.as_str().map(str::to_string).unwrap_or_else(|| {
        content.as_array().into_iter().flatten().filter_map(|part| part["text"].as_str()).collect::<Vec<_>>().join("")
    });
    let cut = choice["finish_reason"] == "length";
    match (text.trim().is_empty(), cut) {
        (true, true) => Err(format!("想得太长，{TRY_TOKENS} 个 token 内没有写出答案：换个型号，或把问题拆小。")),
        (true, false) => Err("没有返回文字。".into()),
        (false, true) => Ok(format!("{text}\n（试用只取前 {TRY_TOKENS} 个 token，后面截断了）")),
        (false, false) => Ok(text),
    }
}

fn cosine(a: &[f64], b: &[f64]) -> f64 {
    let dot: f64 = a.iter().zip(b).map(|(x, y)| x * y).sum();
    let size = |v: &[f64]| v.iter().map(|x| x * x).sum::<f64>().sqrt();
    dot / (size(a) * size(b)).max(f64::MIN_POSITIVE)
}

fn short(text: &str, most: usize) -> String {
    let mut out: String = text.chars().take(most).collect();
    if text.chars().count() > most {
        out.push('…');
    }
    out
}

fn report_trials(trials: &[Trial], schema: Option<&Value>, ty: Type, pieces: usize) -> (String, Value) {
    let mut text = Vec::new();
    let mut data = Vec::new();
    for trial in trials {
        let cost = match trial.charge {
            // 向量是一次好几段一起算的，长短又不一定，不往外推。
            Charge::Charged(amount) if ty == Type::Embedding => format!("◆{}", money(amount)),
            // 往外推会说低了：真实使用时每张都不一样。
            Charge::Charged(amount) if trial.cached => format!("花了 ◆{}，同样的内容刚用过，这次有缓存优惠；一批多少以推荐时的估算为准", money(amount)),
            Charge::Charged(amount) => format!("花了 ◆{}，照这样 {}", money(amount), super::price::batch(ty, amount / pieces as f64)),
            Charge::Pending | Charge::Recorded => "费用还在结算".into(),
            Charge::Covered => "用的套餐额度".into(),
            _ => "没有扣费".into(),
        };
        text.push(format!("【{}】{:.1} 秒，{cost}（请求号 {}）", trial.model, trial.seconds, trial.request_id));
        let mut entry = json!({ "model": trial.model, "request_id": trial.request_id, "seconds": (trial.seconds * 10.0).round() / 10.0 });
        if let Charge::Charged(amount) = trial.charge {
            entry["cost"] = json!(amount);
        }
        match &trial.output {
            Ok(output) => {
                text.push(short(output, 6000));
                entry["output"] = json!(output);
                if let Some(schema) = schema {
                    let verdict = fits(output, schema);
                    text.push(match &verdict {
                        Ok(()) => "格式：合格".into(),
                        Err(why) => format!("格式：不合格，{why}"),
                    });
                    entry["fits_schema"] = json!(verdict.is_ok());
                }
            }
            Err(why) => {
                text.push(format!("没成功：{why}"));
                entry["error"] = json!(why);
            }
        }
        data.push(entry);
    }
    text.push("对用户说：结果对不对、这次花了多少、工具给了的话再说照这样一批大约多少。不要念请求号和耗时，用户问到再说。".into());
    (text.join("\n"), json!({ "results": data }))
}

/// 输出是不是要的 JSON：能解析，最外层的必填项都在、类型对得上。只看最外层，深处的由用户程序自己校验。
fn fits(output: &str, schema: &Value) -> Result<(), String> {
    let value: Value = serde_json::from_str(output.trim()).map_err(|_| "不是 JSON".to_string())?;
    let kind = |v: &Value| match v {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(n) if n.is_i64() || n.is_u64() => "integer",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    };
    let matches = |v: &Value, wanted: &Value| {
        let one = |w: &str| w == kind(v) || (w == "number" && kind(v) == "integer");
        match wanted {
            Value::String(w) => one(w),
            Value::Array(any) => any.iter().filter_map(Value::as_str).any(one),
            _ => true,
        }
    };
    if !matches(&value, &schema["type"]) {
        return Err(format!("最外层应该是 {}", schema["type"]));
    }
    let missing: Vec<&str> = schema["required"].as_array().into_iter().flatten().filter_map(Value::as_str).filter(|name| value.get(name).is_none()).collect();
    if !missing.is_empty() {
        return Err(format!("缺 {}", missing.join("、")));
    }
    for (name, rule) in schema["properties"].as_object().into_iter().flatten() {
        if value.get(name).is_some_and(|v| !matches(v, &rule["type"])) {
            return Err(format!("{name} 应该是 {}", rule["type"]));
        }
    }
    Ok(())
}

/// 拒绝和出错的原因，说给写程序的人听：怎么改。和媒体生成那份分开：那边引导用媒体工具。
fn explain(rejection: &Rejection) -> String {
    advice(rejection.status, &rejection.reason, &rejection.message)
}

fn advice(status: u16, reason: &str, message: &str) -> String {
    let said = if message.is_empty() { String::new() } else { format!("（{message}）") };
    match (status, reason) {
        (_, "INSUFFICIENT_BALANCE" | "WALLET_FROZEN") => "PonteX 余额不够：请到控制台充值。".into(),
        (_, "MEMBER_QUOTA_EXCEEDED" | "PERIOD_LIMIT_EXCEEDED" | "MODEL_BUDGET_EXCEEDED") => "设的额度用完了，所以停了：请管理员在控制台取消这个额度，或调高。".into(),
        (_, "IP_NOT_ALLOWED") => "这把 Key 限定了能用的网络地址，程序所在的地方不在里面：在控制台把它的 IP 加进去。".into(),
        (_, "API_KEY_DISABLED" | "API_KEY_REVOKED" | "API_KEY_EXPIRED") => "这把 Key 已经停用或过期：换一把，再重新接入。".into(),
        (_, "LOCAL_TOKEN_INVALID" | "LOCAL_ONLY" | "ONE_NOT_CONNECTED" | "ONE_NETWORK" | "ONE_NO_REPLY" | "BROWSER_NOT_ALLOWED" | "ENDPOINT_NOT_ALLOWED") => message.into(),
        (_, "ENDPOINT_NOT_SUPPORTED_FOR_MODEL") => format!("这个型号不支持这种调用方式：换成它支持的接口，或换一个型号{said}。"),
        (_, "MODEL_NOT_FOUND" | "MODEL_NOT_AVAILABLE" | "MODEL_NOT_ALLOWED" | "MODEL_AMBIGUOUS") => format!("这把 Key 现在用不了这个型号：用 pontex_api_models 换一个{said}。"),
        (_, "UNSUPPORTED_CAPABILITY") => format!("这个型号不收这种内容{said}。"),
        (_, "CONTENT_BLOCKED" | "GUARDRAIL_BLOCKED") => format!("内容没有通过审核或企业的内容规则：改内容，不要原样重发{said}。"),
        (_, "MODEL_REQUIRED") => "请求里没有型号：多半是 .env 没读进来，或型号的环境变量没设。".into(),
        (401, _) => "凭据不对：程序没读到 .env，或 Key 已经失效。".into(),
        (403, _) => format!("这把 Key 没有权限{said}。"),
        (413, _) => format!("内容太大：缩小图片、切短音频或分几次发{said}。"),
        (429, _) => "请求太密：按响应头 Retry-After 等一会儿再发，或减少同时发的数量。".into(),
        (400..=499, _) => format!("参数没被接受：{}", if message.is_empty() { "看一下请求内容" } else { message }),
        _ => "PonteX 这会儿没能处理：稍后再试。".into(),
    }
}

// ---------- 接进项目 ----------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetupArgs {
    project_dir: String,
    #[serde(default)]
    models: BTreeMap<String, String>,
    name: Option<String>,
    #[serde(default)]
    go_live: bool,
    #[serde(default)]
    new_key: bool,
    #[serde(default)]
    remove: bool,
    sdk: Option<String>,
}

pub async fn setup(media: &Arc<Media>, args: Value) -> Outcome {
    let args: SetupArgs = parse(args)?;
    let asked = args.sdk.as_deref().map(|s| Sdk::parse(s).ok_or_else(|| format!("sdk 只能是 openai、anthropic、google-genai，「{s}」不是。"))).transpose()?;
    let dir = project::locate(&args.project_dir, &upstream::home())?;
    let before = registry::at(media.core(), &dir);
    if args.remove {
        return remove(media, before);
    }
    let going = args.go_live || args.new_key;
    // 填 Key 时 Agent 会一轮一轮地接着等：已经在等的不用把整个项目重看一遍。
    if let Some(entry) = before.as_ref().filter(|p| going && args.models.is_empty() && media.desk.asked(&p.id)) {
        return go_live(media, entry, args.new_key).await;
    }
    let gateway = media.gateway()?;
    let catalog = Catalog::load(&gateway).await?;

    for name in args.models.keys() {
        type_of(name)?;
    }
    // 1. 型号先全部定好，有一个不对就什么都不写。项目里已经定过的沿用：几个人一起开发时，大家用的才一样。
    let decided = registry::decided(media.core(), &dir);
    let wanted = if args.models.is_empty() { &decided } else { &args.models };
    if wanted.is_empty() {
        return Err("models 至少写一类，如 {\"text\": \"recommended\"}。".into());
    }
    let mut notes = Vec::new();
    let mut chosen: BTreeMap<String, String> = BTreeMap::new();
    let mut needs = Vec::new();
    let mut picked = Vec::new();
    for ty in Type::API {
        let Some(written) = wanted.get(ty.key()) else { continue };
        let kept = decided.get(ty.key()).filter(|_| recommend_wanted(written) || args.models.is_empty());
        let model = match kept.map(|id| (id, catalog.find(ty, id))) {
            Some((_, Some(model))) => model.clone(),
            Some((id, None)) => {
                let model = choose(media, &catalog, ty, "recommended")?;
                notes.push(format!("项目原来用的 {id} 这把 Key 用不了，「{}」改用 {}。先告诉用户再继续。", ty.label(), model.id));
                model
            }
            None => choose(media, &catalog, ty, written)?,
        };
        chosen.insert(ty.key().into(), model.id.clone());
        needs.push(Need {
            ty,
            fallback: fallback(media, &catalog, ty, &model.id),
            voice: voice_for(&model.id, None),
            seconds: media.seconds_for(&model.id),
            model: model.id.clone(),
        });
        picked.push(model);
    }

    // 2. 看懂项目，选 SDK。
    let shape = project::detect(&dir);
    let env_file = shape.env_file();
    let sdk = pick_sdk(&gateway, asked, &shape, &picked, &mut notes).await;

    // 3. 写文件。这里只有本机口令，被 git 记录也泄漏不了 Key，提醒就行；真实 Key 由用户在 One 窗口里存进另一个文件。
    if project::tracked(&dir, env_file) {
        notes.push(format!("{env_file} 已经被 git 记录：运行 git rm --cached {env_file}，免得里面的凭据被提交。"));
    }
    let ignored = project::ensure_ignored(&dir, env_file)?;
    let entry = registry::register(media.core(), &dir, args.name.as_deref(), env_file, &chosen)?;
    let written = match entry.write(media.port()) {
        Ok(written) => written,
        Err(error) => {
            // 没写成就不留登记。
            if before.is_none() {
                let _ = media.core().edit_api(|state| state.projects.retain(|p| p.id != entry.id));
            }
            return Err(error);
        }
    };
    if !written.kept.is_empty() {
        notes.push(format!("{} 用户自己在 {env_file} 里写过，保留原值没有动。", written.kept.join("、")));
    }
    // 已经接好、只是要上线的：直接去填 Key，不再念一遍代码。
    if going && before.is_some() {
        let (mut text, data) = go_live(media, &entry, args.new_key).await?;
        text.extend(notes.iter().map(|note| format!("\n注意：{note}")));
        return Ok((text, data));
    }
    if shape.browser_only {
        notes.push("这是只在浏览器里运行的前端：模型调用必须放在服务端，先加一个小后端，不要在网页代码里读这些变量。".into());
    }
    if shape.docker {
        notes.push("项目里有 Docker 配置：容器里的程序连不上本机的 PonteX One。开发时先直接在这台电脑上运行；一定要在容器里运行，就按上线处理，传 go_live=true。".into());
    }
    if before.as_ref().is_some_and(|p| registry::live_key(p).is_some() && p.models != entry.models) {
        notes.push(format!("上线用的 {} 也换成了新型号：已经上线的程序要把这个文件重新带过去才会跟着换。", registry::LIVE_FILE));
    }

    // 4. 免费验证，走程序真正要走的那条路。
    let own_key = written.kept.iter().any(|name| name == KEY);
    let verified = if own_key { None } else { Some(verify(media, &entry, &chosen).await) };

    // 5. 说清楚。
    let mut text = Vec::new();
    text.push(match &verified {
        Some(Err(why)) => format!("配置写好了，但还没连通：{why}"),
        Some(Ok(())) => "接好了，已经免费验证过能连通。".into(),
        None => "接好了。".to_string(),
    });
    text.push(format!("项目：{}（{}）", entry.name, shape.describe()));
    for model in &picked {
        text.push(format!("- {}：{} · {}", type_label(&chosen, &model.id), model.id, catalog.said(first_type(&chosen, &model.id), model)));
    }
    let mut touched = vec![env_file.to_string(), ".env.example".to_string()];
    if ignored {
        touched.push(".gitignore".into());
    }
    text.push(format!("写了：{}（只动 PonteX 自己的那一段）。", touched.join("、")));
    if !own_key {
        text.push("现在在这台电脑上就能运行，运行时不要退出 PonteX One（关掉窗口没关系）。Key 没有写进项目，以后在 One 里换 Key 也不用改。".into());
    }
    text.push(if going {
        "要上线：先把功能做好、在这台电脑上试过，再用 go_live=true 调一次，会请用户准备上线用的 Key。代码不用改。".into()
    } else {
        "先不用问部署的事。用户说要上线、放到服务器或 Dify 这类平台时，再用 go_live=true 调一次，代码不用改。".to_string()
    });
    text.extend(notes.iter().map(|note| format!("注意：{note}")));
    if let Some(command) = snippets::install(&shape, sdk) {
        text.push(format!("先装依赖：{command}"));
    }
    if shape.language == project::Language::Unknown {
        text.push("没认出项目用什么语言：下面是请求的样子，按用户要用的语言写；也可以先建好项目文件再接一次，会给出对应的代码。".into());
    }
    let code = snippets::code(&shape, sdk, &needs);
    text.push(format!("代码（可以直接用，按用户的需求改；型号从环境变量读，不要写死）：\n```{}\n{code}\n```", snippets::fence(shape.language)));
    text.push("写好后运行一次给用户看结果（会真的调用模型，花很少的钱）；出错用 pontex_api_check 传 project_dir 查。".into());
    text.push("对用户说清三件事：加了什么功能、试出来的结果、使用时不要退出 PonteX One；再请用户拿一个真实的例子试一下。不要念变量名和文件清单。".into());
    let data = json!({
        "project": entry.name,
        "connected": matches!(verified, Some(Ok(()))),
        "env_file": env_file,
        "models": chosen,
        "sdk": sdk.package(shape.language),
        "notes": notes,
    });
    Ok((text.join("\n"), data))
}

fn recommend_wanted(written: &str) -> bool {
    matches!(written.trim(), "" | "recommended" | "default" | "auto")
}

/// 用户说这个程序不用 PonteX 了。已经上线的不受影响；想接回来，再接一次就行。
fn remove(media: &Arc<Media>, project: Option<Project>) -> Outcome {
    let Some(project) = project else {
        return Ok(("这个文件夹没有接入过 PonteX，不用移除。".into(), json!({ "removed": false })));
    };
    let live = registry::live_key(&project).is_some();
    registry::remove(media.core(), &project)?;
    let mut text = vec![
        format!("已经移除：{} 里 PonteX 那一段去掉了，这台电脑上的「{}」不能再用 AI。代码没有动，用到 AI 的地方运行时会报错；用户连这个功能也不要了，才去改代码。", project.env_file, project.name),
        "对用户说：「已经移除。想接回来，跟我说一声就行。」用户想接回来时，只传 project_dir 再调一次，型号还是原来的；确认连通了再告诉用户。".to_string(),
    ];
    if live {
        text.push(format!("{} 没有动：已经上线的程序照常运行。用户说上线的也不要了，先停掉那边的程序，再请他到控制台停用那把 Key，名称多半是「{} 上线用」。", registry::LIVE_FILE, project.name));
    }
    Ok((text.join("\n"), json!({ "project": project.name, "removed": true, "live_untouched": live })))
}

/// 要上线：请用户在 One 窗口里准备一把 Key，等他填好；填好了告诉 Agent 怎么带过去。
/// 已经有一把还能用的就直接用；`new_key` 是用户要换一把。
async fn go_live(media: &Arc<Media>, entry: &Project, new_key: bool) -> Outcome {
    let file = registry::LIVE_FILE;
    let say = |state: &str, text: String| Ok((text, json!({ "project": entry.name, "live": state, "live_file": file })));
    if registry::own_key(entry).is_some() {
        return say("own_key", format!(
            "用户自己在 {0} 里写了 Key，程序本来就直接连 PonteX，不用再准备。上线时把 {0} 里 PONTEX_ 开头的几项带过去，不要读出或复述 Key。上线后实际跑一次这个功能，看到结果再告诉用户能用了。",
            entry.env_file
        ));
    }
    let mut lacks = None;
    let ready = match registry::live_key(entry).filter(|_| !new_key && !media.desk.asked(&entry.id)) {
        None => false,
        Some(key) => {
            let report = super::super::key::check(&key).await;
            let has = |id: &String| report.models.iter().any(|m| m.id == *id || m.aliases.contains(id));
            lacks = entry.models.values().find(|id| report.listed && !has(id)).cloned();
            // 停用、过期的不能再带过去；没连上网的不当成坏的。
            !matches!(report.reason.as_deref(), Some("INVALID_API_KEY" | "API_KEY_DISABLED" | "API_KEY_REVOKED" | "API_KEY_EXPIRED"))
        }
    };
    if !ready {
        let open = || {
            if let Some(ask) = media.ask.get() {
                ask(entry.id.clone());
            }
        };
        match media.desk.wait(&entry.id, open).await {
            Turn::Saved => {}
            Turn::Again => {
                return say("waiting", "PonteX One 的窗口开着，用户正在准备上线用的 Key。不用说话，现在就用同样的参数再调一次 pontex_api_setup 接着等。".into());
            }
            Turn::Enough => {
                let back = if new_key { "更新上线的 Key" } else { "继续上线" };
                return say("waiting", format!("用户还没填好，先不等了。对用户说：「照着 PonteX One 窗口里的两步做就行，做好回来说一声「{back}」。」用户说了，就只传 project_dir 和 go_live=true 再调一次。"));
            }
            Turn::Later if new_key => {
                return say("later", "用户先关掉了窗口，可能不想换了，也可能在等管理员发 Key。不要再打开窗口。对用户说：「好，先不换，上线的程序照常用原来那把。想换的时候告诉我「换一把上线的 Key」。」".into());
            }
            Turn::Later => {
                return say("later", "用户先关掉了窗口，可能想晚点上线，也可能在等管理员发 Key。不要再打开窗口。对用户说：「好，先不上线，电脑上的照常能用。准备好了告诉我「继续上线」。」".into());
            }
        }
    }
    let mut text = vec![format!(
        "上线用的 Key 准备好了。{} 里有上线要的全部内容：地址、Key、型号。\n\
不要打开、打印或复述这个文件，不要提交进 git，也不要打进镜像。整份带过去：\n\
- 服务器：把文件传过去，让程序启动时读它（如 systemd 的 EnvironmentFile），或者用它换掉那边 .env 里 PONTEX_ 开头的几项。\n\
- Docker：docker run --env-file {file}，或 compose 的 env_file。\n\
- 就在这台电脑上长期运行：启动时读这个文件，不读 {}，这样不用一直开着 PonteX One。\n\
- Dify、n8n 这类要在网页上填的平台：告诉用户类型选「OpenAI 兼容」，地址填 {}/v1，模型填 {}；Key 你用命令从这个文件直接放进剪贴板，不要显示出来，再请用户粘贴。\n\
{} 里 PonteX 那一段只在开发时用，不要带过去。\n\
上线后实际跑一次这个功能，看到结果再告诉用户「能用了」；没跑成就说清卡在哪。不要念变量名和文件清单。\n\
最后提醒用户一句：PonteX 账户要留够余额，余额用完程序会停。不要建议给 Key 设额度。",
        entry.path().join(file).display(),
        entry.env_file,
        super::super::consts::API_ORIGIN,
        entry.models.values().map(String::as_str).collect::<std::collections::BTreeSet<_>>().into_iter().collect::<Vec<_>>().join("、"),
        entry.env_file
    )];
    // 换 Key 时用户可能过一会儿才回来说，这次调用不一定带着 `new_key`：顺序每次都交代。
    text.push("如果是给已经上线的程序换 Key：先更新那边，跑一次确认能用，再请用户到控制台停用原来那把。顺序反了，程序会停。".into());
    if let Some(model) = lacks {
        text.push(format!("注意：上线用的这把 Key 用不了 {model}：请用户在控制台给它开通，再上线。"));
    }
    say("ready", text.join("\n"))
}

/// 这个型号用在哪一类：几类共用一个时按第一类报价。
fn first_type(chosen: &BTreeMap<String, String>, id: &str) -> Type {
    Type::API.into_iter().find(|t| chosen.get(t.key()).is_some_and(|m| m == id)).unwrap_or(Type::Text)
}

fn type_label(chosen: &BTreeMap<String, String>, id: &str) -> String {
    Type::API.iter().filter(|t| chosen.get(t.key()).is_some_and(|m| m == id)).map(|t| t.label()).collect::<Vec<_>>().join("、")
}

/// 沿用项目已有的 SDK；它调不了选定的型号时改用 OpenAI 的（平台上覆盖的型号最全），并说明为什么。
async fn pick_sdk(gateway: &Gateway, asked: Option<Sdk>, shape: &Shape, picked: &[Model], notes: &mut Vec<String>) -> Sdk {
    let wanted = asked.unwrap_or_else(|| {
        if shape.sdks.contains(&Sdk::OpenAi) {
            Sdk::OpenAi
        } else {
            shape.sdks.first().copied().unwrap_or(Sdk::OpenAi)
        }
    });
    if wanted == Sdk::OpenAi {
        return wanted;
    }
    let text_only = picked.iter().all(|m| m.modality == "text");
    let fine = match wanted {
        Sdk::Anthropic => text_only && picked.iter().all(|m| m.id.starts_with("anthropic/")),
        // 只有平台列出来的才能走 Gemini 自己的接口。查不到就按型号名判断。
        _ => text_only && {
            let native = gemini_native(gateway).await;
            picked.iter().all(|m| native.as_ref().map_or(m.id.starts_with("google/"), |ids| ids.iter().any(|id| m.answers_to(id))))
        },
    };
    if fine {
        return wanted;
    }
    let (package, family) = if wanted == Sdk::Anthropic { (wanted.package(shape.language), "claude") } else { (wanted.package(shape.language), "gemini") };
    notes.push(format!("项目里的 {package} 调不了选定的型号，下面用 openai 这个包写，原来的代码不用动。想继续用 {package}，就用 pontex_api_models 传 search={family} 挑一个型号再接一次。"));
    Sdk::OpenAi
}

async fn gemini_native(gateway: &Gateway) -> Option<Vec<String>> {
    let body: Value = gateway.get("/v1beta/models", 20).await.ok().filter(|r| r.status().is_success())?.json().await.ok()?;
    Some(body["models"].as_array()?.iter().filter_map(|m| m["name"].as_str()).map(|n| n.trim_start_matches("models/").to_string()).collect())
}

/// 像用户的程序那样走一遍本机通道：连本机、带口令、列型号。不花钱。
pub(super) async fn verify(media: &Media, project: &Project, models: &BTreeMap<String, String>) -> Result<(), String> {
    let client = reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(25)).build().map_err(|e| e.to_string())?;
    let sent = client.get(format!("http://127.0.0.1:{}/models", media.port())).bearer_auth(&project.token).send().await;
    let response = sent.map_err(|_| "本机的 PonteX One 没有回应，请重新打开它再试。".to_string())?;
    if !response.status().is_success() {
        return Err(explain(&Rejection::read(response).await));
    }
    let body: Value = response.json().await.unwrap_or_default();
    let available = Gateway::parse(&body);
    match models.values().find(|id| !available.iter().any(|m| m.answers_to(id))) {
        Some(missing) => Err(format!("这把 Key 用不了 {missing}。")),
        None => Ok(()),
    }
}

// ---------- 检查 ----------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CheckArgs {
    request_id: Option<String>,
    project_dir: Option<String>,
}

pub async fn check(media: &Arc<Media>, args: Value) -> Outcome {
    let args: CheckArgs = parse(args)?;
    let request = args.request_id.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let dir = args.project_dir.as_deref().filter(|s| !s.trim().is_empty());
    if request.is_none() && dir.is_none() {
        return Err("传 project_dir（检查项目）或 request_id（查一次请求），也可以都传。".into());
    }
    let project = match dir {
        Some(dir) => registry::at(media.core(), &project::locate(dir, &upstream::home())?),
        None => None,
    };
    let mut text = Vec::new();
    let mut data = json!({});
    if let Some(dir) = dir {
        match &project {
            Some(project) => check_project(media, project, &mut text, &mut data).await?,
            None => {
                text.push(format!("「{dir}」还没有接入 PonteX（或者接的是别的文件夹）：用 pontex_api_setup 接一次。"));
                data["connected"] = json!(false);
            }
        }
    }
    if let Some(id) = request {
        if !id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')) {
            return Err(format!("「{id}」不像请求号：它在响应头 x-pontex-request-id 里。"));
        }
        check_request(media, project.as_ref(), id, &mut text, &mut data).await?;
    }
    Ok((text.join("\n"), data))
}

/// 查一次请求要用发出它的那把 Key，别的 Key 查不到。经过 One 的请求号都以 `one-api-` 开头；其余的是上线的程序发的。
fn gateway_for(media: &Media, project: Option<&Project>, request: &str) -> Result<Gateway, String> {
    let direct = project.filter(|_| !request.starts_with("one-api-")).and_then(|p| registry::live_key(p).or_else(|| own_secret(p)));
    direct.map_or_else(|| media.gateway(), Gateway::new)
}

/// 用户自己写在项目里的真实 Key。
fn own_secret(project: &Project) -> Option<Secret> {
    super::super::key::parse(&registry::own_key(project)?).ok()
}

/// 直接用这把 Key 连一次：项目的型号都能不能用。不花钱。
async fn reach(gateway: &Gateway, models: &BTreeMap<String, String>) -> Result<(), String> {
    let list = gateway.models().await?;
    match models.values().find(|id| !list.iter().any(|m| m.answers_to(id))) {
        Some(missing) => Err(format!("这把 Key 用不了 {missing}。")),
        None => Ok(()),
    }
}

async fn check_request(media: &Media, project: Option<&Project>, id: &str, text: &mut Vec<String>, data: &mut Value) -> Result<(), String> {
    if let Some(failure) = media.traffic.failure(id) {
        text.push(format!("请求 {id}：失败（{}）。{}", failure.status, advice(failure.status, &failure.reason, &failure.message)));
    }
    let response = gateway_for(media, project, id)?.get(&format!("/v1/usage/{id}"), 20).await?;
    let status = response.status().as_u16();
    if status == 404 {
        text.push(format!("请求 {id}：没有扣费记录。可能是处理之前就被拒绝了（这种不扣费）、还没结束，或者用的是另一把 Key。"));
        data["request"] = json!({ "id": id, "found": false });
        return Ok(());
    }
    if !response.status().is_success() {
        return Err(explain(&Rejection::read(response).await));
    }
    let body: Value = response.json().await.map_err(|_| "查到的内容读不出来，稍后再试。".to_string())?;
    let charge = Charge::from_usage(&body);
    let cost = match charge {
        Charge::Charged(amount) => format!("扣了 ◆{}", money(amount)),
        Charge::Refunded => "费用已退回".into(),
        Charge::Zero | Charge::Unpriced | Charge::None => "没有扣费".into(),
        Charge::Covered => "用的套餐额度".into(),
        Charge::Pending | Charge::Recorded => "费用还在结算".into(),
    };
    let outcome = if body["outcome"] == "error" { "中途出错" } else { "成功" };
    let usage = &body["usage"];
    let tokens = match (usage["input_tokens"].as_u64(), usage["output_tokens"].as_u64()) {
        (Some(input), Some(output)) if input + output > 0 => format!("，输入 {input} / 输出 {output} token"),
        _ => String::new(),
    };
    text.push(format!("请求 {id}：{outcome}，用的 {}{tokens}，{cost}。", body["model"].as_str().unwrap_or("未知型号")));
    data["request"] = json!({ "id": id, "found": true, "outcome": body["outcome"], "model": body["model"], "status": body["status"], "cost": if let Charge::Charged(amount) = charge { json!(amount) } else { Value::Null } });
    Ok(())
}

async fn check_project(media: &Media, project: &Project, text: &mut Vec<String>, data: &mut Value) -> Result<(), String> {
    let (dir, file) = (project.path(), project.env_file.as_str());
    let mut problems: Vec<String> = Vec::new();
    let env = project::env_text(dir, file)?;
    let value = |name: &str| project::value(&env, name);
    let own_key = project::users_own(&env, KEY).is_some();
    let again = "用 pontex_api_setup 再接一次就会补好";
    let local = format!("http://127.0.0.1:{}", media.port());
    let address = value(BASE_URL);
    if own_key {
        if address.as_deref().is_some_and(|a| a.contains("127.0.0.1")) {
            problems.push(format!("用真实 Key 时不要写本机地址：把 {file} 里的 {BASE_URL} 删掉。"));
        }
    } else {
        match value(KEY) {
            None => problems.push(format!("{file} 里没有 {KEY}：{again}。")),
            Some(key) if key != project.token => problems.push(format!("{file} 里的本机口令是旧的：{again}。")),
            Some(_) => {}
        }
        if address.as_deref().map(|a| a.trim_end_matches('/').trim_end_matches("/v1")) != Some(local.as_str()) {
            problems.push(format!("{file} 里的 {BASE_URL} 不是 PonteX One 现在的本机地址：{again}。"));
        }
    }
    if project::tracked(dir, file) {
        problems.push(format!("{file} 被 git 记录着：运行 git rm --cached {file}，免得凭据被提交。"));
    } else if !project::ignored(dir, file) {
        problems.push(format!("{file} 没有被 .gitignore 挡住：{again}。"));
    }
    // 连通性和型号：走程序真正走的那条路。
    let direct = own_secret(project).filter(|_| own_key).map(Gateway::new).transpose()?;
    let reached = match &direct {
        Some(gateway) => reach(gateway, &project.models).await,
        None if own_key => Err(format!("{file} 里的 {KEY} 不是 px- 开头的 PonteX Key。")),
        None => verify(media, project, &project.models).await,
    };
    let models = project.models.iter().map(|(ty, id)| format!("{} {id}", type_of(ty).map(Type::label).unwrap_or(ty))).collect::<Vec<_>>().join("，");
    let how = if own_key { "用真实 Key 直连" } else { "经过这台电脑上的 PonteX One" };
    text.push(format!("项目 {}：{how}；型号：{models}。", project.name));
    if let Err(why) = &reached {
        problems.push(why.clone());
    }
    // 上线用的那份：Key 还能不能用、会不会因为额度停掉。上线的程序在别处，这里看不到。
    if let Some(key) = registry::live_key(project) {
        let gateway = Gateway::new(key)?;
        let (reached, cap) = tokio::join!(reach(&gateway, &project.models), cap(&gateway, 15));
        match reached {
            Ok(()) => text.push("上线用的 Key 能用。".into()),
            Err(why) => problems.push(format!("上线用的 Key：{why}要换一把就用 pontex_api_setup 传 new_key=true。")),
        }
        if let Some(cap) = cap {
            text.push(format!("上线用的 {}", cap.said()));
        }
    }
    if problems.is_empty() {
        text.push("配置没问题，连得通。".into());
    } else {
        text.extend(problems.iter().map(|p| format!("- 要处理：{p}")));
    }
    if let Some(cap) = cap(&direct.map_or_else(|| media.gateway(), Ok)?, 15).await {
        text.push(format!("{} {}", if own_key { "项目里的" } else { "PonteX One 的" }, cap.said()));
    }
    let usage = media.traffic.of(&project.id);
    if !own_key {
        if usage.calls == 0 {
            text.push("还没收到这个项目的调用（从 PonteX One 这次打开算起）：程序报错的话，多半是没读到 .env，或没用 PONTEX_BASE_URL。".into());
        } else if usage.errors.is_empty() {
            text.push("最近的调用都正常。".into());
        } else {
            text.push("最近失败的调用：".into());
        }
        for failure in usage.errors.iter().take(3) {
            text.push(format!("- {} 失败（{}，请求号 {}）：{}", failure.at.format("%H:%M:%S"), failure.status, failure.request_id, advice(failure.status, &failure.reason, &failure.message)));
        }
    }
    data["project"] = json!({ "ok": problems.is_empty(), "problems": problems, "models": project.models, "recent_errors": usage.errors.len() });
    Ok(())
}

/// 一把 Key 的周期额度。
#[derive(Debug, PartialEq)]
pub(super) struct Cap {
    /// `day`、`week`、`month`。
    pub period: String,
    pub limit: f64,
    left: f64,
}

impl Cap {
    fn parse(body: &Value) -> Option<Self> {
        let amount = |name: &str| body["data"][name].as_str().and_then(|v| v.parse::<f64>().ok());
        Some(Self { period: body["data"]["limit_period"].as_str()?.to_string(), limit: amount("limit")?, left: amount("limit_remaining")? })
    }

    fn said(&self) -> String {
        let period = match self.period.as_str() {
            "day" => "今天",
            "week" => "本周",
            _ => "本月",
        };
        format!("Key 设了额度：{period} ◆{}，还剩 ◆{}，用完程序会停。想一直能用，就在控制台取消。", super::price::tidy(self.limit), super::price::tidy(self.left.max(0.0)))
    }
}

/// 没设、查不到都是 `None`。
pub(super) async fn cap(gateway: &Gateway, seconds: u64) -> Option<Cap> {
    Cap::parse(&gateway.get("/v1/key", seconds).await.ok().filter(|r| r.status().is_success())?.json().await.ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cached_trial_never_promises_a_low_batch_price() {
        let said = |cached: bool| {
            let trial = Trial { model: "m".into(), request_id: "r".into(), seconds: 1.0, output: Ok("好".into()), charge: Charge::Charged(0.000135), cached };
            report_trials(&[trial], None, Type::Vision, 1).0
        };
        assert!(said(false).contains("照这样 1 万张约 ◆1.4"), "{}", said(false));
        assert!(!said(true).contains("1 万张") && said(true).contains("缓存优惠"), "{}", said(true));
    }

    #[test]
    fn schema_verdicts_are_right_on_the_surface() {
        let schema = json!({ "type": "object", "required": ["total", "items"], "properties": { "total": { "type": "number" }, "items": { "type": "array" }, "note": { "type": ["string", "null"] } } });
        assert_eq!(fits(r#"{"total": 3, "items": [], "note": null}"#, &schema), Ok(()));
        assert_eq!(fits(r#"{"total": 3}"#, &schema), Err("缺 items".into()));
        assert!(fits(r#"{"total": "3", "items": []}"#, &schema).unwrap_err().starts_with("total"));
        assert!(fits("```json\n{}\n```", &schema).is_err());
        assert!(fits("[]", &schema).is_err());
    }

    #[test]
    fn replies_that_look_fine_but_are_not() {
        let read = |v: Value| read_reply(Type::Text, &v, &[]);
        assert_eq!(read(json!({ "choices": [{ "message": { "content": "好" }, "finish_reason": "stop" }] })).unwrap(), "好");
        assert_eq!(read(json!({ "choices": [{ "message": { "content": [{ "type": "text", "text": "好" }] } }] })).unwrap(), "好");
        // 200 里也可能是错误。
        assert!(read(json!({ "error": { "message": "upstream" }, "choices": [] })).unwrap_err().contains("upstream"));
        assert!(read(json!({ "choices": [{ "message": { "content": "" }, "finish_reason": "length" }] })).unwrap_err().contains("想得太长"));
        let vectors = json!({ "data": [{ "embedding": [1.0, 0.0] }, { "embedding": [1.0, 0.0] }, { "embedding": [0.0, 1.0] }] });
        let said = read_reply(Type::Embedding, &vectors, &["猫".into(), "小猫".into(), "报表".into()]).unwrap();
        assert!(said.contains("3 段，每段 2 维") && said.contains("1.000") && said.contains("0.000"), "{said}");
    }

    #[test]
    fn a_limit_on_a_key_is_said_with_what_it_does() {
        let cap = Cap::parse(&json!({ "data": { "limit": "200.00000000", "limit_period": "month", "limit_remaining": "-0.5" } })).unwrap();
        assert_eq!(cap.said(), "Key 设了额度：本月 ◆200，还剩 ◆0，用完程序会停。想一直能用，就在控制台取消。");
        assert_eq!(Cap::parse(&json!({ "data": { "limit": null, "limit_period": null, "limit_remaining": null } })), None);
    }

    #[test]
    fn advice_tells_what_to_change() {
        assert!(advice(402, "PERIOD_LIMIT_EXCEEDED", "").contains("额度"));
        assert!(advice(403, "IP_NOT_ALLOWED", "").contains("IP"));
        assert!(advice(401, "", "").contains(".env"));
        assert_eq!(advice(502, "ONE_NETWORK", "原话"), "原话");
        assert!(advice(400, "", "bad field x").contains("bad field x"));
    }
}

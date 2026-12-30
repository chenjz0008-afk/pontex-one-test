//! 把目录里的 `pricing`（`GET /v1/models?include=pricing`）说成人能看懂的单价。
//!
//! - 价格是**这把 Key 此刻实付的**，已经算进折扣和限时特惠，这里不再乘任何东西；
//! - 单位词和控制台一致：每百万 token、每百万字符、每张、每秒、每分钟（转写）、每首；
//! - 值为 0 或没写不等于免费，一律当作「没有这一项」，不显示；
//! - 程序会长期跑：限时特惠什么时候结束、之后多少钱，已经公告的调价，都要说。

use serde_json::Value;

use super::super::media::policy::Type;

/// 「做一件事」是多少用量：用户想的是识别一张、答一次，不是 token。
///
/// 识图的用量是 2026-12-29 用 gpt-6-luna 实测的：每 32×32 像素一块、每块 1.2 token，长边 1600 的照片约 2,300 token，
/// 提示词和字段说明约 300；手机原图（4032×3024）约 14,400 token。文字按中文一个字一个 token 算，宁多不少。
pub struct Job {
    /// 做一件：「识别一张」。
    pub one: &'static str,
    /// 每天用量的单位：「张」。
    pub unit: &'static str,
    /// 单件太便宜时再说一批：「1 万张」是 10,000 件。
    many: (&'static str, f64),
    /// 按什么算的，用户追问时说。
    pub basis: &'static str,
    /// 按 token 计价时：输入、输出各多少。
    tokens: (f64, f64),
    /// 其余计价：多少个计量单位（字符、秒、张、次）。
    units: f64,
}

impl Job {
    pub fn of(ty: Type) -> Self {
        let job = |one, unit, many, basis, tokens, units| Self { one, unit, many, basis, tokens, units };
        match ty {
            Type::Text => job("一次问答", "次", ("1 万次", 1e4), "每次读 2,000 字、答 300 字", (2000.0, 300.0), 0.0),
            Type::Vision => job("识别一张", "张", ("1 万张", 1e4), "照片长边 1600 像素、返回十几个字段", (2600.0, 300.0), 0.0),
            Type::Embedding => job("处理 1 万字", "万字", ("100 万字", 100.0), "资料第一次入库", (12000.0, 0.0), 0.0),
            Type::Image => job("出一张", "张", ("100 张", 100.0), "不带参考图", (0.0, 0.0), 1.0),
            Type::Speech => job("配音 1,000 字", "千字", ("10 万字", 100.0), "标点也算字", (0.0, 0.0), 1000.0),
            Type::Transcription => job("转写 1 小时录音", "小时", ("100 小时", 100.0), "按录音时长", (0.0, 0.0), 3600.0),
            Type::Video => job("出一条 8 秒视频", "条", ("100 条", 100.0), "清晰度越高越贵", (0.0, 0.0), 8.0),
            Type::Music => job("出一首", "首", ("100 首", 100.0), "按首计价", (0.0, 0.0), 1.0),
        }
    }

    /// 做一件多少 ◆：最低和最高（出图、视频分档时两个数不同）。计价方式和这一类对不上就不估。
    fn cost(&self, metering: &str, price: &Value) -> Option<(f64, f64)> {
        if metering == "token" {
            let (input, output) = per_million(price);
            let (read, write) = self.tokens;
            // 有输出却查不到输出价：估出来会偏低，不说。
            if read <= 0.0 || (write > 0.0 && output.is_none()) {
                return None;
            }
            let each = (read * input? + write * output.unwrap_or(0.0)) / 1e6;
            return Some((each, each));
        }
        if self.units <= 0.0 || !matches!(metering, "character" | "second" | "image" | "request") {
            return None;
        }
        let (low, high) = range(price, number(&price["unit"])?);
        Some((low * self.units, high * self.units))
    }
}

/// 一个型号做一件事的估算，已经写成能对用户说的话。
#[derive(Debug, Clone, PartialEq)]
pub struct Estimate {
    /// 做一件多少 ◆（分档的取高的）。
    pub each: f64,
    /// 「识别一张约 ◆0.00014，1 万张约 ◆1.4」
    pub said: String,
    /// 「现在是限时价，12 月 31 日结束，之后识别一张最高约 ◆0.00033」；已公告的调价也在这里。
    pub later: Option<String>,
    /// 限时价结束或调价以后做一件多少 ◆，和它前面该用的词。
    after: Option<(&'static str, f64)>,
}

impl Estimate {
    /// 以后的价格，知道每天用量时连一个月的一起说：限时价快结束时，只说现在的月费会让人低估。
    pub fn later(&self, per_day: Option<f64>) -> Option<String> {
        let later = self.later.clone()?;
        Some(match self.after.zip(per_day) {
            Some(((word, each), per_day)) => format!("{later}，一个月{word} ◆{}", about(each * per_day * 30.0)),
            None => later,
        })
    }
}

pub fn estimate(pricing: &Value, ty: Type) -> Option<Estimate> {
    let first = Offer::first(pricing)?;
    let job = Job::of(ty);
    let cost = |price: &Value| job.cost(first.metering(), price);
    let (low, high) = cost(&first.0["price"])?;
    let mut said = format!("{}约 ◆{}", job.one, between(low, high));
    // 一件不到一分钱的 ◆ 看不出多少，再说一批的。
    if high < 0.01 {
        said.push_str(&format!("，{}约 ◆{}", job.many.0, between(low * job.many.1, high * job.many.1)));
    }
    let then = |price: &Value| cost(price).map(|(low, high)| between(low, high));
    let offer = first.0["limited_offer"]["ends_at"].as_str().and_then(date).map(|day| {
        let after = then(&first.0["list_price"]).map(|p| format!("，之后{}最高约 ◆{p}", job.one)).unwrap_or_default();
        format!("现在是限时价，{day}结束{after}")
    });
    let change = first.0["upcoming"].as_array().and_then(|all| all.first()).and_then(|next| {
        Some(format!("{}起调价，{}约 ◆{}", date(next["effective_from"].as_str()?)?, job.one, then(&next["price"])?))
    });
    let after = match (&offer, &change) {
        (Some(_), _) => cost(&first.0["list_price"]).map(|(_, high)| ("最高约", high)),
        (None, Some(_)) => cost(&first.0["upcoming"][0]["price"]).map(|(_, high)| ("约", high)),
        _ => None,
    };
    Some(Estimate { each: high, said, later: offer.or(change), after })
}

/// 按用户说的每天用量算一个月（30 天）。
pub fn monthly(ty: Type, each: f64, per_day: f64) -> String {
    format!("按每天 {} {}，一个月约 ◆{}", tidy(per_day), Job::of(ty).unit, about(each * per_day * 30.0))
}

/// 按实际花的钱说一批多少：试过一次以后用。
pub fn batch(ty: Type, each: f64) -> String {
    let many = Job::of(ty).many;
    format!("{}约 ◆{}", many.0, about(each * many.1))
}

fn between(low: f64, high: f64) -> String {
    let (low, high) = (about(low), about(high));
    if low == high { low } else { format!("{low} 到 {high}") }
}

/// 估算值留两位有效数字，只往上取：宁可说多，不能说少。
fn about(value: f64) -> String {
    if value <= 0.0 {
        return "0".into();
    }
    let step = 10f64.powi(value.log10().floor() as i32 - 1);
    tidy((value / step - 1e-6).ceil() * step)
}

/// 「12 月 31 日」；不是今年的带上年份。
fn date(at: &str) -> Option<String> {
    use chrono::Datelike as _;
    let at = chrono::DateTime::parse_from_rfc3339(at).ok()?.with_timezone(&chrono::Local);
    let year = if at.year() == chrono::Local::now().year() { String::new() } else { format!("{} 年 ", at.year()) };
    Some(format!("{year}{} 月 {} 日", at.month(), at.day()))
}

/// 一个型号在一条线路上的价格。
pub struct Offer<'a>(&'a Value);

impl<'a> Offer<'a> {
    /// 请求默认走的那条线路（`pricing` 按这把 Key 的先后顺序给，第一个就是）。
    pub fn first(pricing: &'a Value) -> Option<Self> {
        pricing.as_array()?.first().map(Offer)
    }

    pub fn all(pricing: &'a Value) -> Vec<Self> {
        pricing.as_array().into_iter().flatten().map(Offer).collect()
    }

    /// 现在的单价：「◆0.032 输入 / ◆0.16 输出（每百万 token）」「◆0.08/张」。
    pub fn short(&self, modality: &str) -> Option<String> {
        text(self.metering(), modality, &self.0["price"])
    }

    fn metering(&self) -> &str {
        self.0["metering"].as_str().unwrap_or_default()
    }

    /// 限时特惠什么时候结束、之后最高多少（标价）；没有特惠时 `None`。
    pub fn offer_ends(&self, modality: &str) -> Option<String> {
        let until = day(self.0["limited_offer"]["ends_at"].as_str()?)?;
        let after = text(self.metering(), modality, &self.0["list_price"]).map(|p| format!("，之后按标价 {p}")).unwrap_or_default();
        Some(format!("限时价，到 {until} 为止{after}"))
    }

    /// 已经公告、还没生效的调价（最近的一次）。
    pub fn upcoming(&self, modality: &str) -> Option<String> {
        let next = self.0["upcoming"].as_array()?.first()?;
        let from = day(next["effective_from"].as_str()?)?;
        Some(format!("{from} 起调整为 {}", text(self.metering(), modality, &next["price"])?))
    }

    /// 比较高低用的一个数：文字类看输出价，其余看基准价。同一个型号的几条线路之间才可比。
    fn level(&self) -> f64 {
        let price = &self.0["price"];
        if self.metering() == "token" {
            number(&price["output"]).or_else(|| number(&price["input"])).unwrap_or(0.0)
        } else {
            number(&price["unit"]).unwrap_or(0.0)
        }
    }
}

/// 默认线路忙时会自动换到别的线路，价格可能更高：贵出两成以上时说最高到多少。
pub fn ceiling(pricing: &Value, modality: &str) -> Option<String> {
    let offers = Offer::all(pricing);
    let first = offers.first()?.level();
    let top = offers.iter().max_by(|a, b| a.level().total_cmp(&b.level()))?;
    if first <= 0.0 || top.level() <= first * 1.2 {
        return None;
    }
    Some(format!("线路繁忙自动切换时最高 {}", top.short(modality)?))
}

fn text(metering: &str, modality: &str, price: &Value) -> Option<String> {
    let unit = number(&price["unit"]);
    Some(match metering {
        "token" => {
            match per_million(price) {
                (Some(i), Some(o)) => format!("◆{} 输入 / ◆{} 输出（每百万 token）", tidy(i), tidy(o)),
                (Some(one), None) | (None, Some(one)) => format!("◆{}/百万 token", tidy(one)),
                (None, None) => return None,
            }
        }
        "character" => format!("◆{}/百万字符", tidy(unit? * 1e6)),
        // 转写按秒计量、按分钟标价；视频按秒。
        "second" if modality == "audio_transcription" => format!("◆{}/分钟", tidy(unit? * 60.0)),
        "second" => format!("◆{}/秒", span(price, unit?)),
        "image" => format!("◆{}/张", span(price, unit?)),
        "request" if modality == "music" => format!("◆{}/首", tidy(unit?)),
        "request" => format!("◆{}/次", tidy(unit?)),
        // 以后新增的计量单位：不猜。
        _ => return None,
    })
}

/// 每百万 token 的输入价、输出价。
fn per_million(price: &Value) -> (Option<f64>, Option<f64>) {
    let of = |name: &str| number(&price["per_million"][name]).or_else(|| number(&price[name]).map(|v| v * 1e6));
    (of("input"), of("output"))
}

/// 按尺寸、清晰度分档的：最低和最高；没分档两个数一样。
fn range(price: &Value, unit: f64) -> (f64, f64) {
    let tiers = price["tiers"].as_object().into_iter().flatten().filter_map(|(_, v)| number(v)).chain([unit]);
    tiers.fold((f64::INFINITY, 0.0), |(low, high), v| (low.min(v), high.max(v)))
}

fn span(price: &Value, unit: f64) -> String {
    let (low, high) = range(price, unit);
    if high > low {
        format!("{}–{}", tidy(low), tidy(high))
    } else {
        tidy(low)
    }
}

/// 金额是十进制字符串；0 和空都当没有。
fn number(value: &Value) -> Option<f64> {
    value.as_f64().or_else(|| value.as_str()?.trim().parse().ok()).filter(|v| *v > 0.0)
}

/// 去掉末尾多余的 0，最多 6 位小数；更小的给两位有效数字，不能写成 0。
pub fn tidy(value: f64) -> String {
    let text = if value > 0.0 && value < 0.000_001 { format!("{value:.10}") } else { format!("{value:.6}") };
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// UTC 时刻 → 这台电脑所在时区的日期。
fn day(at: &str) -> Option<String> {
    let at = chrono::DateTime::parse_from_rfc3339(at).ok()?.with_timezone(&chrono::Local);
    Some(at.format("%Y-%m-%d").to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// 线上 2026-12-29 的原样（gpt-6-luna，删掉了渠道编号）。
    fn luna() -> Value {
        json!([
            { "channel_name": "PonteX", "metering": "token", "multiplier": "0.400000",
              "limited_offer": { "multiplier": "0.400000", "ends_at": "2026-12-31T12:00:00Z" },
              "price": { "input": "0.000000032", "output": "0.00000016", "unit": "0", "per_million": { "input": "0.032000", "output": "0.160000", "unit": "0.000000" } },
              "list_price": { "input": "0.000000080000", "output": "0.000000400000", "per_million": { "input": "0.080000", "output": "0.400000" } },
              "upcoming": [] },
            { "channel_name": "Amazon Bedrock", "metering": "token", "multiplier": "1.000000",
              "price": { "input": "0.0000001428", "output": "0.000000714", "per_million": { "input": "0.142800", "output": "0.714000" } }, "upcoming": [] }
        ])
    }

    #[test]
    fn text_models_say_what_they_cost_now_and_later() {
        let pricing = luna();
        let offer = Offer::first(&pricing).unwrap();
        assert_eq!(offer.short("text").unwrap(), "◆0.032 输入 / ◆0.16 输出（每百万 token）");
        assert_eq!(offer.offer_ends("text").unwrap(), "限时价，到 2026-12-31 为止，之后按标价 ◆0.08 输入 / ◆0.4 输出（每百万 token）");
        assert!(offer.upcoming("text").is_none());
        assert_eq!(ceiling(&pricing, "text").unwrap(), "线路繁忙自动切换时最高 ◆0.1428 输入 / ◆0.714 输出（每百万 token）");
    }

    #[test]
    fn users_hear_what_one_job_costs() {
        let vision = estimate(&luna(), Type::Vision).unwrap();
        assert_eq!(vision.said, "识别一张约 ◆0.00014，1 万张约 ◆1.4");
        // 限时价快结束时，一个月的钱要把以后的也说出来：0.000328 × 200 × 30 = 1.968。
        assert!(vision.later(Some(200.0)).unwrap().ends_with("之后识别一张最高约 ◆0.00033，一个月最高约 ◆2"));
        assert_eq!(vision.later(None), vision.later);
        let later = vision.later.unwrap();
        assert!(later.starts_with("现在是限时价，") && later.contains("12 月 31 日结束，之后识别一张最高约 ◆0.00033"), "{later}");
        assert_eq!(estimate(&luna(), Type::Text).unwrap().said, "一次问答约 ◆0.00012，1 万次约 ◆1.2");
        // 每天 200 张：0.0001312 × 200 × 30 = 0.787。
        assert_eq!(monthly(Type::Vision, vision.each, 200.0), "按每天 200 张，一个月约 ◆0.79");
        assert_eq!(batch(Type::Vision, 0.00041965), "1 万张约 ◆4.2");
    }

    #[test]
    fn every_kind_of_metering_becomes_one_job() {
        let one = |ty: Type, metering: &str, price: Value| estimate(&json!([{ "metering": metering, "price": price }]), ty).map(|e| e.said);
        assert_eq!(one(Type::Embedding, "token", json!({ "per_million": { "input": "0.028560", "output": "0" } })).unwrap(), "处理 1 万字约 ◆0.00035，100 万字约 ◆0.035");
        assert_eq!(one(Type::Image, "image", json!({ "unit": "0.08" })).unwrap(), "出一张约 ◆0.08");
        assert_eq!(one(Type::Speech, "character", json!({ "unit": "0.00002142" })).unwrap(), "配音 1,000 字约 ◆0.022");
        assert_eq!(one(Type::Transcription, "second", json!({ "unit": "0.00001071" })).unwrap(), "转写 1 小时录音约 ◆0.039");
        assert_eq!(one(Type::Video, "second", json!({ "unit": "0.08", "tiers": { "360p": "0.02", "1080p": "0.08" } })).unwrap(), "出一条 8 秒视频约 ◆0.16 到 0.64");
        assert_eq!(one(Type::Music, "request", json!({ "unit": "0.05712" })).unwrap(), "出一首约 ◆0.058");
        // 价格不全、计价方式对不上：不估，不能说成免费或说低了。
        assert_eq!(one(Type::Vision, "token", json!({ "per_million": { "input": "0.03", "output": "0" } })), None);
        assert_eq!(one(Type::Image, "token", json!({ "per_million": { "input": "4", "output": "24" } })), None);
        assert_eq!(one(Type::Image, "image", json!({ "unit": "0" })), None);
        assert_eq!(estimate(&json!([]), Type::Text), None);
    }

    #[test]
    fn every_unit_reads_like_the_console() {
        let one = |modality: &str, metering: &str, price: Value| {
            let pricing = json!([{ "metering": metering, "price": price }]);
            Offer::first(&pricing).unwrap().short(modality)
        };
        assert_eq!(one("embedding", "token", json!({ "input": "0.00000002856", "output": "0", "per_million": { "input": "0.028560", "output": "0.000000" } })).unwrap(), "◆0.02856/百万 token");
        assert_eq!(one("audio_speech", "character", json!({ "unit": "0.00002142" })).unwrap(), "◆21.42/百万字符");
        assert_eq!(one("audio_transcription", "second", json!({ "unit": "0.00001587" })).unwrap(), "◆0.000952/分钟");
        assert_eq!(one("video", "second", json!({ "unit": "0.242", "tiers": { "1080p": "0.242", "720p": "0.1411" } })).unwrap(), "◆0.1411–0.242/秒");
        assert_eq!(one("image", "image", json!({ "unit": "0.08" })).unwrap(), "◆0.08/张");
        assert_eq!(one("music", "request", json!({ "unit": "0.05712" })).unwrap(), "◆0.05712/首");
        // 0 不是免费；没见过的计量单位不猜。
        assert_eq!(one("image", "image", json!({ "unit": "0" })), None);
        assert_eq!(one("text", "token", json!({ "input": "0", "output": "" })), None);
        assert_eq!(one("text", "lightyear", json!({ "unit": "1" })), None);
    }

    #[test]
    fn announced_changes_are_told_and_same_price_lines_are_not() {
        let pricing = json!([
            { "metering": "token", "price": { "per_million": { "input": "1.179", "output": "5.891" }, "output": "0.000005891" },
              "upcoming": [{ "effective_from": "2027-01-01T08:00:00Z", "price": { "per_million": { "input": "2.357", "output": "11.79" } } }] },
            { "metering": "token", "price": { "per_million": { "input": "1.179", "output": "5.891" }, "output": "0.000005891" }, "upcoming": [] }
        ]);
        let text = Offer::first(&pricing).unwrap().upcoming("text").unwrap();
        assert!(text.contains("2027-01-01") && text.ends_with("◆2.357 输入 / ◆11.79 输出（每百万 token）"), "{text}");
        assert_eq!(ceiling(&pricing, "text"), None);
        assert!(Offer::first(&json!([])).is_none() && Offer::first(&Value::Null).is_none());
    }

    #[test]
    fn small_numbers_never_become_zero() {
        assert_eq!(tidy(0.03), "0.03");
        assert_eq!(tidy(12.0), "12");
        assert_eq!(tidy(0.00000032), "0.00000032");
    }
}

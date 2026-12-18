//! Agent 看到的七个工具：出图、出视频、转写、配音、音乐，查结果、看模型。描述只写准则、不写台词，怎么跟用户说由 Agent 按上下文自己组织。
//! 每个工具做什么在 `handlers`。

use std::sync::Arc;

use serde_json::{json, Map, Value};

use super::{gateway, handlers, server, Media};

/// 初始化时给 Agent 的总说明。不是每个客户端都会读它，所以要紧的规则在每个工具的描述里也写了。
pub const INSTRUCTIONS: &str = "PonteX 媒体生成：出图、出视频、语音转文字、配音、音乐，成品自动保存到本地。\
图片、转写、配音在用户想要时直接做；视频和音乐先用一两句自然的话和用户对一下，用户同意或已明确要求时再做。视频默认带声音，台词写进描述里。\
这把 Key 没开通某一类时，工具会说清楚，照着告诉用户，不要改用别的服务。\
做完的结果里 cost 是这一次实际扣的额度（◆，和控制台一致）；要一次做很多个时，先做一个，用它乘数量告诉用户大概花多少。\
文字工作由你自己完成，不需要调用别的模型。\
不要向用户罗列技术参数，也不要使用固定格式。";

/// 每个工具里 model 参数的说明：引导用 PonteX 推荐，偏离要有理由。
fn model_hint(what: &str) -> String {
    format!("{what}模型名。一般不传：用 PonteX 推荐的（pontex_list_models 里标 ★ 的），多数情况效果最好；\
推荐的型号这会儿用不了时会自动改用备选并在结果里说明。用户点名、或任务明显更适合另一个推荐型号（看列表里的「适合」）时才传，并告诉用户为什么。")
}

const OUTPUT_DIR: &str = "保存目录的绝对路径。一般不用传：默认存到你当前工作文件夹里的 pontex-output；用户要放到别处时再传。";
const IMAGE_INPUT: &str = "本地图片的绝对路径、https 链接，或之前生成结果的编号（g_ 开头）。";
const OPTIONS: &str = "模型特有的其他参数，原样交给模型。一般不需要。";

/// 生成类工具都要守的一条：结果里的「注意」照实转告（换了模型、按几秒做的、尺寸比例不同、钱退回了）。
const RELAY_NOTE: &str = "结果里有「注意」时照实转告用户，不要省略。";

/// 生成类工具每调一次都会再生成、再扣费（idempotentHint: false）；查询类可以随便重复调。
fn tool(name: &str, title: &str, description: String, properties: Value, required: &[&str], read_only: bool) -> Value {
    let description = if read_only { description } else { format!("{description}{RELAY_NOTE}") };
    json!({
        "name": name,
        "title": title,
        "description": description,
        "inputSchema": { "type": "object", "properties": properties, "required": required },
        "annotations": { "title": title, "readOnlyHint": read_only, "destructiveHint": false, "idempotentHint": read_only, "openWorldHint": true },
    })
}

pub fn list() -> Value {
    json!([
        tool(
            "pontex_generate_image",
            "生成图片",
            "生成图片并保存到本地，返回文件路径。用户想要图片时直接调用，不需要先确认。\
可以一次出多张（n）；要改图、换背景、保持同一个主体时，把原图放进 reference_images。\
提示词写清楚主体、场景、构图、光线和风格。通常几十秒内完成；如果返回仍在进行，用 pontex_get_generation 取结果。"
                .into(),
            json!({
                "prompt": { "type": "string", "description": "画面描述，中英文都可以" },
                "model": { "type": "string", "description": model_hint("图片") },
                "n": { "type": "integer", "minimum": 1, "maximum": 10, "description": "张数，默认 1" },
                "size": { "type": "string", "description": "尺寸，如 1024x1024、1024x1536（竖）、1536x1024（横）。有的模型会自己定尺寸，比例不同时结果里会提醒" },
                "quality": { "type": "string", "description": "质量档 low、medium、high。一般不传：用这个模型合适的默认档；high 明显更慢" },
                "reference_images": { "type": "array", "items": { "type": "string" }, "description": format!("参考图：{IMAGE_INPUT}") },
                "output_dir": { "type": "string", "description": OUTPUT_DIR },
                "options": { "type": "object", "description": OPTIONS }
            }),
            &["prompt"],
            false,
        ),
        tool(
            "pontex_generate_video",
            "生成视频",
            "生成一段视频，默认带声音（模型支持时同时出人声、旁白、音效和环境音），完成后自动保存到本地。\
调用前用一两句自然的话让用户知道你打算生成什么：画面内容、大概时长、横屏还是竖屏，并说一句会带声音（有人说话就说一下说什么）；\
用户不要声音时传 audio=false。如果你替用户做了他可能想不到的选择（比如用某张图做首帧），顺带说一句。用户同意后再调用；\
用户已经说清楚并明确要求生成时，直接调用，不要再问。不要罗列技术参数，不要使用固定格式。\
声音写进 prompt：要人物说话，把原话放在引号里，并写明谁说、什么语气、什么语言，比如「一位女士笑着对镜头说：“这个杯子能保温十二小时。”」；\
旁白、音效、背景音乐也一样写进去。\
模型不出声音时：没传 audio 会自动做成无声的，结果里会说明；传了 audio=true 则不生成、不收费，并说明原因。\
提交后立即返回编号，通常 1 到 5 分钟完成；用 pontex_get_generation 查询（可传 wait_seconds 等待）。即使不再查询，完成后也会自动保存。"
                .into(),
            json!({
                "prompt": { "type": "string", "description": "画面描述：主体、动作、镜头运动、光线、风格" },
                "model": { "type": "string", "description": model_hint("视频") },
                "duration": { "type": "number", "description": "时长（整秒）。用户说了多长就传；没说就不传，按这个模型的默认时长做。这个模型做不了这个时长时，自动换成最接近的能做的（宁长不短，比如只做 8 秒的就做 8 秒），结果的 note 里会说明，照实转告用户即可，不用重试。各模型能做的时长见 pontex_list_models" },
                "resolution": { "type": "string", "description": "分辨率档，如 720p、1080p，默认 720p；不同模型支持的档不同，被拒时按提示换" },
                "aspect_ratio": { "type": "string", "description": "画面比例，如 16:9（横）、9:16（竖）、1:1" },
                "audio": { "type": "boolean", "description": "要不要声音，默认带（true）；用户要无声时传 false" },
                "first_frame": { "type": "string", "description": format!("首帧图片：{IMAGE_INPUT}") },
                "output_dir": { "type": "string", "description": OUTPUT_DIR },
                "options": { "type": "object", "description": OPTIONS }
            }),
            &["prompt"],
            false,
        ),
        tool(
            "pontex_transcribe_audio",
            "语音转文字",
            "把本地音频里的说话转成文字。转写出来的文字直接给你，完整结果（JSON）另存一份。用户要时直接调用，不需要先确认。\
传 file 转一个文件；长录音先在停顿处切成几段，用 files 一次交多段（最多 200 段），会并行处理，每段一个编号。\
做字幕、按文字剪要每个字的时间时传 timestamps=true，会挑带逐字时间的模型；完整结果（JSON）里有每句和每个字的时间。\
每个文件不超过 25 MB，支持 wav、mp3、m4a、flac、ogg、webm；视频先把声音导出成音频。\
按音频时长计费，很便宜，不用为此报价。返回仍在进行的，用 pontex_get_generation 取结果。"
                .into(),
            json!({
                "file": { "type": "string", "description": "音频文件的绝对路径" },
                "files": { "type": "array", "items": { "type": "string" }, "description": "多段音频的绝对路径，按顺序" },
                "language": { "type": "string", "description": "说话的语言，如 zh、en；不传由模型判断" },
                "prompt": { "type": "string", "description": "专有名词、人名、品牌，帮助认准" },
                "timestamps": { "type": "boolean", "description": "要每个字的时间（字幕、按文字剪）时传 true" },
                "model": { "type": "string", "description": model_hint("转写") },
                "output_dir": { "type": "string", "description": OUTPUT_DIR }
            }),
            &[],
            false,
        ),
        tool(
            "pontex_generate_speech",
            "生成配音",
            "把文字合成为配音（旁白、口播、补一句话），保存成音频文件。用户要时直接调用，不需要先确认。\
长稿按段落分开调用，改稿时只重做改了的那段。voice 用 pontex_list_models 列出的音色短名，不传用默认音色；\
给用户挑声音时，挑两三个合适的各念第一句让用户比较，不要把音色表念给用户。speed 是语速倍数（0.5 到 2，默认 1）。\
按字数计费，很便宜；整篇配音前告诉用户大概多少钱。返回仍在进行的，用 pontex_get_generation 取结果。"
                .into(),
            json!({
                "text": { "type": "string", "description": "要读出来的文字" },
                "voice": { "type": "string", "description": "音色短名，如 longlanqinluan；不传用默认的" },
                "speed": { "type": "number", "minimum": 0.5, "maximum": 2, "description": "语速倍数，默认 1" },
                "model": { "type": "string", "description": model_hint("配音") },
                "format": { "type": "string", "description": "音频格式，默认 mp3，一般不用传" },
                "output_dir": { "type": "string", "description": OUTPUT_DIR },
                "options": { "type": "object", "description": OPTIONS }
            }),
            &["text"],
            false,
        ),
        tool(
            "pontex_generate_music",
            "生成音乐",
            "生成一段配乐，保存成音频文件。调用前用一句话告诉用户要做什么样的音乐、大概多少钱（按首计费），用户同意或已明确要求时再调用。\
描述写清楚风格、情绪、乐器、速度（BPM）和用途，中英文都可以；默认纯音乐，要人声就给 lyrics。\
不传 duration 是约 30 秒的一段；传 duration（秒）会做接近这个长度的整首，最长约 3 分钟，长度是引导不是精确值：剪辑时截取合适的一段、在拍点上收尾。\
返回仍在进行的，用 pontex_get_generation 取结果。"
                .into(),
            json!({
                "prompt": { "type": "string", "description": "想要的音乐：风格、情绪、乐器、速度、用途" },
                "lyrics": { "type": "string", "description": "歌词（要人声演唱时）" },
                "instrumental": { "type": "boolean", "description": "纯音乐，默认是" },
                "duration": { "type": "number", "description": "想要多长（秒），不传约 30 秒，最长约 180" },
                "model": { "type": "string", "description": model_hint("音乐") },
                "output_dir": { "type": "string", "description": OUTPUT_DIR },
                "options": { "type": "object", "description": OPTIONS }
            }),
            &["prompt"],
            false,
        ),
        tool(
            "pontex_get_generation",
            "查询生成结果",
            "查询生成进度和结果。传 ids 查指定的几次；不传就列出最近的生成，适合用户问「上次那个视频呢」。\
wait_seconds（最多 45）表示等到完成再返回，免得反复查询。返回里的 params 是当时的参数，改一项就能再来一版。"
                .into(),
            json!({
                "ids": { "type": "array", "items": { "type": "string" }, "description": "生成编号（g_ 开头）" },
                "wait_seconds": { "type": "integer", "minimum": 0, "maximum": 45, "description": "最多等多少秒" }
            }),
            &[],
            true,
        ),
        tool(
            "pontex_list_models",
            "可用模型和音色",
            "列出这把 Key 每一类（图片、视频、转写、配音、音乐）能用的模型：PonteX 推荐的（带一句「适合什么」，★ 是不传 model 时用的）和更多可选的；\
abilities 说明每一类开没开通；还有配音的音色。没有特别要求时不必调用，直接生成即可（不传 model 就用推荐的）；\
要按任务挑型号、给用户挑声音、或开工前确认能做什么时调用。".into(),
            json!({}),
            &[],
            true,
        ),
    ])
}

/// 处理 `tools/call`。不认识的工具名是协议错误；其余失败都作为工具结果返回，Agent 能看到原因。
pub async fn call(media: &Arc<Media>, params: &Value) -> Result<Value, String> {
    let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
    let workdir = params["_meta"][server::WORKDIR].as_str().map(std::path::PathBuf::from);
    let name = params["name"].as_str().unwrap_or_default();
    let outcome = match normalize(name, args).and_then(|args| check_args(name, &args).map(|()| args)) {
        Err(error) => Err(error),
        Ok(args) => run(media, name, args, workdir.as_deref()).await?,
    };
    Ok(answer(outcome))
}

/// 各家 Agent 常见的另一种写法 → 工具里的参数名。认成对的，不拒绝、不丢（丢了参考图就成了不带参考图出图，照样扣费）。
fn aliases(name: &str) -> &'static [(&'static str, &'static str)] {
    match name {
        "pontex_generate_image" => &[
            ("images", "reference_images"),
            ("image", "reference_images"),
            ("input_references", "reference_images"),
            ("reference_image", "reference_images"),
            ("references", "reference_images"),
            ("num_images", "n"),
            ("count", "n"),
        ],
        "pontex_generate_video" => &[
            ("generate_audio", "audio"),
            ("seconds", "duration"),
            ("length", "duration"),
            ("duration_seconds", "duration"),
            ("ratio", "aspect_ratio"),
            ("image", "first_frame"),
            ("first_frame_image", "first_frame"),
            ("start_image", "first_frame"),
        ],
        "pontex_generate_speech" => &[("input", "text"), ("voice_id", "voice")],
        "pontex_transcribe_audio" => &[("audio", "file"), ("path", "file")],
        _ => &[],
    }
}

/// 图片参数的各种写法（字符串、`{"image_url": …}`、`{"type":"image_url","image_url":{"url":…}}`）→ 地址字符串。
fn image_value(value: &Value) -> Value {
    let one = |v: &Value| -> Value {
        match v {
            Value::Object(o) => o
                .get("image_url")
                .map(|u| u.get("url").unwrap_or(u).clone())
                .or_else(|| o.get("url").cloned())
                .unwrap_or_else(|| v.clone()),
            other => other.clone(),
        }
    };
    match value {
        Value::Array(items) => Value::Array(items.iter().map(one).collect()),
        other => one(other),
    }
}

/// 调用前把参数理顺，能认的都认，不让 Agent 为写法多跑一趟：
/// - 常见的另一种参数名认成工具里的名字；参考图单张写成字符串也收；
/// - 工具自己的参数写进了 options（比如 options.model、options.duration）：外面没写就挪出来，一样就去掉，不一样才拒绝；
/// - options.stream 去掉（出图、视频不走流式）。
fn normalize(name: &str, args: Value) -> Result<Value, String> {
    let Value::Object(mut object) = args else { return Ok(args) };
    let tools = list();
    let known: Vec<String> = tools
        .as_array()
        .into_iter()
        .flatten()
        .find(|t| t["name"] == name)
        .and_then(|t| t["inputSchema"]["properties"].as_object())
        .map(|p| p.keys().filter(|k| *k != "options" && *k != "output_dir").cloned().collect())
        .unwrap_or_default();
    fn put(object: &mut Map<String, Value>, field: &str, value: Value) -> Result<(), String> {
        let value = match field {
            "reference_images" => match image_value(&value) {
                Value::Array(items) => Value::Array(items),
                Value::Null => return Ok(()),
                one => Value::Array(vec![one]),
            },
            "first_frame" => image_value(&value),
            _ => value,
        };
        match object.get(field) {
            None => {
                object.insert(field.to_string(), value);
                Ok(())
            }
            Some(existing) if *existing == value => Ok(()),
            Some(_) => Err(format!("{field} 写了两次、值不一样，不知道该用哪个：只写一处。这次没有生成，没有扣费。")),
        }
    }
    for (alias, field) in aliases(name) {
        if let Some(value) = object.remove(*alias) {
            put(&mut object, field, value)?;
        }
    }
    // 参考图只给了一张、写成了字符串或对象：理成数组。
    if let Some(value) = object.get("reference_images").filter(|v| !v.is_array()).cloned() {
        object.remove("reference_images");
        put(&mut object, "reference_images", value)?;
    }
    if let Some(Value::Object(mut options)) = object.get("options").cloned() {
        object.remove("options");
        options.remove("stream");
        for field in &known {
            if let Some(value) = options.remove(field) {
                put(&mut object, field, value)?;
            }
        }
        for (alias, field) in aliases(name) {
            if let Some(value) = options.remove(*alias) {
                put(&mut object, field, value)?;
            }
        }
        if !options.is_empty() {
            object.insert("options".into(), Value::Object(options));
        }
    }
    Ok(Value::Object(object))
}

/// 照工具清单里的参数核对：写错名字的参数不能悄悄丢掉（比如把参考图写成 images，就会变成不带参考图出图、照样扣费）。
fn check_args(name: &str, args: &Value) -> Result<(), String> {
    let Some(object) = args.as_object() else {
        return if args.is_null() { Ok(()) } else { Err("参数要是一个对象。这次没有生成，没有扣费。".into()) };
    };
    let tools = list();
    let Some(tool) = tools.as_array().into_iter().flatten().find(|t| t["name"] == name) else { return Ok(()) };
    let known: Vec<&str> = tool["inputSchema"]["properties"].as_object().map(|p| p.keys().map(String::as_str).collect()).unwrap_or_default();
    let unknown: Vec<&str> = object.keys().map(String::as_str).filter(|k| !known.contains(k)).collect();
    if unknown.is_empty() {
        return Ok(());
    }
    Err(format!(
        "不认识的参数：{}。这个工具的参数是：{}（模型特有的参数放进 options）。这次没有生成，没有扣费。",
        unknown.join("、"),
        known.join("、")
    ))
}

async fn run(media: &Arc<Media>, name: &str, args: Value, workdir: Option<&std::path::Path>) -> Result<Result<(String, Value), String>, String> {
    let workdir = workdir.map(std::path::Path::to_path_buf);
    Ok(match name {
        "pontex_generate_image" => handlers::image(media, args, workdir.as_deref()).await,
        "pontex_generate_video" => handlers::video(media, args, workdir.as_deref()).await,
        "pontex_transcribe_audio" => handlers::transcribe(media, args, workdir.as_deref()).await,
        "pontex_generate_speech" => handlers::speech(media, args, workdir.as_deref()).await,
        "pontex_generate_music" => handlers::music(media, args, workdir.as_deref()).await,
        "pontex_get_generation" => handlers::get(media, args).await,
        "pontex_list_models" => handlers::models(media).await,
        other => return Err(format!("unknown tool: {other}")),
    })
}

fn answer(outcome: Result<(String, Value), String>) -> Value {
    match outcome {
        Ok((text, data)) => json!({
            "content": [{ "type": "text", "text": text }],
            "structuredContent": data,
            "isError": false
        }),
        Err(text) => {
            // 程序要分辨的失败带一个稳定的代码，其余只给文字。
            let code = match text.as_str() {
                gateway::NOT_CONNECTED => "KEY_NOT_CONNECTED",
                t if t.starts_with(handlers::NOT_ENABLED_HEAD) => "NOT_ENABLED",
                t if t.starts_with(handlers::NEEDS_MODEL_HEAD) => "NEEDS_MODEL",
                _ => "FAILED",
            };
            json!({ "content": [{ "type": "text", "text": text }], "structuredContent": { "error": code }, "isError": true })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn common_ways_of_writing_arguments_just_work() {
        let image = normalize("pontex_generate_image", json!({ "prompt": "猫", "images": [{ "image_url": "/a.png" }], "options": { "model": "openai/gpt-image-2", "stream": false, "seed": 7 } })).unwrap();
        assert_eq!(image, json!({ "prompt": "猫", "reference_images": ["/a.png"], "model": "openai/gpt-image-2", "options": { "seed": 7 } }));
        let one = normalize("pontex_generate_image", json!({ "prompt": "猫", "image": "/a.png" })).unwrap();
        assert_eq!(one["reference_images"], json!(["/a.png"]));
        let video = normalize("pontex_generate_video", json!({ "prompt": "海", "seconds": 8, "generate_audio": false, "options": { "duration": 8 } })).unwrap();
        assert_eq!((video["duration"].clone(), video["audio"].clone(), video.get("options").is_none()), (json!(8), json!(false), true));
        let clash = normalize("pontex_generate_video", json!({ "prompt": "海", "duration": 5, "options": { "duration": 8 } })).unwrap_err();
        assert!(clash.contains("duration") && clash.contains("没有扣费"), "{clash}");
        assert!(check_args("pontex_generate_image", &image).is_ok());
    }

    #[test]
    fn misspelled_arguments_are_refused_before_anything_is_sent() {
        let err = check_args("pontex_generate_image", &json!({ "prompt": "猫", "pictures": ["/a.png"] })).unwrap_err();
        assert!(err.contains("pictures") && err.contains("reference_images") && err.contains("没有扣费"), "{err}");
        assert!(check_args("pontex_generate_image", &json!({ "prompt": "猫", "reference_images": ["/a.png"] })).is_ok());
        let aliased = normalize("pontex_generate_video", json!({ "prompt": "猫", "generate_audio": false })).unwrap();
        assert!(check_args("pontex_generate_video", &aliased).is_ok());
        assert!(check_args("pontex_list_models", &Value::Null).is_ok());
        assert!(check_args("pontex_generate_image", &json!("猫")).is_err());
    }

    #[test]
    fn model_descriptions_steer_to_the_recommendation() {
        let tools = list();
        for tool in tools.as_array().unwrap() {
            let text = tool.to_string();
            assert!(!text.contains("默认 5") && !text.contains("480p") && !text.contains("第一个是默认"), "{}", tool["name"]);
            if let Some(model) = tool["inputSchema"]["properties"].get("model") {
                assert!(model["description"].as_str().unwrap().contains("推荐"), "{}", tool["name"]);
            }
        }
    }
}

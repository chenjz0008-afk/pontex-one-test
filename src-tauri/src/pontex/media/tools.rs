//! Agent 看到的七个工具：出图、出视频、转写、配音、音乐，查结果、看模型。描述只写准则、不写台词，怎么跟用户说由 Agent 按上下文自己组织。
//! 每个工具做什么在 `handlers`。

use std::sync::Arc;

use serde_json::{json, Value};

use super::{gateway, handlers, server, Media};

/// 初始化时给 Agent 的总说明。不是每个客户端都会读它，所以要紧的规则在每个工具的描述里也写了。
pub const INSTRUCTIONS: &str = "PonteX 媒体生成：出图、出视频、语音转文字、配音、音乐，成品自动保存到本地。\
图片、转写、配音在用户想要时直接做；视频和音乐先用一两句自然的话和用户对一下，用户同意或已明确要求时再做。视频默认带声音，台词写进描述里。\
这把 Key 没开通某一类时，工具会说清楚，照着告诉用户，不要改用别的服务。\
做完的结果里 cost 是这一次实际扣的额度（◆，和控制台一致）；要一次做很多个时，先做一个，用它乘数量告诉用户大概花多少。\
文字工作由你自己完成，不需要调用别的模型。\
不要向用户罗列技术参数，也不要使用固定格式。";

const OUTPUT_DIR: &str = "保存目录的绝对路径。一般不用传：默认存到你当前工作文件夹里的 pontex-output；用户要放到别处时再传。";
const IMAGE_INPUT: &str = "本地图片的绝对路径、https 链接，或之前生成结果的编号（g_ 开头）。";
const OPTIONS: &str = "模型特有的其他参数，原样交给模型。一般不需要。";

fn tool(name: &str, title: &str, description: String, properties: Value, required: &[&str], read_only: bool) -> Value {
    json!({
        "name": name,
        "title": title,
        "description": description,
        "inputSchema": { "type": "object", "properties": properties, "required": required },
        "annotations": { "readOnlyHint": read_only, "destructiveHint": false, "openWorldHint": true },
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
                "model": { "type": "string", "description": "模型名，不传用默认的图片模型" },
                "n": { "type": "integer", "minimum": 1, "maximum": 10, "description": "张数，默认 1" },
                "size": { "type": "string", "description": "尺寸，如 1024x1024、1024x1536（竖）、1536x1024（横）" },
                "quality": { "type": "string", "description": "质量档，如 low、medium、high" },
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
模型不出声音时：没传 audio 会自动做成无声的，结果里会说明；传了 audio=true 则不生成、不收费，并说明原因。结果里有「注意」时如实转告用户。\
提交后立即返回编号，通常 1 到 5 分钟完成；用 pontex_get_generation 查询（可传 wait_seconds 等待）。即使不再查询，完成后也会自动保存。"
                .into(),
            json!({
                "prompt": { "type": "string", "description": "画面描述：主体、动作、镜头运动、光线、风格" },
                "model": { "type": "string", "description": "模型名，不传用默认的视频模型" },
                "duration": { "type": "number", "description": "时长（秒），默认 5" },
                "resolution": { "type": "string", "description": "分辨率档，如 480p、720p、1080p，默认 720p" },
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
                "model": { "type": "string", "description": "转写模型名，不传用默认的" },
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
                "model": { "type": "string", "description": "配音模型名，不传用默认的" },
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
                "model": { "type": "string", "description": "模型名，不传用默认的" },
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
            "列出这把 Key 能用的图片、视频、转写、配音、音乐模型（abilities 说明每一类开没开通），以及配音的音色。\
用户没指定模型时不必调用，直接用默认的即可；要给用户挑声音、或开工前确认能做什么时调用。".into(),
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
    let outcome = match params["name"].as_str().unwrap_or_default() {
        "pontex_generate_image" => handlers::image(media, args, workdir.as_deref()).await,
        "pontex_generate_video" => handlers::video(media, args, workdir.as_deref()).await,
        "pontex_transcribe_audio" => handlers::transcribe(media, args, workdir.as_deref()).await,
        "pontex_generate_speech" => handlers::speech(media, args, workdir.as_deref()).await,
        "pontex_generate_music" => handlers::music(media, args, workdir.as_deref()).await,
        "pontex_get_generation" => handlers::get(media, args).await,
        "pontex_list_models" => handlers::models(media).await,
        other => return Err(format!("unknown tool: {other}")),
    };
    Ok(match outcome {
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
                _ => "FAILED",
            };
            json!({ "content": [{ "type": "text", "text": text }], "structuredContent": { "error": code }, "isError": true })
        }
    })
}

//! Agent 看到的七个工具：图片、视频、音频。描述只写准则、不写台词，怎么跟用户说由 Agent 按上下文自己组织。
//! 每个工具做什么在 `handlers`。

use std::sync::Arc;

use serde_json::{json, Value};

use super::{gateway, handlers, Media};

/// 初始化时给 Agent 的总说明。不是每个客户端都会读它，所以要紧的规则在每个工具的描述里也写了。
pub const INSTRUCTIONS: &str = "PonteX 媒体生成：出图、出视频、配音、音乐音效、语音转文字，成品自动保存到本地。\
图片、配音、音乐和转写在用户想要时直接做；视频先用一两句自然的话和用户对一下，用户同意或已明确要求时再做。\
文字工作由你自己完成，不需要调用别的模型。\
不要向用户罗列技术参数，也不要使用固定格式。";

const OUTPUT_DIR: &str = "保存目录的绝对路径。建议传「当前工作目录/pontex-output」；不传就存到 ~/PonteX/pontex-output。";
const IMAGE_INPUT: &str = "本地图片的绝对路径、https 链接，或之前生成结果的编号（g_ 开头）。";
const OPTIONS: &str = "模型特有的其他参数，原样交给模型。一般不需要。";
const ASYNC_NOTE: &str = "通常几十秒内完成；如果返回仍在进行，用 pontex_get_generation 取结果。";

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
            format!("生成图片并保存到本地，返回文件路径。用户想要图片时直接调用，不需要先确认。\
可以一次出多张（n）；要改图、换背景、保持同一个主体时，把原图放进 reference_images。\
提示词写清楚主体、场景、构图、光线和风格。{ASYNC_NOTE}"),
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
            "生成一段视频，完成后自动保存到本地。\
视频耗时更长：调用前，用一两句自然的话让用户知道你打算生成什么——画面内容、大概时长、横屏还是竖屏；\
如果你替用户做了他可能想不到的选择（比如用某张图做首帧、做成无声的），顺带说一句。用户同意后再调用。\
用户已经说清楚并明确要求生成时，直接调用，不要再问。不要罗列技术参数，不要使用固定格式。\
提交后立即返回编号，通常 1 到 5 分钟完成；用 pontex_get_generation 查询（可传 wait_seconds 等待）。即使不再查询，完成后也会自动保存。"
                .into(),
            json!({
                "prompt": { "type": "string", "description": "画面描述：主体、动作、镜头运动、光线、风格" },
                "model": { "type": "string", "description": "模型名，不传用默认的视频模型" },
                "duration": { "type": "number", "description": "时长（秒），默认 5" },
                "resolution": { "type": "string", "description": "分辨率档，如 480p、720p、1080p，默认 720p" },
                "aspect_ratio": { "type": "string", "description": "画面比例，如 16:9（横）、9:16（竖）、1:1" },
                "audio": { "type": "boolean", "description": "是否同时生成声音" },
                "first_frame": { "type": "string", "description": format!("首帧图片：{IMAGE_INPUT}") },
                "output_dir": { "type": "string", "description": OUTPUT_DIR },
                "options": { "type": "object", "description": OPTIONS }
            }),
            &["prompt"],
            false,
        ),
        tool(
            "pontex_generate_speech",
            "生成配音",
            format!("把文字合成为配音（旁白、朗读、口播），保存成音频文件。用户要时直接调用，不需要先确认。\
很长的文字分段调用。voice 可以用模型自带的音色名，也可以用 pontex_list_models 列出的自定义音色（voice_ 开头）。{ASYNC_NOTE}"),
            json!({
                "text": { "type": "string", "description": "要读出来的文字" },
                "model": { "type": "string", "description": "配音模型名，不传用默认的" },
                "voice": { "type": "string", "description": "音色" },
                "format": { "type": "string", "description": "音频格式，如 mp3、wav，取值以模型为准" },
                "speed": { "type": "number", "description": "语速倍数，如 1.0" },
                "output_dir": { "type": "string", "description": OUTPUT_DIR },
                "options": { "type": "object", "description": OPTIONS }
            }),
            &["text"],
            false,
        ),
        tool(
            "pontex_generate_music",
            "生成音乐或音效",
            format!("生成一段音乐、背景乐或音效，保存成音频文件。用户要时直接调用，不需要先确认。\
描述写清楚风格、情绪、乐器、节奏和用途；要唱的就给 lyrics，纯音乐就设 instrumental。{ASYNC_NOTE}"),
            json!({
                "prompt": { "type": "string", "description": "想要的音乐或音效" },
                "model": { "type": "string", "description": "模型名，不传用默认的" },
                "lyrics": { "type": "string", "description": "歌词（要人声演唱时）" },
                "instrumental": { "type": "boolean", "description": "纯音乐，不要人声" },
                "duration": { "type": "number", "description": "时长（秒），部分模型支持" },
                "output_dir": { "type": "string", "description": OUTPUT_DIR },
                "options": { "type": "object", "description": OPTIONS }
            }),
            &["prompt"],
            false,
        ),
        tool(
            "pontex_transcribe_audio",
            "语音转文字",
            format!("把本地音频或视频文件里的说话转成文字，返回文字并另存一份文件。用户要时直接调用。\
文件不超过 26 MB，更长的先切分。要字幕就把 format 设成 srt 或 vtt。{ASYNC_NOTE}"),
            json!({
                "file": { "type": "string", "description": "音频或视频文件的绝对路径，或之前生成结果的编号（g_ 开头）" },
                "model": { "type": "string", "description": "转写模型名，不传用默认的" },
                "language": { "type": "string", "description": "说话的语言，如 zh、en；不传由模型判断" },
                "format": { "type": "string", "enum": ["text", "srt", "vtt"], "description": "要纯文字还是字幕" },
                "prompt": { "type": "string", "description": "提示词：专有名词、上下文，帮助认准" },
                "output_dir": { "type": "string", "description": OUTPUT_DIR },
                "options": { "type": "object", "description": OPTIONS }
            }),
            &["file"],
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
            "列出当前账号能用的图片、视频、配音、音乐音效、转写模型，以及企业已有的自定义音色。用户没指定模型时不必调用，直接用默认的即可。".into(),
            json!({}),
            &[],
            true,
        ),
    ])
}

/// 处理 `tools/call`。不认识的工具名是协议错误；其余失败都作为工具结果返回，Agent 能看到原因。
pub async fn call(media: &Arc<Media>, params: &Value) -> Result<Value, String> {
    let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
    let outcome = match params["name"].as_str().unwrap_or_default() {
        "pontex_generate_image" => handlers::image(media, args).await,
        "pontex_generate_video" => handlers::video(media, args).await,
        "pontex_generate_speech" => handlers::speech(media, args).await,
        "pontex_generate_music" => handlers::music(media, args).await,
        "pontex_transcribe_audio" => handlers::transcribe(media, args).await,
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
            let code = if text == gateway::NOT_CONNECTED { "KEY_NOT_CONNECTED" } else { "FAILED" };
            json!({ "content": [{ "type": "text", "text": text }], "structuredContent": { "error": code }, "isError": true })
        }
    })
}

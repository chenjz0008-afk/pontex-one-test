//! Agent 看到的四个工具：出图、出视频，查结果、看模型。描述只写准则、不写台词，怎么跟用户说由 Agent 按上下文自己组织。
//! 每个工具做什么在 `handlers`。

use std::sync::Arc;

use serde_json::{json, Value};

use super::{gateway, handlers, server, Media};

/// 初始化时给 Agent 的总说明。不是每个客户端都会读它，所以要紧的规则在每个工具的描述里也写了。
pub const INSTRUCTIONS: &str = "PonteX 媒体生成：出图、出视频，成品自动保存到本地。\
图片在用户想要时直接做；视频先用一两句自然的话和用户对一下，用户同意或已明确要求时再做。视频默认带声音，台词写进描述里。\
文字工作由你自己完成，不需要调用别的模型。\
不要向用户罗列技术参数，也不要使用固定格式。";

/// 0.12.1 下线的工具：不再列出，但老版本技能脚本还可能调到。回一句明确的话（而不是「没有这个工具」，那会被老脚本当成 One 太旧）。
const RETIRED: &[&str] = &["pontex_generate_speech", "pontex_generate_music", "pontex_transcribe_audio"];
pub const NOT_AVAILABLE: &str = "PonteX 目前只提供出图和出视频，暂时不做配音、音乐音效和语音转文字。\
如实告诉用户这一步 PonteX 做不了，可以请用户提供现成的音频或文字稿；不要改用别的服务，也不要向用户要别的 Key。";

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
            "可用模型",
            "列出当前账号能用的图片和视频模型。用户没指定模型时不必调用，直接用默认的即可。".into(),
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
        "pontex_get_generation" => handlers::get(media, args).await,
        "pontex_list_models" => handlers::models(media).await,
        name if RETIRED.contains(&name) => Err(NOT_AVAILABLE.into()),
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
                NOT_AVAILABLE => "NOT_AVAILABLE",
                _ => "FAILED",
            };
            json!({ "content": [{ "type": "text", "text": text }], "structuredContent": { "error": code }, "isError": true })
        }
    })
}

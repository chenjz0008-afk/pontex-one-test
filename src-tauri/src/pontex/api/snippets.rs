//! 按项目的语言和 SDK 给出能直接用的代码。改了样例要用真的官方 SDK 再逐段跑一遍：
//! `export_for_real_sdks` 这个测试（平时跳过）会把每一段导出成文件。
//!
//! 每一段都守这几条（平台的规则，手写最容易错的地方）：
//! - 地址默认线上：部署到别处只填 Key 就能用，不会误连 127.0.0.1；
//! - Python 的 SDK 会跟着系统代理走，连本机也走：对 127.0.0.1 单独直连；
//! - 文字类 200 里也可能是错误，要看一眼 `error`；备选型号交给平台换（`models`），不在客户端重发；
//! - 出图、配音、视频、音乐是一次一付：关掉 SDK 的自动重试，免得超时后重复扣费；
//! - 出图写明尺寸：不写按最贵的一档收；配音写明格式：不写可能是播放器打不开的 PCM。

use super::super::consts::API_ORIGIN;
use super::super::media::policy::Type;
use super::project::{Language, Sdk, Shape};
use super::{model_var, BASE_URL, KEY};

/// 一类要接的能力。
pub struct Need {
    pub ty: Type,
    pub model: String,
    /// 这会儿答不了时平台自动改用的（只有文字、看图用得上）。
    pub fallback: Vec<String>,
    /// 配音的音色。
    pub voice: Option<String>,
    /// 视频默认几秒。
    pub seconds: u32,
}

/// 装依赖的命令；都有了就是空的。
pub fn install(shape: &Shape, sdk: Sdk) -> Option<String> {
    let mut missing = Vec::new();
    if !shape.sdks.contains(&sdk) {
        missing.push(sdk.package(shape.language));
    }
    if !shape.loads_env {
        match shape.language {
            Language::Python => missing.push("python-dotenv"),
            Language::Node(_) => missing.push("dotenv"),
            _ => {}
        }
    }
    let known = matches!(shape.language, Language::Python | Language::Node(_));
    (known && !missing.is_empty()).then(|| format!("{} {}", shape.add, missing.join(" ")))
}

pub fn code(shape: &Shape, sdk: Sdk, needs: &[Need]) -> String {
    let parts: Vec<String> = match shape.language {
        Language::Python => std::iter::once(python_client(sdk)).chain(needs.iter().map(|n| python(sdk, n))).collect(),
        Language::Node(ts) => std::iter::once(node_client(shape, sdk)).chain(needs.iter().map(|n| node(sdk, n, ts))).collect(),
        Language::Other(_) | Language::Unknown => needs.iter().map(http).collect(),
    };
    fill(&parts.join("\n\n"))
}

/// 代码块的语言标记。
pub fn fence(language: Language) -> &'static str {
    match language {
        Language::Python => "python",
        Language::Node(true) => "ts",
        Language::Node(false) => "js",
        _ => "bash",
    }
}

fn fill(text: &str) -> String {
    text.replace("@ORIGIN@", API_ORIGIN).replace("@KEY@", KEY).replace("@BASE@", BASE_URL)
}

fn per_need(template: &str, need: &Need) -> String {
    let fallback = need.fallback.iter().map(|m| format!("\"{m}\"")).collect::<Vec<_>>().join(", ");
    template
        .replace("@VAR@", &model_var(need.ty.key()))
        .replace("@FALLBACK@", &fallback)
        .replace("@VOICE@", need.voice.as_deref().unwrap_or("换成这个型号支持的音色名"))
        .replace("@SECONDS@", &need.seconds.to_string())
        .trim_matches('\n')
        .to_string()
}

/// `gpt-image` 系列：有画质档，改图走单独的接口。
fn gpt_image(model: &str) -> bool {
    model.rsplit('/').next().is_some_and(|m| m.starts_with("gpt-image"))
}

// ---------- Python ----------

fn python_client(sdk: Sdk) -> String {
    match sdk {
        Sdk::OpenAi => r#"import os
from dotenv import load_dotenv
from openai import DefaultHttpxClient, OpenAI

load_dotenv()
client = OpenAI(
    base_url=os.environ.get("@BASE@") or "@ORIGIN@",
    api_key=os.environ["@KEY@"],
    timeout=180,
    # 电脑开着系统代理时，连本机的 PonteX One 也要直连
    http_client=DefaultHttpxClient(mounts={"all://127.0.0.1": None}),
)"#,
        Sdk::Anthropic => r#"import os
import anthropic
from dotenv import load_dotenv

load_dotenv()
client = anthropic.Anthropic(
    base_url=os.environ.get("@BASE@") or "@ORIGIN@",
    api_key=os.environ["@KEY@"],
    timeout=180,
    # 电脑开着系统代理时，连本机的 PonteX One 也要直连
    http_client=anthropic.DefaultHttpxClient(mounts={"all://127.0.0.1": None}),
)"#,
        Sdk::Google => r#"import os
from dotenv import load_dotenv
from google import genai
from google.genai import types

load_dotenv()
client = genai.Client(
    api_key=os.environ["@KEY@"],
    http_options=types.HttpOptions(
        base_url=os.environ.get("@BASE@") or "@ORIGIN@",
        timeout=180_000,
        # 电脑开着系统代理时，连本机的 PonteX One 也要直连
        client_args={"mounts": {"all://127.0.0.1": None}},
    ),
)"#,
    }
    .to_string()
}

fn python(sdk: Sdk, need: &Need) -> String {
    let template = match (sdk, need.ty) {
        (Sdk::Anthropic, Type::Text) => r#"
def ask(prompt: str, system: str = "你是一个可靠的助手。") -> str:
    r = client.messages.create(
        model=os.environ["@VAR@"],
        max_tokens=4096,
        system=system,
        messages=[{"role": "user", "content": prompt}],
    )
    return "".join(block.text for block in r.content if block.type == "text")
"#,
        (Sdk::Anthropic, Type::Vision) => r#"
import base64
import mimetypes


def look(image_path: str, prompt: str) -> str:
    mime = mimetypes.guess_type(image_path)[0] or "image/png"
    with open(image_path, "rb") as f:
        data = base64.b64encode(f.read()).decode()
    r = client.messages.create(
        model=os.environ["@VAR@"],
        max_tokens=4096,
        messages=[{"role": "user", "content": [
            {"type": "image", "source": {"type": "base64", "media_type": mime, "data": data}},
            {"type": "text", "text": prompt},
        ]}],
    )
    return "".join(block.text for block in r.content if block.type == "text")
"#,
        (Sdk::Google, Type::Text) => r#"
def ask(prompt: str) -> str:
    r = client.models.generate_content(model=os.environ["@VAR@"], contents=prompt)
    return r.text or ""
"#,
        (Sdk::Google, Type::Vision) => r#"
import mimetypes


def look(image_path: str, prompt: str) -> str:
    mime = mimetypes.guess_type(image_path)[0] or "image/png"
    with open(image_path, "rb") as f:
        image = types.Part.from_bytes(data=f.read(), mime_type=mime)
    r = client.models.generate_content(model=os.environ["@VAR@"], contents=[image, prompt])
    return r.text or ""
"#,
        (_, Type::Text) => r#"
TEXT_FALLBACK = [@FALLBACK@]  # 主型号这会儿答不了时，平台自动改用


def ask(prompt: str, system: str = "你是一个可靠的助手。") -> str:
    r = client.chat.completions.create(
        model=os.environ["@VAR@"],
        messages=[{"role": "system", "content": system}, {"role": "user", "content": prompt}],
        extra_body={"models": TEXT_FALLBACK} if TEXT_FALLBACK else None,
    )
    if getattr(r, "error", None) or not r.choices:
        raise RuntimeError(f"PonteX 没有答完：{getattr(r, 'error', None)}")
    return r.choices[0].message.content or ""
"#,
        (_, Type::Vision) => r#"
import base64
import mimetypes

VISION_FALLBACK = [@FALLBACK@]  # 主型号这会儿答不了时，平台自动改用


def look(image_path: str, prompt: str, schema: dict | None = None) -> str:
    """看一张图。传 schema（JSON Schema）就按固定字段返回 JSON 文本，适合整理成表格。"""
    # 手机原图先缩到长边 1600 像素再传进来：费用约为原图的四分之一，也更快，单据上的字一般照样看得清
    mime = mimetypes.guess_type(image_path)[0] or "image/png"
    with open(image_path, "rb") as f:
        url = f"data:{mime};base64,{base64.b64encode(f.read()).decode()}"
    extra = {}
    if schema:
        extra["response_format"] = {"type": "json_schema", "json_schema": {"name": "result", "schema": schema}}
    r = client.chat.completions.create(
        model=os.environ["@VAR@"],
        messages=[{"role": "user", "content": [
            {"type": "text", "text": prompt},
            {"type": "image_url", "image_url": {"url": url}},
        ]}],
        extra_body={"models": VISION_FALLBACK} if VISION_FALLBACK else None,
        **extra,
    )
    if getattr(r, "error", None) or not r.choices:
        raise RuntimeError(f"PonteX 没有答完：{getattr(r, 'error', None)}")
    return r.choices[0].message.content or ""
"#,
        (_, Type::Embedding) => r#"
def embed(texts: list[str]) -> list[list[float]]:
    # 换型号后向量不通用：要把存过的内容全部重算一遍
    r = client.embeddings.create(model=os.environ["@VAR@"], input=texts)
    return [item.embedding for item in r.data]
"#,
        (_, Type::Image) if gpt_image(&need.model) => r#"
import base64


def draw(prompt: str, save_to: str, reference: str | None = None) -> str:
    """出一张图；给 reference（图片路径）就按这张图改。"""
    once = client.with_options(max_retries=0)  # 出图一次一付，不自动重试
    options = dict(model=os.environ["@VAR@"], prompt=prompt, size="1024x1024", quality="medium", n=1)
    if reference:
        with open(reference, "rb") as image:
            r = once.images.edit(image=image, **options)
    else:
        r = once.images.generate(**options)
    with open(save_to, "wb") as f:
        f.write(base64.b64decode(r.data[0].b64_json))
    return save_to
"#,
        (_, Type::Image) => r#"
import base64
import mimetypes


def draw(prompt: str, save_to: str, reference: str | None = None) -> str:
    """出一张图；给 reference（图片路径）就按这张图改。"""
    extra = {}
    if reference:
        mime = mimetypes.guess_type(reference)[0] or "image/png"
        with open(reference, "rb") as image:
            url = f"data:{mime};base64,{base64.b64encode(image.read()).decode()}"
        extra["input_references"] = [{"type": "image_url", "image_url": {"url": url}}]
    once = client.with_options(max_retries=0)  # 出图一次一付，不自动重试
    r = once.images.generate(model=os.environ["@VAR@"], prompt=prompt, size="1024x1024", n=1, extra_body=extra)
    with open(save_to, "wb") as f:
        f.write(base64.b64decode(r.data[0].b64_json))
    return save_to
"#,
        (_, Type::Speech) => r#"
def speak(text: str, save_to: str = "out.mp3") -> str:
    once = client.with_options(max_retries=0)  # 配音一次一付，不自动重试
    r = once.audio.speech.create(
        model=os.environ["@VAR@"],
        voice="@VOICE@",
        input=text,
        response_format="mp3",
    )
    with open(save_to, "wb") as f:
        f.write(r.read())
    return save_to
"#,
        (_, Type::Transcription) => r#"
def transcribe(audio_path: str) -> str:
    # 单个文件不超过 25 MB，长录音先切段
    once = client.with_options(max_retries=0)
    with open(audio_path, "rb") as f:
        return once.audio.transcriptions.create(model=os.environ["@VAR@"], file=f).text
"#,
        (_, Type::Video) => r#"
import json
import time
import urllib.request


def _pontex(path: str, body: dict | None = None):
    base = (os.environ.get("@BASE@") or "@ORIGIN@").rstrip("/")
    local = base.startswith("http://127.0.0.1")
    opener = urllib.request.build_opener(*([urllib.request.ProxyHandler({})] if local else []))
    headers = {"Authorization": f"Bearer {os.environ['@KEY@']}", "Content-Type": "application/json"}
    data = json.dumps(body).encode() if body is not None else None
    return opener.open(urllib.request.Request(base + path, data=data, headers=headers), timeout=180)


def film(prompt: str, save_to: str = "out.mp4") -> str:
    """提交一次、扣一次费；之后只查进度，失败会自动全额退款。"""
    with _pontex("/v1/videos", {"model": os.environ["@VAR@"], "prompt": prompt, "duration": @SECONDS@, "aspect_ratio": "16:9"}) as r:
        job = json.load(r)
    while job["status"] not in ("succeeded", "failed", "expired"):
        time.sleep(8)
        with _pontex(f"/v1/videos/{job['id']}") as r:
            job = json.load(r)
    if job["status"] != "succeeded":
        raise RuntimeError(f"视频没做成，费用已退回：{job.get('error')}")
    with _pontex(f"/v1/videos/{job['id']}/content") as r, open(save_to, "wb") as f:
        while chunk := r.read(1 << 20):
            f.write(chunk)
    return save_to
"#,
        (_, Type::Music) => r#"
import base64


def compose(prompt: str, save_to: str = "song.mp3") -> str:
    once = client.with_options(max_retries=0)  # 音乐一次一付，不自动重试
    audio = b""
    stream = once.chat.completions.create(
        model=os.environ["@VAR@"],
        messages=[{"role": "user", "content": prompt}],
        modalities=["text", "audio"],
        stream=True,
    )
    for chunk in stream:
        part = getattr(chunk.choices[0].delta, "audio", None) if chunk.choices else None
        # 新版 SDK 给的是对象，老版本是字典
        data = part.get("data") if isinstance(part, dict) else getattr(part, "data", None)
        if data:
            audio += base64.b64decode(data)
    if not audio:
        raise RuntimeError("没有收到音乐")
    with open(save_to, "wb") as f:
        f.write(audio)
    return save_to
"#,
    };
    per_need(template, need)
}

// ---------- Node ----------

fn node_client(shape: &Shape, sdk: Sdk) -> String {
    let env = if shape.loads_env && shape.next { "" } else { "import \"dotenv/config\";\n" };
    let body = match sdk {
        Sdk::OpenAi => r#"import OpenAI from "openai";

const client = new OpenAI({
  baseURL: process.env.@BASE@ || "@ORIGIN@",
  apiKey: process.env.@KEY@,
  timeout: 180_000,
});"#,
        Sdk::Anthropic => r#"import Anthropic from "@anthropic-ai/sdk";

const client = new Anthropic({
  baseURL: process.env.@BASE@ || "@ORIGIN@",
  apiKey: process.env.@KEY@,
  timeout: 180_000,
});"#,
        Sdk::Google => r#"import { GoogleGenAI } from "@google/genai";

const client = new GoogleGenAI({
  apiKey: process.env.@KEY@,
  httpOptions: { baseUrl: process.env.@BASE@ || "@ORIGIN@", timeout: 180_000 },
});"#,
    };
    format!("{env}{body}")
}

fn node(sdk: Sdk, need: &Need, ts: bool) -> String {
    let template = match (sdk, need.ty) {
        (Sdk::Anthropic, Type::Text) => r#"
export async function ask(prompt@S@, system = "你是一个可靠的助手。") {
  const r = await client.messages.create({
    model: process.env.@VAR@@!@,
    max_tokens: 4096,
    system,
    messages: [{ role: "user", content: prompt }],
  });
  return r.content.map((block) => (block.type === "text" ? block.text : "")).join("");
}
"#,
        (Sdk::Anthropic, Type::Vision) => r#"
import { readFile } from "node:fs/promises";

export async function look(imagePath@S@, prompt@S@) {
  const type = imagePath.endsWith(".png") ? "image/png" : imagePath.endsWith(".webp") ? "image/webp" : "image/jpeg";
  const data = (await readFile(imagePath)).toString("base64");
  const r = await client.messages.create({
    model: process.env.@VAR@@!@,
    max_tokens: 4096,
    messages: [{ role: "user", content: [
      { type: "image", source: { type: "base64", media_type: type, data } },
      { type: "text", text: prompt },
    ] }],
  });
  return r.content.map((block) => (block.type === "text" ? block.text : "")).join("");
}
"#,
        (Sdk::Google, Type::Text) => r#"
export async function ask(prompt@S@) {
  const r = await client.models.generateContent({ model: process.env.@VAR@@!@, contents: prompt });
  return r.text ?? "";
}
"#,
        (Sdk::Google, Type::Vision) => r#"
import { readFile } from "node:fs/promises";

export async function look(imagePath@S@, prompt@S@) {
  const mimeType = imagePath.endsWith(".png") ? "image/png" : imagePath.endsWith(".webp") ? "image/webp" : "image/jpeg";
  const data = (await readFile(imagePath)).toString("base64");
  const r = await client.models.generateContent({
    model: process.env.@VAR@@!@,
    contents: [{ role: "user", parts: [{ inlineData: { mimeType, data } }, { text: prompt }] }],
  });
  return r.text ?? "";
}
"#,
        (_, Type::Text) => r#"
// 主型号这会儿答不了时，平台自动改用
const textFallback = { models: [@FALLBACK@] };

export async function ask(prompt@S@, system = "你是一个可靠的助手。") {
  const r = await client.chat.completions.create({
    model: process.env.@VAR@@!@,
    messages: [{ role: "system", content: system }, { role: "user", content: prompt }],
    ...textFallback,
  });
  const error = (r@ANY@).error;
  if (error || !r.choices?.length) throw new Error(`PonteX 没有答完：${JSON.stringify(error)}`);
  return r.choices[0].message.content ?? "";
}
"#,
        (_, Type::Vision) => r#"
import { readFile } from "node:fs/promises";

// 主型号这会儿答不了时，平台自动改用
const visionFallback = { models: [@FALLBACK@] };

/** 看一张图。传 schema（JSON Schema）就按固定字段返回 JSON 文本，适合整理成表格。 */
export async function look(imagePath@S@, prompt@S@, schema@SCHEMA@) {
  const type = imagePath.endsWith(".png") ? "image/png" : imagePath.endsWith(".webp") ? "image/webp" : "image/jpeg";
  // 手机原图先缩到长边 1600 像素再传进来：费用约为原图的四分之一，也更快，单据上的字一般照样看得清
  const url = `data:${type};base64,${(await readFile(imagePath)).toString("base64")}`;
  const r = await client.chat.completions.create({
    model: process.env.@VAR@@!@,
    messages: [{ role: "user", content: [{ type: "text", text: prompt }, { type: "image_url", image_url: { url } }] }],
    ...(schema ? { response_format: { type: "json_schema"@CONST@, json_schema: { name: "result", schema } } } : {}),
    ...visionFallback,
  });
  const error = (r@ANY@).error;
  if (error || !r.choices?.length) throw new Error(`PonteX 没有答完：${JSON.stringify(error)}`);
  return r.choices[0].message.content ?? "";
}
"#,
        (_, Type::Embedding) => r#"
export async function embed(texts@LIST@) {
  // 换型号后向量不通用：要把存过的内容全部重算一遍
  const r = await client.embeddings.create({ model: process.env.@VAR@@!@, input: texts });
  return r.data.map((item) => item.embedding);
}
"#,
        (_, Type::Image) if gpt_image(&need.model) => r#"
import { createReadStream } from "node:fs";
import { writeFile } from "node:fs/promises";

/** 出一张图；给 reference（图片路径）就按这张图改。 */
export async function draw(prompt@S@, saveTo@S@, reference@OPT@) {
  const options = { model: process.env.@VAR@@!@, prompt, size: "1024x1024"@CONST@, quality: "medium"@CONST@, n: 1 };
  const once = { maxRetries: 0 }; // 出图一次一付，不自动重试
  const r = reference
    ? await client.images.edit({ ...options, image: createReadStream(reference) }, once)
    : await client.images.generate(options, once);
  await writeFile(saveTo, Buffer.from(r.data@!@[0].b64_json@!@, "base64"));
  return saveTo;
}
"#,
        (_, Type::Image) => r#"
import { readFile, writeFile } from "node:fs/promises";

/** 出一张图；给 reference（图片路径）就按这张图改。 */
export async function draw(prompt@S@, saveTo@S@, reference@OPT@) {
  const image = reference && `data:image/${reference.endsWith(".png") ? "png" : "jpeg"};base64,${(await readFile(reference)).toString("base64")}`;
  const r = await client.images.generate(
    {
      model: process.env.@VAR@@!@, prompt, size: "1024x1024", n: 1,
      ...(image ? { input_references: [{ type: "image_url", image_url: { url: image } }] } : {}),
    },
    { maxRetries: 0 }, // 出图一次一付，不自动重试
  );
  await writeFile(saveTo, Buffer.from(r.data@!@[0].b64_json@!@, "base64"));
  return saveTo;
}
"#,
        (_, Type::Speech) => r#"
import { writeFile } from "node:fs/promises";

export async function speak(text@S@, saveTo = "out.mp3") {
  const r = await client.audio.speech.create(
    { model: process.env.@VAR@@!@, voice: "@VOICE@", input: text, response_format: "mp3" },
    { maxRetries: 0 }, // 配音一次一付，不自动重试
  );
  await writeFile(saveTo, Buffer.from(await r.arrayBuffer()));
  return saveTo;
}
"#,
        (_, Type::Transcription) => r#"
import { createReadStream } from "node:fs";

export async function transcribe(audioPath@S@) {
  // 单个文件不超过 25 MB，长录音先切段
  const r = await client.audio.transcriptions.create(
    { model: process.env.@VAR@@!@, file: createReadStream(audioPath) },
    { maxRetries: 0 },
  );
  return r.text;
}
"#,
        (_, Type::Video) => r#"
import { writeFile } from "node:fs/promises";

async function pontex(path@S@, body@BODY@) {
  const base = process.env.@BASE@ || "@ORIGIN@";
  const r = await fetch(base + path, {
    method: body ? "POST" : "GET",
    headers: { Authorization: `Bearer ${process.env.@KEY@}`, "Content-Type": "application/json" },
    body: body ? JSON.stringify(body) : undefined,
  });
  if (!r.ok) throw new Error(`PonteX ${r.status}：${await r.text()}`);
  return r;
}

/** 提交一次、扣一次费；之后只查进度，失败会自动全额退款。 */
export async function film(prompt@S@, saveTo = "out.mp4") {
  let job = await (await pontex("/v1/videos", { model: process.env.@VAR@, prompt, duration: @SECONDS@, aspect_ratio: "16:9" })).json();
  while (!["succeeded", "failed", "expired"].includes(job.status)) {
    await new Promise((done) => setTimeout(done, 8000));
    job = await (await pontex(`/v1/videos/${job.id}`)).json();
  }
  if (job.status !== "succeeded") throw new Error(`视频没做成，费用已退回：${JSON.stringify(job.error)}`);
  const file = await pontex(`/v1/videos/${job.id}/content`);
  await writeFile(saveTo, Buffer.from(await file.arrayBuffer()));
  return saveTo;
}
"#,
        (_, Type::Music) => r#"
import { writeFile } from "node:fs/promises";

export async function compose(prompt@S@, saveTo = "song.mp3") {
  const parts@BUFFERS@ = [];
  const stream = await client.chat.completions.create(
    { model: process.env.@VAR@@!@, messages: [{ role: "user", content: prompt }], modalities: ["text", "audio"], stream: true },
    { maxRetries: 0 }, // 音乐一次一付，不自动重试
  );
  for await (const chunk of stream) {
    const data = (chunk.choices[0]?.delta@ANY@)?.audio?.data;
    if (data) parts.push(Buffer.from(data, "base64"));
  }
  if (!parts.length) throw new Error("没有收到音乐");
  await writeFile(saveTo, Buffer.concat(parts));
  return saveTo;
}
"#,
    };
    // TypeScript 严格模式要写的类型；JavaScript 里去掉。
    let typed: [(&str, &str); 9] = [
        ("@S@", ": string"),
        ("@OPT@", "?: string"),
        ("@SCHEMA@", "?: Record<string, unknown>"),
        ("@LIST@", ": string[]"),
        ("@BODY@", "?: object"),
        ("@BUFFERS@", ": Buffer[]"),
        ("@CONST@", " as const"),
        ("@ANY@", " as any"),
        ("@!@", "!"),
    ];
    let text = typed.iter().fold(per_need(template, need), |text, (mark, ty)| text.replace(mark, if ts { ty } else { "" }));
    text
}

// ---------- 其他语言：照这个请求写 ----------

fn http(need: &Need) -> String {
    let head = r#"curl "${@BASE@:-@ORIGIN@}@PATH@" \
  -H "Authorization: Bearer $@KEY@" \"#;
    let (path, body) = match need.ty {
        Type::Text => ("/v1/chat/completions", r#"{"model":"'"$@VAR@"'","models":[@FALLBACK@],"messages":[{"role":"user","content":"你好"}]}"#),
        Type::Vision => ("/v1/chat/completions", r#"{"model":"'"$@VAR@"'","models":[@FALLBACK@],"messages":[{"role":"user","content":[{"type":"text","text":"图里是什么"},{"type":"image_url","image_url":{"url":"data:image/png;base64,<图片内容>"}}]}]}"#),
        Type::Embedding => ("/v1/embeddings", r#"{"model":"'"$@VAR@"'","input":["第一段","第二段"]}"#),
        Type::Image if gpt_image(&need.model) => ("/v1/images/generations", r#"{"model":"'"$@VAR@"'","prompt":"一只红气球","size":"1024x1024","quality":"medium","n":1}"#),
        Type::Image => ("/v1/images/generations", r#"{"model":"'"$@VAR@"'","prompt":"一只红气球","size":"1024x1024","n":1}"#),
        Type::Speech => ("/v1/audio/speech", r#"{"model":"'"$@VAR@"'","voice":"@VOICE@","input":"你好","response_format":"mp3"}"#),
        Type::Video => ("/v1/videos", r#"{"model":"'"$@VAR@"'","prompt":"海边散步的猫","duration":@SECONDS@,"aspect_ratio":"16:9"}"#),
        Type::Music => ("/v1/chat/completions", r#"{"model":"'"$@VAR@"'","messages":[{"role":"user","content":"温暖的钢琴曲"}],"modalities":["text","audio"],"stream":true}"#),
        Type::Transcription => {
            let text = format!("# {}\n{head}\n  -F model=\"$@VAR@\" -F file=\"@录音.mp3\"", need.ty.label()).replace("@PATH@", "/v1/audio/transcriptions");
            return per_need(&text, need);
        }
    };
    let after = match need.ty {
        Type::Image => "\n# 图片在 data[0].b64_json 里（base64）",
        Type::Video => "\n# 回 id 和 status；每 8 秒 GET /v1/videos/{id}，succeeded 后 GET /v1/videos/{id}/content 下载；只提交一次，不要重试提交",
        Type::Music => "\n# 流式回复，音频在每行 choices[0].delta.audio.data 里（base64），按顺序拼起来",
        _ => "",
    };
    let text = format!("# {}\n{head}\n  -H \"Content-Type: application/json\" \\\n  -d '{body}'{after}", need.ty.label()).replace("@PATH@", path);
    per_need(&text, need)
}

#[cfg(test)]
mod tests {
    use super::super::project::detect;
    use super::*;

    pub fn needs() -> Vec<Need> {
        let of = |ty: Type, model: &str| Need { ty, model: model.into(), fallback: vec!["openai/gpt-5.6-luna".into()], voice: Some("v".into()), seconds: 5 };
        vec![
            of(Type::Text, "openai/gpt-6-luna"),
            of(Type::Vision, "openai/gpt-6-luna"),
            of(Type::Embedding, "openai/text-embedding-3-small"),
            of(Type::Image, "openai/gpt-image-2"),
            of(Type::Image, "google/gemini-3.1-flash-image"),
            of(Type::Speech, "qwen/qwen-audio-3.0-tts-flash"),
            of(Type::Transcription, "qwen/qwen3-asr-1.7b"),
            of(Type::Video, "google/gemini-omni-1.2-flash"),
            of(Type::Music, "google/lyria-3-clip-preview"),
        ]
    }

    fn shape(language: Language) -> Shape {
        let dir = tempfile::tempdir().unwrap();
        Shape { language, add: "pip install", ..detect(dir.path()) }
    }

    #[test]
    fn no_placeholder_is_ever_left_in_the_code() {
        let mark = regex::Regex::new(r"@[A-Z!]+@").unwrap();
        for language in [Language::Python, Language::Node(true), Language::Node(false), Language::Other("Go"), Language::Unknown] {
            for sdk in [Sdk::OpenAi, Sdk::Anthropic, Sdk::Google] {
                let text = code(&shape(language), sdk, &needs());
                assert!(!mark.is_match(&text), "{language:?} {sdk:?} {}", mark.find(&text).unwrap().as_str());
                assert!(text.contains(API_ORIGIN), "地址默认要是线上的");
                assert!(!text.contains("127.0.0.1:"), "不能把本机端口写进代码");
            }
        }
    }

    #[test]
    fn paid_media_is_never_retried_and_always_states_its_tier() {
        for language in [Language::Python, Language::Node(true)] {
            for need in needs().iter().filter(|n| matches!(n.ty, Type::Image | Type::Speech | Type::Music)) {
                let text = code(&shape(language), Sdk::OpenAi, std::slice::from_ref(need));
                assert!(text.contains("max_retries=0") || text.contains("maxRetries: 0"), "{text}");
                assert!(need.ty != Type::Image || text.contains("1024x1024"));
                assert!(need.ty != Type::Speech || text.contains("mp3"));
            }
        }
    }

    #[test]
    fn install_only_lists_what_is_missing() {
        let mut py = shape(Language::Python);
        assert_eq!(install(&py, Sdk::OpenAi).unwrap(), "pip install openai python-dotenv");
        py.sdks = vec![Sdk::OpenAi];
        py.loads_env = true;
        assert_eq!(install(&py, Sdk::OpenAi), None);
        assert_eq!(install(&shape(Language::Other("Go")), Sdk::OpenAi), None);
    }

    /// 把全部样例写出来，用真的官方 SDK 跑。平时不跑。
    #[test]
    #[ignore]
    fn export_for_real_sdks() {
        let out = std::path::PathBuf::from(std::env::var("PONTEX_SNIPPETS_OUT").unwrap());
        for (name, language) in [("py", Language::Python), ("ts", Language::Node(true)), ("mjs", Language::Node(false))] {
            for (tag, sdk) in [("openai", Sdk::OpenAi), ("anthropic", Sdk::Anthropic), ("google", Sdk::Google)] {
                for (at, need) in needs().iter().enumerate() {
                    if sdk != Sdk::OpenAi && !matches!(need.ty, Type::Text | Type::Vision) {
                        continue;
                    }
                    let text = code(&shape(language), sdk, std::slice::from_ref(need));
                    std::fs::write(out.join(format!("{tag}_{}_{at}.{name}", need.ty.key())), text).unwrap();
                }
            }
        }
    }
}

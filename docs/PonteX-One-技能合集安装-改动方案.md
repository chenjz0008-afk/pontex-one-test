# PonteX One：一键安装「技能合集」改动方案（第二版）

> 状态：方案，待实施。网站（skills.ponte-x.com）那边大部分已经做完，第 8 节列出网站还要补的四处。
> 日期：2026-12-07
> 第二版相对第一版的改动：
> 1. 「已装技能」的家在 **AI 工具箱 › 技能**（`toolbox.rs` 按文件夹扫描，停用 = 挪到 `skills-off/`），不在 `Home.tsx`；`px_skills` 目前没有页面在用。合集分组做在工具箱里。
> 2. 成员有三种状态：**已启用 / 已停用 / 未装**。「补齐」只补真正没有的，不碰用户停用的。
> 3. 分组只做 **整套启用 / 停用**（按 Agent），**不做「卸载整套」**，和工具箱「停用不删、随时撤回」一致。（决定，2026-12-07）
> 4. One 能装技能的 Agent 是 Claude Code、Codex、Gemini CLI、Grok Build（WorkBuddy 没有技能目录，也没有 Cursor）。
> 5. 归组看每个技能文件夹里 `pontex.json` 的 `collections`，不只看 `skills-lock.json`：网页「复制一句话」让 Agent 装的也能归组。需要网站在 `pontex.json` 里加这个字段（第 8 节）。
> 6. **One 不拦截、不检查，交给 Agent 协助安装**：总导演技能开工前自己会跑 `drama.py doctor`，查 Python、FFmpeg、PonteX 连接和缺哪个成员；缺 FFmpeg 时 Agent 问用户「要不要现在帮您装」，同意后由 Agent 运行安装命令（`brew install ffmpeg` / `winget install Gyan.FFmpeg`）。One 只在装完的结果页提一句。（2026-12-07 用户确认：让 Agent 来协助安装，One 这里不拦截）
> 10. 工具箱里的合集收成**一行**，像一个技能一样开关；成员默认收起，展开才看到。「补齐」「更新」合成一个入口。
> 11. 新增第 6 节「速度」：每一步的等待上限和怎么做到，不再出现「打开后要等半天」这类问题。
> 12. 新增 3.5 节「和单个技能怎么共处」：技能永远是最小单位，合集只是把几个技能放在一起看、一起开关。
> 13. 第 7 节改为「协同发布」：One、skills 站、docs 站三边按顺序上线，每一步写清前提、验证和回退。
> 7. 全软件对用户统一称「您」（决定，2026-12-07），合集文案照此写，现有文案一起改。
> 8. 装完不加「在文件夹里开始」按钮，只给那句话和复制按钮。（决定，2026-12-07）
> 9. 链接请求排队，正在装的不会被下一个链接打断；不认识的链接用右上角提示说明。

---

## 1. 背景

### 1.1 现在的单技能安装

```
网页按钮
  → pontex-one://skill/install?slug=<slug>
  → links::parse（只认这一种形状，其余整条拒绝）
  → app.rs on_link：记下 pending_skill、拉起主窗口、emit "px://skill"
  → 前端 SkillDialog：px_skill_info（先拿名字）→ px_skill_prepare（下清单和 zip、校验 sha256、算每个 Agent 的 Place）
  → 用户勾 Agent、点安装 → px_skill_commit（只能装刚预览过的那一份，逐 Agent 原子换入，写 skills-lock.json）
```

安全规则：链接里只有 slug；清单和 zip 的地址由 One 自己拼（`{skills_origin}/skills/<slug>.json|.zip`），清单里的 `urls` 不采信；目录归属看 `pontex.json` 的 `id`，不是我们的目录从不覆盖，改装到 `<dir>-pontex`。和网站给 Agent 用的 `install.md` 一致，两种装法互相认得。

### 1.2 已装技能在哪里看、怎么停用

**AI 工具箱 › 技能**（`toolbox.rs` + `Toolbox.tsx`）：扫描 Claude Code、Codex、Gemini CLI、Grok Build 各自的技能目录（`~/.claude/skills`、`~/.codex/skills`、`~/.gemini/skills`、`~/.grok/skills`），每个技能一行，右边每个 Agent 一个开关。

- 停用不删：把文件夹挪到 `~/.pontex-one/skills-off/<agent>/`，启用时挪回来；某个 Agent 从没有过这个技能，就从别的 Agent 那里复制一份。
- `skills-lock.json` 记的是「我们装下去时的内容」，用来区分「我们装的、没被改过」和「用户改过」。它不是工具箱列表的数据来源。

### 1.3 合集

有些事要几个技能前后接力才做得完。第一个合集是 **AI 短剧全流程制作技能合集**（slug `ai-drama`）：

| 顺序 | 角色 | 技能 | 备注 |
| --- | --- | --- | --- |
| 1 | 总导演 | `pontex-drama` | 入口：装好后新开会话说「我要做一集 AI 短剧，带我一步一步来」 |
| 2 | 编剧 | `pontex-drama-script` | 不花钱 |
| 3 | 分镜与资产 | `pontex-drama-prompts` | 花图片的钱 |
| 4 | 出片 | `pontex-drama-production` | 花视频的钱 |
| 5 | 剪辑 | `pontex-drama-edit` | 可选（习惯用剪映自己剪可以不装） |

网站标注这五个技能在 `claude-code`、`codex` 上验证过；整套需要 PonteX（出图、出视频）、Python、FFmpeg。

---

## 2. 参考的成熟做法

| 产品 | 借鉴什么 | 落到这里 |
| --- | --- | --- |
| VS Code 扩展包（Extension Pack） | 一个包列出全部成员；装包 = 逐个装成员；成员可以单独停用，包页面上看得出谁停了 | 合集 = 逐个装成员；工具箱里分组 + 成员各自的开关 |
| Homebrew Bundle（`brew bundle`） | 幂等：已经装好的写「Using」直接跳过，只装缺的；结束时给一张清单 | 「已是最新，跳过」；按钮上的数字只数真要装的；结果表 |
| Steam「补全捆绑包」 | 已有一部分时，只为缺的那几件付费，并且明确告诉你差哪几件 | 「补齐」只勾缺的成员，按钮写「补齐 2 个技能」 |
| macOS「软件更新」、Docker Desktop「Update ready」 | 有新版本时提示，用户点了才更新 | 分组上「有 N 个可以更新」，点了打开确认窗 |

原则：**系统帮您把准备工作做完，每一步改动都由您确认；停用可以撤回，不偷偷删除。**

---

## 3. 交互

### 3.1 合集确认窗（从网站点「安装整套」，或在工具箱里点「补齐」「更新」）

```
┌ AI 短剧全流程制作技能合集 ─────────────────────────────────────┐
│ 从一个点子到能发布的竖屏成片：……                                 │
│                                                                │
│ 装到   [✓ Claude Code] [✓ Codex] [ Gemini CLI 未验证 ] [ Grok Build 未安装 ] │
│                                                                │
│ 按顺序，一共 5 个技能                                            │
│ [✓] 1 总导演       AI 短剧总导演          新装                    │
│ [✓] 2 编剧         短剧编剧              已是最新，跳过             │
│ [✓] 3 分镜与资产    短剧分镜与提示词       从 1.0 更新               │
│ [✓] 4 出片         短剧出片              您改过这个技能，会先备份    │
│ [✓] 5 剪辑  可选    短剧剪辑与交付         新装 · 习惯用剪映自己剪，可以不装 │
│                                                                │
│ 会在您的电脑上运行 6 个脚本  〔查看〕                             │
│                                       〔取消〕〔安装 4 个技能〕   │
└────────────────────────────────────────────────────────────────┘
```

- **先显示对的名字**：`px_collection_info` 只下合集清单（很小），标题和五行成员马上出来，每行先写「正在校验…」；`prepare` 完成一个变一行。
- **Agent 默认勾选**：已安装，并且网站对**全部选中成员**都验证过；整套在它上面都是最新或都被软链管理的不勾。没装的 Agent 不能勾，写「未安装」；装了但网站没验证过的可以勾，写「网站还没在这个 Agent 上验证过」。
- **成员默认勾选**：全部（可选的也勾上，旁边写 `optionalNote`）。从「补齐」打开时只勾缺的；从「更新」打开时只勾有新版的。
- **每行状态**按选中的 Agent 合起来说：都一样就说一句（新装 / 已是最新，跳过 / 从 1.0 更新 / 您改过这个技能，会先备份 / 已有同名技能，会装为 xxx-pontex / 由其他工具管理，不改动）；各 Agent 不一样时写最需要注意的那一种，悬停看每个 Agent 的情况。
- **已停用的成员**：行内写「已停用 · 这次会装好并启用」，默认不勾（尊重停用）；勾上才装。
- **主按钮写实际要装的个数**：「安装 4 个技能」；一个都不用装时变成「都已是最新」并禁用；没选 Agent 时「请选择 Agent」。
- **某成员校验失败**：这一行写原因（复用 `reason()`），取消勾选且不能勾，其余照装；全部失败才整窗报错。
- **安装中**：逐行变成「正在安装 → 完成 / 失败」，窗口不能关（和单技能一样 `locked`）。
- **结果**：每个成员一行，写新装、已是最新（跳过）、已更新、改名安装（新目录名）、已备份（备份在哪）、失败（原因）。说法和网站 `install.md` 第 8 节一致。
- **结果页底部**：装了入口技能且有 `start` 时写「新开一个会话，说「我要做一集 AI 短剧，带我一步一步来」」，带复制按钮；没装入口时写「新开一个会话后，这些技能就能用上了」。下面一行小字：「开工前它会先检查需要的软件，缺什么会协助您装好。」右边「在 AI 工具箱里查看」。
- **不做的事**：不检查 Python、FFmpeg、PonteX 连接（技能自己会查，见第二版说明 6）；不弹第二个窗口；不要求先连 Key 才能装。

### 3.2 AI 工具箱 › 技能：合集收成一行

参考：VS Code 扩展包、Raycast 扩展（一个扩展一行一个开关，命令收在里面）、iOS「App 资源库」文件夹（一组东西平时就是一个格子）、Chrome 扩展列表（一行一个开关，不给多余按钮）。共同点：**一组东西平时就当一件东西用，想细看才展开**。

```
› AI 短剧全流程制作技能合集                                         (Claude)(Codex)(Gemini)(Grok)
  5 个技能 · 缺 1 个，补齐                                            ●       ◐       ○      ○
前端设计          做网页、界面时用                                    ●       ●       ○      ○
……
```

- **平时就是一行**：和普通技能一样，右边每个 Agent 一个开关，一点就是整套启用或停用。成员不一致时开关显示半开（◐，悬停写「部分启用」）；点半开 = 全部启用。
- **一个入口**：第二行小字只说最要紧的一件事，后半句就是链接：「缺 1 个，补齐」「有新版本，更新」「缺 1 个、有新版本，补齐并更新」；都齐了只写「5 个技能」。点了打开确认窗，缺的和有新版的已经勾好。
- **想细看才展开**：点左边的 ›，成员按合集顺序列出来，每个有自己的开关（和现在的技能行一样）；一个 Agent 上都没有的成员灰着写「未装」。展开状态记在本机，下次打开保持。
- **整套开关只动已经装着的成员**，不会顺带去补齐；补齐只走确认窗。
- **撤销**：整套启用 / 停用后右上角提示「已在 Codex 里停用 AI 短剧全流程制作技能合集」〔撤销〕。
- 没有「卸载整套」。合集排在技能列表最上面，其余技能照旧按名字排。

### 3.3 不认识的链接

主窗口出来，右上角提示（出错样式，常驻到点掉）：「这个链接需要新版 PonteX One 才能打开」〔检查更新〕。日志只记「收到一个不认识的链接」，不记链接内容。

### 3.4 连续点了几个链接

请求排队：正在确认或安装的窗口不会被下一个打断；关掉后自动打开下一个。同一个 slug 重复点只算一次。队列最多 5 个，再多丢掉最旧的。

---

### 3.5 和单个技能怎么共处

原则：**技能永远是最小单位，合集只是把几个技能放在一起看、一起开关。** 就像播放列表之于歌曲（Spotify、Apple Music）、VS Code 扩展包之于扩展：歌还是那首歌，从哪个歌单加进来的都一样。

1. **不管怎么装的都一样**：单独装、整套装、网页「复制一句话」让 Agent 装、Agent 自己装，只要技能文件夹里的 `pontex.json` 写着属于某个合集，它就显示在那个合集行里。
2. **不重复出现**：属于合集的技能只在合集行里出现，不在下面的普通列表里再出现一次。「技能」页签上的数字按技能算，不按行算。
3. **单独停用 ≠ 缺**：单独停用某个成员，只让合集行在那个 Agent 上变成半开；第二行不会说「缺」。
4. **可选成员没装不算缺**：不出现「补齐」；展开后这一行写「可选 · 未装」，右边一个「安装」，点了打开合集确认窗、只勾它。
5. **单独装其中一个**（网站技能页上点 PonteX One 安装）：确认窗照旧只装这一个；装完的结果页多一行「它是「AI 短剧全流程制作技能合集」的第 3 步〔装好整套〕」，点了打开合集确认窗（已装的那个显示「已是最新，跳过」）。参考 VS Code「这个扩展属于扩展包」、Steam「这件物品属于捆绑包」。合集名字用 `px_collection_info` 在后台取，取不到这一行就不出现，不影响结果页。
6. **同一个技能属于两个合集**（以后会有）：两个合集行里都显示它；展开时这一行写「也在「X」里」。整套开关就是对每个成员开关，另一个合集会跟着变成半开，提示里能撤销。不做「被别的合集用着就不停用」这类隐藏规则。
7. **合集行什么时候出现、消失**：至少有一个成员在（启用或停用都算）就出现；成员一个都不在了就消失。`skills-lock.json` 里的分组记录留着，不影响显示。
8. **在另一个 Agent 里启用时**，工具箱会从别的 Agent 复制一份：同时把 `skills-lock.json` 里那条记录也照抄一份。这样以后更新显示「从 1.0 更新」，而不是「您改过这个技能，会先备份」。单个技能也受益。

## 4. 网站提供的接口（One 依赖的合同）

### 4.1 合集清单 `GET {skills_origin}/collections/<slug>.json`

```jsonc
{
  "id": "@pontex/collections/ai-drama",   // 必须等于 "@pontex/collections/" + slug
  "kind": "collection",                    // 必须是 "collection"
  "slug": "ai-drama",
  "title": "AI 短剧全流程制作技能合集",
  "description": "……",
  "flow": true,                            // true：members 有先后顺序
  "start": "我要做一集 AI 短剧，带我一步一步来", // 可能为 null
  "updated": "2026-12-07",
  "worksWith": ["claude-code", "codex", "cursor", "windsurf"],
  "needs": ["pontex-one", "python", "ffmpeg"],
  "members": [
    {
      "slug": "pontex-drama", "id": "@pontex/pontex-drama", "dir": "pontex-drama",
      "role": "总导演", "note": "……", "cost": null,
      "entry": true, "optional": false, "optionalNote": null,
      "version": "1.0",
      "manifest": "…",   // One 不用，自己拼
      "zip": { "bytes": 28123, "sha256": "…" }   // One 不用，以成员自己的清单为准
    }
  ],
  "related": [], "urls": {}, "zip": {}     // One 不用
}
```

网站构建时保证：成员 2 个以上、slug 都存在且不重复、目录名不重复、入口不可选、合集 zip 和成员 zip 逐字节一致。

### 4.2 成员技能：沿用现有接口

`/skills/<slug>.json`、`/skills/<slug>.zip` 不变。**装合集 = 读合集清单拿到成员，再对每个成员走现有的 prepare → preview → install。** 理由：每个成员有自己的 sha256，逐个校验最严；`Ready`、`Place`、`skills-lock.json` 都是按技能设计的，完全复用；已经最新的直接跳过，不重复下载。

### 4.3 `pontex.json` 里的合集（网站要补，见第 8 节）

```jsonc
"collections": [ { "id": "@pontex/collections/ai-drama", "slug": "ai-drama", "title": "AI 短剧全流程制作技能合集" } ]
```

---

## 5. 架构

### 5.1 模块划分

```
links.rs        Link::{InstallSkill, InstallCollection}，字面匹配
skills.rs       单技能（不变的部分）+ 对外暴露 Ready 的 id/dir/version/works_with/needs 只读访问
collections.rs  新：合集清单校验、并发准备、合集预览、按成员安装、lock 里的分组记录
toolbox.rs      扫描时多读 pontex.json 的 id、version、collections；新增 groups()、toggle_group()
app.rs          Pending 队列、ready_collection、新命令、不认识的链接
```

依赖方向：`app → collections → skills`，`app → toolbox`；`collections` 不依赖 `toolbox`，`toolbox` 不依赖网络。所有上游调用仍只经 `upstream.rs`（`architecture.rs` 的测试会拦）。

### 5.2 `links.rs`

```rust
pub enum Link { InstallSkill { slug: String }, InstallCollection { slug: String } }
```

字面匹配，不做 URL 解码；多一个字符整条拒绝。测试：现有坏例子对 `collection/` 前缀再跑一遍，外加 `collection/install?slug=a&slug=b`、`collections/install?slug=a`。

### 5.3 `app.rs`

```rust
#[derive(Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Pending { Skill { slug: String }, Collection { slug: String } }

pending: Mutex<VecDeque<Pending>>,               // 替换 pending_skill：去重、最多 5 个
ready_skill: Mutex<Option<Ready>>,               // 不变
ready_collection: Mutex<Option<CollectionReady>>,
```

- `px_pending_skill` → `px_pending_next() -> Option<Pending>`（取队首）。事件沿用 `px://skill`。前后端同版发布，不保留旧命令。
- 不认识的链接：`show_main` + emit `px://link-unknown`（不带内容）。
- 新命令：

```rust
px_collection_info(slug) -> CollectionInfo                  // 只下合集清单：标题、说明、成员名
px_collection_prepare(slug) -> CollectionPreview            // 并发准备全部成员
px_collection_commit(slug, agents, members) -> CollectionResult
px_collection_updates() -> Vec<CollectionUpdate>            // 工具箱打开时：哪些合集有新版、有缺
px_collection_toggle(collection_id, agent, enabled)         // 整套启用 / 停用（只动已装成员）
```

`commit` 只能装刚 `prepare` 过的那一份（`ready_collection.take().filter(|r| r.slug == slug)`）；`members` 必须是预览成员的子集，否则 `COLLECTION_NOT_READY`。

### 5.4 `collections.rs`

**清单校验**（`#[serde(default)]` 容忍网站加字段）：`id`、`kind`、`slug` 一致；清单 ≤ 256 KB；成员 2–20 个；每个成员 `valid_slug`、`id == "@pontex/" + slug`、slug 和 `dir` 都不重复；至多一个 `entry`。只用 `members[].slug`，不用清单里的任何 URL 和 zip。

**准备**：成员并发 `skills::prepare`，并发 3；单个失败记下错误码、不拖垮整套；全部失败才整体报错（都是 404 时报 `COLLECTION_NOT_FOUND`）；成员解包合计 ≤ 128 MB。准备完再核对：成员自己清单里的 `id` 等于合集清单里写的 `id`，不等就当这个成员失败（防清单和成员不同步）。

```rust
pub struct CollectionReady { slug: String, manifest: CollectionManifest, members: Vec<(String, Result<Ready, String>)> }
```

**预览**：

```rust
pub struct CollectionPreview {
    pub slug, title, description: String, pub flow: bool, pub start: Option<String>,
    pub members: Vec<MemberPreview>,
    pub scripts: Vec<(String /*成员*/, String /*路径*/)>,
}
pub struct MemberPreview {
    pub slug, title, role, note: String, pub cost: Option<String>,
    pub entry: bool, pub optional: bool, pub optional_note: Option<String>,
    pub disabled_in: Vec<AgentId>,            // 在哪些 Agent 里是停用的（在 skills-off 里）
    pub preview: Option<Preview>,             // 现有的单技能预览（每个 Agent 的 Place、verified）
    pub error: Option<String>,
}
```

**安装**：对选中成员按清单顺序调用现有的 `Ready::install(&agents)`；`UpToDate` 已经什么都不写；`SKILL_LINKED` 汇总成「由其他工具管理，没动」，不算失败。某成员在 skills-off 里有停用的旧版、用户又勾了它：先删掉停用的那份（它是我们的、按归属规则核对过）再装，避免一新一旧两份。全部装完写一次 lock 的分组记录。

### 5.5 `skills-lock.json`

```rust
struct Lock {
    version: u32,
    skills: BTreeMap<String, BTreeMap<String, LockEntry>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    collections: BTreeMap<String /* collection id */, CollectionEntry>,
}
struct CollectionEntry { slug: String, title: String, members: Vec<String /* member id */>, updated: String }
```

`version` 不变：旧版 One 读新文件会忽略 `collections`（没有 `deny_unknown_fields`），新版读旧文件补空。用单元测试钉住两个方向。分组记录只是「这些是一起装的」，真正的安装记录仍在 `skills` 里。

### 5.6 `toolbox.rs`：分组

- 扫描时每个技能多读 `pontex.json`（只认 `id`、`version`、`collections` 三个字段，读不到就当普通技能）。
- 分组来源（合并去重）：① 技能自己 `pontex.json` 里的 `collections`；② `skills-lock.json` 的 `collections`（One 装的，离线也有标题和完整成员名单）。成员名单以 ② 为准；只有 ① 时，成员就是现有带这个合集的技能，缺哪个要联网才知道。
- 成员状态：在某个 Agent 的技能目录里 = 已启用；在 `skills-off/<agent>/` = 已停用；都没有 = 未装（这个 Agent 上）；所有 Agent 上都没有 = 「未装」行。
- `toggle_group(collection_id, agent, enabled)`：对每个已装成员调现有的 `toggle`；中途失败把已经改过的改回去，整体要么都成、要么都不动。只认 `pontex.json` 的 `id` 在成员名单里的文件夹，别的不碰。

### 5.7 前端

- `App.tsx`：`skill` 状态换成 `pending: Pending | null`；关窗后取下一个；`Skill` → `SkillDialog`，`Collection` → `CollectionDialog`。
- `Collection.tsx`（新）：确认窗、安装中、结果三态；复用 `Dialog`、`AgentIcon`、`Notice`、`placeText`、`reason`。
- `Toolbox.tsx`：技能列表最上面是合集行（可展开）；合集行的开关有三态；展开状态存在 localStorage。
- 右上角提示：不认识的链接、整套启用/停用的结果（带「撤销」）。

### 5.8 文案（中英两份，中文一律「您」）

| key | 中文 | English |
| --- | --- | --- |
| collectionCount | 按顺序，一共 {n} 个技能 / 一共 {n} 个技能 | {n} skills, in order / {n} skills |
| collectionInstall | 安装 {n} 个技能 | Install {n} skills |
| collectionMissing1 | 缺 {n} 个，补齐 | {n} missing · Add |
| collectionUpdate1 | 有新版本，更新 | Update available · Update |
| collectionBoth | 缺 {n} 个、有新版本，补齐并更新 | {n} missing, update available · Update |
| collectionPartly | 部分启用 | Partly on |
| collectionToggled | 已在 {agent} 里{启用/停用}{title} | {Turned on/off} {title} in {agent} |
| collectionSelfCheck | 开工前它会先检查需要的软件，缺什么会协助您装好。 | Before starting, it checks the software it needs and helps you install anything missing. |
| collectionAllCurrent | 都已是最新 | All up to date |
| collectionSkip | 已是最新，跳过 | Up to date, skipped |
| collectionDisabled | 已停用 · 这次会装好并启用 | Turned off · will be installed and turned on |
| collectionOptional | 可选 | Optional |
| collectionMissing | 未装 | Not installed |
| collectionScripts | 会在您的电脑上运行 {n} 个脚本 | Runs {n} scripts on your computer |
| collectionStart | 新开一个会话，说「{start}」 | Start a new session and say “{start}” |
| collectionStartPlain | 新开一个会话后，这些技能就能用上了 | They're available from your next session |
| linkUnknown | 这个链接需要新版 PonteX One 才能打开 | This link needs a newer PonteX One |
| COLLECTION_NOT_FOUND | 网站上没有这个合集，可能已经改名或下架。 | This collection isn't on the site any more. |
| COLLECTION_BAD_MANIFEST | 合集清单不完整，没有安装。请稍后再试。 | The collection list is incomplete, so nothing was installed. Try again later. |
| COLLECTION_NOT_READY | 请重新打开安装窗口再试一次。 | Open the install window again and retry. |
| COLLECTION_MEMBER_MISMATCH | 这个技能和合集清单对不上，没有安装。 | This skill doesn't match the collection list, so it wasn't installed. |

全软件现有文案里的「你」一起改成「您」（中文约 17 处，同一个提交）。

---

## 6. 速度：每一步等多久、怎么做到

原则（参考 Google RAIL、Apple HIG）：点了 0.1 秒内要有反应；1 秒内看到真内容；超过 1 秒的事放后台、显示进度、可以继续做别的；网不好时给原因和「重试」，不无限转圈。

| 场景 | 上限 | 怎么做到 |
| --- | --- | --- |
| 点网页按钮 → One 弹出确认窗（One 已开着） | 0.3 秒出窗 | 窗口和标题先出来，用链接里的 slug 和缓存的合集名字（见下一行）；不等任何网络 |
| 确认窗里出现标题和五个成员名 | 1 秒 | 合集清单几 KB；上次看过的合集，清单缓存在本机，先显示缓存、后台换新 |
| 五个成员校验完、能点「安装」 | 通常 2 秒内 | 成员并发 3 个下载（几十 KB），每行好了就变；按钮写「正在校验 3/5…」，好了立刻可点 |
| One 没开着 → 点链接 | 软件启动 + 0.3 秒 | 启动时用上次的检测结果（已做，5 ms），确认窗不等 Agent 检测 |
| 网不好 | 10 秒给结论 | 合集清单 10 秒超时；成员 zip 30 秒；超时那一行写「连不上 PonteX 技能库」〔重试〕，其余照常 |
| 打开 AI 工具箱 | 立刻 | 合集行由本机文件夹和 `skills-lock.json` 算出，不联网；「有新版本」在后台查（几 KB，5 秒超时），结果缓存一天，下次打开直接显示 |
| 点整套开关 | 立刻 | 先改界面再挪文件夹（工具箱现有做法）；失败自动改回来并提示原因 |
| 安装 | 每个技能一两秒 | 逐行显示「正在安装 → 完成」，按清单顺序 |

验收时每一项都要量：打开 AI 工具箱、点链接出窗、出名字、能点安装这四个时间写进测试报告。

## 7. 协同发布

### 7.1 现在三边各是什么状态（2026-12-07 核对）

| 项目 | 线上 | 本地还没发布的 |
| --- | --- | --- |
| PonteX One | 0.12.1 | 分支 `pontex/media-mcp` 上 9 个提交：打开即显示已装 Agent、准备好了只提示可以切、不重复下载、右上角提示、外观设置；媒体 MCP「视频默认带声音、模型不出声音时自动改成无声」「成品存进 Agent 所在的项目」。合集功能还没写 |
| skills.ponte-x.com | 旧版：没有短剧技能，没有合集（`/collections/ai-drama.json`、`/skills/pontex-drama.json` 都是 404） | 1 个没推送的提交（五个短剧技能）+ 约 88 个文件没提交：合集页和清单、英文页、「装好后这样说」「需要准备」「更新记录」、手机上「带到电脑上」、标签进搜索、开关 `one.collections: false` |
| docs.ponte-x.com | 旧版 | 已推送没部署：大屏自适应、「下载或打开时被拦住了？」；另有一处您本地没提交的 `config/client-presets/codex-cli.json` |

### 7.2 已经验证过的兼容事实

- **已发布的 One 认得网站的新清单**：用 One 的 `Manifest` + `check_manifest` 把网站本地生成的 38 个技能清单逐个读了一遍，全部通过（新加的 `needs`、`examples`、`collections`、`changes` 都会被忽略，不报错）。`skills.rs` 从 0.12.1 到现在没改过。
- **短剧技能在已发布的 One 上能用**：技能走 One 的媒体 MCP（`~/.pontex-one/mcp.json` + `--pontex-mcp`），契约号两边都是 1.2.0；0.12.1 认 `audio` 参数，脚本传了 `audio=true` 就出带声音的视频；成品由脚本按 `--output` 自己放，不依赖新版「存进项目」的规则。新版多的是兜底：模型不出声音时自动改成无声、没传位置时存进项目。
- **`pontex.json` 加 `collections` 字段**：旧版 One 的 `Marker` 只读 `id`、`version`，多的字段忽略。
- **网站发布是原子的**：`deploy.sh` 先传到 `releases/<时间戳>/` 再切软链；`.json`、`.zip` 都是 `no-cache`。不会出现「新清单 + 旧压缩包」校验失败。
- **旧版 One 点合集链接没反应**：所以开关最后才开（7.3 第 3 步）。

### 7.3 上线顺序（三步）

**第 1 步：skills 站第一批 + docs 站（现在就能发，不依赖 One 新版）**

- 内容：五个短剧技能、合集页（开关保持 `false`，One 页签逐个安装）、英文页和其余新功能、第 8 节的四处改动。docs 站的大屏自适应和「被拦住了」一起发。
- 发布前：`npm run build`（含 `check-output`）、`npm run audit`、`scripts/smoke.ts`；`shared/test_pontex.py`、`shared/test_drama_skills.py` 通过。
- 发布后用**已发布的 One 0.12.1** 验：网站上逐个点五个短剧技能的「PonteX One 安装」都能装上；在 Claude Code 里说开场那句话，总导演跑 doctor、问要不要帮您装 FFmpeg；出一张图、一段带声音的视频。
- 回退：`deploy.sh` 切回上一个 `releases/` 目录。

**第 2 步：PonteX One 0.13.0**

- 内容：分支上已有的全部改动 + 本方案的合集功能 + 全软件「您」。
- 媒体 MCP 契约号升到 **1.3.0**（次版本：新增「默认带声音、模型不出声音时自动改无声」「存进项目」，不破坏旧调用）。`shared/pontex.py` 仍只要求主版本 1；读到 1.2.x 时，在出视频的结果里加一句「PonteX One 有新版本，更新后……」（只说一次，不拦）。
- 发布前：单元测试、三平台 CI、打包冒烟（`tools/publish.mjs --smoke`）；按第 11 节手工验收，Windows 必做。
- 更新说明：「现在可以在 PonteX One 里一次装好整套技能合集；打开就能看到已装的 Agent。」
- 回退：更新清单 `stable.json` 的 `blocked` 挡住 0.13.0（自动更新架构已有）。

**第 3 步：skills 站打开开关**

- 前提：0.13.0 发布满两周（自动更新默认打开，后台下载、退出时装好；我们拿不到用户版本分布，所以按时间算）。
- 内容：`config/site.json` → `"one": { "collections": true }`，重新构建发布。
- 回退：改回 `false` 重新发布，One 不用动。
- 兜底：仍用旧版的用户点「安装整套」没反应，网页 2 秒后提示先更新（已实现）。

### 7.4 兼容矩阵

| 情况 | 结果 |
| --- | --- |
| 旧版 One + 网站第 1 步 | 单个技能照常装；合集页逐个安装；短剧技能能用 |
| 新版 One + 开关还没开 | 合集页逐个安装照常；工具箱里已经能按合集归组；单装成员后能「装好整套」 |
| 新版 One + 开关打开 | 合集页一个按钮装整套 |
| 旧版 One + 开关打开 | 点「安装整套」没反应，网页提示更新；逐个安装仍可用 |
| 旧版 One + 新 `skills-lock.json` | 忽略 `collections`，单技能照常 |
| 新版 One + 旧 `skills-lock.json` | 分组记录为空，靠 `pontex.json` 归组 |
| 已按旧 `pontex.json` 装过的成员 | 内容变了，确认窗显示「从 1.0 更新」或「改过会先备份」，正常走 |

## 8. 网站还要补的四处（skills_pontex）

1. **`pontex.json` 加 `collections`**（第 4.3 节格式）：`scripts/gen-static.ts` 生成成员包时写入；合集 zip 和成员 zip 逐字节一致的检查不受影响（两边同时变）。
2. **开关打开后，合集页的 One 页签只放一个按钮**「在 PonteX One 里安装」：要不要只装几个，在 One 的确认窗里勾选（网页上的勾选只影响「复制一句话 / 终端 / ZIP」）。这样不会出现「整套用一个按钮、挑几个又变回逐个按钮」两种交互。
3. **网页文案统一「您」**：合集页已经是「您」，不用改。
4. **总导演技能改成「协助安装」**：`pontex-drama/index.md` 第 71 行现在写「缺什么就把它说的转告用户」，改成：「缺 FFmpeg 时，问用户要不要现在帮他装；同意后按 doctor 给的命令装好，再跑一次 doctor 确认。缺某个步骤的技能时，问要不要现在装（复制一句话那种装法）。PonteX 没接好时，请用户在 PonteX One 里连接 Key，这一步你替不了。」`en.md` 同步。技能说明里称呼 Agent 用「你」，Agent 对用户说话用「您」。

---

## 9. 安全检查清单

- [ ] 链接只接受两种字面形状，其余整条拒绝，不做解码；日志不记链接内容。
- [ ] 合集清单、成员清单、成员 zip 的地址全部由 `skills_origin()` + slug 拼出，清单里的 URL 一律不采信。
- [ ] 合集清单逐个 `valid_slug`、`id` 前缀校验、不重复；成员自己的 `id` 要和合集清单里写的一致。
- [ ] 每个成员按它自己的清单校验 zip sha256 和每个文件，和单技能完全一样。
- [ ] 归属规则不变：`pontex.json` 的 `id` 不是我们的，一律不覆盖，改装 `<dir>-pontex`。
- [ ] 只装预览过的那一份；`members` 必须是预览成员的子集。
- [ ] 整套启用/停用只动 `id` 在成员名单里的文件夹；失败整体回滚。
- [ ] 上限：清单 256 KB、成员 ≤ 20、合计解包 ≤ 128 MB、队列 ≤ 5。

## 10. 测试

Rust：
- `links`：两种合法形状；坏例子对两种前缀都拒绝。
- 合集清单校验：`id` 前缀错、`kind` 错、slug 不一致、成员 1 个和 21 个、重复 slug、重复 dir、非法 slug、两个 entry → `COLLECTION_BAD_MANIFEST`。
- `prepare`：一个成员 404 其余照常；全 404 → `COLLECTION_NOT_FOUND`；成员 `id` 和合集清单不一致 → 那个成员 `COLLECTION_MEMBER_MISMATCH`。
- `commit`：没 prepare → `COLLECTION_NOT_READY`；`members` 有预览外的 → 拒绝；`UpToDate` 不写文件；停用的旧版被替换，不留两份。
- `toolbox`：三种状态归类；`toggle_group` 中途失败整体回滚；不是成员的同名文件夹不动。
- `Lock`：新旧格式两个方向都能读。

前端（vitest）：默认勾选规则（Agent 和成员）；全部最新时按钮禁用；失败行不可勾；装了入口才显示 `start` 那句话；合集行开关的三态；第二行小字在「缺 / 有新版 / 都缺都有 / 都齐」四种情况下的写法。

## 11. 手工验收（本地网站：`npm run build && npx serve out -p 4174`，One 用 `PONTEX_ONE_DEV_SKILLS=http://localhost:4174` 启动）

1. 全新环境点「安装整套」→ 先看到标题和五行「正在校验…」，再变成「新装」→ 安装 → 结果五行「新装」→ 复制那句话。
2. 再点一次 → 五行「已是最新，跳过」，按钮「都已是最新」。
3. 手改某成员的 `SKILL.md` → 再装 → 这一行「您改过这个技能，会先备份」，结果里写备份目录。
4. `~/.claude/skills/` 里建一个没有 `pontex.json` 的 `pontex-drama-edit` → 装 → 「已有同名技能，会装为 pontex-drama-edit-pontex」；之后在 Agent 里运行总导演的 `drama.py doctor` 能认出剪辑。
5. 工具箱：合集是一行，五个技能收在里面；展开后在 Codex 上停用「剪辑」→ 合集行 Codex 开关变半开；点一下 → 整套在 Codex 上启用；右上角提示能撤销。
6. 停用「剪辑」后，从网站再点「安装整套」→ 剪辑这一行「已停用 · 这次会装好并启用」且默认不勾。
7. 把「剪辑」文件夹从所有 Agent 里删掉 → 合集行第二行写「缺 1 个，补齐」→ 点了，确认窗只勾剪辑。
8. 断网时点「安装整套」：校验失败的成员写原因，其余照装；工具箱的「更新」不出现、不报错。
9. 没连 Key、没装 FFmpeg 时安装 → 确认窗没有任何拦截；结果页有「开工前它会先检查……」那一行；在 Agent 里说开场那句话 → 总导演跑 doctor，问「要不要现在帮您装 FFmpeg」→ 同意后装好、再检查一遍通过；提醒在 PonteX One 里连接 Key。
10. 新版点 `pontex-one://whatever/x` → 右上角「这个链接需要新版 PonteX One 才能打开」〔检查更新〕。
11. 连续点三个链接 → 一个一个出现，不互相打断。
12. 计时：打开 AI 工具箱、点链接到出窗、出成员名字、能点安装，四个时间都在第 6 节的上限内。
13. Windows 上重复 1、4、5、7、12。

---

## 附：相关文件

| 内容 | 位置 |
| --- | --- |
| 合集内容 | `skills_pontex/content/collections/ai-drama/index.md`、`en.md` |
| 合集清单生成 | `skills_pontex/scripts/gen-static.ts`（`readCollections`、`validateCollections`、`collectionProtocol`） |
| 合集页安装区、One 过渡形态和开关 | `skills_pontex/components/collection/collection-install.tsx` |
| One 链接与提示语 | `skills_pontex/components/skill/one-install.tsx`（`useOneInstall(slug, kind)`） |
| 开关 | `skills_pontex/config/site.json` → `one.collections` |
| One 单技能安装 | `src-tauri/src/pontex/{links,skills,app}.rs`、`src/pontex/Skill.tsx` |
| One 工具箱 | `src-tauri/src/pontex/toolbox.rs`、`src/pontex/Toolbox.tsx` |

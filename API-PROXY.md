# API 反代（把 Switch 变成 OpenAI 兼容网关）

在 WorkBuddy Switch 里内置了一个本机 HTTP 服务，把你在 Switch 里管理的账号
包装成标准的 OpenAI 接口，任何支持 OpenAI SDK 的客户端都能直接用。

## 端点

| 方法 | 路径 | 说明 |
|---|---|---|
| POST | `/v1/chat/completions` | 对话补全，支持 `stream: true/false` |
| GET | `/v1/models` | 可用模型列表 |
| GET | `/healthz` | 健康检查 |
| GET | `/status` | 参与账号与运行状态 |

默认监听 `127.0.0.1:7863`，所以在客户端里填：

```
base_url = http://127.0.0.1:7863/v1
api_key  = （没设置就随便填，例如 sk-anything）
```

API 反代页的「复制连接参数」只会把当前 `base_url` 和主 API Key 复制到剪贴板，不会修改其它客户端的文件。仓库目前没有验证 WorkBuddy、WorkBuddy AI 或 CodeBuddy 的自定义反代配置路径与字段，所以不要把这段通用连接信息当成这些官方客户端的可导入配置；只有在目标客户端的官方文档明确支持自定义 API 基址和密钥时才手动粘贴。

> ⚠️ **如果你开了梯子（系统代理 127.0.0.1:7897）**：部分 HTTP 客户端会把
> `127.0.0.1` 也送去走代理，导致连不上。请求失败时先设：
> ```
> no_proxy=127.0.0.1,localhost
> ```
> 或者在客户端里显式关掉代理。用 curl 验证时同理：`curl --noproxy '*' http://127.0.0.1:7863/healthz`

## 怎么用

侧边栏有独立的 **「API 反代」** 页（在「设置」上面）：

1. 打开 Switch → **API 反代**
2. 打开「启用 OpenAI 兼容接口」
3. 点**保存**（保存即生效，不用重启软件）
4. 状态行会显示 `运行中 · OpenAI 基址 http://127.0.0.1:7863/v1`

之后每次启动 Switch 都会自动拉起（配置存在 `~/.wb-switch/proxy.json`）。

## 取模型 ID（「获取模型ID」按钮）

「API 反代」页底部状态行右边有个 **「获取模型ID」** 按钮（就在「保存」左边）。
点一下会拉一次模型列表并弹窗展示，每行一个 ID、可单独复制，也能「复制全部」——
客户端里的 `model` 字段照着填就行，不用去翻文档猜 ID。

点击「获取模型ID」会按当前入口已保存的路由设置查询目录。查询云端时，程序从本版参与名单中选择可用账号。纯本地模式只查询已启用的本机服务。

### 上游目录探测（v1.6.31 起）

旧的 `/v2/enterprises/personal/models` 在**国际域 `www.workbuddy.ai` 上已返回 404**，国内域也
不再是当前路径 —— 这就是「获取不到模型」的根因。现在按同类项目的口径改成**两路并发、互为兜底**：

| 路 | 路径 | 用途 |
|---|---|---|
| 主 | `GET /v3/config` | 当前官方客户端目录源；鉴权后下发 `data.models`（全量目录 + 能力字段）与 `data.agents`（客户端菜单） |
| 兜底 | 国内 `/console/enterprises/personal/models`、国际 `/v2/enterprises/personal/models` | 企业端点；两路都试、取并集，补 `/v3/config` 缺失的模型 |

细节：

- **菜单优先**：有 `data.agents[].models` 时按官方客户端菜单口径输出（平台目录比菜单大得多，
  全列会给出一堆点名就 11102 的条目）；老版本没下发 `agents` 才退回全量目录。
- **过滤非对话条目**：`auto` / `auto-chat` 是模式开关，`nes-*` / `completion-*` / `codewise-*`
  与生图生视频条目直发对话会被 11102，都不进列表；`disabled: true` 的条目也剔除。
- **能力字段透出**：`/v1/models` 每条可带上游真实下发的 `name` / `context_length` /
  `max_output_tokens` / `supports_images` / `supports_tool_call` / `supports_reasoning`；
  上游没给的键一律不写，不编造。
- **缓存**：成功目录缓存 15 分钟（`/v1/models` 每次启动都会打，不必每次惊动上游）；
  上游暂时失败时退回 24 小时内的旧目录，而不是让客户端直接 502。「获取模型ID」按钮
  会绕过 15 分钟缓存真拉一次。

弹窗底部会写清数据来源（如 `v3/config + 企业端点 /v2/...`）与来源 URL，每档失败原因分别列在
`editions[].error`。**不设内置兜底列表**：拉不到就明确报错，免得客户端拿着假 ID 去撞 11102。
列表外的 ID 也能直接发（上游支持即可），或填进「额外放行模型」。

## 客户端模型别名（v1.7.0）

Cursor / Claude Code / 部分 IDE 插件会把 `model` 写死成自己那套名字（如 `gpt-4o`、
`claude-4.6-sonnet-medium`），而上游只认 WorkBuddy 的模型 ID。反代页每个入口都有
**「模型别名」**输入框，格式 `客户端名字=上游真实ID`，逗号分隔：

```
gpt-4o=deepseek-v4.1-flash, claude-4.6-sonnet-medium=claude-sonnet-4.6
```

行为：

- 请求进来**先把 `model` 改成上游真名**，再做版本防火墙、选号、出站；用量统计也记在真名上；
- 别名会单列进 `GET /v1/models`，带 `alias_of` 字段指向真名，能力字段沿用目标模型；
  客户端下拉里能直接选到它写死的那个名字；
- 「获取模型ID」弹窗同样包含别名，并在 `editions[].aliases` 里给出映射表；
- 别名是**精确匹配**（模型名大小写敏感），没配的和空目标原样透传；
- 两个入口各配各的，国内版 / 国际版互不干扰。

同类项目（Buddy2api / workbuddy2api-panel）用硬编码别名表；我们做成每入口可配，
上游换模型时改配置即可，不用等发版。

## 国内版 / 国际版是两套上游（v1.0.6）

国内版和国际版各用自己的账号名单和模型目录。客户端连接哪个入口，就通过该入口访问对应版本。

- `/v1/models` 只列出当前入口和 API Key 可用的模型。云端条目的 `owned_by` 为 `workbuddy-cn` 或 `workbuddy-intl`，表示来源。同一模型可以出现在两个入口。
- 启动监听后，有可用云端账号的入口会在后台预热本版目录。纯本地模式和仅零价模式跳过预热。关闭入口会取消后台刷新。
- 普通云端目录每次查询成功后，后台在 6 小时后再次刷新。查询失败时，后台会在 10 分钟后重试。手动刷新也会更新这个时间。相同版本和相同账号名单的并发请求可以共用一次查询。
- `/v1/chat/completions` 只有在两版目录都有效、本入口名单匹配，且模型仅出现在另一版目录中时，才会提示切换入口。冷启动、目录过期或查询失败时，由上游判断模型是否可用。

数据来源：<img src="docs/images/api-proxy-editions.png" alt="反代页：账号按版本分组" />

## 账号分组

账号管理页里，每张账号卡片右上角的 **⋯ 菜单 → 分组**，可以把它设为：

- **桌面端** —— 日常在 WorkBuddy 里聊天的号
- **反代API** —— 专门给 API 出站的号
- **未分组** —— 没归类

分组存在 `accounts.json` 每条账号记录的 `group` 字段里，随导出/导入一起走。

在「API 反代」页关掉「使用全部账号」后，账号列表会**按分组分区展示**，
并且有一个 **「只选反代API 分组」** 的快捷按钮 —— 一键把标了反代组的号全部选进轮转池。

推荐用法：给桌面端常用的 1~2 个号标「桌面端」，其余标「反代API」，
然后反代页里选「只选反代API 分组」。两边互不抢号。

## 用量统计

「API 反代」页下半部分有**反代用量**，统计经过本接口的每一次请求：

- 总请求 / 输入 tokens / 输出 tokens / 累计消耗（上游返回的 `credit`）
- 按账号拆分、按模型拆分
- 最近 8 条记录（时间、账号、模型、是否流式、token 数）
- 右上角可刷新 / 清空

数据存在 `~/.wb-switch/proxy-usage.json`，**服务没在运行时也能读历史**。
也可以直接查接口：`GET http://127.0.0.1:7863/usage-stats`。

实现上：非流式从聚合后的 `usage` 字段取；流式用一个 `UsageTap` 边转发边累积 SSE 原文，
流结束时解析最后一个 `usage` 块再落盘 —— 所以流式请求的消耗同样会被记到。

## 模型用量保护与交接

「模型用量保护」可以在每个版本入口里添加多条预算规则：

```json
{
  "model_budgets": [
    {
      "model": "deepseek-v4.1-flash",
      "limit_tokens": 200000000,
      "window_hours": 24,
      "warn_percent": 80,
      "pause_percent": 95
    }
  ]
}
```

模型 ID 必须填写实际发往上游的完整 ID，别名和虚拟模型需要填写解析后的目标。
额度和窗口由使用者填写，项目不会把社区提到的数值当作官方限额。国内版与国际版、
不同账号、不同模型分别计算。暂停阈值为整数百分比比较，默认提醒 80%、暂停 95%，
窗口使用保守的滚动分钟桶，可能比标称窗口多保留不到一分钟。

用量页的百分比是**本机反代观测值**。其他客户端、其他设备直接访问上游的消耗不在内，
请求进行中也可能在达到阈值后继续完成。普通用量统计可以清空，模型预算账本独立保存；
账本损坏或写入失败时，配置了预算的模型会保护性暂停，界面不会把失败显示成 0%。
上游没有返回可用 `usage`（包括流式响应中途断开）时记为“未知”，并暂停到该未知记录
滚出窗口，避免把已经发生但没有回传的消耗当作免费额度。

达到提醒阈值时，页面提供「复制交接提醒」。把它交给当前编程代理，可要求它检查项目日志和
交接文档，不存在则创建、存在则更新，并记录完成项、待办、验证命令与结果，再结束当前会话。达到暂停阈值后，已绑定
的会话会收到 `429`、`Retry-After` 和 `handoff_required`，不会自动改投其他账号；新建会话
才会选择未暂停的可用账号。上游明确返回模型限额时也采用相同策略。

这能减少因为估算阈值而反复撞限，也避免把同一段会话自动搬到另一个账号。会话绑定保存在
当前进程中，暂停时会把绑定保留到恢复时间之后；应用或反代服务重启后绑定会重建，预算账本
本身仍会持久化。它不能证明其他客户端没有消耗，也不能保证上游风控不会关联账号；请按项目
实际情况配置预算，并在换号前完成可独立接续的任务记录。

账号卡片上的「模型限额提示」只有在事件本身同时带有账号 UID 和版本时才显示到对应账号。
旧日志、旧缓存或缺少任一身份字段的记录会留在未确认区域，不会按当前登录账号猜测。

## 配置

`~/.wb-switch/proxy.json` —— 国内版与国际版**各一个入口**，开关 / 监听地址 / key / 账号名单各自独立：

```json
{
  "domestic": {
    "enabled": true,
    "listen": "127.0.0.1:7863",
    "api_key": "",
    "accounts": [],
    "extra_models": [],
    "model_budgets": []
  },
  "international": {
    "enabled": false,
    "listen": "127.0.0.1:7864",
    "api_key": "",
    "accounts": [],
    "extra_models": [],
    "model_budgets": []
  }
}
```

- `listen` —— 想让局域网其它机器访问才改成 `0.0.0.0:7863`（**务必同时设 api_key**）
- `api_key` —— 留空 = 不鉴权；设了之后客户端必须带 `Authorization: Bearer <key>`。**两个入口各一把**
- `accounts` —— 参与轮转的 uid；**留空 = 该版本的全部账号**。两个入口各存一份
- `extra_models` —— 🔴 **额外放行**的模型（**上游列表里没有、但本入口实测可用的**）。
  会并入本入口的 `GET /v1/models`，并**跳过版本校验**。典型例子：`deepseek-v4.1-flash`
  在国际版上游能正常返回，却没出现在国际版列表里（原因见「已知限制」）。
  界面上每张供应商卡片都有这一栏，逗号分隔。

> v1 的扁平格式（顶层 `enabled` / `listen` / `api_key` / `accounts`）会被自动迁移到
> **国内版**入口，国际版保持关闭；迁移结果就地落盘，不会每次重迁。

## 设计要点（和别的实现的关键差别）

**它没有「两个进程各自刷新同一个 refresh token」的问题。**

常见的做法是单独跑一个网关进程，自己维护一份账号文件、自己刷新 token。
如果 Switch 同时也开着，两边调的是同一个刷新端点、且都会轮换 refresh token，
一旦撞车就会有一边拿到失效的 token。

这里的实现直接复用 Switch 自己的账号库（`~/.wb-switch/accounts.json`）和
它自己的刷新函数（`refresh::refresh_account_token`），**同一个进程、同一份状态**，
所以不存在跨进程竞争。

其它行为：

- 出站强制 `stream: true`（与上游一致），客户端要非流式时在本地聚合成一条
- 账号选择：健康账号轮转；失败的号冷却 120 秒后自动回到池子
- `needs_relogin` 的账号不参与
- 请求头对齐桌面端（含 `X-Conversation-*`、`X-B3-*` 等追踪头）

## 建议：给桌面端留 1~2 个账号

虽然是同一进程，但同一个账号**同时**被桌面端聊天和 API 调用时，上游可能限流、
积分消耗也会加快。所以在设置里关掉「使用全部账号」，把常用的 1~2 个号从反代里摘出去，
体验最好。

## 内容块降级（客户端兼容）

不是所有客户端都只发 `{"type":"text"}`。zcode / Cursor 这类 Agent 会发 OpenAI 较新的
`{"type":"file", ...}`、Responses 的 `input_file`、Anthropic 的 `document`，
而上游网关只认 text / image_url —— 原样透传就是一条 400：

```
{"code":11101,"msg":"Parse message failed: unsupported content type at index 0: file", ...}
```

反代现在会先把 `messages` 里的内容块过一遍：

| 内容块 | 处理 |
|---|---|
| `text` / `image_url` | 原样保留 |
| `file` / `input_file` / `document` / `image_file` / `input_audio` | 文本类附件（data URL 且 mime 是 text/*、json、xml…）解码成文本内联，上限 64 KB、超长截断；二进制（PDF/图片/音频）换成一行占位说明 `[file 附件 xxx 已省略：…]` |
| 其它未知类型 | 换成 `[xxx 内容块已省略：上游不支持该类型]` |

注意降级 ≠ 内容真的进了上下文：二进制附件的内容会被丢掉，模型只看到"这里本来有个附件"。
被降级时响应会带一个头便于排查：

```
x-wb-switch-degraded: file=1
```

好处是客户端不再因为一个附件块被整条打回 —— 长会话的自动 compact 最容易踩到，
因为它会把历史里所有附件块原样重发一遍。

## 上游渠道校验 11128（system prompt 净化）

2026-10-09 起上游多了一道**渠道校验**：它会识别 system prompt 里模仿 Claude Code 的
**环境上下文注入块**（`gitStatus:` / `Current branch:` / `Main branch:` / `Git user:` /
`Recent commits:` …），命中就把整条请求判成「非官方客户端」：

```
{"code":11128,"msg":"Illegal API invocation from an unapproved channel",
 "displayMsg":{"zh":"请求被拦截，请重新发送"},
 "displayTips":{"zh":"这次调用没通过渠道校验，可能不是官方客户端发出的。"}}
```

这个报错很容易被误判成「账号被封」或「出站请求头伪装不够」，其实两者都不是：

- **同一个号、同一套出站头**，只把那段环境块去掉就能过；
- 也**不是**单个关键词 —— 把那段单独拎出来测是**通过**的，**「长前缀 + 那段」的组合**
  才必然命中，说明上游认的是累积出来的整体模式；
- 只影响**长会话**（system prompt 上到 ~10k 字、环境块完整时）；新会话几乎踩不到，
  所以表现成「时好时坏、重发有时能过」。

反代现在的处理：`sanitize_messages` 对 `role == "system"` 的消息调
`strip_env_injection`，从**最后一个** `gitStatus:` 起截断。被摘时响应头带：

```
x-wb-switch-degraded: system-env
```

代价是模型这一轮看不到 git 状态（ZCode 每轮都会重新注入），远小于整条请求被 400 打回。

> **复现手法（零额度消耗）**：把 `model` 换成一个不存在的名字。上游先做渠道校验、
> 再做模型校验，于是返回码就能区分这两件事 —— `11102`（model 不存在）＝**过了**渠道校验，
> `11128` ＝**被**渠道校验拦下。用真 model 去试会实打实消耗额度，没必要。

### 11128 的第二种触发：首条不是 system（仅国际版）

`11128` 是**渠道校验的通用错误码**，不同触发有不同文案。2026-10-11 在国际版入口上
实测到第二种：

```
{"code":11128,"msg":"first message is not system prompt"}
```

对照实验（7864 / 国际版，同一个号、同一套出站头）：

| 入站 `messages` 首条 role | 结果 |
|---|---|
| `user` | ❌ `HTTP 400 {"code":11128,"msg":"first message is not system prompt"}` |
| `system`（同一请求前补一条） | ✅ **200 正常返回** |

**影响面**：Codex++ 保存连接时的**探针**只发一条 `user`，于是它把整个连接判成失败，
界面上就是一个红叉 —— 但真实对话（带 system）其实能通。国内版没有这条约束
（7863 上只发一条 `user` 是通的），所以**只在国际版兜**。

**反代处理**：`build_upstream_body` 增加 `edition` 入参，对国际版调
`ensure_leading_system` —— 若 `messages` 为空、或首条不是 `system`，在最前插一条
`{"role":"system","content":"You are a helpful assistant."}`，并把 `leading-system`
记进 `degraded`（响应头 `x-wb-switch-degraded: leading-system`）。

> 取舍：客户端不保证带 system（探针、简单脚本、部分 OpenAI 兼容客户端都不带）。
> 多一句无害的 system，远好过整条请求被 400 打回。

### 11128 的第三种触发：`role: "developer"`（两版都拦）

DSH 这类按较新 OpenAI 规范实现的客户端，会把系统提示放在 `developer` 角色里
（o1 起引入的 `system` 别名）。上游**不认**这个角色：

```
{"code":11128,"msg":"Illegal API invocation from an unapproved channel"}
```

注意它和第二种的**文案不同** —— 同为 11128，含义完全不同：

| `msg` | 含义 | 该改什么 |
|---|---|---|
| `first message is not system prompt` | 首条不是 system | 补一条 system |
| `Illegal API invocation from an unapproved channel` | **负载**被判成非官方客户端 | 改请求体（角色/身份声明） |
| `request illegal` | **调用方**被判成非官方客户端 | 改出站头 / 等上游放行 |

2026-10-21 用假模型 oracle 做单变量对照（国内版 `codebuddy.cn` 与
`copilot.tencent.com` 表现一致）：

| `messages[0].role` | 结果 |
|---|---|
| `system` | ✅ `11102`（过了渠道校验） |
| `developer`（任意位置，不只首条） | ❌ `11128 unapproved channel` |
| `Developer` / `DEVELOPER` / `" developer"` / `"developer "` | ✅ `11102` |

⇒ 上游做的是**精确字符串比对**，不是语义判断。所以只需把 `developer` 改名成
`system` 即可，**不需要**做大小写归一。

**反代处理**：`sanitize_messages` 把 `role == "developer"` 改写为 `system`
（无损，语义等价），并把 `developer-role` 记进 `degraded`。
必须在「system 环境注入净化」**之前**做，这样开发者消息也能吃到净化。

> ⚠️ 2026-10-17 之前，上游对这条判得很死；同一套请求头、同一个号，
> `[system, developer, user]` → 11128，`[system, system, user]` → 200。
> 复现时务必用假模型名，避免把额度浪费在必然失败的请求上。

### 2026-10-21 复测：环境注入规则已放宽

上面第一节说的 `gitStatus:` 环境注入块，**2026-10-21 复测已不再触发**：

| 请求 | 结果 |
|---|---|
| 长提示词（30 KB）+ `gitStatus: …` | ✅ `11102` 通过 |
| 长提示词 + `Current branch:` / `Main branch:` | ✅ `11102` 通过 |
| 长提示词 + 第三方身份词（DeepSeek Harness / Claude Code / Cursor / ZCode / Codex） | ✅ `11102` 通过 |
| 长提示词 + `<\|im_start\|>system:` 特殊 token | ✅ `11102` 通过 |

结论：**上游的渠道校验规则会随策略调整**，不要把它当静态常量。
`strip_env_injection` 保留（对旧行为仍有效、且属无害降级），但**不能只依赖它**。

### 11128 的第四种触发：system 里的第三方 agent 身份声明（社区反馈）

2026-10-21 群友反馈：腾讯风控会识别系统提示词里固定的
**`DeepSeek Harness`** 身份声明，命中即 11128 `unapproved channel`；
DSH 自带原生开关 **`includeHarnessIdentity`**，关掉它（或把那段声明删掉）即可恢复。

本地在国内版上用短/长提示词都**没能复现**这条，推测该规则只作用于**国际版**
（而国际版当时对本机是全量 `request illegal`，无法做 A/B 对照）。

**反代处理（v1.6.20）**：不擅改默认请求，只在**自愈重试**里抹（见下节）。

### 自愈重试（v1.6.20）

收到 `unapproved channel`（负载变体）时，先用**最大强度归一化**重造一份请求再试一次：

1. 角色收敛 —— 只保留 `system` / `user` / `assistant` / `tool`，其余按 `system` 处理
2. 摘掉 `messages[*].name` —— 部分客户端在这里写 agent 名，属身份声明
3. `content` 数组拍平成字符串 —— 避开多块解析差异
4. 抹掉 system 里的 `DeepSeek Harness`（大小写不敏感，含连字符写法）

只做一次，避免死循环；改动记进 `degraded` 的 `aggressive-normalize`。
`request illegal`（客户端身份变体）**不**走自愈 —— 改负载对它无效。

> 设计取舍：默认路径绝不改写用户提示词内容（那是用户资产），
> 只有在「已经被拦、反正也发不出去」的前提下才做破坏性归一化。

### 国际版 `request illegal`：缺 `X-Conversation-ID`（v1.6.22 修复）

**这是本仓库排障史上代价最大的一次误判**，记录在此以免重犯。

2026-10-17 起国际版全线报：

```
{"code":11128,"msg":"request illegal",
 "displayTips":{"zh":"这次调用没通过渠道校验，可能不是官方客户端发出的。"}}
```

当时的判断是「上游按调用方身份做策略封禁，本地无解」，依据是：

- 同一个 token 读 `GET /v2/enterprises/personal/models` → **200**（token 有效）
- 同一个 token 打 `POST /v2/chat/completions` → **11128**（每次都挂）
- 换 4 种 User-Agent（含官方 `WorkBuddy/5.6.2`）→ 全挂
- 首条补 `system` 的合规最小请求 → 依旧挂
- 国际版 5/5 号全挂，国内版 3/3 全 200

**这个结论是错的。** 真正的成因是出站头少了**一个**：

| 请求 | 结果 |
|---|---|
| `/v2/chat/completions` + 原有 2 个会话头 | **11128 `request illegal`** |
| `/v2/chat/completions` + 补 `X-Conversation-ID` | **200 ✅** |

2026-10-26 对照实验，同一个号、同一套其余头、同一个 payload，**只此一处不同**。

#### 国际版渠道校验是「头存在性」检查

上游只查这三个头**在不在**，不校验值：

```
X-Conversation-ID
X-Conversation-Request-ID
X-Conversation-Message-ID
```

缺任一即拦，且**换 UA 无效**（这解释了为什么换 UA 的实验全部失败 ——
我当时把「UA 无关」错误地解读成「封的是账号/调用方」，其实它封的是「头不全」）。

社区另有两条同类记录可交叉印证：

- `dsh-workbuddy2api` / `faide-cyber/dsh-workbuddy`：国际版网关要求同时携带上述三个头，
  「只查存在性，缺任一即拦；UA 换成官方形态无效」
- `dsh-workbuddy2api` 还提到国际版 chat 路由迁到 `/console/chat/completions`。
  **实测旧 `/v2` 补齐三个头同样 200**，故本项目不切路由 ——
  `/console` 在少头时返回的是 `14003 too many requests`，属另一道闸门，切过去反而多一层风险

#### 教训

「换 UA 无效」**不能**推出「封的是账号」。同一批实验里还有另一个变量没被隔离：
**请求头是多了还是少了**。当时我只做了「换值」的实验（换 UA、换号、换模型），
没做「增删字段」的实验。以后遇到这类「看起来与身份绑定」的 11128，
应当**先把出站头按官方客户端逐项对齐（含存在性）**，再谈「上游策略封禁」。

> 国内版不受此约束：`copilot.tencent.com` / `codebuddy.cn` 上没有这道头检查。

## 模型侧瞬时故障 11133 / 11134 / 14003（v1.6.21）

```text
{"code":11133,"msg":"the request parameters were rejected by the model provider",
 "extError":{"code":"1210","type":"invalid_request_error","StatusCode":400},
 "displayTips":{"zh":"模型无法处理此请求，请重试"}}
```

**这条容易误判成「参数写错了」** —— 它有 `invalid_request_error` 和 `param` 字段，
看起来像校验失败。但腾讯官方《错误码处理说明》把它归为「**多与模型侧状态有关**」，
处理建议是「新开会话或切换模型重试」，不是让你改参数。

2026-10-26 在 `glm-5.3-flash` 上逐个排除（全部 200，单参数复现不出来）：

| 变量 | 结果 |
|---|---|
| `stop` / `response_format` / `logprobs` / `seed` / `reasoning_effort` / `stream_options` / `parallel_tool_calls` / `user` | ✅ 200 |
| 图片输入（`image_url` data URI） | ✅ 200 |
| `tools` 80 个 / `tool_choice` 引用不存在的函数 / `tool_choice` 无 `tools` | ✅ 200 |
| system 约 7.5 万字 | ✅ 200 |
| `tool_call` 配对断裂（id 不匹配 / 孤儿 tool 消息 / 非标准 id 前缀） | ✅ 200 |

对照开源实现 `opencode-codebuddy-oauth` 的做法：把 11133 当「服务端侧故障窗口」，
按 1s→4s→10s→25s **退避幂等重发**（最多 4 次），同构请求稍后即成功。

**反代处理（v1.6.21）**：

- `is_transient_model_error()` 识别 `11133` / `11134` / `14003`
- 退避重试 3 次（1s → 3s → 8s，合计 12s）。比参考实现的 ≤40s 短：
  反代是同步阻塞客户端的，拖太久客户端会先超时断开
- 🔴 **重试耗尽也不冷却账号** —— 账号和请求都没问题，冻号只会让下一次请求
  换到一个同样会撞故障窗口的号
- 仍失败时返回可读文案，提示「换模型 / 新开会话 / 稍等重试」

### 🔴 顺带修掉一个误判隐患：业务码必须锚在 `"code":` 上

`requestId` 是 32 位十六进制，天然可能撞出 `11128` / `11133` 这类子串。
原来用裸 `text.contains("11128")`，一旦 `requestId` 里出现该子串，
就会把 11133 的失败误判成渠道校验（或反过来）。
现在统一走 `has_upstream_code()`，锚 `"code":<码>`，单测里有专门的撞码用例。

## 标准参数透传与 `tool_choice` 归一化（v1.6.20）

`build_upstream_body` 以前只转 `model` / `messages` / `stream` /
`temperature` / `top_p` / `max_tokens` / `tools`，**其余全被静默丢弃**。
表现为「客户端设了等于没设」，且没有任何日志。

2026-10-21 用假模型 oracle 逐个验证，下面这些上游**全部接受**，已改为原样透传：

```
temperature  top_p  max_tokens  stop  frequency_penalty  presence_penalty
response_format  parallel_tool_calls  seed  stream_options  user
logprobs  top_logprobs
```

### `tool_choice` 必须归一化

上游**只吃字符串**。OpenAI 规范允许对象形式，直接发过去会：

```
{"code":11101,"msg":"Unmarshal chat params failed with error: json: cannot unmarshal object …"}
```

注意这是 **11101**（参数解析失败），发生在渠道校验**之前** —— 用假模型 oracle 看到
11101 时，别误以为是模型问题。

而**函数名字符串 `"f"` 上游是接受的**，所以对象形式可以**无损降级**：

| 入站 `tool_choice` | 发上游 |
|---|---|
| `{"type":"function","function":{"name":"f"}}` | `"f"` |
| `{"type":"auto"}` / `{"type":"none"}` / `{"type":"required"}` | 同名字符串 |
| `{"type":"any"}`（Anthropic） | `"required"` |
| `{"type":"tool","name":"g"}`（Anthropic） | `"g"` |
| `{"type":"allowed",…}` | `"auto"` |
| 认不出的形态 | **丢弃**（发过去只会 400），记 `tool-choice-dropped` |
| 字符串 | 原样透传 |

`normalize_tool_choice()` 负责这件事；发生改写时 `degraded` 记 `tool-choice`。

## 思考强度（`reasoning_effort`）

**反代以前把这些参数整个丢掉** —— `build_upstream_body` 只转
`model / messages / stream / temperature / top_p / max_tokens / tools`，于是表现为
「客户端调了推理等级、上游毫无反应、`reasoning_content` 一直是空」。
v1.6.7 起**原样透传** `reasoning_effort` / `thinking` / `reasoning` / `enable_thinking` /
`chat_template_kwargs`（只转客户端真的发了的字段，对不发这些的客户端零影响）。
之所以不翻译、直接透传：不同客户端拼写差得远，上游只认其中一种，转发比猜测安全。

### 上游只认 `reasoning_effort`

2026-10-11 直连上游实测（绕过本地反代，`deepseek-v4.1-flash`，同一账号同一套头）：

| 出站体里带的字段 | `reasoning_tokens` | 有 `reasoning_content` |
|---|---|---|
| （不发） | 0 | ❌ |
| `reasoning_effort: "high"` | **32** | ✅ |
| `thinking: {type:"enabled"}` + `reasoning_effort: "high"` | 38 | ✅ |
| `thinking: {type:"enabled"}` 单独 | 0 | ❌ |
| `thinking: {type:"enabled", budget_tokens: 8192}` | 0 | ❌ |
| `enable_thinking: true` | 0 | ❌ |

⇒ **`thinking`（含 `budget_tokens`）和 `enable_thinking` 上游一律忽略**，只有
`reasoning_effort` 真的起作用。虽然带上 `thinking` 不会报错，但也没用。

**取值**：`minimal / low / medium / high / max / xhigh / none` 全部 200；
🔴 **`off` 会 400** —— `{"code":11150,"msg":"the reasoning effort value is not supported by the current model"}`。
要「不思考」就**别发这个字段**，永远不要发 `off`。

**哪些模型有效**：国内版 `deepseek-v4-pro`（0 → 34）、`deepseek-v4.1-flash`（0 → 32）、
`space-bunny`（0 → 13）效果最明显；`glm-5.3` 小幅。国际版 `deepseek-v4.1-flash` 同样生效（0 → 17）。
`hy4-preview`、`glm-5.3-flash`、`gemini-3.5-flash` 本来就会思考，加了只是微调。

### 客户端（DSH / pi-ai）侧还得配一次

只改反代不够。DSH 的 `dsh-llm-pi-ai` 对**手工声明的路由**不去查 pi-ai 内置目录，
`resolveModelReasoning` 直接回落到 `base?.reasoning ?? false` → 模型 `reasoning: false`
→ UI **根本不显示**「推理等级」选择器。必须显式声明：

```yaml
- id: llm-pi-ai
  name: "@deepseek-ai/dsh-llm-pi-ai"
  config:
    providers:
      wb-in:
        apiKeyEnv: WB_IN_API_KEY
        api: openai-completions
        baseURL: http://127.0.0.1:7863/v1
        compat:
          supportsReasoningEffort: true    # ← 缺这行，pi-ai 只会发 thinking，而上游不认 thinking
        models:
          - id: deepseek-v4-pro
            name: deepseek-v4-pro
            reasoningEfforts:              # ← 缺这行，UI 里没有「推理等级」
              off:                         # 空值 = 关思考时不发该字段（⚠️ 不是空字符串）
              low: low
              medium: medium
              high: high
              max: max
```

三条都是源码里的硬校验，写错会让 profile 加载失败：

1. 键只能是 `off / minimal / low / medium / high / xhigh / max`；
2. 除 `off` 外每档都必须给值（空字符串会报 `must not be an empty string`）；
3. 至少要有一档不是 `off`；纯非推理模型写 `reasoningEfforts: false`。

> ⚠️ 只写 `thinkingFormat` 是不够的：`deepseek` 格式会发
> `thinking: {type:"enabled"}`，而 `reasoning_effort` **只有 `compat.supportsReasoningEffort`
> 为真时才会发**。上游恰好只认后者 —— 少了这一行，等于白配。
>
> ⚠️ 用 PyYAML 校验这类文件会误报：YAML 1.1 把裸键 `off` 读成布尔 `false`。
> DSH 用的 js-yaml（4.x）保留字符串 `off`，以它为准。

## 客户端接入（Codex / Codex++）

外部客户端把本反代当上游时，**协议必须选 Chat Completions** —— 我们只实现了
`/v1/chat/completions`，**没有 Responses API**；选 Responses 会直接 404。

### Codex / Codex++

Codex 的供应商写在 `~/.codex/config.toml`：

```toml
model = "glm-5.3-flash"
model_provider = "wbrelay"

[model_providers.wbrelay]
name = "wb-switch 国内版反代"
base_url = "http://127.0.0.1:7863/v1"
wire_api = "chat"            # 🔴 不是 "responses"
requires_openai_auth = true  # 取 ~/.codex/auth.json 的 OPENAI_API_KEY 当 Bearer
```

`auth.json` 里的 `OPENAI_API_KEY` 必须等于本反代该入口的 `api_key`
（见 `~/.wb-switch/proxy.json`）。只列本入口那一版的模型（国内版 7863 / 国际版 7864，别连错端口）。

⚠️ **Codex++（第三方管理器）的坑**：它的「切换供应商」会**先回填当前供应商**，
而回填要求 `config.toml` 里**已经存在** `model_provider` + `[model_providers.*]`（得有 base_url）。
实时配置为空时它会直接中止并报「实时配置缺少有效的供应商 endpoint」——
于是**怎么写都过不去**（鸡生蛋）。**先手写一段上面的 bootstrap 配置即可解锁。**

另外两点别误判：它的 API Key 是用 Windows **DPAPI 加密**存在自己库里的，
**在磁盘上 grep 不到明文属正常**，不代表没保存；改完必须**从 Codex++ 入口启动**并重启它才生效
（直接开官方应用，Codex++ 不在链路上）。

## 已知限制

- 只做了 `/v1/chat/completions`，没有 embeddings / images / audio
- 工具调用（function calling）会透传给上游，但没有做额外的 schema 校验
- `/v1/models` 来自上游 `/v3/config` + 企业端点，按客户端菜单口径过滤；拉不到不会伪造内置列表，只会明确报错（有 24 小时内的缓存时先用缓存）
- 上游只认 text / image_url，其它内容块会被降级成文本（见上）

- 🔴 **上游的模型列表不完整 —— 版本防火墙会因此误拦**（2026-10-11 实测）。
  `www.workbuddy.ai/v2/enterprises/personal/models` 返回的 29 KB JSON 里 **"deepseek" 出现 0 次**，
  列表里含 `deep` 的只有 `deep-model`（一个 UI 用的模式名）；但直发 `/v2/chat/completions`
  用 **`deepseek-v4.1-flash` 是 200 成功的**，而列表里的 `deep-model` 反而返回 11102。
  ⇒ 也就是说这些列表是**给客户端 UI 的展示列表（很多是模式名）**，**不等于可用模型全集**。
  而 `model_edition()` / 版本防火墙正是按这个列表学习归属的 → 会把「国际版实际可用但未列出」的
  模型误判成国内版专属，直接 400 掉（报「请改用国内版入口」）。
  ⚠️ 防火墙本身的前提是对的（跨版本确实会被上游拒：`codebuddy.cn ← gpt-5.6-sol` → `11102 only available
  for authorized users`），**错的是判据来源**。

## 源码位置

| 文件 | 作用 |
|---|---|
| `crates/wb-switch-core/src/modules/proxy.rs` | 服务本体：账号池、请求头、流式聚合、生命周期 |
| `src-tauri/src/commands.rs` | `get_proxy_config` / `save_proxy_config` / `get_proxy_status` / `set_account_group` |
| `src/pages/ApiProxyPage.tsx` | 独立的「API 反代」页（侧边栏「设置」上面） |
| `src/components/account-card.tsx` | 账号卡片：分组徽章 + 菜单里的分组设置 |
| `src/lib/api.ts`、`src/lib/types.ts` | 前端调用与类型 |

## 编译

```bash
export PATH="/f/Code/ENV/RUST/bin:$PATH"
export CARGO_HOME="F:/Code/ENV/RUST/cargo-home"
export RUSTUP_HOME="F:/Code/ENV/RUST/rustup-home"

npm install
npm run build                       # 先出 dist，Tauri 构建需要它
cargo build --release -p wb-switch-rust
# 产物：target/release/wb-switch-rust.exe
```

> 仓库归属已改为 `github.com/cv-superding/WorkBuddy-Switch2api`。
> `src-tauri/tauri.conf.json` 里 `updater.endpoints` 当前为空、
> `createUpdaterArtifacts` 为 false —— 这样自编译版不会被任何远端更新覆盖。
> 想开启自动更新时，把 endpoints 指向自己仓库的 releases 即可。
> 原配置备份在 `src-tauri/tauri.conf.json.orig`。

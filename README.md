# WorkBuddy-Switch2api

<p align="center">
  <img src="docs/images/banner.png" alt="手绘动画风横幅：山坡小屋放出成串绿色与紫色的灯笼，全部汇入右侧一扇发光的石门，标题 WorkBuddy-Switch2api" />
</p>

<p align="center">
  <a href="./LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue.svg" alt="License: MIT" /></a>
  <a href="https://github.com/cv-superding/WorkBuddy-Switch2api/releases/latest"><img src="https://img.shields.io/github/v/release/cv-superding/WorkBuddy-Switch2api?label=release" alt="Latest release" /></a>
  <img src="https://img.shields.io/badge/platform-Windows%20%7C%20macOS%20%7C%20Linux-4b5563.svg" alt="Platforms: Windows / macOS / Linux" />
  <img src="https://img.shields.io/badge/built%20with-Tauri%20%2B%20Rust-24C8DB.svg" alt="Built with Tauri + Rust" />
</p>

<p align="center">
  <strong>WorkBuddy / CodeBuddy 多账号管理 · 用量统计 · 本地 OpenAI 兼容反代</strong>
  <br />
  <a href="https://cv-superding.github.io/WorkBuddy-Switch2api/">在线试用</a> · <a href="https://github.com/cv-superding/WorkBuddy-Switch2api/releases/latest">下载桌面版</a> · <a href="#快速开始">本地构建</a>
</p>

<p align="center">
  <sub>顶部横幅为 AI 生成的手绘风插画。下方为演示版实机截图，使用示例数据。</sub>
</p>

## 特别鸣谢

<p align="center">
  <a href="https://www.ipwo.net/?ref=githubsuperding"><img src="docs/images/ipwo.jpg" width="96%" alt="赞助商 IPWO 住宅代理，提供动态、静态及不限量住宅代理" /></a>
</p>

<p align="center">
  <a href="https://www.ipwo.net/?ref=githubsuperding">IPWO</a> 提供动态住宅代理、静态住宅代理及不限量住宅代理，覆盖 195+ 地区，<br />
  支持 HTTP(S) 和 SOCKS5 协议，适用于 AI API 访问、海外模型连接及多地区网络测试。<br />
  动态代理支持 <strong>2 GB 免费测试</strong>，静态代理低至 <strong>9.9 元/月/条</strong>。折扣码：<code>0204</code>
</p>

---

## 从概览开始

打开应用就能看到国内版和国际版的账号数、积分余额快照以及今日消耗。选择统计来源，切换近 7 天或 30 天的 Token 趋势。右上角的「生成编程报告」可以把用量汇总成一张分享卡片。

![概览页展示账号、积分和最近 7 天的 Token 趋势](docs/images/overview-light.png)

[查看全部界面](#界面预览) · [认识彗星喵](#彗星喵桌面陪伴与-agent-提醒) · [安装与升级](#桌面-app)

WorkBuddy / CodeBuddy CLI / CodeBuddy CN IDE 账号切换桌面 App（Tauri），并在同一个进程里内置了一个
OpenAI 兼容的本地网关：多账号池轮转、按分组挑选出站账号、请求用量一目了然。

国内版（WorkBuddy）与国际版（WorkBuddy AI）分成两个档位独立管理：各自的认证文件、进程与接口域名，
账号页用标签页分开显示，登录、切换、积分、反代都按档位走。

- **账号切换** —— 多账号共享登录态，一键切换 WorkBuddy 登录账号，支持把当前会话复制给目标账号
- **API 反代** —— 把账号库包装成 `http://127.0.0.1:7863/v1`，任何 OpenAI SDK 客户端都能直接用
- **账号分组** —— 给账号标「桌面端 / 反代API」，两类用途互不抢号
- **用量统计** —— 反代请求数、输入输出 Token、按账号与按模型分布，落盘可查历史
- **模型用量保护** —— 按账号与模型设置滚动 Token 预算，达到阈值前提醒保存交接记录，接近上限时暂停发送
- **积分与签到** —— 积分到期监控、自动签到、Token 保活、CodeBuddy CLI 自动轮换

> 反代和账号切换跑在**同一个进程**里，复用同一份账号库与刷新逻辑，
> 不存在「两个进程各自刷新同一个 refresh token」的冲突。

### 下载

- **桌面 App** —— 从 [GitHub Releases](https://github.com/cv-superding/WorkBuddy-Switch2api/releases/latest) 下载 macOS / Windows / Linux 安装包（推荐日常使用）
- **npm / webui** —— 浏览器操作界面，从本仓库自行构建安装，见下方「快速开始」
- **在线演示** —— [GitHub Pages 只读演示](https://cv-superding.github.io/WorkBuddy-Switch2api/)（账号、积分与请求记录均为虚构数据，所有业务操作已禁用）

### 彗星喵：桌面陪伴与 Agent 提醒

桌面版新增独立的「彗星喵」页面，分为 **日常陪伴、用量统计、Agent 提醒、换装衣橱、桌宠设置** 五个导航页。完整使用方法见 [彗星喵使用说明](docs/companion.md)。

1. 在本仓库右上角点 **Star**。
2. 安装 [GitHub CLI](https://cli.github.com/)，在应用验证入口选择浏览器登录，或在终端运行 `gh auth login`，登录点星时使用的 GitHub.com 账号。
3. 打开「彗星喵」并验证 Star。彗星喵与「无限 Token」共用同一套校验，成功结果有效期为 15 天，到期后重新验证；也可手动复查。GitHub 连接问题见 [连接说明](docs/github-connectivity.md)。

「用量统计」读取 **WorkBuddy 国内版、WorkBuddy 国际版、CodeBuddy CLI 和 CodeBuddy IDE** 的本机日志，显示今日总量及输入、输出、缓存读取和缓存写入明细。独立桌宠可展开同一份用量面板。读取失败、部分来源不可用和真实零用量分别显示。

「Agent 提醒」根据本地日志中的完成或失败事件提供猫咪气泡和可选系统通知。关闭提醒后仍可查看用量；应用完全退出后停止监听。近期日志活动只表示观察到活动，不保证任务仍在运行。

「日常陪伴」支持摸摸、喂食、陪玩、睡眠和唤醒。独立桌宠支持拖动、置顶、右键菜单和睡眠同步，配有呼吸、眨眼、摆尾、追视和任务反馈；「桌宠设置」可调整大小、透明度、用量面板、自然小动作和减少动态效果。

在「账号管理」标题旁点一下猫咪，就能看到当前版本哪些账号需要重新授权、哪些积分即将到期。彗星猫优先列出今天到期的积分，其余时间展示未来 7 天的到期明细。

<p align="center">
  <img src="docs/images/comet-today.png" width="48%" alt="演示版今日提醒，展开后可查看各账号的到期时间和积分余额" />
  <img src="docs/images/comet-week.png" width="48%" alt="演示版本周小结，展示成功切换账号、复制对话和共享对话的次数" />
</p>

「换装衣橱」里可以挑选四种围巾颜色和四种配饰，装扮保存在本机。累计有 1、3、7 天成功切换账号，山坡上会依次长出松树、出现小屋、亮起星光。同一天切换多次只计一天。日常互动另有成长和冷却提示。

打开「本周小结」或「上周小结」可以回顾两版合计的切号次数。「年度报告」还能生成一张 PNG，图中只展示猫咪装扮和汇总数字。

应用通过本机 GitHub CLI 只读查询当前账号对本仓库的 Star 状态，底层成功记录在本机保留 15 天。前端每次进入功能时向桌面后端验证，不使用浏览器存储中的旧成功标记解锁。复查未通过时暂停受保护功能，恢复后可重新验证。

彗星喵在本机按天汇总成功切号及随切号复制、共享的对话数量。在设置中可以关闭账号页陪伴入口或单独清空统计。账号管理、积分查询等基础功能可以独立使用。

Star 验证通过后，可在「彗星喵 → 桌宠设置」打开独立窗口。拖动可以换位置，双击返回主窗口，右键可以睡眠、设置置顶或关闭桌宠。账号页陪伴、任务提醒和独立桌宠分别设置。

## 快速开始

### npm / webui（本地构建）

浏览器操作界面，与桌面 App 共用同一套账号管理能力。包名为 `workbuddy-switch2api`（**尚未发布到 npm**，从本仓库构建安装；安装后可用的命令仍是 `workbuddy-switch`）：

```bash
cd npm
npm i -g .
workbuddy-switch                      # 起服务 + 打开浏览器（默认 127.0.0.1:57890）
workbuddy-switch serve --port 16060   # 换端口：界面里的接口地址跟着页面走，不用改配置
workbuddy-switch serve --no-open      # 只起服务、不开浏览器（服务器 / WSL / SSH 转发用）
workbuddy-switch status               # 终端查看当前账号
```

WebUI 与桌面版共用前端。可以在浏览器里查看概览、管理账号、生成编程报告和使用隐私模式。跨机器迁移、缓存迁移和彗星猫需要桌面版。

### Docker（常驻部署）

想让「API 反代 + 自动签到 + 自动轮换」常年挂着、不占用一台有图形界面的机器，用容器最省事：

```bash
export WB_SWITCH_TOKEN=$(openssl rand -hex 16)   # 访问口令，必填

# 用现成镜像（CI 每次发版推到 GHCR）
docker compose -f docker-compose.ghcr.yml up -d

# 或者本地构建（首次 Rust 全量编译，约 10~20 分钟）
docker compose up -d --build

# 浏览器打开： http://<这台机器的IP>:57890/?token=$WB_SWITCH_TOKEN
```

数据全在命名卷 `wb-switch-data` 里，容器重建不丢。镜像只跑 webui + API 反代这条常驻通道。

细节（环境变量、端口、反代怎么对外、容器里哪些功能用不了、安全说明）见 **[docs/DOCKER.md](docs/DOCKER.md)**。

上游怪癖与排障记录：反代侧的行为差异、`11128` 各种变体的对照表、以及「用假模型名当探针」
的复现手法，见 **[API-PROXY.md](API-PROXY.md)**；一次性排查的完整取证过程见
**[docs/notes/](docs/notes/)**（已脱敏）。

### 桌面 App

前往 [GitHub Releases](https://github.com/cv-superding/WorkBuddy-Switch2api/releases/latest) 下载对应平台的安装包：

| 平台 | 安装包 | 安装方式 |
| --- | --- | --- |
| macOS Apple Silicon（M 系列，arm64） | `WorkBuddy-Switch2api_<版本>_aarch64.dmg` | 打开 DMG，将 `WorkBuddy-Switch2api.app` 拖入「应用程序」 |
| macOS Intel（x86_64） | `WorkBuddy-Switch2api_<版本>_x86_64.dmg` | 打开 DMG，将 `WorkBuddy-Switch2api.app` 拖入「应用程序」 |
| Windows x64 | `WorkBuddy-Switch2api_<版本>_x64-setup.exe` | 运行安装程序并按提示完成安装 |
| Linux x64 | `WorkBuddy-Switch2api_<版本>_amd64.deb` / `WorkBuddy-Switch2api_<版本>_amd64.AppImage` | Debian/Ubuntu 安装 `.deb`；其他发行版可给 AppImage 添加执行权限后直接运行 |

macOS 首次启动若提示无法验证开发者，先在 Finder 中按住 Control 点击应用并选择「打开」，或前往「系统设置 → 隐私与安全性」选择「仍要打开」。仅当安装包来自上述官方 Releases、且系统仍提示「已损坏」时，再执行：

```bash
xattr -rd com.apple.quarantine "/Applications/WorkBuddy-Switch2api.app"
```

应用能启动但切换账号时提示无权限，请参阅下方 [macOS 权限说明](#macos-权限说明)。

## 功能

| 模块 | 说明 |
| --- | --- |
| **彗星喵与桌面宠物** | 五栏导航、摸摸、喂食、陪玩、睡眠同步、衣橱与成长，自然动作和减少动态效果可配置 |
| **Agent 提醒与用量** | 读取 WorkBuddy 国内/国际版、CodeBuddy CLI/IDE 本机日志，提供任务事件提醒与主窗、桌宠共用的 Token 明细 |
| **无限 Token** | 独立免费模型渠道、分类、测试与客户端导入；与彗星喵共用 Star 验证，实际额度按服务方规则执行，见 [使用说明](docs/free-tokens.md) |
| 账号管理 | OAuth 扫码登录、从本机导入、手动添加 token、删除账号 |
| **账号分组** | 给账号标注「桌面端 / 反代API / 未分组」，账号卡片直接显示标签；反代页按分组挑选出站账号 |
| 账号切换 | 备份认证文件 → 关闭 WorkBuddy → 写入目标账号 → 重启，切换过程实时进度反馈 |
| **国内版 / 国际版** | 账号按客户端档位分开管理。国内版 = `WorkBuddy` + `workbuddy-desktop.info` + `www.codebuddy.cn`；国际版 = `WorkBuddyAI` + `workbuddy-desktop-ai.info` + `www.workbuddy.ai`。扫码登录、从本机导入、切换、Token 刷新、积分查询和签到都按档位走对应域名与进程；账号页用「国内版 / 国际版」标签页分开显示。国际版签到路径依据 [WorkBuddy-Daily 社区实现](https://github.com/L0NE-6/WorkBuddy-Daily/blob/main/workbuddy_intl_daily.py)，不是官方接口文档，尚未在生产端验证；只有状态接口确认活动开放且今日未领时才提交。会话共享 / 复制按档位作用于各自的 `workbuddy.db`；成长中心（派猫猫）仍暂不支持 |
| **API 反代** | 内置 OpenAI 兼容网关：账号池轮转与失败冷却、按分组挑号、流式与非流式、`/v1/chat/completions`、`/v1/models`、`/healthz`、`/usage-stats`。**国内版与国际版各占一个独立入口**，同时开着互不影响 |
| **反代取模型 ID** | 反代页有「获取模型ID」按钮：一键拉出可用模型列表并弹窗展示，逐个或整体复制 —— 不用再查文档猜客户端里 `model` 填什么。目录探测走 `/v3/config`（主）+ 企业端点（兜底）两路并发，结果与 `/v1/models`、版本校验放行**同一口径**；`/v1/models` 另透出上游真实下发的上下文 / 输出上限与能力标记 |
| **反代分版本** | 国内版和国际版是两套上游、**模型列表不一样**，反代侧按版本分流：账号拆成「反代API · 国内版 / 国际版」两组；请求按 `model` 自动挑对应版本的账号（不再让国际版专属模型落到国内版）。两个入口**各列本版模型**（不混两档），`owned_by` 标出 `workbuddy-cn` / `workbuddy-intl` |
| **额外放行模型** | 上游给的模型列表**是不完整的**：有的模型实测能调通、却根本不在列表里（例如国际版的 `deepseek-v4.1-flash`）。每个入口都能填「额外放行模型」，填进去的会进 `/v1/models`、也跳过版本校验，不再被误判成「属于另一版」 |
| **客户端模型别名** | Cursor / Claude Code 等客户端写死 `model` 名字？每个入口可配 `客户端名字=上游真实ID`（逗号分隔）。请求先改名再放行，别名也列进 `/v1/models`（带 `alias_of`），不用改客户端配置 |
| **反代出站适配** | 发往上游前自动处理两件会被上游拦下的事：① 摘掉 system prompt 里 Claude-Code 式的环境注入块（长会话必踩）；② 国际版要求首条消息必须是 `system`，客户端没带就补一条。任一改动生效时，响应头会带 `x-wb-switch-degraded` |
| **反代用量统计** | 经过反代的每一次请求都记录请求数、输入/输出 Token 与 credit，按账号、按模型汇总，并可查看最近请求明细 |
| **模型用量保护** | 可按国内版 / 国际版、账号和精确模型 ID 配置滚动 Token 预算。达到提醒阈值时提示检查并维护项目日志和交接文档，达到暂停阈值后停止该账号对应模型的新请求。进度明确标为本机反代估算，不冒充官方额度；当前进程中已绑定的会话不会自动迁到其他账号，避免把同一段会话交给多个账号继续 |
| 会话复制 / 共享 | **两个档位都支持**。复制：把勾选的会话以新 id 复制给目标账号（jsonl 正文 + 工具输出目录 / 产物索引 / 历史任务 / 文件改动历史 + `workbuddy.db` 索引 + edge-sync 注册）；共享：把 `user_id` 置空，任何账号登录都能看到同一份，不产生副本 |
| **跨机器迁移** | 把选中的项目会话 + 全部配置（技能 / MCP 连接器 / 记忆 / 定时任务 / 自定义模型）打成一个 zip，在另一台机器上**增量合并**进来。导入前先给差异预览（几个新会话、本地缺多少附件、配置会新增什么），可逐项勾选。目标已有的数据默认不动、导入前自动备份、附件按 SHA256 去重、账号凭证默认不带。**仅桌面端**（webui 没有系统文件对话框，选不了包的位置） |
| **缓存迁移** | WorkBuddy 把运行数据全放在家目录（国内版 `~/.workbuddy`、国际版 `~/.workbuddy-ai`），实测能到 20+ GB 且全压在系统盘。这一页把数据搬到别的盘、原路径改建 **NTFS 目录联接**，客户端零感知、不用改任何配置：robocopy 整份复制 → 逐项核对文件数与字节数 → 改名留底 → `mklink /J`。任一步失败自动回滚。清理备份是**整份移入回收站**（可还原，清空回收站后空间才真正释放）。**勾选的目录才迁，没勾的完全不碰**；默认位置可统一，也能逐目录单独换盘（国内外分放不同盘）。**仅 Windows 桌面端** |
| **更新防护** | Windows 支持自动识别和手动添加安装目录，可同时保护两个版本，或只关闭国内版、国际版中一方的启动静默更新。 |
| 自动签到 | 默认开启；启动时立即检查，运行期间每 30 分钟自动补签；一键全部签到；30 天签到日志 |
| Token 保活 | 惰性刷新（操作前不足阈值刷新）+ 每日保活（默认每天无条件刷新一次，阈值 >0 时仅刷新剩余不足该天数的账号），避免 refresh token 过期 |
| 积分到期查询 | 自动查询每个账号的 WorkBuddy 积分资源、剩余量和到期时间；7 天内到期高亮并按到期优先排序 |
| 积分统计 | 汇总 WorkBuddy 官方请求用量，展示每日趋势、模型分布、账号消耗和请求明细；官方数据不可用时明确回退到本地余额快照观察 |
| Token 统计 | 分别查看 WorkBuddy（国内版）、WorkBuddyAI（国际版）、CodeBuddy CLI 与 CodeBuddy IDE 的 Token 总览，四个来源独立统计不混算；输入、输出、缓存读写按 K/M/B 展示，趋势图同时呈现每日 Token 构成与调用次数，并提供构成占比、热力图、项目/模型 Top 10 和会话排行 |
| CodeBuddy CLI | 与 WorkBuddy 复用同一账号库，但默认账号独立；macOS/Linux 通过 `apiKeyHelper`，Windows 通过 `settings.json.env.CODEBUDDY_AUTH_TOKEN` 设置后续会话使用的账号；任何平台都不会修改正在运行的当前会话 |
| CodeBuddy CN IDE | 复用同一账号库，向 `CodeBuddy CN` 桌面客户端注入 Safe Storage 凭证（`state.vscdb` / `planning-genie.new.accessTokencn`）并重启 IDE；与 CodeBuddy CLI、国际版 CodeBuddy 无关 |
| 自动轮换 | 后台定时把 CodeBuddy CLI 的后续启动账号设为积分最紧迫（最早到期）的账号；当前会话保持原账号，重新加载会话或重启 CLI 后使用新的账号 |
| 应用内更新 | 发布产物带 Tauri updater 签名与清单（`latest.json`），装过一次之后可以在应用内直接升级；启动时也会检查 Releases 并提示新版本 |
| 权限检测 | macOS 授权引导（App 管理 / 完全磁盘访问拖拽授权 + 自动检测） |

## 架构

下面四张图说明这东西是怎么搭起来的。**图为交互版** —— 可切浅色 / 深色、缩放、按关系追踪、搜索节点、导出 SVG / PNG；源文件在 [`docs/diagrams/`](./docs/diagrams/)（每张图一份 `.html` 成品 + 一份 `.json` 规格），克隆仓库后本地打开 `.html` 即可。下面嵌的是等价的静态快照。

| 图 | 覆盖内容 |
| --- | --- |
| 整体架构 | 客户端、本地反代、账号池与两版上游的关系，以及「界面 → 命令层 → 认证文件 → 客户端」这条管理路径 |
| 反代请求生命周期 | 一次 `/v1/chat/completions` 从进来、挑号、出站适配到流式回传的全过程 |
| 账号切换流程 | 备份认证 → 关客户端 → 写认证 → 重启，含 macOS 授权失败那条异常路径 |
| 家目录缓存迁移 | 从「普通目录」走到「已是联接」的状态迁移，含失败回滚与增量重拷 |

### 整体架构

一个进程，一份账号库。反代和账号管理跑在**同一个进程**里，共用同一套刷新逻辑 —— 不存在两个进程各自刷新同一个 refresh token 的冲突。

![Switch 整体架构：兼容客户端 → 本地反代 → 账号池 → 国内版 / 国际版上游；界面 → 命令层 → 认证与配置 → 桌面客户端](docs/images/diagrams/architecture-overview.png)

- 外部客户端只认一个本地地址（国内版 `7863` / 国际版 `7864`），选版本、挑号、冷却全在进程内完成，客户端不用改配置
- 界面只下发命令；真正写认证文件、重启客户端的是命令层
- 两个版本**各有一份**认证文件，切换与查询都按档位取

### 反代请求生命周期

![反代请求生命周期：挑版本与挑号 → 出站适配 → SSE 流式透传 → 落用量](docs/images/diagrams/proxy-request.png)

出站前会做两件事，都是被上游逼出来的：摘掉 system prompt 里 Claude-Code 式的环境注入块；国际版首条不是 `system` 就补一条（否则整条请求被 400 打回）。失败的号进冷却，120 秒后自动回池。

### 账号切换流程

![账号切换流程：备份认证文件 → 关闭客户端 → 写入目标账号 → 重启；含共享 / 复制会话与 macOS 授权异常分支](docs/images/diagrams/account-switch.png)

### 家目录缓存迁移

![家目录缓存迁移：普通目录 → 复制 → 校验 → 留底 → 已是联接，失败回滚，源被写入时增量重拷最多三轮](docs/images/diagrams/cache-move.png)

> 顺带一提：界面在 IPC 层做了一层读缓存 —— 60 秒内直接命中，5 分钟内先给缓存让页面立刻渲染、再后台刷新，所以**切回看过的页面是秒开的**；点「刷新」始终绕过缓存直连后端。

## 使用

1. **添加账号**：账号页 →「扫码登录」（OAuth device flow）或「从本机导入」「手动添加」。
   账号页顶部有 **国内版 / 国际版** 标签，扫码与导入都作用在当前标签对应的版本上
2. **切换账号**：账号卡片 →「切换」，默认开启「共享全部会话」（把会话归属清空，切回来还能接着聊）。新版客户端的「分组」是按账号隔离的独立表，所以切换时会把分组归属一并跟到目标账号，避免切号后分组整体消失；同时补齐工作目录的显示名。也可勾选把指定会话复制给目标账号。国内版与国际版各自作用于自己的会话库
3. **自动签到**：账号页可直接开关；设置页可调整保活参数、立即签到并查看日志
4. **查看积分到期**：账号页会自动查询各账号积分资源；点击「刷新积分」可手动更新，临近到期的资源会高亮，并把快过期账号按最近到期时间排序，最前面的标记为「建议优先使用」
5. **查看积分统计**：侧栏进入「积分统计」，查看总览、近 30 天趋势、模型分类、账号消耗与请求明细；筛选账号或时间范围不会重复请求官方接口，点击「刷新统计」才会重新采集
6. **查看 Token 统计**：侧栏进入「Token 统计」，选择 WorkBuddy、CodeBuddy CLI 或 CodeBuddy IDE，查看输入、输出、缓存读写和调用次数。图表使用 K/M/B 单位，趋势图将每日 Token 总量与构成、调用次数合并展示；项目、模型和会话排行默认显示 Top 10，不足 10 项时按实际数量展示。
7. **CodeBuddy CN IDE**：账号卡片可一键切换国内版桌面客户端（www.codebuddy.cn）。切换会关闭并重启 CodeBuddy CN，把所选账号写入本机 `~/Library/Application Support/CodeBuddy CN` 的登录态；首次使用前请先手动打开并登录一次以生成 Keychain Safe Storage。与下方 CLI 切换相互独立。
8. **CodeBuddy CLI**：账号页可一键接入/更新认证。macOS/Linux 使用 `apiKeyHelper`，Windows 使用 `~/.codebuddy/settings.json` 的 `env.CODEBUDDY_AUTH_TOKEN`（保留其他配置，不依赖 `.cmd` 跳板）。「切换 CodeBuddy」只更新后续加载会话使用的默认账号，当前运行会话不会切换；请由 ACP 重新加载会话，或重启 CodeBuddy CLI 后生效。普通 CLI 在同一进程中执行 `/resume` 不保证重新读取认证配置。
9. **自动轮换**：设置 → CodeBuddy CLI 自动轮换，开启后后台按间隔检查，并把积分最紧迫的账号设为后续会话的默认账号（策略见下）；正在运行的当前会话不会被自动切换。Windows 会同步最新 Token 到 settings，但仍需重新加载会话或重启 CLI。
10. **API 反代**：侧栏进入「API 反代」或「国际版 API 反代」，开启并保存后即可把 `http://127.0.0.1:7863/v1`（国内版）/ `http://127.0.0.1:7864/v1`（国际版）当作 OpenAI 基址使用；同页可按分组挑选参与轮转的账号、填写「额外放行模型」，并查看请求用量；不知道 `model` 该填什么时点旁边的「获取模型ID」。详见 [API 反代](#api-反代)。
11. **更新**：发布包带签名更新清单，装过一次后可以在应用内一键升级；启动时也会检查 Releases 并在左下角提示新版本。签名密钥的维护须知见 [应用内自动更新](#应用内自动更新windows--macos--linux)。

### 切换后出现 401 或需要重新授权

先在官方客户端核对登录状态。macOS 上请同时确认使用的是 WorkBuddy 还是 WorkBuddy Code CN。工具支持查找新旧名称的应用，但找到应用不代表登录仍然有效。

| 看到的状态 | 处理方式 |
| --- | --- |
| 客户端密文 · 仅可切换 | 工具保留桌面快照，不解密客户端凭据。升级不会恢复旧版本已覆盖的 API 授权。如需查询积分、签到或刷新，请在工具中重新扫码。 |
| API 需重新授权 | 上游已拒绝 API 刷新。工具停止用该凭据重试，保留已有桌面快照。需要恢复 API 刷新时请重新扫码。 |
| 会话已被上游吊销 | 已收到明确的吊销信息。请停止自动任务，在官方客户端检查登录，再按需重新授权。旧凭据无法通过反复刷新恢复。 |
| 网关 HTTP 401 或只有 12153 | 单凭该状态无法确认吊销。若反复发生，暂停自动签到、旅行和 CLI 轮换，检查官方客户端能否正常使用。 |
| 渠道拒绝 11128 | 当前请求未通过上游渠道校验。工具不会为此换号重发，请使用获批准的客户端或向服务方确认权限。 |

反馈时请提供操作系统和架构、工具版本、官方客户端名称和版本、出错步骤、时间与错误码。请勿上传账号库、认证文件、授权头、完整请求体或含个人信息的日志。

## API 反代

侧边栏的 **「API 反代」** 页把当前账号库包装成 OpenAI 兼容接口，任何支持 OpenAI SDK 的客户端都能直接用。**国内版与国际版是两个独立入口**，各有自己的开关、监听地址、API Key 与账号名单 —— 可以只开一个，也可以同时开：

```
国内版  base_url = http://127.0.0.1:7863/v1     # 走 www.codebuddy.cn
国际版  base_url = http://127.0.0.1:7864/v1     # 走 www.workbuddy.ai
api_key = 随便填（未设置鉴权时）
```

1. 打开 Switch →「API 反代」/「国际版 API 反代」→ 打开「启用接口」→ **保存**（保存即生效，无需重启）
2. 之后每次启动 Switch 都会自动拉起（配置存在 `~/.wb-switch/proxy.json`）

Linux 和 Docker 的国内版请求从 v1.9.5 起使用按 Linux 平台区分的客户端参数、gzip 对话请求体及刷新地址。当前适配依据 WorkBuddy Linux 5.11.8 / CLI 2.176.0，后续客户端升级时可能需要更新参数。当前补丁已通过本机模拟接口和 Linux 容器回归，真实账号的登录、刷新及长时间运行仍待复测。上游明确拒绝调用或吊销授权时，应用会保留对应错误提示。

### 模型中心

国内版和国际版分别保存路由设置，默认使用「仅云端」。在对应的「API 反代 → 配置 → 模型中心」里选择模式并保存，再点「浏览模型」。可以按名称、ID、来源或能力筛选，复制结果到客户端的 `model` 字段。

**只用本机模型**

1. 在运行反代的机器上启动 Ollama（`127.0.0.1:11434`）或 LM Studio 的本地服务器（`127.0.0.1:1234`），准备好聊天模型。使用容器时，回环地址指向容器自身。
2. 选择「纯本地」，打开对应服务，启用接口并保存。空账号库也能启动。需要离线运行时，请在推理服务中选用已下载的离线模型。
3. 在客户端填写目录里的完整 ID（含 `ollama/` 或 `lmstudio/` 前缀），或使用 `workbuddy-local` 自动选择本机模型。可以在模型中心设置首选本地模型。纯本地模式会拒绝云端模型请求。

**智能路由与云端价格**

- 在「智能路由」下，`workbuddy-auto` 优先选用可匹配的本机模型，`workbuddy-coder` 还会参考模型名中的编程标记。没有匹配的本机模型时，对话可能发往云端。直接指定云端模型 ID 也会走云端。
- 使用 `workbuddy-free`，或开启「云端仅用零价模型」后，代理会在每次向云端发送对话前核对当前账号的模型基础倍率。价格缺失、查价失败或倍率大于零时会停止发送。最终计费以上游为准。
- 受限 API Key 需要同时允许所用的虚拟入口及最终选中的模型。可用 ID 以该 Key 请求 `GET /v1/models` 的结果为准。

### 桌面版一键导入客户端

在对应版本的「API 反代 → 客户端连接」里选择 Agent、模型和 Key，点击「一键导入」。也可以从「获取模型ID」列表点击模型旁的「导入到 Agent」，再确认选择。请使用已启动的本机回环或通配监听地址。通配地址会自动转换为回环地址。

- **OpenCode** 会把所选模型加入用户配置目录的 `opencode.json`，保留当前默认模型。重启 OpenCode，输入 `/models`，在 WorkBuddy 下选择模型。默认路径为 `~/.config/opencode/opencode.json`，也支持 `XDG_CONFIG_HOME`。
- **Claude Code** 会在 `~/.wb-switch/agents/` 下为国内版和国际版各保存一份独立配置。每份配置使用一个模型。导入后复制页面显示的启动命令，在 PowerShell 或终端运行。
- **CodeBuddy IDE / CLI** 默认共用 `~/.codebuddy/models.json`。导入时分别选择 IDE 或 CLI，CLI 入口会优先使用 `CODEBUDDY_CONFIG_DIR`。导入后在客户端模型列表中选择模型。项目中的 `.codebuddy/models.json` 优先于用户配置，项目白名单也可能影响显示。
- **WorkBuddy** 国内版写入 `~/.workbuddy/models.json`，国际版写入 `~/.workbuddy-ai/models.json`。已设置的客户端配置目录优先。导入后在对应客户端的模型列表中选择模型，列表未更新时重启客户端。

CodeBuddy 和 WorkBuddy 使用 OpenAI Chat Completions 完整接口地址，保留已有模型和设置。非空的用户级 `availableModels` 白名单会加入新模型。已有同 ID 模型的连接、提供商、协议或启用状态不兼容时，页面会先提示冲突，点击「备份并替换同 ID 模型」后才更新。两个入口或不同 Key 使用同一个模型 ID 时也需要确认替换。客户端自定义目录请使用绝对路径，导入成功后显示实际保存位置。

配置格式依据 [CodeBuddy 模型文档](https://www.codebuddy.cn/docs/ide/Features/models)及 [WorkBuddy 模型文档](https://www.workbuddy.ai/docs/workbuddy/From-Beginner-to-Expert-Guide/Function-Description/Model-Configuration)。

所选反代 Key 会以明文写入本机配置。修改已有文件前会在同目录生成备份，导入完成后会显示文件路径。请妥善保管配置和备份。Web 和演示模式可以复制模型 ID。

> **关于封号与使用边界**
>
> - 接口使用当前账号的登录态和额度，实际可用范围取决于上游授权。请只使用获准的客户端和渠道。本项目无法保证会话持续有效或账号不会受限。
> - 如果反复出现 401 或明确的渠道拒绝，请停止自动请求并参阅[登录与授权排查](#切换后出现-401-或需要重新授权)。

| 接口 | 说明 |
| --- | --- |
| `POST /v1/chat/completions` | 对话补全，支持 `stream: true` 流式 |
| `POST /v1/messages` | **Anthropic Messages 兼容**（给 Claude Code 用），支持 `stream: true` 与工具调用 |
| `POST /v1/messages/count_tokens` | token 粗估（Claude Code 会调） |
| `GET /v1/models` | 可用模型列表（上游列表 + 本入口的「额外放行模型」） |
| `GET /healthz` | 健康检查与可用账号数 |
| `GET /usage-stats` | 反代用量统计（JSON） |

**Claude Code / Anthropic 客户端**：同一个端口同时认 Anthropic 协议 —— `POST /v1/messages`，鉴权用 `x-api-key` 或 `Authorization: Bearer` 都行。请求会被翻译成内部的 chat 链路（鉴权 / 模型别名 / 版本防火墙 / 选号 / 积分保护完全一致），响应再翻译回来。模型名用「模型别名」映射成上游真实 ID（如 `claude-sonnet-4-5=deepseek-v4.1-flash`）：

```bash
export ANTHROPIC_BASE_URL=http://127.0.0.1:7863   # 国内版；国际版 7864
export ANTHROPIC_AUTH_TOKEN=<你的 API Key>
```

**账号池**：健康账号轮转使用，失败的号冷却 120 秒后自动回到池子；标记了 `needs_relogin` 的账号不参与。
**按分组挑号**：关掉「使用全部账号」后可按「反代API / 桌面端 / 未分组」分区勾选，或用「只选反代API 分组」一键把标记过的号全部选入。
**额外放行模型**：上游给的模型列表**是不完整的** —— 有模型实测能调通却没列出来（如国际版的 `deepseek-v4.1-flash`）。填进这一栏就会进 `/v1/models`，并跳过版本校验，不再被判成「属于另一版」。

推荐用法：给日常聊天的 1~2 个号标「桌面端」，其余标「反代API」，反代页点「只选反代API 分组」——
这样桌面端和 API 出站互不抢号。

### 出站前会自动处理的两件事

客户端的消息不会原样发给上游，中途会被按需改写 —— 这两条都是实测被拦之后加上的：

1. **摘掉 Claude-Code 式环境注入块** —— system prompt 里 `gitStatus:` / `Current branch:` 那一整段会被上游的渠道校验认成「非官方客户端发来的」。反代从最后一个 `gitStatus:` 起截断。只影响长会话（环境块累积到完整形态时），所以表现为「时好时坏」。
2. **国际版补首条 `system`** —— 国际版上游要求第一条消息必须是 `system`，否则整条请求被 400 打回：`{"code":11128,"msg":"first message is not system prompt"}`。客户端没带时补一条最小的。这条约束**只有国际版有**，国内版不带也照常。

任一改动生效时，响应头会带上 `x-wb-switch-degraded`（值为 `system-env` 或 `leading-system`），方便排查「为什么这轮模型看不到 git 状态」。

> 如果本机开着系统代理（梯子），部分客户端会把 `127.0.0.1` 也送去走代理而连不上，
> 这时设置 `no_proxy=127.0.0.1,localhost`，或用 `curl --noproxy '*'` 验证。

实现细节、源码位置与自行编译步骤见 [`API-PROXY.md`](./API-PROXY.md)。

## 界面预览

> 截图来自 v1.9.0 只读演示版。账号、积分和用量均为示例数据。点击图片可查看大图。

### AI 编程报告

在侧栏打开「编程报告」，选择日期和 Token 数据来源。分享卡片支持横版、竖版和三种配色。默认匿名，也可以在保存 PNG 前添加分享昵称和头像。

![深色模式下的 AI 编程报告，可选择报告周期、来源、卡片方向和配色](docs/images/coding-report-dark.png)

### 隐私模式与环境诊断

共享屏幕时，点侧栏的眼睛图标，或按 `Ctrl/⌘ + Shift + H`。账号和侧栏资料会匿名显示，积分数字默认隐藏，编程报告的预览和导出也会切换为匿名。

遇到问题时，打开「工具 → 环境诊断」，点击「一键诊断」。可以先预览报告，再复制给维护者。GitHub 连通性检查默认关闭，在线演示只展示检查流程。

| 隐私模式下的账号列表 | 环境诊断结果 |
| --- | --- |
| ![匿名账号和当前状态](docs/images/privacy-light.png) | ![环境诊断和预览报告入口](docs/images/diagnostics-light.png) |

### 管理 WorkBuddy 与 CodeBuddy 账号

账号卡片集中展示登录状态、签到状态、积分余额和到期资源，支持切换 WorkBuddy 当前账号，并设置 CodeBuddy CLI 后续会话的默认账号。临期积分会直接标注在对应卡片内，并按紧迫程度优先排列。

<table>
  <thead>
    <tr>
      <th>浅色模式</th>
      <th>深色模式</th>
    </tr>
  </thead>
  <tbody>
    <tr>
      <td><img src="docs/images/accounts-overview-light.png" alt="浅色模式下的账号卡片和积分余额" /></td>
      <td><img src="docs/images/accounts-overview-dark.png" alt="深色模式下的账号卡片和积分余额" /></td>
    </tr>
  </tbody>
</table>

### API 反代

打开开关并**保存**即生效，之后每次启动 Switch 都会自动拉起本地网关。同页可按分组勾选参与轮转的账号，并查看经过反代的请求用量。

<img src="docs/images/api-proxy-light.png" alt="国内版 API 反代的用量、配置和客户端连接选项卡" />

### Token 统计

Token 统计页按来源展示 Token 总览和每日趋势，覆盖 WorkBuddy、CodeBuddy CLI 与 CodeBuddy IDE：输入、输出、缓存读写使用 K/M/B 紧凑单位，趋势图用堆叠柱表示每日 Token 总量与构成，用虚线表示调用次数；同时提供 Token 构成占比、活跃热力图、项目/模型 Top 10 和会话排行，帮助快速定位主要消耗来源。

<img src="docs/images/token-statistics-light.png" alt="Token 统计页面：总览指标、每日 Token 构成与调用次数趋势" />

### 积分统计

积分统计页展示官方请求用量、每日趋势、模型分布、账号消耗和请求明细。数据来源和更新时间会明确显示。

<img src="docs/images/credit-statistics-light.png" alt="积分统计页面：总览、官方积分消耗趋势与按模型分类" />

### 设置

主题、macOS 授权引导、自动签到与保活参数集中在这一页，下方是最近 30 天的签到日志。

<img src="docs/images/settings-light.png" alt="设置页中的外观、语言和彗星猫选项" />

### 自动轮换策略

自动轮换的目标是防止积分过期浪费：后台定时查询所有账号的积分到期情况，把 CodeBuddy CLI 后续会话的默认账号设为「最紧迫」的账号（最早到期且仍有剩余积分）。macOS/Linux 的 `apiKeyHelper` 与 Windows 的 settings env 都不会替换正在运行会话已经持有的 token；轮换结果需在 ACP 重新加载会话或重启 CLI 后生效。为避免默认账号频繁变化，每次检查按以下顺序决策：

1. **有效账号**：查询成功、未过期、有剩余积分的账号才可被选为目标
2. **紧迫度检查**：所有账号到期都还早（最紧迫的剩余超过 `min_urgency_hours`，默认 72 小时）→ 不切
3. **已是目标**：CLI 默认账号就是最紧迫账号 → 不切
4. **冷却期**：切换后 `cooldown_minutes`（默认 120）内不重复切
5. **活跃保护**：最近 `active_guard_minutes`（默认 30）内 CLI 会话有写入（正在对话）→ 不切
6. **价值过滤**：目标账号剩余积分低于 `min_remaining_credits` → 不值得切（默认 0 关闭；每次检查会把各账号剩余积分写入日志，可据此调整）
7. **防抖动**：目标比当前早到期但差异小于 `min_gap_hours`（默认 24）→ 不切

> **生效边界**：自动轮换只更新后续 restore/load 使用的默认账号，不会热切换当前会话。macOS/Linux 下一次 helper 执行会读取最新账号；Windows 会把最新 Token 写入 settings。正在运行的会话继续使用启动或加载时取得的账号；请由 ACP 重新加载会话，或重启 CodeBuddy CLI。普通 CLI 在同一进程内执行 `/resume` 不保证重新读取认证配置。

配置项：`check_interval_minutes`（检查间隔，默认 5）、`cooldown_minutes`、`min_urgency_hours`、`active_guard_minutes`、`min_remaining_credits`、`min_gap_hours`。可在设置页调整，或直接编辑 `~/.wb-switch/auto_rotate_config.json`。

### macOS 权限说明

切换账号需要写入 WorkBuddy 认证文件，macOS 要求授权「App 管理」（或「完全磁盘访问」）：

1. 首次切换报「无权限」时，点「打开系统设置」
2. 优先在 **App 管理** 里打开 WorkBuddy-Switch2api 开关；若没有，则去 **完全磁盘访问** 把 WorkBuddy-Switch2api 拖进带箭头的框
3. 授权后重启本应用生效；设置页「权限检测」可随时验证

> webui 模式：由启动服务的终端进程权限决定；若终端已授权完全磁盘访问则无需额外操作。

### 应用内自动更新（Windows / macOS / Linux）

发布产物带 Tauri updater 签名与清单，装过一次以后可以在应用内直接升级：

- 启动和返回前台时会检查更新，侧栏底部持续显示可用版本或下载状态。「稍后提醒」会延后 24 小时，仍可随时从侧栏或设置打开。
- 更新窗口展示当前版本、目标版本和发布说明。点击「后台下载更新」后，可收起窗口并继续切换账号、查看统计，下载进度会保留。
- 下载完成并通过签名校验后，点击「立即安装」开始升级。请先保存工作，安装可能退出并重启应用。完全退出、重载界面或进入轻量模式后需要重新下载。
- 旧版客户端若一直没有提示，可先从 [最新发布页](https://github.com/cv-superding/WorkBuddy-Switch2api/releases/latest) 下载一次新版安装包完成覆盖升级。

- 每次 tag 发版，CI 会为四个平台产出 `.sig` 签名与 `latest.json` / `latest-<target>-<arch>.json`
- 客户端从我们自己仓库的 Releases 拉清单（`tauri.conf.json` → `plugins.updater.endpoints`）
- Linux 有两种安装形态，各发一份清单：AppImage（`latest-linux-x86_64.json`）与 deb（`latest-linux-deb-x86_64.json`）

维护者须知（换签名密钥时）：

1. 本机生成密钥对：`npx tauri signer generate -w "$HOME/.wb-switch/wb-switch-updater.key" -p <密码>`
2. 公钥写进 `src-tauri/tauri.conf.json` 的 `plugins.updater.pubkey`
3. 私钥与密码分别写进仓库 Actions secrets：`TAURI_SIGNING_PRIVATE_KEY`、`TAURI_SIGNING_PRIVATE_KEY_PASSWORD`
4. **私钥丢了就再也签不出能被老客户端接受的更新**，注意备份

> 签名的私钥只放在本机 `~/.wb-switch/wb-switch-updater.key` 与仓库 secrets 里，不要提交进 git。

### Linux 说明（密钥环）

切换 CodeBuddy CN 账号需要读 Safe Storage 密码，Linux 下走的是系统密钥环
（Secret Service / `org.freedesktop.secrets`，即 gnome-keyring 或 KWallet）：

- 直接按 D-Bus 协议读，**不依赖 `secret-tool`**（它来自 libsecret-tools，Ubuntu / Debian 默认不装）
- 请确认密钥环服务已启动、登录密钥环已解锁，并**先用 CodeBuddy CN 手动登录一次**
- 只读取「已解锁」条目：锁定条目会拉起解锁弹窗并可能长时间阻塞，所以宁可报错也不硬读

### 缓存迁移

家目录数据换盘存放。左边列出每个目录的占用与当前状态（普通目录 / 已是联接）；下面**逐目录勾选这次要迁哪些** —— 只想搬国际版就只勾它，没勾的目录一个字节都不会动。

路径上先给一个**默认位置**，勾中的目录默认都用它；想给它单独换盘的，直接改那一行的路径（留空即沿用默认位置）。国内版 `.workbuddy` 和国际版 `.workbuddy-ai` 可以分开放到不同的盘，也可以都放同一个文件夹。搬到位的目录会在原位置留一个指向新盘的联接。

迁移时**只要求退掉要迁的那些目录对应的那个客户端** —— 只想搬国际版，国内版可以照常开着用。页面上会逐行标出哪个目录正被哪个应用占用，只在「已勾选且被占用」时禁用按钮；把那一行取消勾选也能立刻开迁。空间检查按目标盘各算各的；开始前会列出**本次要迁的目录清单**再确认。复制完用 robocopy **预演**核对一遍（和真正复制同一套判定标准），一个文件都不缺才改名建联接 —— 失败自动回滚，源数据不会被删。复制期间源目录若被写入（客户端中途被打开），会自动增量重拷对齐，最多三轮；仍不收敛才中止，并在日志里点名是哪个进程还开着。目标里若留下源中已不存在的文件（复制期间被应用轮转/删掉的日志、LevelDB 片段），只报告、不影响判定 —— 它们不参与校验，也不会导致迁移失败。

确认客户端一切正常之后，可以把遗留的 `.moved-*` 备份删掉。删除走的是**整份移入回收站**：逐个删文件在这台机器上要 280 ms/个，二十多万个文件要一个半小时，所以整目录一次交给系统处理，顺带保留了「删错了还能还原」的退路 —— 空间在清空回收站之后才真正释放。

**迁移完成后，应用自己的「设置 → 系统缓存目录」仍会显示原来的家目录路径**，用资源管理器打开也是那个路径 —— 这是正常的，目录联接对程序完全透明，应用压根不知道数据换盘了。判断有没有真的搬走看两处：本页的状态变成「已是联接」并指向目标盘；应用设置页里那条「磁盘」容量变成目标盘的容量。每行右侧的「打开」按钮可以直接跳到数据真正所在的位置。

<img src="docs/images/cache-move-status.png" alt="缓存迁移页：当前占用、每个目录的联接状态、要迁的目录与目标位置、被占用提示" />

### 更新防护

Windows 桌面端打开 **更新防护 → 添加安装目录**，选择 WorkBuddy 安装根目录或 `versions\5.13.2` 这样的版本子目录。Switch 会保存安装根目录，按 `cli/product.json` 识别国内版和国际版。升级或移动安装后点击 **刷新**，核对路径和版本号。移除目录只会取消手动登记。

| 选择 | 生效范围 |
| --- | --- |
| **双版更新防护** | 关闭已识别安装的启动静默更新，拦截两版共用的更新源，隔离已下载的安装包并冻结暂存目录。 |
| **仅国内版** 或 **仅国际版** | 只关闭所选版本的启动静默更新。两版共用下载目录，另一版仍可下载更新包。从双版切换时，Switch 会解除共享拦截、解冻暂存目录，并恢复另一版的启动更新。 |
| **恢复自动更新** | 恢复受控版本的启动更新。已隔离的包保留在原目录，文件名带有 `.disabled-` 后缀。 |

设置后请完全退出受影响的 WorkBuddy 客户端，再重新启动。若页面显示 **部分防护**，请检查已登记目录、暂存目录权限和安装包占用情况。补齐安装目录或解除占用后重试。

### 跨机器迁移

选好要带的项目、勾上包内容（配置 / 插件缓存 / 文件改动历史 / 工作区快照 / 账号凭证），打包成 zip；
到另一台机器上选这个包，**先看差异预览**再决定导入哪些 —— 界面会告诉你哪些会话是新的、本地缺多少附件、配置会新增什么。

在两台机器上分别打开桌面版「工具 → 迁移」，用系统文件对话框选择导出或导入位置。

## 致谢

本项目基于以下开源工作（完整的第三方声明见 [THIRD-PARTY-NOTICES.md](./THIRD-PARTY-NOTICES.md)）：

- **[changexbc/workbuddy-switch](https://github.com/changexbc/workbuddy-switch)** —— 账号切换、积分与 Token 统计、
  自动签到、自动轮换等绝大部分功能的作者。本仓库在此之上做了改造与扩展（API 反代、账号分组、反代用量统计、
  国内版 / 国际版双档位），在此致谢。
- **[Harvey-Will/workbuddy-tools](https://github.com/Harvey-Will/workbuddy-tools)**（MIT）—— 国际版（WorkBuddy AI）
  的数据目录划分与客户端 `account-snapshot.json` 切换机制参考了该项目的 `core/editions.py` 与 `core/accounts.py`。
  相关代码为独立重写，特此声明来源，遵循 MIT 许可。
- **[Linux.do](https://linux.do)** 社区 —— 提供交流与反馈。
- 以及 [Tauri](https://tauri.app)、[React](https://react.dev)、[axum](https://github.com/tokio-rs/axum)、
  [reqwest](https://github.com/seanmonstar/reqwest) 等开源项目。

## 交流与反馈

有问题、想反馈 bug，或者想聊聊用法，欢迎扫码进群。

<p align="center">
  <img src="docs/images/qq-group.png" alt="QQ 群 1124773537（dsh-ds-web-login）" width="380" />
</p>

<p align="center">
  QQ 群：<strong>1124773537</strong>
</p>

## 许可

[MIT](./LICENSE) © 2026 wb-switch / cv-superding

第三方声明（上游与参考项目的版权归属）见 [THIRD-PARTY-NOTICES.md](./THIRD-PARTY-NOTICES.md)。

本仓库与腾讯（WorkBuddy / CodeBuddy）官方无关，仅为本地账号管理与自用网关工具。

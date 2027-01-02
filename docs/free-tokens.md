# 无限 Token

桌面侧边栏的 **API 服务 → 无限 Token** 提供独立的云端模型聚合入口。

- **Kilo**：默认启用。动态读取官方公开免费池，只收录标注 isFree 且所有价格字段为零的模型。
- **OpenRouter**：填写 API Key 后启用，只收录所有价格字段为零的模型。
- **Groq / Cerebras**：填写免费套餐的 API Key。额度和速率以账号套餐为准。
- **NVIDIA NIM**：填写 NVIDIA API Key，使用账号可用的试用额度与模型权限。
- **Mistral**：填写 Experiment 免费套餐的 API Key。额度和速率以账号套餐为准。

模型目录会展示 Kilo、OpenRouter、NVIDIA NIM 的公开聊天模型目录，即使对应渠道尚未启用。需要账号凭据才能读取目录的渠道会显示配置入口。“目录”是发现的模型总数；“已就绪”是已启用并具备所需密钥的模型数。未配置的模型不能测试、勾选导入，也不会出现在本机 `/v1/models` 接口中。Kilo、OpenRouter 仍排除存在非零计价项或价格未知的模型；NVIDIA、Mistral、Groq、Cerebras 按账号套餐执行。

保存渠道后点击“保存并启动”。默认 Base URL 为 http://127.0.0.1:7898/v1。客户端还需填写页面中的本机访问密钥，以及从列表复制的完整模型 ID，例如 kilo/kilo-auto/free。渠道前缀区分同名模型，服务不会自动改走其他渠道。

提供 GET /v1/models 和 POST /v1/chat/completions，支持普通 JSON 和 SSE 流式响应。Kilo 与 OpenRouter 每次发送前核对零价目录。Groq、Cerebras 按连接账号的套餐执行，仍受服务方的免费额度及速率限制。

渠道配置保存在当前用户的 .wb-switch/free-tokens.json。回读页面时只返回是否保存过上游 API Key。本机接口只监听回环地址，并要求独立的本机访问密钥。

“测试”发送一条简短测试消息。接口测试必须先在桌面端完成 Star 验证并启动服务，再使用页面给出的本机访问密钥调用。独立核心库未安装桌面权限检查器时会拒绝启动。

## API 接入与导入 Agent

搜索栏下方提供模型分类，按 DeepSeek、Qwen、Llama、NVIDIA 等模型系列分组，并显示匹配数量。分类可与搜索、渠道筛选叠加使用；切换分类保留已选模型，“选择当前可用模型”只操作当前分类及筛选条件内已就绪的模型。

页面顶部提供紧凑的 API 接入栏，可复制 Base URL、本机访问密钥，以及启动或停止服务。点击连接设置按钮可展开监听地址和密钥；修改监听地址前先停止服务。

在目录中勾选一个或多个已就绪模型，或选择当前筛选结果中的全部可用模型，再点击“导入到 Agent”。支持 OpenCode、CodeBuddy、CodeBuddy CLI 和 WorkBuddy 国内版。导入时按需保存并启动本机服务，并写入所选模型、真实的本机地址和本机访问密钥。其他模型与默认模型设置保留。

导入复用已有的客户端配置路径规则，优先遵守客户端的配置目录环境变量。更新已有文件前自动备份；一批模型在同一个文件中合并提交，任意模型冲突时整批不写入。确认替换已有连接后才能重试覆盖同 ID 模型。弹窗显示目标文件和备份路径。

当前入口提供 OpenAI Chat Completions 协议，因此本页不为需要 Responses 或 Anthropic Messages 的客户端生成不可用配置。Claude Code 的独立导入能力仍位于国内版 / 国际版 API 反代页面。

## GitHub 浏览器登录

在解锁页点击“授权 GitHub”。程序通过已安装的 GitHub CLI 发起官方设备授权，并用系统默认浏览器打开 GitHub。设备码显示在应用中；授权完成后自动重新验证 Star。离开解锁页会取消等待中的登录任务。凭据由 GitHub CLI 管理，不回传给界面。

Windows 下会读取已启用的系统代理供 GitHub CLI 使用。网络可以直连时无需代理；下载镜像不能代替 GitHub 授权、Star 验证或模型上游连接。支持范围与后续接入方案见 [GitHub 连接与无代理用户接入](github-connectivity.md)。

## 渠道资料

- Kilo：https://kilo.ai/docs/gateway
- OpenRouter：https://openrouter.ai/docs/guides/routing/routers/free-models-router
- Groq：https://console.groq.com/docs/rate-limits
- Cerebras：https://inference-docs.cerebras.ai/support/rate-limits
- Our Free Model：https://github.com/Ebony-Vinyl/dsh-our-free-model

## Star 解锁

首次使用需通过 GitHub CLI 登录或浏览器设备授权，并为本项目保留 Star。页面启动、窗口重新获得焦点及每 60 秒会调用桌面后端校验。彗星喵与无限 Token 共用成功验证记录，有效期为 15 天，到期后重新查询 GitHub；前端不持久化解锁标记。

启动、保存渠道、读取模型、模型测试及本机 API 均由后端校验。服务在后台或托盘运行时仍每 60 秒复查；入口结果在内存中复用至多 60 秒，底层成功验证记录在有效期内复用。手动“重新验证”会强制查询，不等待 15 天到期。重新查询发现取消 Star、退出 GitHub 登录或网络验证失败时，拒绝新请求并停止服务；已开始的请求可正常结束。恢复 Star 和网络后，在页面重新验证并手动启动服务。

此功能名称为“无限 Token”，各平台实际免费额度、速率及模型可用性仍按平台规则执行。

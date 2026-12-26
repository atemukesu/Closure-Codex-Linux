# 可露希尔的 Codex

可露希尔是一个桌宠。此分支使用 Tauri 3 预发布版和 CEF，Linux 端支持 Codex（ChatGPT）桌面版和 OpenCode。你可以拖动她、点击互动，也可以让她跟随 Codex、OpenCode、WorkBuddy、DeepSeek Harness（DSH）和 Antigravity 的任务。右键菜单可启动客户端和加载深色主题，按下鼠标滚轮可查看已连接的官方账户额度及当前对话的 Token 用量。

[Linux 快速上手](#linux-快速上手) · [Codex 进度气泡](#codex-进度气泡) · [Windows 快速上手](#快速上手) · [连接你的工具](#连接你的工具) · [深色主题](#深色主题) · [排查启动问题](#排查启动问题) · [开发指南](#开发指南) · [更新日志](CHANGELOG.md)

## Linux 快速上手

从 [GitHub Releases](https://github.com/atemukesu/Closure-Codex-Linux/releases) 下载 Debian 系的 `.deb`、Fedora 系的 `.rpm` 或 Arch 系的 `.pkg.tar.zst`（均为 x86_64）。安装后可从应用菜单或通过 `closure-companion` 启动。

向 `linux-support` 分支推送时，只有最新提交的消息包含 `[please ci-release]` 才会执行 [Linux 打包工作流](.github/workflows/linux-release.yml)。三种安装包构建成功后，工作流会保留 Actions 构件并发布 GitHub Release。标签为 `linux-v<版本号>-<提交哈希前 12 位>`。更新内容包含当前分支历史中上一次已发布 Release 之后的所有提交，首次发布列出全部提交。

### 从源码构建

需要 X11 或 XWayland、Rust、CMake、C++ 编译器、pkg-config、GTK 4、SQLite 3、ALSA 和 X11 开发库。首次构建会下载匹配的 CEF 156。请保留生成目录中的 `libcef.so`、`locales/` 和配套资源。

```sh
cd tauri
cargo build --locked
./target/debug/closure-companion-tauri
```

Linux 版在系统托盘提供显示和退出菜单，并请求窗口管理器隐藏任务栏图标。桌宠平时和拖动时都在同一个透明窗口中播放动画。推荐启用桌面合成，未启用时会按每帧的轮廓裁剪。

Linux 版右键菜单的「联动」使用三段 Switch，可选择「不启用 / OpenCode / Codex」。新配置默认选择 Codex，已有配置保留原开关。选择 Codex 后正常启动 ChatGPT 和桌宠即可，顺序不限；点击对应客户端旁的「启动」也会将 Switch 切换到该客户端。点击 OpenCode 旁的「启动」会启动 `/usr/bin/opencode-desktop`（其他位置可将 `CLOSURE_OPENCODE_EXE` 设为绝对路径），OpenCode 沿用自身外观，不加载主题，也不读取官方账户额度或登录凭据。

### Codex 进度气泡

在右键菜单将「联动」选为 Codex 并开启气泡。蓝色气泡只显示 Codex 最新一条公开进度说明的节选。例如

> 我正在检查拖动时的重影，接下来会跑回归测试。

Codex 进度和角色台词使用独立气泡，同时显示时台词在下方。一个气泡收起时，另一个会平滑移到新位置。连续 5 秒没有新消息时，进度气泡自动隐藏。耗时、任务状态和工具调用只更新角色下方的状态栏，不会让旧消息重新弹出。关闭气泡也会隐藏状态框。

像素小机器人和状态框在角色脚下整体居中。小机器人位于左侧，工作时光标闪烁，等你回复或任务结束时消失。右侧的状态框沿用对话气泡的像素边框和阴影，去掉了气泡尾巴。第一行显示耗时和状态，例如「1:23 思考中」。有操作时，第二行显示「修改了 bubble.js」或「查看了 main.js」等说明。长文件名或命令超出可用宽度时用省略号截断。

右键菜单的「状态栏字号」（12–24 px，默认 14 px）和「状态栏透明度」（0% 隐藏，默认 100% 不透明）独立于人物和气泡。修改后立即生效并自动保存。半透明效果需要桌面合成。

状态栏显示命令名和首个可展示的参数。例如，`cargo test codex` 执行时显示「正在执行命令 cargo test」，完成后显示「执行了命令 cargo test」。没有详情时显示「执行了命令 #3」「整理了上下文 #5」等提示，编号是本轮累计操作次数。操作次数不代表计划总步数。

联动启动并收到提问事件时，状态栏会用黄色提示「等你回复」。完成时播放庆祝动画并显示绿色提示，中断或出错时显示红色提示。结束提示保留约 8 秒。

**桌面可见内容**包括进度说明节选、文件名、命令名和首个参数、搜索词和工具名，可能包含项目细节。共享屏幕前可关闭气泡。桌宠在本机解析命令提取标签，不把原始命令、补丁或命令输出交给气泡。进度说明只选取当前轮次的 `commentary` 消息，跳过用户消息、推理记录和最终答复。将「联动」切换为「不启用」可停止读取。OpenCode 使用相同的进度气泡和状态栏，只显示清理后的公开文本节选、工具类型和安全标签，不展示原始命令、补丁、工具输出或推理内容。

### Linux 联动与兼容性

桌宠核对 Codex 或 ChatGPT 配置目录的进程锁和程序路径，以只读方式查询 `CODEX_HOME` 中编号最新的 `state_*.sqlite` 和 `thread_history_*.sqlite`，获取任务状态、进度和 Token 用量。数据库编号升级后会自动识别。若缺少可选表，部分详情可能不可用。若核心任务表无法读取，右键菜单会显示「已检测到，无法读取任务状态」，此时可能需要适配新版客户端。

普通实例没有调试端口，无法直接加载主题。如需主题，请在 ChatGPT 未运行时从桌宠菜单启动。默认程序为 `/usr/lib/chatgpt/ChatGPT`，其他安装位置可将 `CLOSURE_CODEX_EXE` 设为实际可执行文件的绝对路径。主题助手优先使用 ChatGPT 自带的 Node，缺失时使用 PATH 中的 Node.js 22 或更新版本。

桌宠在 `$XDG_DATA_HOME`（默认 `~/.local/share`）下分别使用 `ClosureCompanionTauri` 和 `ClosureCodexTheme` 保存桌宠设置及联动状态。联动启动使用独立的 Electron 配置目录，沿用 `CODEX_HOME`（默认 `~/.codex`），可能需要重新登录。该实例会在本机回环地址开放随机调试端口，其他本地进程也可能访问该端口。退出联动启动的 ChatGPT 可关闭端口。开机自启使用 XDG autostart。

OpenCode 联动以只读方式查询 `$XDG_DATA_HOME/opencode`（默认 `~/.local/share/opencode`）下的 `opencode.db`，或同目录的 `opencode-<channel>.db`；也可用 `OPENCODE_DB` 指定数据库路径。桌宠只读取顶层未归档会话的任务状态、清理后的进度标签和 Token 用量，不读取服务密码、账号凭据、原始命令、补丁、工具输出或推理内容。若数据库结构无法读取，右键菜单会显示「已检测到，无法读取任务状态」。OpenCode 前台窗口通过 `/proc/<pid>/cmdline` 中的 `/usr/lib/opencode-desktop/app.asar` 参数识别。

```sh
cargo test --locked codex
cargo test --locked opencode
cargo test --locked codex_detects_existing_desktop -- --ignored
cargo test --locked platform_accepts_only_the_verified_loopback_listener
cargo test --locked codex_desktop_smoke -- --ignored
./target/debug/closure-companion-tauri --smoke
./target/debug/closure-companion-tauri --smoke --canvas
```

`codex_detects_existing_desktop` 需要正常打开的 ChatGPT 正在执行任务，用来验证桌宠能识别当前工作状态。`codex_desktop_smoke` 会启动临时 ChatGPT 实例，检查联动和主题，结束后关闭该实例。下方 Windows 快速上手针对已发布的 v1.1.0。

## 快速上手

桌宠支持 Windows 10 和 11 的 64 位系统，需要 Microsoft Edge WebView2 Runtime。Windows 11 通常已自带，缺少时可从微软安装。[WebView2 下载](https://developer.microsoft.com/microsoft-edge/webview2/#download-section)

1. [下载 v1.1.0 Windows x64 完整 ZIP](https://github.com/OndoP3901/Closure-Codex/releases/download/v1.1.0/Closure-Codex-v1.1.0-win-x64.zip) 并解压。可在[发行说明](https://github.com/OndoP3901/Closure-Codex/releases/tag/v1.1.0)核对 SHA-256，也可以[从源码构建](#构建与测试桌宠)。
2. 双击解压目录或 Release 构建目录中的 `closure-companion-tauri.exe` 启动桌宠。默认的本地构建路径是 `tauri/target/release/closure-companion-tauri.exe`。
3. **左键点击**触发互动，**按住左键拖动**可以换位置，**右键**打开设置或退出。**按一下鼠标滚轮**可查看已连接账户的额度或余额，以及当前对话已上报的本轮和累计 Token 用量。

从旧版升级时，先在桌宠右键菜单选择「退出桌宠」，再用新 EXE 替换原文件。沿用原路径可以继续使用已有的开机自启设置。打开新版桌宠，勾选「启用主题」并点击 Codex 旁的「启动」，即可加载更新后的样式。

右键菜单可以调整角色大小、透明度、帧率、气泡和音量，也可以选择配音语言、试听台词和自定义语音队列。取消「在桌面和其他软件中显示」，可让桌宠只跟随前台的联动应用。开机自启默认关闭。开启前请把程序放到长期使用的目录，因为 Windows 会记住它的完整路径。

找不到角色时，在 Windows 系统托盘右键点击桌宠图标，选择「显示桌宠」，角色会出现在鼠标所在的屏幕。再次双击 EXE 也能唤回桌宠。托盘的另一项「退出」会关闭程序。

## 连接你的工具

1. 安装 **Node.js 22 或更新版本**，在新开的终端运行 `node --version` 确认版本，再启动桌宠。[Node.js 官方下载](https://nodejs.org/zh-cn/download)
2. 安装想联动的桌面客户端。要查看账户额度或余额，请在相应客户端登录。
3. 右键打开桌宠菜单，点击该客户端旁的「启动」。桌宠会开启该客户端的联动，并按菜单顶部的「启用主题」设置加载主题。

四款客户端的任务联动和主题加载均通过本机 Chrome DevTools Protocol（CDP）接入。关闭「启用主题」后，仍可从同一入口启动联动和查询额度。取消某款客户端的联动开关可暂停读取该客户端的任务与账户数据。

| 客户端 | 已适配的 Windows 桌面版 | 中键气泡中的账户数据 |
| --- | --- | --- |
| Codex | Microsoft Store 版，已验证 26.1209.2770.0 | 官方账户额度和 ChatGPT 积分 |
| WorkBuddy | 5.11.3 正式版、5.12.1 灰度版 | 官方账号积分，支持零积分、不限量和未登录状态 |
| DSH | `0.2.2-rc.5` | 官方钱包的充值和赠送余额 |
| Antigravity | 独立的 Google Antigravity App `2.36.0` | 当前模型所属额度池的剩余百分比，按实际周期展示，例如 5 小时或 7 天 |

多个客户端已连接时，中键气泡会同时显示各账户的数据，以及桌宠当前跟随的对话所上报的本轮和累计 Token 用量。桌宠会跟随最近有活动的对话，整轮任务失败时仍会给出反馈。

新版 Codex 停用原有额度查询接口时，桌宠会调用同一安装包自带的 Codex 命令行工具，在后台读取官方额度。无需单独安装 CLI。正常情况下约每分钟刷新一次，切换账户后重新查询。额度周期和积分以官方账户实际返回的数据为准。

DSH 气泡优先显示客户端记录的整段对话用量。客户端仅提供新增用量时，气泡会标为「本次联动已统计」。中途接入正在进行的轮次时，完整的本轮计数从下一轮开始显示。

### 自定义安装路径

- **Codex** 通过 Windows 包注册信息获取 Microsoft Store 版的实际安装目录。
- **WorkBuddy 和 DSH** 会通过 Windows 安装记录和正在运行的客户端查找程序。如果「启动」时出现文件选择框，选择安装目录里的 `WorkBuddy.exe` 或 `DeepSeek Harness.exe`，桌宠会记住该位置。
- **Antigravity** 默认使用 `%LOCALAPPDATA%\Programs\Antigravity\Antigravity.exe`。装在其他目录时，将用户环境变量 `CLOSURE_ANTIGRAVITY_EXE` 设为实际 EXE 的完整路径，再重启桌宠。

## 深色主题

菜单里的「启用主题」默认开启，并会记住选择。勾选后点击对应客户端旁的「启动」即可应用主题。要恢复原外观，取消勾选后再点「启动」。主题使用深色配色、紫蓝网格顶栏、洋红强调色和 Cascadia Mono 字体栈。Codex 输入文字、占位提示和正文的中文优先使用等线。仅权限和思考强度标签的中文优先使用本机的思源黑体 Medium 或 Noto Sans SC Medium，缺少时回退到主题字体。

Codex 的发送、停止按钮和思考强度条使用洋红色。空白输入框中的发送按钮保持半透明。Windows 高对比度模式下会关闭网格和扫描线。

## 排查启动问题

- 如果菜单提示普通客户端仍在运行，先保存工作并完整退出客户端，再从桌宠菜单启动。WorkBuddy 和 DSH 关闭窗口后可能仍在系统托盘运行，请从托盘退出。Codex 首次接入时会识别原有配置，并可能重启一次。
- 如果菜单提示找不到 Node.js，确认新终端中的 `node --version` 为 22 或更高，然后重启桌宠。
- 菜单会显示启动失败原因。Codex 的最近一次启动错误保存在 `%LOCALAPPDATA%\ClosureCodexTheme\last-error.txt`。WorkBuddy 和 Antigravity 的主题助手日志分别在 `%LOCALAPPDATA%\ClosureWorkBuddyTheme\helper.log` 和 `%LOCALAPPDATA%\ClosureAntigravityTheme\helper.log`。

## 开发指南

### 目录结构

| 目录 | 职责 |
| --- | --- |
| [tauri/src/](tauri/src/) | Rust 宿主、Windows 窗口与鼠标穿透、设置与自启、音频、应用联动以及测试。 |
| [tauri/frontend/](tauri/frontend/) | CEF 页面入口、Tauri 命令桥接和界面冒烟测试。 |
| [shared/companion/](shared/companion/) | 桌宠前端、Spine 模型与动画、Fusion Pixel 字体、配音，以及 Codex、WorkBuddy 和 Antigravity 的 CDP 观察脚本。 |
| [themes/](themes/) | 四款应用的主题及启动脚本、DSH 联动脚本和联动测试。 |
| `tauri/target/release/` | 默认的本地 Release 构建输出目录。 |
| `tauri/dist/` | 存放本地发行包。 |

### 技术结构

- **Rust 宿主**使用 Tauri 3、CEF 和平台 API 管理透明窗、鼠标穿透和进程。Rust 使用 Lewton 解码 Ogg Vorbis 音频，通过 Rodio 混合播放配音和音效，两者可独立调节音量。联动和自启设置写入 `%LOCALAPPDATA%\ClosureCompanionTauri\profile.json`，外观与位置使用同目录下的 CEF 配置。[宿主入口](tauri/src/main.rs) · [设置读写](tauri/src/settings.rs)
- **桌宠前端**使用 HTML、CSS 和原生 JavaScript。Spine 动画优先用 WebGL，初始化不可用时切换到 Canvas 2D。Cargo 构建时，`build.rs` 把页面和素材组装进 `tauri/.generated/frontend/`，由 Tauri 嵌入 EXE。[构建脚本](tauri/build.rs) · [渲染入口](shared/companion/upstream/assets/src/main.js)
- **任务与账户数据**由 Rust 汇总，再通过 Tauri 命令交给前端。CDP 调试端口仅绑定本机回环地址，连接前会核验端口归属及目标页面。Codex、WorkBuddy 和 Antigravity 的快照由 Rust 通过 CDP 直接读取。DSH 的启动助手通过 CDP 读取数据，再经 `%LOCALAPPDATA%\ClosureCompanion\bridges\dsh-cdp` 下的本地快照传给 Rust。Linux 的 Codex 和 OpenCode 通过只读 SQLite 读取任务状态。[联动状态](tauri/src/linked.rs) · [Codex 适配器](tauri/src/codex.rs) · [OpenCode 适配器](tauri/src/opencode.rs) · [WorkBuddy 适配器](tauri/src/workbuddy.rs) · [DSH 启动助手](themes/dsh/desktop.cjs) · [Antigravity 适配器](tauri/src/antigravity.rs)
- **主题**由桌宠内置的 Node.js 启动器通过本机 Chrome DevTools Protocol（CDP）加载。WorkBuddy 和 DSH 启动时直接从内置源码组装脚本和 CSS，DSH 还会调用客户端原有的主题服务。[Codex 配色和样式](themes/codex/) · [WorkBuddy 主题源码](themes/workbuddy/src/) · [DSH 主题源码](themes/dsh/src/) · [Antigravity 主题源码](themes/antigravity/)

### 构建与测试桌宠

在 Windows 上准备 Rust MSVC 工具链、Visual Studio C++ Build Tools、Windows SDK 和 CMake。在仓库根目录执行以下命令。两次冒烟测试使用临时配置，验证动画、鼠标穿透、菜单和设置保存。

```powershell
Set-Location tauri
cargo build --locked
cargo test --locked
.\target\debug\closure-companion-tauri.exe --smoke
.\target\debug\closure-companion-tauri.exe --smoke --canvas
cargo build --locked --release
```

构建完成后，从仓库根目录直接打开 `tauri/target/release/closure-companion-tauri.exe`。如果设置了 `CARGO_TARGET_DIR`，请打开该目标目录下 `release/` 中的 EXE。

发布 GitHub Release 时，附件只上传完整 ZIP，并在发布说明中写入该 ZIP 的 SHA-256。

### 测试主题与联动

在仓库根目录用 Node.js 22 或更新版本运行测试。

```powershell
node --test 'themes/tests/*.test.cjs'
```

### 授权

完整 ZIP 根目录随附第三方声明，可离线查阅游戏素材版权、字体署名，以及桌宠、主题和第三方依赖的许可原文。[第三方许可与素材版权声明](THIRD-PARTY-NOTICES.md)

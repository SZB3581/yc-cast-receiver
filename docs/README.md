# PC、工控机、服务器端投屏工具-rust编写（YCCastReceiver）v1.3.2

轻量级 Windows 桌面投屏接收软件：常驻托盘、默认不弹窗；手机视频 App 在同一 Wi-Fi 下发现名为 **「PC投屏工具」**（默认显示名称，可自定义）的设备后，把视频画面和声音实时投到电脑上播放。核心服务用 **Rust 原生 Win32** 实现，仅在投屏播放期间按需启动独立的 VLC 播放子进程，空闲时几乎不占资源。

---

## 1. 功能特性

- **标准 DLNA/UPnP MediaRenderer**：实现 SSDP 发现、设备描述、AVTransport / RenderingControl / ConnectionManager 三个服务及 GENA 事件订阅。
- **设备名称可自定义**：默认显示为 **「PC投屏工具」**；在主界面点「修改名称」或托盘菜单「修改投屏显示名称…」即可改名（1–24 个字符），保存后设备描述 `friendlyName`、窗口标题、托盘提示与界面文案立即同步，无需重启（见第 7 节）。
- **轻量后台常驻**：启动后默认隐藏到系统托盘，不弹出主界面；空闲时不加载播放内核。
- **开机自启**：默认写入当前用户注册表 `HKCU\...\Run`（`"<exe>" --autostart`），登录后自动静默驻留；无需管理员权限。
- **默认值**：`auto_start` 默认 `true`（开机自启），`playback_mode` 默认 `single`（仅播放当前投屏视频，播完自动收起至托盘待机）；旧配置缺少 `playback_mode` 字段时同样按 `single` 处理。
- **按需播放**：点播时才启动独立子进程 `YCCastReceiver.exe --player-worker` 加载 libVLC；停止或播放结束后子进程退出并释放内存。
- **完整播控**：播放 / 暂停 / 继续 / 停止 / 拖动进度 / 音量 / 静音 / 重试，支持 UPnP `SetAVTransportURI`、`Play`、`Pause`、`Stop`、`Seek`、`GetTransportInfo`、`GetPositionInfo` 及 RenderingControl 音量、静音、预设接口，并推送 `LastChange` 事件。
- **音视频同步**：由 VLC 统一解复用、解码与输出（`--avcodec-hw=any` 开启硬解，失败自动回退软件解码）。
- **断线自动重连**：首帧超时、播放无进展（卡顿）、播放进程异常退出、点播流异常提前结束都会触发重连；按次数递增退避，并从断点位置续播；达到上限后给出中文失败提示。
- **单实例**：重复启动不会多开；再次启动（带 `--show`）会唤起已有实例的主界面。
- **界面简洁**：自绘主窗口采用参考苹果 iPhone 官网的视觉语言——`#F5F5F7` 浅灰留白底、纯白圆角卡片与柔和投影、发丝线分隔、深色渐变舞台与柔光、蓝色渐变胶囊主按钮；窗口变窄时自动收起侧栏并等比缩放，适配不同窗口尺寸。支持 F11 全屏、Esc 退出全屏、空格播放/暂停；关闭按钮静默隐藏到托盘，不弹提示。
- **播放模式**：侧栏与托盘菜单「播放模式」提供三种模式并即时持久化到 `config.json` 的 `playback_mode`——**仅播放当前投屏视频**（默认，播完自动收起至托盘待机，并在 8 秒保护期内忽略控制端自动下发的连播请求）/ **循环播放当前投屏视频** / **自动播放下一个视频（当前模式）**。
- **暂停覆盖层与空格键**：暂停时画面中央显示带虚化背景的圆形播放按钮（置顶分层弹窗，不抢焦点，点击恢复播放）；播放过程中按空格切换播放/暂停，仅在播放/暂停阶段生效，忽略按住不放的自动重复，焦点在输入框等可编辑控件时不响应。
- **真全屏与抖音式控制栏**：收到播放任务并开始播放时自动进入真全屏，画面铺满整个屏幕、不保留底部控制区占位；全屏默认只显示画面，仅在检测到鼠标移动时显示底部控制栏，鼠标停止移动约 3 秒后自动隐藏。
- **加密授权与 7 天免费试用**：首次安装免费试用 7 天；到期或授权失效后锁定投屏功能（UPnP 控制动作返回 705 `Transport is locked`、SSDP 静默、媒体 0 拉流），界面显示整页授权提示（机器码、状态、Work Buddy 服务提供方与 `358167337@qq.com`），支持「一键复制申请信息」「输入授权码激活」；普通界面顶栏授权徽标可点击弹出「本机信息与授权」对话框，对话框内支持「一键复制本页信息」并提示将信息发送到 `358167337@qq.com` 申请授权码；离线 RSA-2048 验签、DPAPI 加密存储（见 7.1 节）。

---

## 2. 系统要求与实测环境

| 项目 | 说明 |
| --- | --- |
| 系统 | Windows 10 / 11 x64（已在 **Windows 10 企业版 2016 LTSB build 14393** 实机验证） |
| 网络 | 手机与电脑连接同一局域网 / 同一 Wi-Fi（路由器不要开启 AP 隔离/访客隔离） |
| 权限 | 安装包需要管理员权限（写入 Program Files 并添加防火墙规则）；日常运行不需要管理员 |
| 依赖 | 安装包已内含 VLC 3.0.24 便携运行时（`vlc\libvlc.dll`、`libvlccore.dll`、`plugins`），无需单独安装 VLC / .NET / VC 运行库 |

---

## 3. 安装、卸载与目录

### 3.1 安装包

运行 `dist\PCCastTool-Rust-Setup-1.3.2.exe`：

1. 选择安装目录（默认 `C:\Program Files\YCCastReceiver`）。
2. 附加任务默认勾选「添加 Windows 防火墙放行规则（私有/域网络）」；可按需勾选「创建桌面快捷方式」。
3. 安装完成后可勾选「立即启动 PC、工控机、服务器端投屏工具-rust编写（后台驻留托盘）」——首次启动只显示托盘图标和一次性的就绪气泡，不弹主界面。

安装器（Inno Setup 7.1.1 打包，约 30 MB）还会：

- 写入当前用户自启项 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\YCCastReceiver = "<安装目录>\YCCastReceiver.exe" --autostart`（安装完即生效，不依赖程序先运行一次；程序每次启动也会按配置重新同步该值）；
- 默认勾选并执行防火墙放行规则（仅 `private,domain` 配置文件，放行安装目录下的 `YCCastReceiver.exe`）；
- 支持静默安装：`PCCastTool-Rust-Setup-1.3.2.exe /VERYSILENT /SUPPRESSMSGBOXES /NORESTART [/DIR="目标目录"] /LOG="日志路径"`（静默模式下不会弹出「立即启动」勾选框，安装器会自动尝试后台启动一次）；覆盖安装旧版时会清理旧版开始菜单分组「YC投屏接收端」与同名防火墙规则。

> 打包说明：本机为 Windows 10 1607（build 14393）。Inno Setup 7.1.1 若启用 `ArchitecturesInstallIn64BitMode` 会切换到 64 位安装器模式，在该环境下所有 `[Run]` 子进程创建都会以错误 87 失败并弹窗；因此脚本刻意保持 **32 位安装模式**（`{sys}` 指向 `SysWOW64`，`netsh/taskkill/cmd` 均为 32 位程序，实测正常），安装目录用 `{commonpf64}` 显式落到 `C:\Program Files`。末尾启动 64 位主程序时经由 32 位 `cmd.exe /c start` 间接拉起，失败也不会弹窗。

安装内容：

```text
<安装目录>\
  YCCastReceiver.exe      # 主程序（约 0.9 MB）
  vlc\                    # VLC 3.0.24 精简便携运行时（约 107 MB）
  assets\app.ico
  docs\README.md
  docs\CONFIG.md
```

### 3.2 启动方式

- **开机自启（默认）**：登录 Windows 后自动后台启动，无窗口。
- **开始菜单 → PC、工控机、服务器端投屏工具-rust编写**：以 `--show` 启动并打开主界面；若已在后台运行则直接唤起主界面。
- **托盘图标**：双击/左键单击打开主界面；右键菜单见 5.2 节。

### 3.3 卸载

「开始菜单 → PC、工控机、服务器端投屏工具-rust编写 → 卸载 PC、工控机、服务器端投屏工具-rust编写」，或「设置 → 应用」中卸载。卸载程序会结束正在运行的进程、移除开机自启注册表项和防火墙规则。用户配置与日志位于 `%APPDATA%\YCCastReceiver`，卸载不会删除，可手动清理。

### 3.4 免安装（绿色）运行

在源码工程根目录执行 `target\release\YCCastReceiver.exe --show` 即可（程序会自动向上查找 `vendor\vlc`）。便携分发时把 `YCCastReceiver.exe`、`vlc\`、`assets\` 放在同一目录即可；若 `vlc` 目录不在 exe 同级，可用环境变量 `YCCAST_VLC_DIR` 指定。

---

## 4. 使用步骤（手机投屏）

1. 确认手机与电脑连接**同一个 Wi-Fi / 局域网**，电脑端「PC、工控机、服务器端投屏工具-rust编写」正在运行（任务栏右下角托盘有图标）。
2. 手机打开视频 App，播放任意视频，点击播放器上的 **TV / 投屏** 按钮。
3. 在设备列表中选择 **「PC投屏工具」**（或你改过的名字），选中后电脑自动开始播放画面与声音，并**自动进入真全屏**：视频画面铺满整个屏幕，默认只显示画面（不显示控制栏或按钮占位）。
4. 全屏状态下移动鼠标，底部会浮现控制栏（播放/暂停、停止、音量/静音、进度条、退出全屏）；鼠标停止移动约 3 秒后控制栏自动隐藏，画面继续保持全屏。
5. 按 `Esc` 或点击控制栏「退出全屏」回到普通窗口（本次播放不会再次自动全屏，播放继续）；播放结束或停止播放后自动退出全屏并完全收起回托盘待机，不保留黑屏/黑框/空窗口（无论投屏前主窗口是否打开），下一次投屏任务开始时再次自动真全屏。
6. 播放中点击标题栏关闭按钮会及时隐藏到托盘并在后台继续播放；拖动进度条/音量、点击关闭按钮均不会卡死界面。播放中按 `Alt+F4` / 关闭按钮同样快速退出全屏并转入后台。

> **iPhone「屏幕镜像」不支持**：iOS 的屏幕镜像使用 AirPlay 协议，本软件只实现 DLNA/UPnP 媒体渲染器；iPhone 用户需在视频 App 内使用其自带的 DLNA 投屏入口（部分 App 不提供则无法使用）。安卓手机在视频 App 播放页的「TV / 投屏」入口选择「PC投屏工具」即可。

---

## 5. 界面与托盘

### 5.1 主界面

- 顶部状态：「已停止 / 正在连接 / 正在投屏 / 缓冲中 / 已暂停 / 重连中 / 播放失败 / 播放结束」。
- 右侧信息卡：本机设备名称 **PC投屏工具**（默认名称）及其右上角「修改名称」按钮、局域网地址 `IP:端口`、投屏服务状态、断线自动重连状态、投屏三步指引与排障提示。修改名称会弹出对话框（输入框、`恢复默认` / `取消` / `保存`），保存后立即生效。
- 底部控制栏：播放/暂停、停止、音量、静音、进度条（可拖动）、全屏；失败时出现「重试」。
- 全屏交互：播放任务开始时自动进入真全屏（无边框、覆盖任务栏，视频窗口占满整屏）；全屏默认隐藏控制栏，只有鼠标移动才显示底部悬浮控制栏（不缩小视频画面），静止约 3 秒自动隐藏；`F11`/`Esc`/「退出全屏」回到普通窗口，播放不中断。
- 播放模式：侧栏「播放模式」卡片三选一（仅播放当前投屏视频（默认）/ 循环播放当前投屏视频 / 自动播放下一个视频（当前模式）），点击即时生效并写入 `config.json`；托盘菜单「播放模式」子菜单同步。
- 暂停覆盖层：处于暂停状态且画面可见时，在视频区正中显示虚化背景的圆形播放按钮（抓取当前画面做盒模糊后压暗，叠加半透明磨砂圆与白色播放三角），点击即恢复播放；全屏时窗口同步置顶（TOPMOST），确保浮在视频画面之上；不抢焦点、不进任务栏；恢复播放、停止、收起至托盘、离开全屏时立即隐藏。
- 顶栏授权徽标：试用中显示绿色描边胶囊「试用剩余 N 天」；已授权显示「已授权 · 至 YYYY-MM-DD」；**两种徽标均为可点击按钮（悬浮高亮）**，点击后弹出「本机信息与授权」对话框，可查看本机机器码与授权状态并直接输入授权码；到期/失效时状态胶囊变为红色「未授权」。
- 授权页（到期/失效锁定态）：主窗口自动显示且不进入全屏；顶部显示红色「未授权」胶囊，中间为圆角卡片——红色锁形图标、标题（免费试用已结束 / 授权已到期 / 授权已失效）、说明、大字号的**本机机器码**、四宫格信息（软件版本 / 设备名称 / 当前状态 / 联系邮箱 `358167337@qq.com`）、联系文案「请联系 Work Buddy 服务提供方，或发送邮件至 358167337@qq.com，获取本机专属授权码」、主按钮「一键复制申请信息」（复制成功 2.5 秒内显示「已复制申请信息」及绿色提示）、次按钮「输入授权码激活」；锁定时空格/F11 不生效，任何播放请求都不会让窗口进入全屏。
- 「本机信息与授权」对话框（600×374，模态）：标题「本机信息与授权」；静态信息行依次为「本机机器码：…」「当前授权状态：…」「设备名称：…　软件版本：v1.3.2」；「输入授权码（以 ACPA1 开头）：」标签 + 单行输入框（可粘贴含换行的整封邮件内容，自动去空白）+ 错误提示行 + 提示行（「申请授权码：点击「一键复制本页信息」，复制内容发送到邮箱 358167337@qq.com；授权码由 Work Buddy 服务提供方 通过该邮箱发送。」）；按钮区从左到右为「**一键复制本页信息**」/「取消」/「激活」——点击「一键复制本页信息」把本页显示的机器码、版本、设备名、授权状态、软件名称与收件邮箱一次写入剪贴板（按钮短暂变为「已复制本页信息」，约 1.6 秒后恢复）。激活失败在对话框内显示中文原因（例如「激活失败：授权码与本机不匹配：该码是给 XXXXX-XXXXX-XXXXX-XXXXX 签发的」）且不改变原状态；激活成功立即关闭、刷新主界面/托盘并弹出一次「授权激活成功」气泡。三个入口共用该对话框：锁定页次按钮「输入授权码激活」、托盘菜单「输入授权码激活… / 授权信息」、普通界面顶栏授权徽标点击。
- 关闭按钮：静默最小化到后台托盘，不弹出任何气泡/提示框、不显示空白窗口、不抢焦点。
- 快捷键：`F11` 全屏 / 退出全屏，`Esc` 退出全屏，`空格` 播放/暂停（仅 `正在投屏 / 缓冲中 / 已暂停` 阶段生效；按住不放的自动重复按键忽略；键盘焦点位于输入框等可编辑控件时不响应；重命名对话框打开时拥有独立模态消息循环，空格只输入到其编辑框）。

### 5.2 托盘右键菜单

| 菜单项 | 作用 |
| --- | --- |
| 打开主界面 | 显示并置前主窗口 |
| 修改投屏显示名称… | 打开改名对话框（与主界面「修改名称」相同，保存后立即生效并写入 `config.json`） |
| 输入授权码激活…（已锁定时为「授权信息 / 输入授权码…」） | 打开「本机信息与授权」对话框；已锁定时菜单首项变为「打开授权页面」，状态项显示「授权：<状态>」 |
| 状态：… | 只读显示当前状态 |
| 暂停投屏 / 继续播放 | 切换暂停与继续 |
| 停止投屏 | 停止当前播放并结束播放子进程 |
| 断线自动重连 | 勾选开关，写回 `config.json` |
| 开机自动启动 | 勾选开关，同步 HKCU Run 注册表项 |
| 硬件解码加速 | 勾选开关，对下次启动的播放进程生效 |
| 打开配置文件夹 | 打开 `%APPDATA%\YCCastReceiver` |
| 查看运行日志 | 打开 `logs\receiver.log` |
| 退出 | 停播、发送 SSDP byebye、释放托盘并退出 |

---

## 6. 协议、端口与数据流

```text
手机视频 App ──(1) SSDP M-SEARCH 239.255.255.250:1900──> YCCastReceiver（每张网卡各一个套接字）
      │  <──(2) HTTP 200 单播回复 LOCATION: http://<PC-IP>:<port>/description.xml
      ├──(3) GET /description.xml 等（friendlyName=PC投屏工具，可自定义）
      ├──(4) POST /upnp/control/AVTransport（SetAVTransportURI / Play / Pause / Stop / Seek…）
      ├──(5) SUBSCRIBE /upnp/event/AVTransport  →  NOTIFY LastChange 事件
      └──(6) 手机把媒体 URL 交给本软件，本软件启动播放子进程拉流
                   YCCastReceiver --player-worker（stdin/stdout JSON 行协议）→ libVLC → 视频宿主窗口 + 声卡
```

| 端口/地址 | 协议 | 用途 |
| --- | --- | --- |
| UDP 1900（每张有效 IPv4 网卡） | SSDP 组播 `239.255.255.250:1900` | 发现、`ssdp:alive`（默认每 60s）、退出 `ssdp:byebye` |
| TCP 39780（默认，可配置） | HTTP | 设备描述、SCPD、SOAP 控制、GENA 订阅/事件回推、图标 |
| 播放子进程 | stdin/stdout | 主进程与 VLC 播放子进程之间的 JSON 行协议（不监听网络端口） |

说明：

- HTTP 端口被占用时自动顺序尝试后续 20 个端口，并在日志中告警；如修改 `http_port`，请同步放行防火墙。
- 每次收到 `SetAVTransportURI` 都会在 `description`/`LOCATION` 使用当前网卡 IP，多网卡（含 VMware 虚拟网卡）会分别在各自网卡响应；日志会打印每张网卡的就绪地址。
- 若手机把 `127.0.0.1` / `localhost` 的媒体地址发给电脑（部分 App 在代理或本机缓存场景会出现），默认改写为手机来源 IP（`rewrite_loopback_url`）。

---

## 7. 自定义设备名称（默认「PC投屏工具」）

1. **默认值**：`src/util.rs` 中 `DEFAULT_DEVICE_NAME = "PC投屏工具"`；首次启动或配置未写 `device_name` 时使用该名称。
2. **三种修改方式**（效果相同）：
   - 主界面右侧信息卡 → 设备名右侧「修改名称」按钮；
   - 托盘右键菜单 →「修改投屏显示名称…」；
   - 退出程序后编辑 `%APPDATA%\YCCastReceiver\config.json` 的 `device_name` 字段，再启动程序。
3. **校验规则**：去除首尾空白、合并连续空白、剔除控制字符后，须为 1–24 个字符；为空或超长时对话框内直接提示原因且不会保存，程序继续使用原名称。
4. **立即生效**：保存后写入 `config.json`，`/description.xml` 的 `friendlyName` 按当前名称实时生成（无需重启），主窗口标题（`应用名 — 设备名`）、托盘提示、界面三步指引与失败提示文案同步更新；手机端刷新或重新搜索投屏列表即可看到新名称。改名对话框内「恢复默认」可一键填回 `PC投屏工具`。
5. **旧字段兼容**：`friendly_name` 为旧字段，出现时忽略并在日志记录告警「旧字段，已忽略；请改用 device_name」。
6. **持久身份**：`identity.txt` 仅保存 UUID（用于 UDN），与设备名称无关。

验收方法：

- 打开主界面点「修改名称」，输入如 `会议室 大屏` 并保存：窗口标题、界面信息卡与设备描述立即变化。
- 浏览器打开 `http://127.0.0.1:39780/description.xml`，默认应严格为 `<friendlyName>PC投屏工具</friendlyName>`；改名后立即返回新名称。
- 在 `config.json` 手工写入 `"device_name": "  工控机  一号 ", "friendly_name": "ABC"` 并启动：名称规范化为「工控机 一号」，`friendly_name` 被忽略并记告警。
- 自动化覆盖：`python tests/test_device_name.py` → `12/12 passed`。

---

## 7.1 加密授权与免费试用

1. **试用与授权状态**：首次安装自动开始 7 天免费试用（`trial`）；输入与本机机器码匹配且在有效期内的授权码后为已授权（`licensed`）；到期/失效后分别为 `expired_trial`（试用到期）、`expired_license`（授权到期）、`invalid_license`（授权失效），此时 `active=false`，投屏功能被锁定，必须重新激活才能继续使用。
2. **授权码算法**（与 `D://红果短剧//授权码计算器` 一致）：`ACPAY1.<payload_b64url>.<signature_b64url>`，其中 `payload = <机器码>|<YYYYMMDD 到期日>`；签名为 RSA-2048 PKCS#1 v1.5 + SHA-256；程序内置公钥（`src/license.rs`），只验签、无私钥。到期日当天仍可用，次日起过期。
3. **机器码**：`SHA-256(MachineGuid|C 盘卷序列号|COMPUTERNAME|PROCESSOR_IDENTIFIER)` 取前 20 位大写十六进制，5 位一组（如 `B3DFC-B9A0C-B628E-8C772`）。重装系统、更换主板或系统盘卷会改变机器码，需要重新申请授权码。
4. **本机申请流程**：到期后界面显示机器码 → 点「一键复制申请信息」（写入剪贴板，模板含机器码、软件版本、设备名称、授权状态、软件名称、收件邮箱 `358167337@qq.com`）→ 粘贴发送给 Work Buddy 服务提供方或邮件至 `358167337@qq.com` → 收到授权码后点「输入授权码激活」（或直接点击普通界面顶栏的授权有效期徽标）在「本机信息与授权」对话框中粘贴激活；也可在该对话框内点「一键复制本页信息」复制本页显示的机器码、版本、设备名、授权状态与收件邮箱，按提示发送到 `358167337@qq.com` 申请授权码。
5. **存储与防重置**：`%APPDATA%\YCCastReceiver\license.dat` 用 Windows DPAPI（当前用户）加密保存 `first_run`、`last_run` 与授权码；默认数据目录下同时把 `first_run` 镜像到 `HKCU\Software\YCCastReceiver\InstallStamp`，删除或损坏 `license.dat` 不会重置试用。判定时间取「当前时间」与「历史最大 `last_run`」的较大者，回拨系统时间不会延长试用或恢复授权；跨过试用截止时刻/跨天时看门狗自动重新评估。
6. **锁定时的行为**：UPnP 所有控制动作（`dispatch_soap`）返回 SOAP Fault `705 Transport is locked`；`/description.xml`、SCPD 等只读接口正常；SSDP 不回应 `M-SEARCH`、不发 `alive`、退出时发 `byebye`；已排队的启动请求被取消；运行中到期会立即停止播放并退出全屏、切换到授权页、弹一次托盘气泡；激活成功后自动恢复 SSDP 通告与 UPnP 控制，无需重启。**到期后无法投屏**已由 `tests/test_license.py` D 部分端到端验证：试用到期、授权到期、播放中到期三种情形下，SSDP 0 回复、`SetAVTransportURI`/`Play`/`GetTransportInfo` 全部 705、本地媒体服务器 0 次拉流（正在播放的流立即中断且不再续拉）。
7. **验收方法**：`python tests/test_license.py`（**109/109 PASS**，覆盖 CLI、DPAPI 密文、损坏回退、错机码/篡改/过期拒绝、状态机、到期锁定门禁、SSDP 静默、一键复制剪贴板、对话框激活与恢复、重启持久化、顶栏授权徽标点击弹出「本机信息与授权」并完成激活、对话框「一键复制本页信息」及提示文案、试用到期/授权到期/播放中到期后无法投屏的端到端验证）；`cargo test --release`（23 项单测）。

---

## 8. 配置项与命令行参数

详见 [CONFIG.md](CONFIG.md)。配置文件位置：`%APPDATA%\YCCastReceiver\config.json`（首次启动自动生成；JSON 损坏会备份为 `config.json.invalid` 并回落默认值）。修改后在托盘菜单「退出」再启动，或「设置 → 开机自启」重新登录即可生效。

常用命令行参数（主要用于排查与自动化测试）：

| 参数 | 作用 |
| --- | --- |
| `--show` | 启动时显示主界面（开始菜单快捷方式使用） |
| `--autostart` | 开机自启注册项使用的静默参数（不显示界面） |
| `--no-autostart` | 本次运行不读写 HKCU Run 注册表项（测试用） |
| `--first-run` | 启动后显示一次「已后台运行」托盘气泡 |
| `--config-dir <目录>` | 使用指定数据目录（测试/多配置隔离） |
| `--port <端口>` / `--http-port <端口>` | 覆盖 HTTP 监听端口（1024–65535） |
| `--version` | 打印应用名与版本号后退出（如 `PC、工控机、服务器端投屏工具-rust编写 1.3.2`；GUI 子系统程序需重定向输出，如 `YCCastReceiver.exe --version > ver.txt`） |
| `--license-info`（别名 `--license-status`） | 不建窗口，输出一行 JSON：`ok / machine_code / state / active / days_left / trial_days / expire / trial_end / licensed_expire / reason / version` 后退出（退出码 0） |
| `--activate <授权码>` | 不建窗口，校验并写入授权码；成功输出 JSON（`ok=true`）退出码 0，失败输出含 `error` 字段的 JSON 退出码 2，原状态不变 |
| `--player-worker --hwnd <h> --vlc-dir <d> [--caching-ms n] [--hardware-decode 0|1]` | 内部播放子进程入口，不应手动调用 |

数据文件：

| 路径 | 说明 |
| --- | --- |
| `%APPDATA%\YCCastReceiver\config.json` | 配置 |
| `%APPDATA%\YCCastReceiver\identity.txt` | 持久 UUID（设备 UDN） |
| `%APPDATA%\YCCastReceiver\license.dat` | 授权/试用记录（DPAPI 加密的 `first_run` / `last_run` / `license`）；默认目录另镜像首次运行时间到 `HKCU\Software\YCCastReceiver\InstallStamp` |
| `%APPDATA%\YCCastReceiver\logs\receiver.log` | 运行日志（单文件超过 2 MB 时启动时轮转为 `receiver.old.log`） |
| `%TEMP%\YCCastWorker\receiver.log` | 播放子进程日志（辅助排查） |

---

## 9. 状态、失败提示与重连

- **状态机**：`Idle（空闲/已停止）→ Connecting（正在连接视频…）→ Playing（正在投屏）⇄ Buffering（缓冲中 x%）⇄ Paused（已暂停）`；故障时进入 `Reconnecting（重连中 n/max）`，重试耗尽进入 `Error（播放失败）`，自然播完进入 `Ended（播放结束）`。
- **看门狗**：每 250 ms 检查首帧超时（默认 20 s）、播放无进展（默认 12 s 无时间回调，判定卡死）、待执行重连。
- **失败类型与中文提示**：

| 类型 | 触发 | 最终提示（重试耗尽后） |
| --- | --- | --- |
| `TIMEOUT` | 打开后长时间未收到首帧 | 打开视频超时（已自动重试 n 次）。请确认手机与电脑在同一 Wi-Fi，且该视频能在手机上正常播放，然后点击「重试」。 |
| `STALL` | 播放卡死，或点播流在远离片尾处异常提前结束（断网/服务器断开） | 视频加载中断，自动重连未成功。请检查网络后点击「重试」，或在手机上重新选择当前设备名称投屏。 |
| `WORKER` / `EOF` | 播放子进程启动失败、缺少运行库、异常退出 | 播放进程异常退出。请点击「重试」；若仍失败，请重新安装本软件或查看日志。 |
| `PLAYBACK` | libVLC 报播放错误（404、链接失效、格式/DRM 不支持等） | 无法播放这个视频。可能是视频链接已失效、需要会员登录，或格式/DRM 保护不受支持。请在手机上重新选择当前设备名称；若仍失败，可切换清晰度或更换视频。 |

- **自动重连**：默认开启，最多 3 次，首次等待 1.2 s 后按 1.2 s × 次数递增；重连时尽量从上次播放位置续播（`start_ms`）；恢复播放并稳定 4 s 后重试计数清零。
- **提前结束判定**：点播流（已知时长）在 `当前位置 + 1.5 s < 总时长` 时收到结束事件，按连接中断处理并重连，而不是当作正常播完。
- **UPnP 错误码**：非法参数 402、未知动作 401、非法 InstanceID 720、当前状态不可用 701、非法 Seek 模式 710、非法 Seek 目标 711、不支持的 URI 714、**授权不可用 705 `Transport is locked`**；SOAP 错误以标准 UPnP Fault（HTTP 500）返回。

---

## 10. 实测结果（2026-12-25，本机 Windows 10 1607 x64 / HP Z420）

> 说明：以下为单人测试环境实测值，受 CPU 占用、硬盘、网卡、视频码率与清晰度影响，实际会波动；用于确认量级与验收基线。

### 10.1 功能黑盒测试（全部通过）

| 项目 | 结果 |
| --- | --- |
| `tests/acceptance.py` 端到端验收 | **23/23 PASS**（设备描述、SCPD、SSDP、SOAP、播控全流程、错误码） |
| SSDP 发现 | `MediaRenderer:1` 回复 1 条；`ssdp:all` 回复 6 条目标；`upnp:rootdevice` 回复 1 条 |
| 自定义设备名 | 默认 `description` 的 `friendlyName == ['PC投屏工具']`；`config.json` 预置 `"device_name": "  工控机  一号 "` 启动后规范化并生效为「工控机 一号」；主界面/托盘改名对话框保存后 `description.xml`、窗口标题、`config.json` 立即同步；空名称被拒绝；「恢复默认」还原「PC投屏工具」；旧字段 `friendly_name` 被忽略并告警（`tests/test_device_name.py` 12/12 PASS） |
| 播放全链路 | `sample_ff.mp4`（H.264 640×360 + AAC，12 s）：PLAYING、时长 0:00:12、进度随时间推进 |
| 暂停/继续 | `PAUSED_PLAYBACK`（位置冻结 0:00:07）；继续后 `PLAYING` 并继续推进 |
| Seek | 6 s 处跳转稳定到 0:00:06~0:00:07 并继续播放 |
| 自然结束 | 播到 0:00:12 后进入 `STOPPED`（已停止，可重播） |
| 重播 / 停止 | 结束后 `Play` 可重新 PLAYING；`Stop` 后 `STOPPED`、位置归零，播放子进程退出 |
| RenderingControl | GetVolume=80 → SetVolume 35 读回 35；SetVolume 42 读回 42；Mute 1/0 读写正确；ListPresets 可用 |
| ConnectionManager | GetProtocolInfo 返回视频/音频 Sink 列表（含 `video/mp4`、`audio/…`） |
| GENA | SUBSCRIBE 200 + SID；续订 200 且 SID 不变；播放/暂停/停止期间收到 10 条 `LastChange` 通知；UNSUBSCRIBE 后不再收到事件 |
| 回环地址改写 | URI `http://127.0.0.1:18080/sample_ff.mp4` 被改写为 `http://192.168.9.102:18080/sample_ff.mp4` 并成功播放 |
| 404 失败重试 | 对 `/not_exist.mp4` 自动重试 3 次（间隔约 1.2/2.4/3.6 s），约 9 s 后最终进入 `STOPPED` + `ERROR_OCCURRED`，日志含失败原因 |
| 断线重连 | 限速服务器播放到 0:00:11 时切断连接（服务器下线 5 s）：检测到「提前结束 pos=11023ms dur=96000ms」→ `Reconnecting`（TRANSITIONING/ERROR_OCCURRED）→ 自动以 `start_ms=11023` 重启播放进程 → 恢复 `PLAYING` 并从 0:00:11 继续推进（未回到片头） |
| 默认隐藏 | 无参数启动后 `IsWindowVisible(main)=False`，日志 `hidden=true` |
| 单实例 | 运行中再次启动，进程数仍为 1；带 `--show` 的二次启动可唤起已有窗口 |
| 开机自启 | 默认写入 `HKCU\...\Run\YCCastReceiver = "<exe>" --autostart`；`auto_start=false` 后对应值被删除 |
| 界面 | 空闲态与播放态界面正常渲染（深色自绘 UI）；播放时视频画面显示，DIDL 标题可解析显示，进度条/时间/状态同步 |
| 真全屏与控制栏 | 播放任务开始后自动进入真全屏（`WS_POPUP` 铺满整屏，视频窗口 = 整屏矩形）；进入全屏默认隐藏控制栏；鼠标移动显示底部悬浮控制栏（不改变全屏画面尺寸）；鼠标静止约 3 秒自动隐藏；点击控制栏暂停/播放生效；`Esc` 退出全屏后播放继续且本次播放不再自动全屏（`tests/test_fullscreen_ui.py` 24/24 PASS） |
| 加密授权与 7 天试用 | `tests/test_license.py` **109/109 PASS**：首次运行为 7 天试用；`license.dat` 为 DPAPI 密文且可解密回 JSON、损坏不崩溃；空串/畸形/截断/篡改签名/错机码/过期授权码均被拒绝（退出码 2 与中文原因）；合法授权码激活成功并持久化（跨进程重启仍为 licensed）；预置 DPAPI 记录验证 expired_trial / expired_license / invalid_license / 有效授权覆盖过期试用 / 回拨时间仍锁定；锁定态自动显示主窗口（非全屏）、`description.xml` 可读、UPnP 控制动作返回 705、SSDP 不回应 M-SEARCH；点击「一键复制申请信息」后剪贴板含机器码/版本/设备名/收件邮箱；「输入授权码激活」对话框拒绝无效码并提示中文原因，正确码激活后关闭并恢复 UPnP 200 与 SSDP 通告，重启后保持 licensed；**普通界面点击顶栏授权徽标（「试用剩余 N 天」/「已授权 · 至 YYYY-MM-DD」）弹出「本机信息与授权」对话框，对话框内显示机器码、当前授权状态、设备名称与版本号，点击「一键复制本页信息」后剪贴板含机器码/版本/设备名/授权状态/收件邮箱、按钮短暂显示「已复制本页信息」并恢复，提示行提示把本页信息发送到 `358167337@qq.com` 申请授权码，输入授权码激活后服务恢复，续点徽标显示已授权状态与有效期**；D 部分端到端验证试用到期、授权到期、播放中到期后 SSDP 0 回复、705 拒绝、媒体 0 拉流、播放中到期立即中断并退出全屏；`cargo test --release` 23 项单测通过 |
| 播放收起与关闭稳定性 | 播放中拖动进度条松手后界面保持响应；播放中/待机点击关闭按钮 2–14 ms 内完成并隐藏到托盘；全屏播放时关闭快速退出全屏与置顶并后台继续；播放结束/停止后自动收起至托盘待机，主窗口与视频宿主均不可见、非全屏非置顶（`tests/test_playback_cleanup.py` 37/37 PASS）；另实测强杀主进程 1 s 内播放子进程被 Job 对象自动回收、无孤儿残留 |

### 10.2 资源实测（空闲：默认隐藏、无投屏；本机 24 逻辑核）

| 指标 | 实测 |
| --- | --- |
| 启动到 HTTP 就绪 | **约 86 ms**（从进程创建到 `/description.xml` 可访问） |
| 启动到 SSDP 就绪 | **约 87 ms**（日志记录） |
| 空闲内存（进程启动 3 s 后） | 工作集 **11.0 MB**，私有内存 **3.2 MB** |
| 空闲 23 s 后内存 | 工作集 **11.1 MB**，私有内存 **3.3 MB**（无增长） |
| 空闲 CPU（20 s 平均） | **约 0.08% 单核**（折合 24 核总计约 0.003%） |
| 空闲线程 / 句柄 | 8 线程 / 约 136 句柄 |
| 投屏播放内存（父 + VLC 子进程） | 父进程约 12.3 MB + 子进程约 103.4 MB = **约 116 MB**（随码率/分辨率/硬解变化） |
| 播放 CPU（640×360 H.264+AAC，硬解默认开启） | 子进程约 **3.0% 单核**（本机测试片） |
| 停止后 1.5 s | 子进程已退出（0 个），父进程回落到约 12.3 MB 工作集 / 3.5 MB 私有内存 |

> 结论：空闲时保持 10 MB 级内存与 0.1% 单核级 CPU；播放时内存主要由 VLC 子进程占用，停止即释放。

### 10.3 安装包实测（历史记录：v1.2.0，2026-12-30，`dist\PCCastTool-Rust-Setup-1.2.0.exe`，约 31.4 MB）

| 步骤 | 实测结果 |
| --- | --- |
| 安装包版本信息 | ProductName=`PC、工控机、服务器端投屏工具-rust编写`；FileDescription=`PC、工控机、服务器端投屏工具-rust编写 安装程序`；FileVersion=`1.1.0`；CompanyName=`PC Cast Tool` |
| 静默安装（默认目录） | `/VERYSILENT /SUPPRESSMSGBOXES /NORESTART` 退出码 0，无错误弹窗；文件落到 `C://Program Files\YCCastReceiver`（`YCCastReceiver.exe` 846,336 字节、`assets`、`vlc`、`docs`、`unins000.exe` 齐全） |
| 开始菜单 | `C://ProgramData//Microsoft//Windows//Start Menu\Programs\PC、工控机、服务器端投屏工具-rust编写\` 下生成同名主快捷方式、`使用说明.lnk`、`卸载 PC、工控机、服务器端投屏工具-rust编写.lnk`；桌面快捷方式为可选任务（默认不建） |
| 防火墙规则 | `netsh advfirewall firewall show rule name="PC、工控机、服务器端投屏工具-rust编写"` 命中 1 条：已启用、入站、允许、配置文件=域,专用；升级前的旧规则 `YC投屏接收端` 已被清理（查询无匹配） |
| 开机自启项 | `HKCU\...\CurrentVersion\Run\YCCastReceiver = "C://Program Files//YCCastReceiver//YCCastReceiver.exe" --autostart`（安装器写入，卸载器自动删除） |
| 已安装副本功能回归 | 以 `YCCAST_EXE="C://Program Files//YCCastReceiver//YCCastReceiver.exe"` 运行 `tests/test_device_name.py`：**12/12 PASS**（配置预置名称、改名对话框、即时生效、持久化、恢复默认）；同一构建产物（`target/release/YCCastReceiver.exe`）另跑 `tests/acceptance.py`：**23/23 PASS** |
| 卸载（`unins000.exe /VERYSILENT`） | 进程被结束；`C://Program Files\YCCastReceiver` 目录删除；开始菜单文件夹与快捷方式删除；`Run` 值删除；防火墙规则删除；卸载注册表项删除（首次调用因文件占用返回 1，重试一次退出码 0 且清理完整） |
| 残留 | 仅 `%APPDATA%\YCCastReceiver`（用户配置/日志，按设计保留） |

### 10.4 安装包实测（v1.3.0，2027-01-01，`dist\PCCastTool-Rust-Setup-1.3.0.exe`，约 31.4 MB）

| 步骤 | 实测结果 |
| --- | --- |
| 静默安装（覆盖升级） | `/VERYSILENT /SUPPRESSMSGBOXES /NORESTART` 退出码 0，无错误弹窗；装入 `C:\Program Files\YCCastReceiver`：`YCCastReceiver.exe` 923,136 字节（安装包 SHA-256 `9e468279a00e8a8c5d9a16106549cff1e25aa2206746d301f0058772d07a4c05`，31,434,755 字节）、`assets`、`vlc`、`docs`（`README.md` 已含 v1.3.0 授权与顶栏徽标说明）、`unins000.exe` 齐全 |
| 版本与授权核对 | `YCCastReceiver.exe --version` → `PC、工控机、服务器端投屏工具-rust编写 1.3.0`；全新数据目录 `--license-info` 输出 `trial / active=true / days_left=7 / trial_end=2027-01-08 / version=1.3.0` |
| 已安装副本功能回归 | 以 `YCCAST_EXE="C:\Program Files\YCCastReceiver\YCCastReceiver.exe"` 运行 `tests/test_license.py` → **69/69 PASS**（已安装二进制同样通过 CLI、DPAPI 存储、到期锁定门禁、SSDP 静默、一键复制、对话框激活与恢复、顶栏授权徽标点击弹出「本机信息与授权」并完成激活全流程） |
| 卸载（`unins000.exe /VERYSILENT`） | 退出码 0；程序目录、开始菜单分组、防火墙规则（`netsh advfirewall firewall show rule` 无匹配）、`HKCU\...\Run\YCCastReceiver`（查询值不存在）均已清除；`%APPDATA%\YCCastReceiver` 按设计保留 |

### 10.5 安装包实测（v1.3.1，2027-01-01，`dist\PCCastTool-Rust-Setup-1.3.1.exe`，31,436,227 字节）

| 步骤 | 实测结果 |
| --- | --- |
| 安装包与主程序校验 | 安装包 31,436,227 字节，SHA-256 `d6713bf0ca73daff6e232f37b277cb08ce264b288761788bfaa059f46af792da`；`target/release/YCCastReceiver.exe` 924,672 字节，SHA-256 `11ab6084777b915f2fa4c3191a6f6ddd34bace292ac74ad44335c09dd5162b00` |
| 静默安装（覆盖升级 1.3.0 → 1.3.1） | `/VERYSILENT /SUPPRESSMSGBOXES /NORESTART` 退出码 0，无错误弹窗；装入 `C:\Program Files\YCCastReceiver`：`YCCastReceiver.exe` 924,672 字节、`assets`、`vlc`、`docs`（`README.md` 已含 v1.3.1 说明）、`unins000.exe` 齐全；自启项 `HKCU\...\Run\YCCastReceiver` 保持 `"C:\Program Files\YCCastReceiver\YCCastReceiver.exe" --autostart` |
| 版本与授权核对 | `YCCastReceiver.exe --version` → `PC、工控机、服务器端投屏工具-rust编写 1.3.1`；全新数据目录 `--license-info` → `state=trial / active=true / days_left=7 / trial_end=2027-01-08 / version=1.3.1` |
| 已安装副本功能回归 | 以 `YCCAST_EXE="C:\Program Files\YCCastReceiver\YCCastReceiver.exe"` 运行 `tests/test_license.py` → **109/109 PASS**（已安装二进制通过 A CLI/DPAPI、B 锁定页门禁与对话框激活、C 顶栏徽标与对话框「一键复制本页信息」/提示文案、D 试用到期/授权到期/播放中到期后无法投屏全流程） |
| 本机安装保留 | 安装验证后**保留**本机 1.3.1 安装（由 1.3.0 原位覆盖升级），未卸载 |

> 静默安装会自动后台启动一次主程序（`--first-run`）；在已安装副本上跑自动化测试前需先结束该实例（单实例互斥会拦截新的测试实例）。

### 10.6 安装包实测（v1.3.2，2027-01-01，`dist\PCCastTool-Rust-Setup-1.3.2.exe`，31,436,945 字节）

| 步骤 | 实测结果 |
| --- | --- |
| 安装包与主程序校验 | 安装包 31,436,945 字节，SHA-256 `1dc71cf8bbd15ec3b99975fba1f0c68fcfca654c313ccaf8c783f36d984a74b8`；`target/release/YCCastReceiver.exe` 927,232 字节，SHA-256 `dfb4ab460aa132a64a5c2e0fdcb64af6807a649293cada10f3d20b3082b9a3a4` |
| 静默安装（覆盖升级 1.3.1 → 1.3.2） | `/VERYSILENT /SUPPRESSMSGBOXES /NORESTART` 退出码 0，无错误弹窗；装入 `C://Program Files\YCCastReceiver`：`YCCastReceiver.exe` 927,232 字节（与构建产物 SHA-256 一致）、`assets`、`vlc`、`docs`（`README.md` 已含 v1.3.2 说明）、`unins000.exe` 齐全 |
| 版本与授权核对 | `YCCastReceiver.exe --version` → `PC、工控机、服务器端投屏工具-rust编写 1.3.2`；全新数据目录 `--license-info` → `state=trial / active=true / days_left=7 / trial_end=2027-01-08 / version=1.3.2` |
| 已安装副本功能回归 | 以 `YCCAST_EXE="C://Program Files//YCCastReceiver//YCCastReceiver.exe"` 运行 `tests/test_playback_modes.py` → **58/58 PASS**（含 9 项「仅播放当前」结束保护断言：自然播完收起、保护期内 Stop 200 / SetAVTransportURI 701 / Play 701 且不切下一视频、打开主界面解除保护后重新投屏 200）；`tests/test_license.py` → **109/109 PASS** |
| 构建产物回归 | 同一构建产物：`tests/test_playback_cleanup.py` 37/37、`tests/test_device_name.py` 12/12、`tests/test_fullscreen_ui.py` 24/24、`cargo test --release` 23 passed |
| 本机安装保留 | 安装验证后**保留**本机 1.3.2 安装（由 1.3.1 原位覆盖升级），未卸载 |

> 历史版本：v1.0.0 安装包（`YCCastReceiver-Setup-1.0.0.exe`，2026-12-26）同样通过静默安装/卸载与 23/23 验收；v1.1.0 起安装包更名为 `PCCastTool-Rust-Setup-<版本>.exe`（v1.2.0 为 `PCCastTool-Rust-Setup-1.2.0.exe`，v1.3.0 为 `PCCastTool-Rust-Setup-1.3.0.exe`，v1.3.1 为 `PCCastTool-Rust-Setup-1.3.1.exe`，v1.3.2 为 `PCCastTool-Rust-Setup-1.3.2.exe`），覆盖安装时自动清理旧版开始菜单分组「YC投屏接收端」与同名防火墙规则。


> 环境限制说明：本机在自动化会话（受限沙箱）中运行安装器时，**32 位进程无法拉起 64 位程序**（连 `SysWOW64\cmd.exe` 启动 `notepad.exe` 副本都会被拒），因此安装器末尾「立即后台启动」一步在沙箱会话里不会真正拉起进程（但不会报错，自启项已写好，注销/重启或正常双击开始菜单图标即可运行）。在桌面正常双击安装包（不在沙箱里）时 `cmd /c start` 可正常拉起主程序。首次实测时若看到 `CreateProcess 失败；错误代码 87` 弹窗，即旧版脚本启用了 64 位安装模式所致，已在当前脚本中规避。

---

## 11. 可验证验收标准（交付验收清单）

| 编号 | 验收项 | 操作/检查方法 | 通过标准 |
| --- | --- | --- | --- |
| A1 | 安装与卸载 | 双击运行 `dist\PCCastTool-Rust-Setup-1.3.2.exe` 完成安装（或 `/?` 查看静默参数）；确认 `C://Program Files\YCCastReceiver`、开始菜单「PC、工控机、服务器端投屏工具-rust编写」、`HKCU\...\Run\YCCastReceiver`、`netsh advfirewall firewall show rule name="PC、工控机、服务器端投屏工具-rust编写"`；再执行开始菜单里的卸载 | 安装全程无错误弹窗；上述四项均存在/生效；卸载后进程结束、程序目录/开始菜单/自启项/防火墙规则全部清除（配置日志 `%APPDATA%\YCCastReceiver` 保留） |
| A2 | 默认隐藏启动 | 无参数启动或重启电脑登录后观察 | 不弹出主界面，托盘出现图标，任务管理器仅一个 `YCCastReceiver.exe` 且内存约 10–15 MB |
| A3 | 开机自启 | 安装后首次启动，注销/重启 Windows 并登录（或查看 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\YCCastReceiver`） | 无需手动打开即已驻留托盘；注册表值为 `"<安装目录>\YCCastReceiver.exe" --autostart` |
| A4 | 自定义设备名 | 主界面点「修改名称」或托盘菜单「修改投屏显示名称…」输入新名称并保存；浏览器打开 `/description.xml`；手机投屏列表查看；再点「恢复默认」 | 默认显示 **PC投屏工具**；保存后 `friendlyName`、窗口标题、界面文案立即变为新名称并写入 `config.json` 的 `device_name`；空名称被拒绝；「恢复默认」还原 **PC投屏工具** |
| A5 | 手机发现与投屏 | 同一 Wi-Fi 下，手机视频 App 点击 TV/投屏，选择「PC投屏工具」（或自定义名称） | 电脑开始播放画面与声音；界面/托盘显示「正在投屏」 |
| A6 | 播控 | 在主界面或托盘依次执行暂停、继续、拖动进度、音量、静音、停止、播放 | 状态与画面/声音同步变化；停止后子进程退出 |
| A7 | 进度与时长 | 播放一个已知时长视频，拖动/观察进度 | 总时长正确，进度随时间推进；Seek 到目标位置附近并继续播放 |
| A8 | 首帧超时与失败提示 | 用不可达/404 的媒体 URL 投屏 | 按设定次数自动重试；耗尽后主界面/托盘显示对应中文失败原因并可「重试」 |
| A9 | 断线自动重连 | 播放中临时断开网络/关闭媒体服务器 5 s 后恢复 | 状态短暂变为「重连中」后自动恢复播放，位置接近断点而非从头开始 |
| A10 | 正常结束与连播 | 播放到自然结束，或播放中点击停止 | 状态变为已停止/已结束，子进程退出，窗口自动退出全屏并收起回托盘待机（无黑屏/黑框）；重新打开主界面可重播 |
| A11 | 单实例 | 程序已在后台时双击开始菜单快捷方式/再次运行 exe | 不产生第二个进程，已有实例主界面被唤起 |
| A12 | 资源占用 | 空闲 1 分钟后任务管理器查看；播放时查看两个进程 | 空闲内存约 10–15 MB、CPU 接近 0%；播放结束后子进程消失、内存回落 |
| A13 | 端到端自动化 | 启动服务与 `python -m http.server 18080`（在 `testdata` 目录），运行 `python tests/acceptance.py <本机IP> <端口> http://<本机IP>:18080/sample_ff.mp4` | 输出 `RESULT: 23/23 passed`，退出码 0 |
| A14 | GENA 事件 | 运行 `python tests/test_gena.py`（默认连接 192.168.9.102:39780，可按需修改） | 订阅/续订/退订均为 200，播放期间收到多条 `LastChange` 通知，退订后为 0 条 |
| A15 | 真全屏与自动全屏 | 运行 `python tests/test_fullscreen_ui.py`（自动启动本机 HTTP 媒体服务与被测程序） | 输出 `RESULT: 24/24 passed`：播放任务开始自动真全屏、视频窗口占满整屏、默认隐藏控制栏、鼠标移动显示悬浮控制栏、静止约 3 秒自动隐藏、点击控制栏按钮有效、Esc 退出后播放继续 |
| A16 | 播放收起与关闭稳定性 | 运行 `python tests/test_playback_cleanup.py`（自动启动本机 HTTP 媒体服务与被测程序） | 输出 `RESULT: 37/37 passed`：拖动进度条松手不卡死；播放中/全屏/待机点击关闭按钮 1 秒内完成并保持响应；播放结束或停止后自动收起至托盘待机，主窗口与视频宿主均不可见、非全屏且非置顶 |
| A17 | 设备名自定义自动化 | 运行 `python tests/test_device_name.py`（自动启动被测程序并使用独立配置目录） | 输出 `RESULT: 12/12 passed`：配置预置名称规范化、改名对话框、空名称拒绝、`friendlyName`/标题/配置即时同步、恢复默认 |
| A18 | 交互优化自动化（空格键 / 暂停覆盖层 / 播放模式 / 静默收起 / 默认值） | 运行 `python tests/test_playback_modes.py`（自动启动本机 HTTP 媒体服务与被测程序） | 输出 `RESULT: 49/49 passed`：默认 `auto_start=true` 与 `playback_mode=single`；关闭无气泡静默最小化；空格键暂停/恢复、按住重复不触发、待机不触发；暂停中央虚化按钮在全屏/普通窗口均居中显示、全屏时置顶且可点中、点击恢复播放；仅播放当前播完自动收起且不播下一项；循环重播进度回绕；自动下一个切换下一视频 |
| A19 | 加密授权与 7 天试用 | 运行 `python tests/test_license.py`（需本机存在 `D://红果短剧//授权码计算器`，可用 `LICENSE_CALC_DIR` 指定）与 `cargo test --release` | `test_license.py` 输出 `RESULT: 109/109 passed`；单测输出 `23 passed`：首次安装 7 天试用、`license.dat` 为 DPAPI 密文、错机码/篡改/过期授权码被拒绝、到期后 SOAP 705 且 SSDP 静默、一键复制含机器码与 `358167337@qq.com`、对话框一键复制本页信息与提示发送到 `358167337@qq.com`、对话框激活后恢复并可持久化、点击顶栏授权徽标弹出「本机信息与授权」并完成激活；D 部分验证试用到期/授权到期/播放中到期后无法投屏（SSDP 0 回复、705、0 拉流、播放中断） |

---

## 12. 已知限制

- **不支持 AirPlay / Miracast**：iPhone「屏幕镜像」、Windows「投影到此电脑」、安卓无线显示（Miracast）不是 DLNA 协议，无法被本软件接收；也不做整屏镜像，仅接收视频 App 通过 DLNA 推送的媒体 URL。
- **仅支持 DLNA 投屏入口**：部分视频 App（如某些短剧/直播 App）只支持自有投屏协议或私有 SDK，不暴露标准 DLNA MediaRenderer，便不会出现在其列表中；请在手机端确认 App 有 DLNA 投屏能力。
- **DRM / 会员加密视频无法播放**：受 DRM 保护或需要登录 Cookie/私有鉴权的媒体地址，VLC 无法直接拉流，会走 `PLAYBACK` 失败提示。
- **仅同一局域网**：依赖 SSDP 组播（UDP 1900）与手机到电脑的 HTTP 可达；跨网段、开启 AP 隔离/访客网络、部分企业 Wi-Fi 会阻断发现或播放。
- **Windows 防火墙**：未放行 `YCCastReceiver.exe` 时，手机可能搜索不到设备或连不上；请允许专用/域网络入站，或重新运行安装包勾选防火墙任务。
- **播放兼容性由 VLC 3.0.24 决定**：HEVC 10bit、AV1 等能否硬解取决于本机 GPU 与 VLC 版本；硬解失败时 VLC 自动回退软解，高码率 4K 可能需要较强 CPU。
- **播放器内核随包体积**：为兼容常见 MP4/HLS/TS/MKV 等格式，随包保留 VLC 大部分解码/解复用/输出插件（约 107 MB），安装包体积相应较大；运行内存与 CPU 在空闲时不受影响。
- **单播放会话**：同一时刻只服务一个播放器实例；新的 `SetAVTransportURI` 会替换当前投屏。
- **系统要求**：VLC 3.0.24 为 64 位版本，因此仅支持 64 位 Windows 10/11；更老的 Windows 7/8 未验证。
- **授权与机器码**：授权码与本机机器码绑定，重装系统、更换主板或系统盘卷后机器码会变化，需要重新申请授权码；授权为离线校验，不依赖网络，也无法在程序内自助解绑或迁移。

---

## 13. 开发与构建

工程目录：`yc-cast-receiver/`

```text
src/
  main.rs          入口：参数解析、单实例互斥、服务启动、退出清理
  util.rs          常量（APP_NAME / APP_VERSION / DEFAULT_DEVICE_NAME）、设备名校验、XML/URL/时间工具
  config.rs        配置读写与校验（含 device_name 设备名）
  identity.rs      持久 UUID
  autostart.rs     HKCU Run 自启同步
  logging.rs       文件日志与轮转
  upnp.rs          HTTP 服务、description/SCPD、SOAP、GENA 升级
  events.rs        GENA 订阅表与 NOTIFY 发送
  ssdp.rs          SSDP 发现、alive/byebye、网卡监听
  controller.rs    状态机、看门狗、重连、播放子进程管理
  license.rs       离线加密授权：机器码、RSA-2048 验签、DPAPI 存储、7 天试用与状态机、剪贴板
  player_worker.rs 播放子进程：动态加载 libVLC、事件回调、JSON 命令
  win_ui.rs        原生 Win32 窗口、托盘、菜单、输入、全屏、宿主窗口
  ui_paint.rs      GDI 自绘界面与布局、命中测试
  scpd/*.xml       AVTransport / RenderingControl / ConnectionManager 服务描述
assets/            图标（由 tools/gen_icons.py 生成）
vendor/vlc/        便携 VLC 3.0.24 运行时（libvlc.dll、libvlccore.dll、plugins）
tests/             黑盒验收脚本、媒体素材生成器、资源测量、断线/限速测试服务器、授权测试 test_license.py
installer/         Inno Setup 安装脚本 YCCastReceiver.iss
docs/              本说明与 CONFIG.md、界面截图（含 locked.png / license_dialog.png）
```

构建（Windows，Rust GNU 工具链 `stable-x86_64-pc-windows-gnu`）：

```bash
cd yc-cast-receiver
cargo build --release --offline
# 产物：target/release/YCCastReceiver.exe
```

- 仅依赖 crates：`serde_json`、`roxmltree`、`winreg`、`if-addrs`、`socket2`、`time`、`windows-sys`；不使用 C/C++ 构建脚本。
- 图标生成：`python tools/gen_icons.py`（需要 Pillow）。
- 安装包编译：安装 Inno Setup 6/7 后执行 `ISCC.exe installer\YCCastReceiver.iss`，输出到 `dist\PCCastTool-Rust-Setup-1.3.2.exe`。
- 测试素材生成：`python tests/gen_test_avi.py testdata/sample.avi 12` 生成 MJPEG+PCM 的 AVI，再用 ffmpeg 转成 `testdata/sample_ff.mp4`（H.264+AAC）。`testdata/` 为测试产物，不随安装包发布。

---

## 14. 第三方组件与许可

- **VLC media player 3.0.24（Windows 64-bit 便携版）**：随包提供未修改的 `libvlc.dll`、`libvlccore.dll` 及 `plugins` 子集（为减小体积移除了 GUI、可视化、服务发现、推流/封装输出等与视频播放渲染无关的插件目录）；版权与许可文件见安装目录 `vlc\COPYING.txt`、`vlc\AUTHORS.txt`。VLC 主体以 GNU GPL v2+ / LGPL v2.1+ 发布；本软件通过独立子进程与 stdin/stdout 管道调用 libVLC，不静态链接 VLC 代码。
- **本项目代码**：MIT License（见 `Cargo.toml`、`LICENSE`）。
- **软件本体与授权**：客户端源码按 MIT 许可公开；已编译发行的安装包自 v1.3.0 起采用「首次安装免费试用 7 天 + 离线授权码」模式，试用到期后需向 Work Buddy 服务提供方或 `358167337@qq.com` 申请本机授权码方可继续使用；授权为离线校验，软件内无内购支付、无联网订阅校验（详见 `docs/LISTING.md`）。

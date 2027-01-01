<div align="center">
<img src="assets/app.png" width="96" alt="PC、工控机、服务器端投屏工具-rust编写">

# PC、工控机、服务器端投屏工具-rust编写 · YCCastReceiver

**极致性能、不打扰的 Windows 原生 DLNA 投屏接收端 —— 面向 PC、工控机、服务器场景。**

0.9 MB 单文件 · 启动约 86 ms 就绪 · 空闲 11 MB 内存 / 0.08% CPU · 无弹窗、无广告、不抢焦点、无后台干扰

[![Rust](https://img.shields.io/badge/Rust-native%20Win32-DEA584?logo=rust&logoColor=white)](#性能是怎么做到的)
[![Windows](https://img.shields.io/badge/Windows-10%20%2F%2011%20x64-0078D4?logo=windows)](#系统要求)
[![exe](https://img.shields.io/badge/exe-0.9%20MB-brightgreen)](#实测数据)
[![Idle](https://img.shields.io/badge/idle-11%20MB%20%C2%B7%200.08%25%20CPU-brightgreen)](#实测数据)
[![Acceptance](https://img.shields.io/badge/acceptance-23%2F23%20PASS-success)](#实测数据)
[![Fullscreen](https://img.shields.io/badge/fullscreen%20UI-24%2F24%20PASS-success)](#实测数据)
[![Auth](https://img.shields.io/badge/auth-7--day%20trial%20%2B%20offline%20RSA-blue)](#加密授权与免费试用)
[![License](https://img.shields.io/badge/license-MIT-blue)](LICENSE)

[下载安装包](https://github.com/SZB3581/yc-cast-receiver/releases/latest) · [完整使用手册](docs/README.md) · [配置说明](docs/CONFIG.md) · [上架与收费说明](docs/LISTING.md)

</div>

---

手机视频 App 点「TV / 投屏」，在设备列表里选中 **「PC投屏工具」**（默认显示名称，可在主界面「修改名称」或托盘菜单「修改投屏显示名称…」改成自己喜欢的名字，如「会议室大屏」「工控机 01」），视频的画面和声音就投到电脑上播放。软件实现标准 **DLNA / UPnP MediaRenderer**（AVTransport + RenderingControl + ConnectionManager + SSDP + GENA），用 **Rust 直接调 Win32 API** 写成：只有一个 0.9 MB 的 exe，没有浏览器内核、没有运行时、没有服务、没有驱动。

## 两大卖点

### 一、极致性能：低延迟 · 流畅稳定 · 资源占用低

| 维度 | 代码里怎么做 | 怎么验证结果 |
| --- | --- | --- |
| **低延迟** | 启动即绑定 `1900`（SSDP）与 `39780`（HTTP）；收到 `M-SEARCH` 立即单播回应；播放时手机与电脑**本地直连拉流**，不经云端中转；播控指令由主进程经管道直达播放子进程 | `tests/measure.py`：进程创建 → HTTP 就绪 **约 86 ms**、SSDP 就绪 **约 87 ms** |
| **流畅稳定** | 播放交给独立子进程里的 libVLC（硬解默认开、失败由 VLC 回退软解）；看门狗每 **250 ms** 检查首帧超时（20 s）、卡顿无进展（12 s）、子进程异常退出、点播流提前结束，触发**自动重连**（默认 3 次，退避 300 ms–15 s）并从断点续播；耗尽后给出中文失败原因和「重试」 | `tests/flaky_server.py` 断线重连测试；`tests/acceptance.py` 播控/错误码 **23/23 PASS** |
| **资源占用低** | 空闲时**不加载播放内核**，只保留 Win32 消息循环 + SSDP/HTTP 线程 + 250 ms 轻量看门狗；停止 / 播完 / 出错立刻结束播放子进程；`opt-level="s"` + LTO + `panic="abort"` + `strip` | `tests/measure.py`：主程序 **0.9 MB**；空闲工作集 **11.0 MB** / 私有 **3.2 MB** / **0.08%** 单核 CPU；停止 1.5 s 后回落到 **约 12.3 MB** |
| **轻量实现** | 仅 7 个直接依赖 crate（`serde_json`、`roxmltree`、`winreg`、`if-addrs`、`socket2`、`time`、`windows-sys`），没有 GUI 框架、网络框架或异步运行时 | `Cargo.toml`、`Cargo.lock` |

### 二、不打扰：无弹窗 · 无广告 · 不抢焦点 · 无后台干扰

| 体验 | 代码里怎么做 | 怎么验证 |
| --- | --- | --- |
| **无弹窗** | 默认隐藏运行，只在托盘留一个图标；全仓库仅 `src/main.rs` 一处 `MessageBoxW`，只在启动致命错误（如端口被占）时出现；安装后首次就绪、手动最小化到托盘各提示一次**托盘气泡**（`NIF_INFO`，并带 `NIIF_RESPECT_QUIET_TIME`，系统免打扰时段自动静音） | 搜 `MessageBoxW` 仅 1 处；`win_ui.rs` `balloon_locked` |
| **无广告、无账号、无遥测** | 没有登录、埋点、推广位、自动更新检查；授权为**离线**校验（授权码 RSA-2048 签名，公钥内置，不联网、不联网激活），唯一的对外连接是 GENA 事件通知——只发给你/投屏端自己订阅的回调地址 | `src/license.rs`（公钥验签，无私钥）；`src/events.rs`（`NOTIFY` 订阅表）；全仓库无 HTTP 客户端依赖 |
| **不抢焦点** | 开机自启、空闲待命、后台播放时都不显示窗口、不激活、不闪任务栏；`SetForegroundWindow` 只出现在：用户打开界面、进入/退出全屏、右键托盘菜单（系统要求弹出菜单前需前台） | `win_ui.rs`：`ghost_show_locked`（离屏 `-32000` 待命）；`SetForegroundWindow` 全部 5 处调用点均属上述场景 |
| **无后台干扰** | 空闲时**不扫描硬盘、不建媒体库、不转码、不录屏、不碰麦克风/摄像头、不轮询磁盘**；不注册 Windows 服务、不装驱动、不改默认播放器与文件关联；自启项只有当前用户的 `HKCU\...\Run` 一条，托盘菜单可一键关闭 | 看门狗每 250 ms 只做内存比较；安装器只写程序目录、开始菜单、自启项与两条防火墙规则 |
| **不多开** | 命名互斥量单实例，重复启动只唤起已有实例 | `src/main.rs` 互斥量 |
| **卸载干净** | 卸载器结束进程，删除程序目录、开始菜单、自启项、防火墙规则、卸载注册表项；配置与日志留在 `%APPDATA%\YCCastReceiver`（可手动删） | `installer/YCCastReceiver.iss` |

> 一句话：**空闲时它只是一个 11 MB、0.08% CPU 的托盘进程**——播放内核根本没加载，没有隐藏窗口在干活，也没有后台线程在扫盘。

## 实测数据

测试机：HP Z420 工作站，Windows 10 企业版 2016 LTSB（build 14393）x64，24 逻辑核。数值受 CPU、网卡、视频码率与分辨率影响，用于确认量级；全部可用 `tests/measure.py` 复测。

| 指标 | 实测值 |
| --- | --- |
| 主程序体积 | 927,232 字节（约 0.9 MB，已 strip） |
| 启动 → HTTP 就绪 | 约 86 ms |
| 启动 → SSDP 就绪 | 约 87 ms |
| 空闲内存（启动 3 s 后） | 工作集 11.0 MB / 私有 3.2 MB |
| 空闲 23 s 后内存 | 工作集 11.1 MB / 私有 3.3 MB（无增长） |
| 空闲 CPU（20 s 平均） | 约 0.08% 单核 |
| 空闲线程 / 句柄 | 8 / 约 136 |
| 播放时内存（父 + VLC 子进程） | 12.3 MB + 103.4 MB ≈ 116 MB |
| 播放 CPU（640×360 H.264 + AAC，硬解） | 约 3.0% 单核（子进程） |
| 停止 1.5 s 后 | 子进程退出，父进程回落约 12.3 MB / 3.5 MB 私有 |
| 安装包 | 约 31 MB（lzma2 压缩，内含便携 VLC），文件名 `PCCastTool-Rust-Setup-1.3.2.exe` |
| 端到端黑盒验收 | **23 / 23 PASS** |
| 设备名称自定义（改名 / 校验 / 持久化 / 即时生效） | **12 / 12 PASS** |
| 全屏交互测试 | **24 / 24 PASS** |
| 播放收起与关闭稳定性 | **37 / 37 PASS** |
| 交互优化（空格键 / 暂停覆盖层 / 播放模式 / 静默收起 / 仅播放当前防自动连播） | **58 / 58 PASS** |
| 加密授权与 7 天试用（CLI / DPAPI 存储 / 到期门禁 / 一键复制 / 对话框激活 / 顶栏徽标与对话框「一键复制本页信息」 / 到期后无法投屏端到端） | **109 / 109 PASS** |
| 单元测试（授权验签 / 状态机 / 配置 / 协议） | **23 / 23 PASS** |
| 安装 → 使用 → 卸载全流程 | 通过（正常流程无错误弹窗，清理完整） |

## 界面

| 空闲（默认隐藏，从托盘打开） | 播放中 |
| --- | --- |
| <img src="docs/screenshots/idle.png" width="420" alt="空闲界面"> | <img src="docs/screenshots/playing.png" width="420" alt="播放界面"> |

授权到期 / 失效时的锁定页与「本机信息与授权」对话框（`tests/test_license.py` 与 `tools/capture_license_screenshots.py` 复现）：

| 授权到期锁定页（整页提示） | 本机信息与授权（输入授权码） |
| --- | --- |
| <img src="docs/screenshots/locked.png" width="420" alt="授权到期锁定页"> | <img src="docs/screenshots/license_dialog.png" width="300" alt="本机信息与授权对话框"> |

界面只有一屏：顶部状态胶囊、设备名「PC投屏工具」（默认，可点右侧「修改名称」随时修改）、播放模式选择、投屏三步指引、进度条和播放控制。视觉语言参考苹果 iPhone 官网：`#F5F5F7` 浅灰留白底、纯白圆角卡片、发丝线分隔、深色渐变舞台配柔光与蓝色渐变胶囊主按钮；窗口缩小时自动收起侧栏并等比缩放，最小 860×590 仍完整可用。**默认开机自启，默认播放模式为「仅播放当前投屏视频」**（播完自动收起至托盘待机，并在 8 秒保护期内忽略控制端自动下发的连播/自动播放请求）。支持 `F11` 全屏、`Esc` 退出全屏、`空格` 播放/暂停（仅在播放/暂停中生效，焦点在输入框等可编辑控件时不响应，按住不放不会连续切换）；暂停时画面中央显示带虚化背景的播放按钮，点击即可恢复；关闭按钮静默隐藏到托盘，不弹提示。**平时你根本看不到它。**

**全屏交互（参考抖音电脑版）**：投屏播放一开始就**自动进入真全屏**——画面铺满整个显示器，不保留底部控制区占位；全屏默认只显示画面，**移动鼠标时才浮出底部控制栏，鼠标静止 3 秒自动隐藏**（`FS_IDLE_HIDE_MS = 3000`）。中途 `Esc` / `F11` /「退出全屏」回到窗口播放后，本次播放不再自动全屏；**播放结束或停止播放后自动退出全屏并完全收起回托盘待机**（无论投屏前主窗口是否打开，都不保留黑屏/黑框/空窗口，不置顶、不抢焦点）。关闭按钮与拖动进度/音量均已消除同步消息重入死锁，关闭及时完成、界面不卡死；主进程异常退出时由 Job 对象自动回收播放子进程，不留孤儿窗口。由 `tests/test_fullscreen_ui.py`（24/24）与 `tests/test_playback_cleanup.py`（37/37）用 Win32 API 逐项断言。

## 加密授权与免费试用

首次安装后自动开始 **7 天免费试用**（试用期内全部功能可用）。试用到期、授权到期或授权失效后，**必须重新授权才能继续使用投屏功能**：

- **锁定页**：主窗口自动显示整页授权提示（不会进入全屏），包含大字号的**本机机器码**、软件版本、设备名称、当前状态、联系邮箱，以及文案「请联系 Work Buddy 服务提供方，或发送邮件至 358167337@qq.com，获取本机专属授权码」。
- **一键复制**：点击「一键复制申请信息」把以下模板写入剪贴板（含机器码、版本、设备名、状态、收件邮箱），直接粘贴到邮件或聊天窗口发送即可；按钮会短暂变为「已复制申请信息」。
- **输入授权码激活**：三个入口任选其一——锁定页次按钮「输入授权码激活」、托盘菜单「输入授权码激活… / 授权信息」、**普通界面顶栏的授权徽标**（「试用剩余 N 天」或「已授权 · 至 YYYY-MM-DD」，点击即弹出「本机信息与授权」对话框）。对话框内列出本机机器码、当前授权状态、设备名称与软件版本，并提供授权码输入框；左下角「**一键复制本页信息**」把机器码、版本、设备名、授权状态与收件邮箱一次写入剪贴板（按钮短暂变为「已复制本页信息」），底部提示「申请授权码：点击「一键复制本页信息」，复制内容发送到邮箱 358167337@qq.com；授权码由 Work Buddy 服务提供方 通过该邮箱发送。」；粘贴授权码后立即离线验签（可粘贴含换行的整封邮件内容），成功即恢复投屏功能并自动恢复 SSDP 通告，失败在对话框内给出中文原因（格式错误 / 签名校验失败 / 与本机不匹配 / 已过期）且不影响原状态。
- **锁定时被禁止的行为**：所有 UPnP 控制动作（`SetAVTransportURI` / `Play` 等）返回标准 SOAP Fault **705 `Transport is locked`**；SSDP 停发 `alive`、发送 `byebye`、不回应 `M-SEARCH`（手机搜索不到该设备）；`/description.xml` 等只读描述仍可访问；空格键/F11 不响应；运行中到期（跨天或跨过试用截止时刻）会立即退出全屏、停止当前播放并切到锁定页，托盘提示一次气泡。`tests/test_license.py` D 部分对三种情形做端到端验证：**试用到期**、**授权到期**、**播放中到期**——到期后 SSDP 0 回复、`Play`/`SetAVTransportURI`/`GetTransportInfo` 均返回 705、媒体服务器 0 次拉流（正在播放的流立即中断且不再续拉），确认到期后用户无法投屏。
- **授权码格式**（与 `D:\红果短剧\授权码计算器` 完全一致）：`ACPAY1.<payload_b64url>.<signature_b64url>`，`payload = <机器码>|<YYYYMMDD>`，RSA-2048 PKCS#1 v1.5 + SHA-256 签名；程序内置公钥，仅做验签，**不包含私钥**。
- **机器码**：`SHA-256(MachineGuid|C 盘卷序列号|COMPUTERNAME|PROCESSOR_IDENTIFIER)` 前 20 位大写十六进制，5 位一组（如 `B3DFC-B9A0C-B628E-8C772`）；重装系统/换主板/换系统盘卷会变化，需重新申请。
- **存储与防重置**：试用起始时间、最近运行时间与授权码保存在数据目录的 `license.dat`，用 **Windows DPAPI（当前用户）** 加密；默认数据目录下同时把首次运行时间镜像到 `HKCU\Software\YCCastReceiver\InstallStamp`（删除/损坏 `license.dat` 不会重置试用）。判定时间取「当前时间」与「历史最大运行时间」的较大者，**回拨系统时间不会延长试用或恢复授权**。
- **命令行**（不建窗口，便于运维与自动化）：
  ```bat
  YCCastReceiver.exe --license-info               :: 输出 JSON：机器码、状态、剩余天数、到期日、版本
  YCCastReceiver.exe --activate "ACPAY1.xxx.yyy"  :: 校验并写入授权码；成功退出码 0，失败退出码 2 并返回中文原因
  ```
  `--license-info` 的 `state` 取值：`trial`（试用中）/ `licensed`（已授权）/ `expired_trial`（试用到期）/ `expired_license`（授权到期）/ `invalid_license`（授权失效）。

| 状态 | 界面 / 托盘表现 |
| --- | --- |
| 试用中 | 顶栏绿色描边徽标「试用剩余 N 天」（可点击，弹出「本机信息与授权」）；正常使用 |
| 已授权 | 顶栏徽标「已授权 · 至 YYYY-MM-DD」（可点击，弹出「本机信息与授权」）；正常使用 |
| 试用到期 / 授权到期 / 授权失效 | 顶栏红色「未授权」胶囊；整页锁定页；托盘提示「未授权 · 试用已到期，点击激活」等 |

## 安装与使用

### 1. 安装

到 [Releases](https://github.com/SZB3581/yc-cast-receiver/releases/latest) 下载 `PCCastTool-Rust-Setup-1.3.2.exe` 双击安装（需要管理员权限，用于写入 `Program Files` 与添加防火墙规则）。安装完即写入当前用户自启项，并默认放行专用/域网络防火墙；之后每次登录 Windows 它都自动在后台待命。

静默安装：

```bat
PCCastTool-Rust-Setup-1.3.2.exe /VERYSILENT /SUPPRESSMSGBOXES /NORESTART /DIR="D:\Apps\YCCastReceiver" /LOG="%TEMP%\yccast_setup.log"
```

安装器基于 Inno Setup 7.1.1 打包；在 Windows 10 1607 上保持 32 位安装模式，规避该版本 64 位模式的 `CreateProcess 错误 87`。**无需单独安装 VLC、.NET 或 VC 运行库。**

### 2. 投屏

1. 手机和电脑连接**同一个 Wi‑Fi / 局域网**（路由器不要开 AP 隔离 / 访客隔离）。
2. 手机打开视频 App 播放任意视频，点播放器上的 **TV / 投屏**。
3. 在设备列表里选择 **「PC投屏工具」**（或你改过的名字）——电脑立即开始播放画面和声音，并自动进入真全屏。

需要手动控制时，点任务栏右下角托盘图标打开主界面：暂停/继续、停止、拖动进度、音量、静音、全屏、重试。

> **不支持 AirPlay / Miracast**：iPhone 的「屏幕镜像」是 AirPlay，Windows「投影到此电脑」和安卓无线显示是 Miracast，都不是 DLNA。本软件只做 DLNA MediaRenderer，接收视频 App 推送的媒体地址；iPhone 请在视频 App 内找它自带的 DLNA 投屏入口。

### 3. 卸载

开始菜单 →「PC、工控机、服务器端投屏工具-rust编写」→「卸载 PC、工控机、服务器端投屏工具-rust编写」，或「设置 → 应用」。卸载会结束进程并清掉程序目录、开始菜单、自启项、防火墙规则；`%APPDATA%\YCCastReceiver`（配置与日志）按设计保留。

## 功能一览

- 标准 DLNA/UPnP MediaRenderer：SSDP 发现（`239.255.255.250:1900`）、设备描述、AVTransport / RenderingControl / ConnectionManager 服务、GENA 事件订阅与 `LastChange` 通知
- 播控：播放 / 暂停 / 继续 / 停止 / 拖动进度（`Seek`）/ 音量 / 静音 / 重试；UPnP 标准错误码（401 / 402 / 701 / 710 / 711 / 714 / 720）
- 音视频同步由 libVLC 统一解复用、解码与输出；硬解默认开启（`--avcodec-hw=any`），失败由 VLC 回退软解；启用 `--drop-late-frames` / `--skip-frames` 防积压
- 断线自动重连：首帧超时、卡顿无进展、播放进程异常退出、点播流异常提前结束均触发重连；从断点续播，按次数退避，耗尽后给出中文失败原因并可在托盘/界面点「重试」
- 可自定义设备名 **「PC投屏工具」**（默认）：主界面点「修改名称」或托盘菜单「修改投屏显示名称…」即可改名（1–24 个字符，去除首尾/多余空白），保存后写入 `config.json`，设备描述 `friendlyName`、窗口标题、托盘提示与界面文案立即同步，无需重启；也可直接编辑 `config.json` 的 `device_name` 字段（旧字段 `friendly_name` 已弃用，出现时记告警并忽略）
- 多网卡：每张有效 IPv4 网卡各自收发 SSDP，并在各自网卡上通告
- 回环地址改写：手机误把 `127.0.0.1` / `localhost` 媒体地址发给电脑时，自动改写为手机来源 IP
- 播放结束收尾（仅播放当前）：视频自然播完或控制端在片尾 3 秒内停止时，立即关闭播放页并收起至托盘待机，并开启 8 秒结束保护——期间拒绝控制端自动下发的 `SetAVTransportURI` / `Play` / `Next`（SOAP 701），`Stop` 仍返回 200；Loop / AutoNext 模式不受影响
- 播放模式三种，可在侧栏或托盘菜单「播放模式」即时切换并持久化到 `config.json` 的 `playback_mode`：**仅播放当前投屏视频**（默认，播完自动收起至托盘待机，忽略控制端预置的下一项；播完后 8 秒内拦截控制端自动下发的下一视频/自动播放请求，避免 App 自动连播，打开主界面、点击暂停/重试或切换模式即解除）/ **循环播放当前投屏视频** / **自动播放下一个视频（当前模式）**（有下一项则连播，没有则收起）
- 暂停覆盖层：暂停时在画面中央显示抓取当前画面并做盒模糊的虚化圆形播放按钮（置顶分层弹窗、不抢焦点，点击命中真实屏幕位置），恢复播放即隐藏
- 空格键切换播放/暂停：仅 `Playing / Buffering / Paused` 阶段生效；忽略按住不放的自动重复；键盘焦点在输入框/组合框等可编辑区域时不响应（重命名对话框拥有独立模态消息循环，空格只进入其编辑框）
- 离线加密授权：首次安装免费试用 7 天；到期/失效后锁定投屏并显示授权页（本机机器码、状态、Work Buddy 服务提供方与 `358167337@qq.com`），支持「一键复制申请信息」与「输入授权码激活」；**普通界面顶栏的授权有效期徽标（「试用剩余 N 天」/「已授权 · 至 YYYY-MM-DD」）可点击，弹出「本机信息与授权」对话框**（查看本机机器码与授权状态、**一键复制本页信息**、直接输入授权码）；RSA-2048 验签、DPAPI 加密 `license.dat`、注册表镜像防重置、防回拨时间；命令行 `--license-info` / `--activate`
- 单实例、默认开机自启、原生托盘菜单（打开界面 / 修改投屏显示名称… / 输入授权码激活… / 暂停继续 / 停止 / 播放模式 / 重连开关 / 自启开关 / 硬解开关 / 配置目录 / 日志 / 退出）
- 托盘与主界面全中文提示，含「找不到设备」排障指引

完整协议、端口、配置项与验收清单见 [docs/README.md](docs/README.md) 与 [docs/CONFIG.md](docs/CONFIG.md)。

## 性能是怎么做到的

```text
┌──────────────── 常驻进程（仅 0.9 MB，空闲约 11 MB）────────────────┐
│  Rust + Win32 API + GDI 自绘，无浏览器内核、无运行时、无服务、无驱动   │
│                                                                     │
│  主线程（消息循环 / 托盘 / 窗口）                                    │
│  SSDP 线程（每张网卡一个 UDP 1900 套接字，60 s 一次 alive）          │
│  HTTP 线程（单端口 39780：description / SCPD / SOAP / GENA）         │
│  看门狗（250 ms 一次轻量检查；空闲时只比较几个整数）                 │
│                                                                     │
│  空闲 = 以上几个线程 + 约 11 MB 内存，不加载 libVLC                  │
└─────────────────────────────────────────────────────────────────────┘
                    │ 只有收到 Play 才启动子进程（JSON 行协议）
                    ▼
┌──── 播放子进程 YCCastReceiver.exe --player-worker（按需，用完即退）────┐
│  动态 LoadLibrary libVLC 3.0.24（随包 vendor/vlc，约 107 MB 在磁盘上）  │
│  拉流 → 解码（硬解优先）→ 视频直接画到宿主窗口 + 音频输出              │
└─────────────────────────────────────────────────────────────────────┘
```

- **0.9 MB 怎么来的**：没有 GUI 框架、网络框架与异步运行时；窗口、托盘、套接字、HTTP 解析全部直接调 Win32 API，7 个直接依赖，release 开 LTO + `opt-level="s"` + `strip` + `panic="abort"`。
- **为什么内存只有 11 MB**：空闲时 VLC 完全不存在——不是「隐藏窗口」也不是「暂停」，是进程都没有；停止 / 播完 / 失败立刻终止子进程。
- **为什么启动 86 ms**：没有解压、没有运行时初始化、没有自检扫描；启动即绑定 1900 / 39780，UI 线程只建窗口与托盘。
- **为什么 CPU 约 0.08%**：没有轮询硬盘、没有后台更新；250 ms 看门狗空闲时只检查几个状态值。
- **为什么说它不打扰**：常驻部分只做两件事——回 SSDP 的 `M-SEARCH`、接 SOAP 的播放请求；其余时间在等消息。

## 系统要求

| 项目 | 说明 |
| --- | --- |
| 系统 | Windows 10 / 11 x64（在 **Windows 10 企业版 2016 LTSB build 14393** 实机验证） |
| 网络 | 手机与电脑同一局域网；跨网段 / NAT / AP 隔离下 SSDP 组播无法发现 |
| 权限 | 仅安装时需要管理员；日常运行不需要 |
| 依赖 | 无（VLC 3.0.24 便携运行时已随包 / 随安装包提供） |
| 磁盘 | 安装约 107 MB，其中 106 MB 是便携 VLC 插件（空闲不加载） |

## 已知限制

- 只支持 **DLNA / UPnP 投屏**：不支持 AirPlay、Miracast、整屏镜像；部分视频 App 没有 DLNA 投屏入口，也就不会出现在其列表中。
- **DRM / 会员加密 / 需要登录 Cookie 的媒体地址**无法播放，会提示失败原因。
- **必须同一网段**：手机连在上级路由 / 光猫的另一个网段时，NAT 不转发 SSDP 组播，也访问不到电脑通告的内网地址，因此无法投屏。
- **单播放会话**：同一时刻只服务一个播放器，新的 `SetAVTransportURI` 会替换当前投屏。
- 播放兼容性由 **VLC 3.0.24** 决定（HEVC 10bit、AV1 等取决于本机 GPU 与 VLC）；4K 高码率流硬解失败时回退软解，可能需要较强 CPU。
- 仅 64 位 Windows 10/11；Windows 7/8 未验证。

## 构建与测试

需要 Rust GNU 工具链（`stable-x86_64-pc-windows-gnu`）与 64 位 Windows。仓库已包含 `vendor/vlc` 便携运行时，**无需联网下载 VLC**。

```bash
cargo build --release --offline
# 产物：target/release/YCCastReceiver.exe（约 0.9 MB）
```

安装包：安装 Inno Setup 7 后执行 `ISCC.exe installer/YCCastReceiver.iss`，输出到 `dist/PCCastTool-Rust-Setup-1.3.2.exe`。

测试（Python 3 + Pillow + psutil；命令里的 `192.168.9.102` 是测试机局域网 IP，换成你本机的网卡 IP）：

```bash
# 1) 生成测试视频（MJPEG+PCM AVI；sample_ff.mp4 用 ffmpeg 转 H.264+AAC）
python tests/gen_test_avi.py testdata/sample.avi 12

# 2) 启动本机媒体服务（在 testdata 目录）
python -m http.server 18080

# 3) 端到端黑盒验收（设备描述 / SCPD / SSDP / SOAP 播控 / 错误码）
python tests/acceptance.py 192.168.9.102 39780 http://192.168.9.102:18080/sample_ff.mp4
# → RESULT: 23/23 passed

# 4) 全屏交互（真全屏铺满 / 控制栏默认隐藏 / 鼠标移动显示 / 静止 3 s 隐藏 / Esc 退出）
python tests/test_fullscreen_ui.py
# → 24/24 passed

# 5) 播放结束/停止自动收起（无残留黑框）、拖动与关闭按钮不卡死回归
python tests/test_playback_cleanup.py
# → 37/37 passed

# 6) GENA 事件订阅 / 续订 / 退订
python tests/test_gena.py

# 7) 投屏显示名称自定义（配置读取 / 主界面改名对话框 / 即时生效 / 持久化 / 恢复默认）
python tests/test_device_name.py
# → 12/12 passed

# 8) 资源占用测量（启动耗时 / 空闲内存 / 播放 / 停止回落）
python tests/measure.py

# 9) 交互优化（关闭无气泡、暂停覆盖层、播放模式与播完收起、空格键、默认值）
python tests/test_playback_modes.py
# → 58/58 passed

# 10) 加密授权与 7 天试用（CLI/DPAPI/状态机/锁定门禁/SSDP 静默/一键复制/对话框激活与一键复制本页信息/顶栏徽标点击/到期后无法投屏端到端）
#     需本机存在 D:\红果短剧\授权码计算器（含私钥，仅测试签发用；可用 LICENSE_CALC_DIR 覆盖）
python tests/test_license.py
# → 109/109 passed

# 单元测试（含 SHA-256/Base64URL/验签/过期/篡改/错机码/试用 7 天/防回拨/申请文案）
cargo test --release
# → 23 passed
```

`tests/` 还包含：限速且可断线的 HTTP 服务器 `flaky_server.py`（断线重连测试）、SOAP 客户端 `dlna_client.py`。

## 目录结构

```text
src/
  main.rs           入口：参数解析、单实例互斥、服务启动、看门狗、退出清理
  util.rs           常量（APP_NAME、DEFAULT_DEVICE_NAME = "PC投屏工具"、APP_VERSION）、设备名校验、XML/URL/时间工具
  config.rs         配置读写与校验（含 device_name 设备名，默认 PC投屏工具）
  identity.rs       持久 UUID（设备 UDN）
  autostart.rs      HKCU Run 自启同步
  logging.rs        文件日志与 2 MB 轮转
  upnp.rs           HTTP 服务、description/SCPD、SOAP、GENA 升级
  events.rs         GENA 订阅表与 NOTIFY 发送
  ssdp.rs           SSDP 发现、alive/byebye、逐网卡监听
  controller.rs     状态机、看门狗、重连、播放子进程管理
  license.rs        离线加密授权：机器码、RSA-2048 验签、DPAPI 存储、7 天试用与状态机、剪贴板
  player_worker.rs  播放子进程：动态加载 libVLC、事件回调、JSON 命令
  win_ui.rs         原生 Win32 窗口、托盘、菜单、输入、全屏
  ui_paint.rs       GDI 自绘界面与命中测试
  scpd/*.xml        AVTransport / RenderingControl / ConnectionManager 描述
assets/             应用图标（tools/gen_icons.py 生成）
docs/               使用手册、配置说明、界面截图
installer/          Inno Setup 安装脚本
tests/              黑盒验收、全屏交互、GENA、断线重连、资源测量、授权测试（test_license.py）
vendor/vlc/         VLC 3.0.24 便携运行时（libvlc.dll、libvlccore.dll、plugins 子集）
tools/              图标生成与界面截图脚本（gen_icons.py / capture_screenshots.py / capture_license_screenshots.py）
```

## 版本与上架信息

- 当前版本：**v1.3.2**（应用名：PC、工控机、服务器端投屏工具-rust编写；主程序 `YCCastReceiver.exe`；安装包 `PCCastTool-Rust-Setup-1.3.2.exe`）
- 版本核对：`YCCastReceiver.exe --version > ver.txt`，输出 `PC、工控机、服务器端投屏工具-rust编写 1.3.2`
- 授权：首次安装免费试用 7 天，到期后需联系 Work Buddy 服务提供方或 `358167337@qq.com` 获取本机授权码；`YCCastReceiver.exe --license-info` 可查看本机机器码与授权状态
- 设备名称：默认 `PC投屏工具`，可自定义（`config.json` → `device_name`，或主界面/托盘改名）
- 上架与收费说明（收费范围、计费方式、交付内容、额外费用、运行条件、权限与数据用途、更新记录）：见 [docs/LISTING.md](docs/LISTING.md)

## 许可与第三方组件

- 本项目原创代码：**MIT License**（见 [LICENSE](LICENSE)）。
- 随仓库 / 安装包分发的 **VLC media player 3.0.24**（Windows 64 位便携版，未修改的 `libvlc.dll`、`libvlccore.dll` 及 `plugins` 子集，见 `vendor/vlc/COPYING.txt`、`AUTHORS.txt`）以 GNU GPL v2+ / LGPL v2.1+ 发布。本软件通过独立子进程和标准输入输出管道调用 libVLC，不静态链接 VLC 代码；VLC 源码见 [videolan.org](https://www.videolan.org/vlc/)。
- 为减小体积，便携 VLC 移除了 GUI、可视化、服务发现、推流封装输出等与本地视频渲染无关的插件目录。

---

<div align="center">
<sub>如果它正好解决了你的投屏需求，欢迎点个 Star。</sub>
</div>

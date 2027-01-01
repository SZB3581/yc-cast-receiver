# 配置说明（config.json）

配置文件路径：`%APPDATA%\YCCastReceiver\config.json`（可用 `--config-dir <目录>` 改为 `<目录>\config.json`）。

- 首次启动自动生成默认配置；JSON 语法无效时会备份为 `config.json.invalid` 并使用默认值重启（不会覆盖坏文件之外的其它数据）。
- 修改配置后：托盘菜单「退出」再启动程序；或重新登录 Windows（自启）。
- 界面/托盘里的开关（断线自动重连、开机自动启动、硬件解码加速）会回写本文件。
- 设备名称由 `device_name` 配置（默认「PC投屏工具」）；也可在主界面点「修改名称」或托盘菜单「修改投屏显示名称…」修改，保存时会回写本字段。旧字段 `friendly_name` 已弃用，出现时忽略并记录告警。

## 配置项

| 字段 | 类型 | 默认值 | 取值/范围 | 说明 |
| --- | --- | --- | --- | --- |
| `device_name` | 字符串 | `PC投屏工具` | 1–24 个字符 | 投屏显示名称：写入设备描述 `friendlyName`，并同步窗口标题、托盘提示与界面文案；保存/启动时去除首尾空白、合并连续空白、剔除控制字符，为空或超长则回退为默认值并记录告警。修改后立即生效，无需重启 |
| `http_port` | 整数 | `39780` | 1024–65535 | HTTP 服务首选端口；若被占用自动尝试后续最多 20 个端口（日志会记录实际端口，界面显示实际地址）。修改后需在防火墙放行实际端口 |
| `advertise_interval_secs` | 整数 | `60` | 10–600 | SSDP `ssdp:alive` 广播间隔（秒）；越短越易被发现，流量略增 |
| `media_open_timeout_secs` | 整数 | `20` | 5–120 | 从启动播放到收到首帧（playing）的最长等待；超时判定 `TIMEOUT` 并进入重连 |
| `stall_timeout_secs` | 整数 | `12` | 4–120 | 播放中超过该秒数没有任何时间推进即判定卡死（`STALL`）并重连；网络慢可调大 |
| `reconnect_enabled` | 布尔 | `true` | true/false | 断线/超时/进程退出后是否自动重连 |
| `reconnect_max_attempts` | 整数 | `3` | 0–10 | 单次故障最多连续重连次数；耗尽后进入「播放失败」并给出中文提示 |
| `reconnect_delay_ms` | 整数 | `1200` | 300–15000 | 首次重连等待毫秒；第 n 次等待为 `delay × n`（上限 15 s） |
| `network_caching_ms` | 整数 | `1200` | 200–8000 | VLC 网络缓冲（毫秒）；无线不稳定可调到 2000–3000 |
| `hardware_decode` | 布尔 | `true` | true/false | 启用 VLC 硬件解码（`--avcodec-hw=any`）；失败由 VLC 回退软解。关闭后完全软解 |
| `auto_start` | 布尔 | `true` | true/false | 是否写入当前用户开机自启（`HKCU\Software\Microsoft\Windows\CurrentVersion\Run\YCCastReceiver = "<exe>" --autostart`）；false 时删除该值 |
| `volume` | 整数 | `80` | 0–100 | 初始音量（每次播放启动时传给播放子进程） |
| `mute` | 布尔 | `false` | true/false | 初始静音状态 |
| `rewrite_loopback_url` | 布尔 | `true` | true/false | 手机推送的媒体 URL 若为 `127.0.0.1` / `localhost`，自动改写为「发来 SOAP 请求的手机 IP」以便电脑拉流 |

> 超出范围的数值会被钳制到边界；类型不符的字段忽略并使用默认值。`http_port` 低于 1024 会被忽略。

> 授权/试用记录**不在** `config.json` 中：它单独保存在 `%APPDATA%\YCCastReceiver\license.dat`（Windows DPAPI 当前用户加密的 `first_run` / `last_run` / `license`），首次运行时间另镜像到 `HKCU\Software\YCCastReceiver\InstallStamp`。删除 `config.json` 不会重置试用；删除或修改 `license.dat` 也无法重置试用（会回退到注册表中的首次运行时间），授权码修改后 DPAPI 解密失败按无效处理。可用 `YCCastReceiver.exe --license-info` 查看当前授权状态，`--activate <授权码>` 写入授权码。

## 默认配置示例

```json
{
  "device_name": "PC投屏工具",
  "http_port": 39780,
  "advertise_interval_secs": 60,
  "media_open_timeout_secs": 20,
  "stall_timeout_secs": 12,
  "reconnect_enabled": true,
  "reconnect_max_attempts": 3,
  "reconnect_delay_ms": 1200,
  "network_caching_ms": 1200,
  "hardware_decode": true,
  "auto_start": true,
  "volume": 80,
  "mute": false,
  "rewrite_loopback_url": true
}
```

## 按场景推荐调整

| 场景 | 建议 |
| --- | --- |
| Wi-Fi 信号弱、经常缓冲 | `stall_timeout_secs: 20`，`network_caching_ms: 2500`，`media_open_timeout_secs: 30` |
| 老电脑 CPU 弱、视频卡顿 | 保持 `hardware_decode: true`；若花屏/绿屏则改 `false` 对比；降低清晰度 |
| 手机投屏列表里想区分多台电脑（如工控机、会议室大屏） | 在主界面点「修改名称」（或改 `device_name`，如 `"会议室 大屏"`、`"工控机 01"`），保存后立即生效 |
| 局域网端口 39780 被其它程序占用 | 改 `http_port`（例如 39791），同时重新放行防火墙；或直接不填让程序自动顺延并在日志/界面查看实际端口 |
| 不需要开机自启 | 托盘菜单取消「开机自动启动」，或设 `auto_start: false` 后重启程序 |
| 手机 App 推送了 `127.0.0.1` 地址无法播放 | 保持 `rewrite_loopback_url: true`；若手机与电脑存在代理/NAT 导致改写错误，可设 false 排查 |

## 日志与卷转

- 主日志：`%APPDATA%\YCCastReceiver\logs\receiver.log`。启动时若超过 2 MB，旧日志轮转为 `receiver.old.log` 后重新写。
- 关键日志字段：启动参数与当前设备名称、配置摘要、SSDP 各网卡就绪地址、`SetAVTransportURI host=… loopback_rewritten=…`、`SOAP 动作名`、`启动播放进程 gen=… start_ms=…`、`播放失败 kind=… raw=…`、`SOAP error 码 描述`、`worker: …`。
- 播放子进程日志：`%TEMP%\YCCastWorker\receiver.log`（libVLC 版本与加载诊断）。日志不会记录完整媒体 URL（仅 host），避免泄露带 token 的链接。

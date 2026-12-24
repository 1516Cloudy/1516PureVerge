# 1516代理客户端 · PureVerge

用 Rust 和 Tauri 2 开发的桌面代理客户端。导入自己的配置，选择出口节点，在概览页查看上下行速度、运行时长和节点延迟。

[官网产品页](https://www.1516.cloud/products/pureverge) · [版本和下载](https://github.com/1516Cloudy/1516PureVerge/releases)

**在建中**。当前可从源码运行。需要自备可信的 [Mihomo 内核](https://github.com/MetaCubeX/mihomo) 和节点，客户端不附带服务器、订阅或 VPN 线路。连接的加密能力取决于所选协议和服务端。

![连接概览界面预览](docs/overview.png)

## 第一次连接

1. 先安装 Mihomo。将 `mihomo` 或 `mihomo.exe` 放在 `PATH` 中，也可以把 `PUREVERGE_CORE` 设为可执行文件的绝对路径，再启动客户端。请在「连接设置」里核对实际路径。
2. 点「添加配置」，输入名称，粘贴 HTTPS 订阅地址、选择本地 YAML 文件或粘贴 YAML 文本。默认只在本次会话中使用。在线订阅可以在「配置管理」中手动更新。
3. 选择节点和路由模式。第一次使用建议保留「本地端口」，点「启动代理」，在需要代理的应用中设置 HTTP 或 SOCKS5 代理 `127.0.0.1:17890`。端口被占用时可在设置里更改。
4. 「代理运行中」表示本机内核和端口已就绪。点「测延迟」会通过当前节点请求 `https://www.gstatic.com/generate_204`，用于检查该目标的可达性。
5. 结束时先断开连接，清除其他应用中手动设置的代理地址。更换配置、节点、路由模式或接入方式前也要先断开。

### 接入方式和路由

| 接入方式 | 影响范围 |
| --- | --- |
| 本地端口（默认） | 只在回环地址提供 HTTP 和 SOCKS5 混合端口。其他本机进程也可使用它。 |
| 系统代理 | 确认后修改当前网络的 HTTP 和 HTTPS 代理。只影响采用系统设置的应用。已有代理、PAC 或自动检测时会停止操作。 |
| TUN 虚拟网卡（实验性） | 确认后由 Mihomo 尝试设置路由并接管 DNS。需要相应系统权限，可能与现有 VPN 冲突。客户端不会自动提权。 |

「规则」让回环地址、常用内网 IP 和 `.local`、`.lan` 等本地域名直连，其余接入的请求使用选中节点。「全局」让所有接入的请求经过选中节点，包括内网请求。「直连」让接入的请求直接发送。选择「全局」不会自动把其他应用切换到本地代理。

TUN 模式尝试通过 Cloudflare 的 DNS over HTTPS 解析域名，节点域名和本地域名可使用系统 DNS。IPv6 路由覆盖和 DNS 行为尚未实机验证。应用没有断网保护，请勿依赖它来阻止所有直连流量。

## 配置和隐私

- 支持含内联 `proxies` 列表的 UTF-8 Clash / Mihomo YAML，单份上限 2 MiB、512 个节点，最多 32 份配置。HTTPS 订阅须直接返回 YAML，不跟随重定向。暂不支持 Base64 链接列表、纯 `proxy-providers` 配置和 YAML 别名。
- 可识别 `ss`、`trojan`、`vmess`、`vless`、`http`、`socks5`、`hysteria2`、`anytls` 和单端 `wireguard` 的常用字段。只提取支持的节点字段，忽略订阅内的脚本、控制设置、自定义规则和代理组。部分扩展参数可能与服务商配置不兼容。
- AnyTLS 节点需要支持该协议的 Mihomo 内核。客户端将 `min-idle-session` 限制在 0 到 32 之间，并始终保留证书校验。
- 只有勾选「保存到本机」才会持久保存配置。`profiles.json` 含**明文节点凭据和订阅地址**，请勿分享、上传或提交。macOS 的数据目录为 `~/Library/Application Support/cloud.1516.pureverge/`，Windows 为 `%APPDATA%\cloud.1516.pureverge\`。
- 启动时会在应用数据目录中写入本次会话需要的临时配置，内核就绪后移除该文件。本地控制接口使用独立的随机端口和会话密钥。监护进程在客户端关闭控制管道时尝试停止本次启动的内核并清理会话目录。
- 启用系统代理前会记录恢复信息 `system-proxy.json`。断开或退出时尝试恢复，异常退出后可重开客户端重试。若网络仍异常，请核对操作系统代理设置，确认没有残留的本地代理，并检查其他 VPN 或 TUN 接口。

## 从源码运行

目标为 macOS 13 及以上和 Windows 10/11。已在 Apple 芯片 Mac 上构建并运行，Windows 尚未实机验证。需要 Git、Rust 1.85 及以上和系统开发工具。macOS 安装 Xcode Command Line Tools，Windows 使用 MSVC C++ 构建工具和 WebView2。界面随应用编译，日常开发运行无需 Node.js。

```sh
git clone https://github.com/1516Cloudy/1516PureVerge.git
cd 1516PureVerge
cargo run --locked
```

指定了 `PUREVERGE_CORE` 时只检查该路径。否则先查看客户端可执行文件的同级目录，在 macOS 上还会查找常用 Homebrew 位置和已安装的 Clash Verge 所带的 `verge-mihomo`，最后查找 `PATH`。请确认检测到的文件来自可信来源。测试使用 Mihomo 1.19.33。

### 检查和打包

```sh
cargo fmt --check
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo build --release --locked

# 安装 Mihomo 后，可运行含本机回环转发和异常退出清理的集成测试
cargo test --locked -- --include-ignored
```

集成测试只使用本机回环地址。系统代理恢复通过模拟测试覆盖，TUN 仅做配置验证。测试不修改系统代理，也不会启动真实虚拟网卡。

安装 Node.js 和 npm 后，在目标系统上执行对应的 Tauri 打包命令。

```sh
# macOS 本地开发包
npx --yes @tauri-apps/cli@2.13.1 build --bundles app -- --locked
codesign --force --sign - 'target/release/bundle/macos/1516代理客户端.app'

# Windows NSIS 安装包
npx --yes @tauri-apps/cli@2.13.1 build --bundles nsis -- --locked
```

产物位于 `target/release/bundle/`。macOS 命令中的临时签名仅用于本机开发，公开分发还要另行完成开发者签名和公证。

## 素材

[应用图标与生成记录](artwork/README.md) · [Tabler Icons 许可](docs/Tabler-LICENSE.txt) · [世界地图数据许可](docs/World-atlas-LICENSE.txt)。概览页的点阵地球使用基于 Natural Earth 的 world-atlas 数据绘制。Mihomo 作为独立程序运行，遵循其上游许可。

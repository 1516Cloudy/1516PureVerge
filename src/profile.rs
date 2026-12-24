//! Keep the subscription out of the runtime configuration. Only validated,
//! inline outbound settings can cross this boundary, including on disk reload.
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::{collections::HashSet, fmt, net::IpAddr};

const MAX_BYTES: usize = 2 * 1024 * 1024;
const MAX_NODES: usize = 512;
const OUTBOUND: &str = "PureVerge";
type Node = Map<String, Value>;

#[derive(Deserialize)]
struct Input {
    proxies: Vec<Node>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(try_from = "Input")]
pub struct Profile {
    proxies: Vec<Node>,
}

impl fmt::Debug for Profile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Profile")
            .field("nodes", &self.proxies.len())
            .finish_non_exhaustive()
    }
}

pub fn parse(text: &str) -> Result<Profile, String> {
    if text.len() > MAX_BYTES {
        return Err("配置文件不能超过 2 MiB。".into());
    }
    // Disallow YAML aliases before deserialization to bound expansion of large scalars.
    if text.contains('&')
        && text
            .as_bytes()
            .windows(2)
            .any(|w| w[1] == b'*' && (w[0].is_ascii_whitespace() || b"[{,:?-".contains(&w[0])))
    {
        return Err("请先将 YAML 锚点和别名展开为独立的节点。".into());
    }
    // Parser errors may contain passwords, subscription addresses or other secrets.
    serde_yaml_ng::from_str::<Input>(text)
        .map_err(|_| "请提供包含 proxies 节点列表的 Clash / Mihomo YAML 配置。")?
        .try_into()
}

impl TryFrom<Input> for Profile {
    type Error = String;
    fn try_from(mut input: Input) -> Result<Self, String> {
        if !(1..=MAX_NODES).contains(&input.proxies.len()) {
            return Err(format!("请在 proxies 中提供 1 到 {MAX_NODES} 个内联节点。"));
        }
        let mut seen = HashSet::new();
        for (i, node) in input.proxies.iter_mut().enumerate() {
            clean(node).map_err(|err| format!("第 {} 个节点{err}。", i + 1))?;
            if !seen.insert(node["name"].as_str().unwrap()) {
                return Err(format!("第 {} 个节点与其他节点重名。", i + 1));
            }
        }
        Ok(Self {
            proxies: input.proxies,
        })
    }
}

fn required<'a>(node: &'a Node, key: &str) -> Result<&'a str, String> {
    node.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty() && !s.contains(char::is_control))
        .ok_or_else(|| format!("的 {key} 缺失或无效"))
}

fn clean(node: &mut Node) -> Result<(), String> {
    let name = required(node, "name")?;
    if name != name.trim() || name.chars().count() > 128 {
        return Err("名称前后不能有空格，长度最多 128 个字符".into());
    }
    let server = required(node, "server")?;
    if server.parse::<IpAddr>().is_err()
        && (server.len() > 253
            || server.trim_end_matches('.').split('.').any(|part| {
                part.is_empty()
                    || part.len() > 63
                    || !part
                        .chars()
                        .all(|c| c.is_alphanumeric() || c == '-' || c == '_')
            }))
    {
        return Err("的 server 需要填写 IP 或域名".into());
    }
    let port = node
        .get("port")
        .and_then(|v| match v {
            Value::Number(n) => u16::try_from(n.as_u64()?).ok(),
            Value::String(s) => s.parse::<u16>().ok(),
            _ => None,
        })
        .filter(|&p| p != 0)
        .ok_or("的 port 应在 1 到 65535 之间")?;
    node.insert("port".into(), port.into());
    if let Some(Value::Number(n)) = node.get("password") {
        node.insert("password".into(), n.to_string().into());
    }
    let kind = required(node, "type")?.to_ascii_lowercase();
    let mandatory: &[&str] = match kind.as_str() {
        "socks5" | "http" => &[],
        "ss" => &["cipher", "password"],
        "trojan" | "hysteria2" | "anytls" => &["password"],
        "vmess" | "vless" => &["uuid"],
        "wireguard" => &["ip", "private-key", "public-key"],
        _ => return Err("的协议不受支持".into()),
    };
    for key in mandatory {
        required(node, key)?;
    }
    if kind == "wireguard" {
        for key in ["private-key", "public-key", "pre-shared-key"] {
            if node.contains_key(key) {
                let s = required(node, key)?;
                if s.len() != 44
                    || !s.ends_with('=')
                    || !s
                        .bytes()
                        .take(43)
                        .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
                {
                    return Err(format!("的 {key} 应为 WireGuard 密钥"));
                }
            }
        }
    }
    if kind == "vmess" {
        node.entry("alterId").or_insert(json!(0));
        node.entry("cipher").or_insert(json!("auto"));
    }
    if kind == "ss"
        && node.contains_key("plugin")
        && !matches!(node["plugin"].as_str(), Some("obfs" | "v2ray-plugin"))
    {
        return Err("的 Shadowsocks 插件不受支持".into());
    }
    if node.contains_key("network")
        && !matches!(node["network"].as_str(), Some("tcp" | "ws" | "grpc"))
    {
        return Err("的传输方式不受支持，请选择 TCP、WebSocket 或 gRPC".into());
    }
    node.insert("type".into(), kind.clone().into());
    // Do not pass arbitrary nested maps, dialer-proxy, certificate paths, external
    // plugins or settings that disable certificate verification to the core.
    node.retain(|key, _| match key.as_str() {
        "name" | "type" | "server" | "port" | "udp" => true,
        "tls" | "sni" | "servername" | "client-fingerprint" | "fingerprint" | "alpn" => true,
        "username" => matches!(kind.as_str(), "http" | "socks5"),
        "password" => matches!(
            kind.as_str(),
            "http" | "socks5" | "ss" | "trojan" | "hysteria2" | "anytls"
        ),
        "idle-session-check-interval"
        | "idle-session-timeout"
        | "min-idle-session"
        | "ip-version"
        | "udp-over-tcp" => kind == "anytls",
        "cipher" => matches!(kind.as_str(), "ss" | "vmess"),
        "plugin" | "plugin-opts" => kind == "ss",
        "obfs" | "obfs-password" => kind == "hysteria2",
        "network" | "reality-opts" | "grpc-opts" | "ws-opts" => {
            matches!(kind.as_str(), "trojan" | "vless" | "vmess")
        }
        "uuid" | "packet-encoding" => matches!(kind.as_str(), "vless" | "vmess"),
        "flow" | "encryption" => kind == "vless",
        "alterId" => kind == "vmess",
        "ip"
        | "ipv6"
        | "private-key"
        | "public-key"
        | "pre-shared-key"
        | "reserved"
        | "mtu"
        | "persistent-keepalive" => kind == "wireguard",
        _ => false,
    });
    for (key, value) in node {
        let allowed = match key.as_str() {
            "idle-session-check-interval" | "idle-session-timeout" => {
                if value.as_u64().is_none_or(|n| n > i32::MAX as u64) {
                    return Err(format!("的 {key} 需要非负的 32 位整数"));
                }
                continue;
            }
            // An untrusted subscription must not request an unbounded pool of idle sockets.
            "min-idle-session" if value.as_u64().is_none_or(|n| n > 32) => {
                return Err("的 min-idle-session 应为 0 到 32 之间的整数".into())
            }
            "udp-over-tcp" if !value.is_boolean() => {
                return Err("的 udp-over-tcp 应为布尔值".into())
            }
            "ip-version" if !value.is_string() => return Err("的 ip-version 应为字符串".into()),
            "plugin-opts" => &["mode", "host", "path", "tls", "mux", "headers"][..],
            "ws-opts" => &[
                "path",
                "headers",
                "max-early-data",
                "early-data-header-name",
            ],
            "grpc-opts" => &["grpc-service-name"],
            "reality-opts" => &["public-key", "short-id"],
            "alpn" | "reserved"
                if value
                    .as_array()
                    .is_some_and(|xs| xs.iter().all(valid_scalar)) =>
            {
                continue
            }
            _ if valid_scalar(value) => continue,
            _ => return Err(format!("的 {key} 格式无效")),
        };
        let inner = value
            .as_object_mut()
            .ok_or_else(|| format!("的 {key} 格式无效"))?;
        inner.retain(|k, _| allowed.contains(&k.as_str()));
        for (k, v) in inner {
            if k == "headers" {
                let headers = v.as_object_mut().ok_or("的 headers 格式无效")?;
                headers.retain(|name, _| name.eq_ignore_ascii_case("host"));
                if headers.values().all(|h| h.is_string() && valid_scalar(h)) {
                    continue;
                }
            } else if valid_scalar(v) {
                continue;
            }
            return Err(format!("的 {key}.{k} 格式无效"));
        }
    }
    Ok(())
}

fn valid_scalar(v: &Value) -> bool {
    match v {
        Value::String(s) => s.len() <= 8192 && !s.contains(char::is_control),
        Value::Bool(_) | Value::Number(_) => true,
        _ => false,
    }
}

const LOCAL_RULES: &[&str] = &[
    "DOMAIN-SUFFIX,localhost,DIRECT",
    "DOMAIN-SUFFIX,local,DIRECT",
    "DOMAIN-SUFFIX,lan,DIRECT",
    "DOMAIN-SUFFIX,home.arpa,DIRECT",
    "IP-CIDR,127.0.0.0/8,DIRECT,no-resolve",
    "IP-CIDR,10.0.0.0/8,DIRECT,no-resolve",
    "IP-CIDR,172.16.0.0/12,DIRECT,no-resolve",
    "IP-CIDR,192.168.0.0/16,DIRECT,no-resolve",
    "IP-CIDR,169.254.0.0/16,DIRECT,no-resolve",
    "IP-CIDR6,::1/128,DIRECT,no-resolve",
    "IP-CIDR6,fc00::/7,DIRECT,no-resolve",
    "IP-CIDR6,fe80::/10,DIRECT,no-resolve",
];

impl Profile {
    pub fn names(&self) -> Vec<String> {
        self.proxies
            .iter()
            .map(|p| p["name"].as_str().unwrap().to_owned())
            .collect()
    }

    pub fn config(
        &self,
        node: &str,
        mode: &str,
        port: u16,
        tun: bool,
        controller: u16,
        secret: &str,
    ) -> Result<Value, String> {
        if port == 0 || controller == 0 || port == controller {
            return Err("代理和控制端口必须有效且互不相同。".into());
        }
        if secret.len() < 32 || !secret.bytes().all(|b| b.is_ascii_graphic()) {
            return Err("控制接口密钥无效。".into());
        }
        let mut proxy = self
            .proxies
            .iter()
            .find(|p| p["name"] == node)
            .ok_or("请先选择有效节点。")?
            .clone();
        // Never interpolate a user-supplied name into the comma-delimited rule syntax.
        proxy.insert("name".into(), OUTBOUND.into());
        let mut rules = Vec::new();
        let target = match mode {
            "direct" => "DIRECT",
            "global" => OUTBOUND,
            "rule" => {
                rules.extend(LOCAL_RULES.iter().map(|r| r.to_string()));
                OUTBOUND
            }
            _ => return Err("请选择规则、全局或直连模式。".into()),
        };
        // A single MATCH is deterministic, unlike Mihomo's default GLOBAL group.
        rules.push(format!("MATCH,{target}"));
        let proxies = if mode == "direct" {
            vec![]
        } else {
            vec![proxy]
        };
        let mut config = json!({
            "mode": "rule", "rules": rules, "proxies": proxies,
            "allow-lan": false, "bind-address": "127.0.0.1", "mixed-port": port,
            "external-controller": format!("127.0.0.1:{controller}"), "secret": secret,
            "log-level": if tun { "info" } else { "warning" },
            "profile": {"store-selected": false, "store-fake-ip": false},
            "tun": {"enable": tun},
        });
        if tun {
            config["tun"] = json!({
                "enable": true, "stack": "mixed", "auto-route": true,
                "auto-detect-interface": true, "dns-hijack": ["any:53", "tcp://any:53"],
            });
            config["dns"] = json!({
                "enable": true, "enhanced-mode": "fake-ip", "fake-ip-range": "198.18.0.1/16",
                "fake-ip-filter": ["+.localhost", "+.lan", "+.local", "+.home.arpa"],
                "nameserver": [format!("https://1.1.1.1/dns-query#{target}")],
                "proxy-server-nameserver": ["system"],
                "nameserver-policy": {"+.localhost,+.lan,+.local,+.home.arpa": ["system"]},
            });
        }
        Ok(config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "0123456789abcdef0123456789abcdef";
    const SAMPLE: &str = r#"
proxies:
  - {name: '家,REJECT', type: socks5, server: 127.0.0.1, port: '1080'}
  - {name: 远程, type: trojan, server: proxy.example, port: 443, password: secret-password}
"#;

    #[test]
    fn keeps_order_and_redacts_debug_and_errors() {
        let p = parse(SAMPLE).unwrap();
        assert_eq!(p.names(), ["家,REJECT", "远程"]);
        assert!(!format!("{p:?}").contains("secret-password"));
        let raw = serde_json::to_vec(&p).unwrap();
        let restored: Profile = serde_json::from_slice(&raw).unwrap();
        assert_eq!(restored.names(), p.names());
        assert!(!parse("proxies: secret-password")
            .unwrap_err()
            .contains("secret-password"));
    }

    #[test]
    fn anytls_requires_a_nonempty_password() {
        for password in ["", ", password: ''", ", password: '   '"] {
            let input = format!(
                "proxies: [{{name: test, type: anytls, server: example.test, port: 443{password}}}]"
            );
            assert!(parse(&input).unwrap_err().contains("password"));
        }
    }

    #[test]
    fn anytls_rejects_invalid_session_options() {
        for option in [
            "idle-session-timeout: -1",
            "idle-session-check-interval: 4294967296",
            "min-idle-session: 33",
            "ip-version: 6",
            "udp-over-tcp: 'false'",
        ] {
            let input = format!(
                "proxies: [{{name: test, type: anytls, server: example.test, port: 443, password: sample, {option}}}]"
            );
            assert!(parse(&input).is_err(), "{option}");
        }
    }

    #[test]
    fn anytls_keeps_only_safe_options_through_reload_and_rule_config() {
        let profile = parse(
            r#"
proxies:
  - name: test
    type: anytls
    server: proxy.example.test
    port: 443
    password: test-password
    sni: tls.example.test
    alpn: [h2, http/1.1]
    udp: true
    ip-version: ipv4-prefer
    udp-over-tcp: true
    idle-session-check-interval: 30
    idle-session-timeout: 60
    min-idle-session: 2
    skip-cert-verify: true
    dialer-proxy: untrusted
    certificate: /untrusted
    private-key: /untrusted
    plugin-opts: {path: /untrusted}
"#,
        )
        .unwrap();
        let mut expected = json!({
            "name": "test", "type": "anytls", "server": "proxy.example.test", "port": 443,
            "password": "test-password", "sni": "tls.example.test", "alpn": ["h2", "http/1.1"],
            "udp": true, "ip-version": "ipv4-prefer", "udp-over-tcp": true,
            "idle-session-check-interval": 30, "idle-session-timeout": 60, "min-idle-session": 2
        });
        let saved = serde_json::to_value(&profile).unwrap();
        assert_eq!(saved["proxies"][0], expected);
        let restored: Profile = serde_json::from_value(saved).unwrap();
        assert_eq!(restored.proxies, profile.proxies);
        let config = restored
            .config("test", "rule", 7090, false, 9981, KEY)
            .unwrap();
        expected["name"] = json!(OUTBOUND);
        assert_eq!(config["proxies"], json!([expected]));
        assert_eq!(
            config["rules"].as_array().unwrap().last().unwrap(),
            "MATCH,PureVerge"
        );
    }

    #[test]
    fn never_executes_subscription_settings_or_loads_certificate_paths() {
        let p = parse(
            r#"
allow-lan: true
external-controller: 0.0.0.0:9000
listeners: [{name: inbound, port: 1234}]
script: {code: untrusted}
proxy-providers: {bad: {type: file, path: /absolute}}
rules: [MATCH,DIRECT]
proxies:
  - name: 1号
    type: vless
    server: proxy.example
    port: 443
    uuid: 00000000-0000-4000-8000-000000000000
    network: ws
    ws-opts: {path: /ws, headers: {Host: example.test, Other: untrusted}, file: /absolute}
    tls: true
    skip-cert-verify: true
    dialer-proxy: untrusted
    certificate: /absolute
    private-key: /absolute
"#,
        )
        .unwrap();
        let config = p.config("1号", "global", 7090, false, 9981, KEY).unwrap();
        assert_eq!(config["external-controller"], "127.0.0.1:9981");
        assert_eq!(config["bind-address"], "127.0.0.1");
        assert_eq!(config["allow-lan"], false);
        assert_eq!(config["secret"], KEY);
        assert_eq!(
            config["proxies"][0]["ws-opts"],
            json!({"path":"/ws", "headers":{"Host":"example.test"}})
        );
        for text in [serde_json::to_string(&p).unwrap(), config.to_string()] {
            for forbidden in [
                "untrusted",
                "/absolute",
                "skip-cert-verify",
                "listeners",
                "proxy-providers",
            ] {
                assert!(!text.contains(forbidden));
            }
        }
    }

    #[test]
    fn routes_only_to_selected_exit_and_never_injects_names() {
        let p = parse(SAMPLE).unwrap();
        let global = p
            .config("家,REJECT", "global", 7090, false, 9981, KEY)
            .unwrap();
        assert_eq!(global["rules"], json!(["MATCH,PureVerge"]));
        assert_eq!(global["proxies"].as_array().unwrap().len(), 1);
        assert_eq!(global["proxies"][0]["name"], OUTBOUND);
        assert_eq!(global["proxies"][0]["port"], 1080);
        assert!(!global.to_string().contains("secret-password"));
        assert!(global.get("dns").is_none());
        assert_eq!(global["tun"]["enable"], false);
        let rule = p.config("远程", "rule", 7090, true, 9981, KEY).unwrap();
        assert_eq!(rule["tun"]["auto-route"], true);
        assert_eq!(rule["dns"]["enable"], true);
        let list = rule["rules"].as_array().unwrap();
        assert!(list.contains(&json!("IP-CIDR,192.168.0.0/16,DIRECT,no-resolve")));
        assert_eq!(list.last().unwrap(), "MATCH,PureVerge");
        let direct = p.config("远程", "direct", 7090, false, 9981, KEY).unwrap();
        assert_eq!(direct["rules"], json!(["MATCH,DIRECT"]));
        assert_eq!(direct["proxies"], json!([]));
    }

    #[test]
    fn rejects_unusable_or_unbounded_input() {
        for invalid in [
            "proxies: []",
            "proxies: [",
            "proxy-providers: {}",
            "proxies: [&duplicate {name: hi, type: socks5, server: host, port: 12}, *duplicate]",
            &SAMPLE.replace("家,REJECT", "远程"),
            &SAMPLE.replace("1080", "65536"),
            &SAMPLE.replace("1080", "0"),
            &SAMPLE.replace("127.0.0.1", "file:///private"),
            &SAMPLE.replace("socks5", "unsupported"),
            &SAMPLE.replace("socks5", "ss"),
            &SAMPLE.replace("家,REJECT", &"文".repeat(129)),
            &format!("{SAMPLE}#{}", " ".repeat(MAX_BYTES)),
        ] {
            assert!(parse(invalid).is_err());
        }
        let many: Vec<_> = (0..=MAX_NODES)
            .map(|i| json!({"name":format!("n{i}"),"type":"socks5","server":"host","port":2048}))
            .collect();
        assert!(parse(&json!({"proxies":many}).to_string())
            .unwrap_err()
            .contains("512"));
    }

    #[test]
    fn rejects_unsafe_runtime_settings() {
        let p = parse(SAMPLE).unwrap();
        assert!(p.config("未知", "global", 7090, false, 9981, KEY).is_err());
        assert!(p.config("远程", "other", 7090, false, 9981, KEY).is_err());
        assert!(p.config("远程", "global", 7090, false, 7090, KEY).is_err());
        assert!(p.config("远程", "global", 7090, false, 9981, "").is_err());
    }
}

use crate::profile::Profile;
use serde::{Deserialize, Serialize};
use std::{
    env, fs,
    io::{BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::Child,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

pub type Result<T> = std::result::Result<T, String>;
const LOOPBACK: Ipv4Addr = Ipv4Addr::LOCALHOST;
const IO_TIMEOUT: Duration = Duration::from_millis(500);

pub fn find_core() -> Option<PathBuf> {
    let file = if cfg!(windows) {
        "mihomo.exe"
    } else {
        "mihomo"
    };
    let mut paths = Vec::new();
    if let Some(path) = env::var_os("PUREVERGE_CORE") {
        paths.push(PathBuf::from(path));
    } else {
        if let Ok(exe) = env::current_exe() {
            if let Some(dir) = exe.parent() {
                paths.push(dir.join(file));
            }
        }
        #[cfg(target_os = "macos")]
        paths.extend(
            [
                "/opt/homebrew/bin/mihomo",
                "/usr/local/bin/mihomo",
                "/Applications/Clash Verge.app/Contents/MacOS/verge-mihomo",
            ]
            .map(PathBuf::from),
        );
        if let Some(path) = env::var_os("PATH") {
            paths.extend(
                env::split_paths(&path)
                    .filter(|p| p.is_absolute())
                    .map(|p| p.join(file)),
            );
        }
    }
    paths.into_iter().find(|p| p.is_absolute() && p.is_file())
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Options {
    pub index: usize,
    pub node: String,
    pub mode: String,
    pub scope: String,
    pub port: u16,
}

#[derive(Clone)]
pub struct Controller {
    port: u16,
    secret: String,
}

impl Controller {
    fn get(&self, endpoint: &str, timeout: Duration) -> Result<serde_json::Value> {
        // Never forward a controller credential to a proxy or redirect target.
        let agent = ureq::AgentBuilder::new()
            .redirects(0)
            .try_proxy_from_env(false)
            .timeout(timeout)
            .build();
        let url = format!("http://127.0.0.1:{}{}", self.port, endpoint);
        let response = agent
            .get(&url)
            .set("Authorization", &format!("Bearer {}", self.secret))
            .call()
            .map_err(|_| "内核没有响应")?;
        if response.status() != 200 {
            return Err("内核请求失败".into());
        }
        serde_json::from_reader(response.into_reader().take(8 * 1024 * 1024))
            .map_err(|_| "内核返回无效数据".into())
    }
    pub fn test(&self) -> Result<u64> {
        self.get("/proxies/PureVerge/delay?timeout=5000&url=https%3A%2F%2Fwww.gstatic.com%2Fgenerate_204", Duration::from_secs(7))
            .ok().and_then(|value| value["delay"].as_u64())
            .ok_or_else(|| "测试请求失败，请检查节点或更换线路。".into())
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Stats {
    pub uptime: u64,
    pub uploaded: Option<u64>,
    pub downloaded: Option<u64>,
}

pub struct Engine {
    child: Child,
    started: Instant,
    pub controller: Controller,
    pub options: Options,
}

fn socks_ready(port: u16) -> bool {
    let Ok(mut socket) = TcpStream::connect_timeout(&(LOOPBACK, port).into(), IO_TIMEOUT) else {
        return false;
    };
    let mut answer = [0; 2];
    socket.set_read_timeout(Some(IO_TIMEOUT)).is_ok()
        && socket.set_write_timeout(Some(IO_TIMEOUT)).is_ok()
        && socket.write_all(&[5, 1, 0]).is_ok()
        && socket.read_exact(&mut answer).is_ok()
        && answer == [5, 0]
}

impl Engine {
    pub fn start(dir: &Path, core: &Path, profile: &Profile, options: Options) -> Result<Self> {
        if options.port < 1024 || !matches!(options.scope.as_str(), "local" | "system" | "tun") {
            return Err("请选择接入方式，并使用 1024–65535 范围内的端口。".into());
        }
        let proxy_bind = TcpListener::bind((LOOPBACK, options.port))
            .map_err(|_| "本机端口已被占用，请更换端口。")?;
        let api_bind = TcpListener::bind((LOOPBACK, 0)).map_err(|_| "没有可用的控制端口")?;
        let port = api_bind
            .local_addr()
            .map_err(|_| "无法分配控制端口")?
            .port();
        let mut bytes = [0u8; 32];
        getrandom::getrandom(&mut bytes).map_err(|_| "无法生成本地会话凭据")?;
        use std::fmt::Write as _;
        let mut secret = String::with_capacity(64);
        for byte in bytes {
            write!(secret, "{byte:02x}").unwrap();
        }
        let tun = options.scope == "tun";
        let config = profile.config(
            &options.node,
            &options.mode,
            options.port,
            tun,
            port,
            &secret,
        )?;
        drop((api_bind, proxy_bind));
        let mut child = crate::supervisor::launch(dir, core, &config, tun)
            .map_err(|_| "无法运行 Mihomo，请检查内核路径和执行权限。")?;
        // Some versions keep the API running even when TUN initialization failed.
        let (tx, rx) = mpsc::channel();
        if let Some(pipe) = child.stdout.take() {
            thread::spawn(move || {
                for line in BufReader::new(pipe)
                    .lines()
                    .map_while(std::result::Result::ok)
                {
                    if line.contains("[TUN] Tun adapter listening at:") {
                        let _ = tx.send(true);
                    }
                    if line.contains("Start TUN listening error") {
                        let _ = tx.send(false);
                    }
                }
            });
        }
        let mut engine = Self {
            child,
            started: Instant::now(),
            controller: Controller { port, secret },
            options,
        };
        let mut tun_ready = !tun;
        let tun_error = "未能确认 TUN 已启用。请检查内核的虚拟网卡权限和其他 VPN，或改用本地端口。";
        while engine.started.elapsed() < Duration::from_secs(10) {
            if !engine.running() {
                return Err(if tun {
                    tun_error
                } else {
                    "Mihomo 启动失败，请检查节点配置、内核版本和端口。"
                }
                .into());
            }
            if let Ok(ready) = rx.try_recv() {
                if !ready {
                    return Err(tun_error.into());
                }
                tun_ready = true;
            }
            if tun_ready
                && engine
                    .controller
                    .get("/version", IO_TIMEOUT)
                    .is_ok_and(|v| v["meta"] == true)
                && socks_ready(engine.options.port)
            {
                crate::supervisor::ready(&mut engine.child).map_err(|_| "内核已退出。")?;
                return Ok(engine);
            }
            thread::sleep(Duration::from_millis(80));
        }
        Err(if tun {
            tun_error
        } else {
            "内核未能按时就绪，请检查内核版本和端口。"
        }
        .into())
    }

    pub fn running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
    pub fn stats(&self) -> Stats {
        let data = self
            .controller
            .get("/connections", IO_TIMEOUT)
            .unwrap_or_default();
        Stats {
            uptime: self.started.elapsed().as_secs(),
            uploaded: data["uploadTotal"].as_u64(),
            downloaded: data["downloadTotal"].as_u64(),
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        // Closing the pipe lets the supervisor reap Mihomo and delete its workdir.
        self.child.stdin.take();
        let _ = self.child.wait();
    }
}

pub fn private_dir(dir: &Path) -> Result<()> {
    fs::create_dir_all(dir).map_err(|_| "无法创建本地数据目录")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
            .map_err(|_| "无法保护本地数据目录")?;
    }
    Ok(())
}

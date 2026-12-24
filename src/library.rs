use crate::{
    engine::Result,
    profile::{self, Profile},
};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{ErrorKind, Read},
    path::Path,
    time::Duration,
};
use url::Url;

#[derive(Clone, Serialize, Deserialize)]
pub struct Entry {
    title: String,
    source: Option<String>,
    pub profile: Profile,
    saved: bool,
}

#[derive(Serialize)]
pub struct Summary<'a> {
    title: &'a str,
    remote: bool,
    saved: bool,
    names: Vec<String>,
}

const LIMIT: u64 = 2 * 1024 * 1024;
const FILE: &str = "profiles.json";

fn read_text(data: impl Read) -> Result<String> {
    let mut text = String::new();
    data.take(LIMIT + 1)
        .read_to_string(&mut text)
        .map_err(|_| "无法读取内容，请使用 UTF-8 编码的 YAML 文件。")?;
    if text.len() as u64 > LIMIT {
        return Err("单份配置不能超过 2 MiB。".into());
    }
    Ok(text)
}

pub fn pick_file() -> Result<Option<String>> {
    let Some(path) = rfd::FileDialog::new()
        .add_filter("Clash YAML", &["yaml", "yml"])
        .pick_file()
    else {
        return Ok(None);
    };
    if !path.is_file() {
        return Err("请选择 YAML 文件。".into());
    }
    read_text(File::open(path).map_err(|_| "无法打开所选文件。")?).map(Some)
}

fn fetch(source: &str) -> Result<String> {
    let url = Url::parse(source).map_err(|_| "请输入完整的 HTTPS 订阅地址。")?;
    if url.scheme() != "https"
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("仅支持 HTTPS 订阅，请勿在地址中包含用户名和密码。".into());
    }
    let resp = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(15))
        .redirects(0)
        .user_agent("Clash.Meta/PureVerge")
        .build()
        .get(url.as_str())
        .call()
        .map_err(|_| "订阅请求失败，请检查地址、有效期和网络。")?;
    if resp.status() != 200 {
        return Err("订阅须直接返回 YAML，请使用最终地址。".into());
    }
    read_text(resp.into_reader())
}

impl Entry {
    pub fn summary(&self) -> Summary<'_> {
        Summary {
            title: &self.title,
            remote: self.source.is_some(),
            saved: self.saved,
            names: self.profile.names(),
        }
    }
    pub fn import(title: &str, kind: &str, value: &str, saved: bool) -> Result<Self> {
        let title = title.trim();
        if title.is_empty() || title.chars().count() > 56 || title.chars().any(char::is_control) {
            return Err("请输入 1 至 56 个字符的配置名称。".into());
        }
        let (text, source) = match kind {
            "url" => (fetch(value.trim())?, Some(value.trim().to_owned())),
            "text" => (value.to_owned(), None),
            _ => return Err("未知的导入方式".into()),
        };
        Ok(Self {
            title: title.into(),
            source,
            profile: profile::parse(&text)?,
            saved,
        })
    }
    pub fn refresh(&mut self) -> Result<()> {
        let source = self.source.as_ref().ok_or("此配置不是在线订阅。")?;
        self.profile = profile::parse(&fetch(source)?)?;
        Ok(())
    }
}

pub fn load(dir: &Path) -> Result<Vec<Entry>> {
    let file = match File::open(dir.join(FILE)) {
        Ok(f) => f,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(vec![]),
        _ => return Err("无法读取已保存配置。".into()),
    };
    serde_json::from_reader(file)
        .map_err(|_| "本地配置损坏，请先备份并移走 profiles.json 后重启。".into())
}

pub fn save(dir: &Path, entries: &[Entry]) -> Result<()> {
    let persistent: Vec<_> = entries.iter().filter(|e| e.saved).collect();
    if persistent.is_empty() {
        return match fs::remove_file(dir.join(FILE)) {
            Ok(_) => Ok(()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            _ => Err("无法清除本地配置。".into()),
        };
    }
    let file = tempfile::NamedTempFile::new_in(dir).map_err(|_| "无法创建本地配置文件。")?;
    serde_json::to_writer(&file, &persistent).map_err(|_| "配置写入失败。")?;
    file.as_file().sync_all().map_err(|_| "配置保存失败。")?;
    file.persist(dir.join(FILE))
        .map_err(|_| "无法替换本地配置。")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    const SAMPLE: &str = "proxies:\n  - {name: Local, type: socks5, server: 127.0.0.1, port: 9922}";
    #[test]
    fn persistent_opt_in_and_removal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        let entry = |save| Entry::import("test", "text", SAMPLE, save).unwrap();
        save(path, &[entry(false)]).unwrap();
        assert!(!path.join(FILE).exists());
        save(path, &[entry(true), entry(false)]).unwrap();
        let saved = load(path).unwrap();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].profile.names(), ["Local"]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(path.join(FILE)).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        save(path, &[]).unwrap();
        assert!(load(path).unwrap().is_empty());
    }
    #[test]
    fn rejects_unsafe_sources_and_limits_size() {
        for url in [
            "file:///a",
            "http://localhost",
            "https://user:secret@example.org",
        ] {
            assert!(!fetch(url).unwrap_err().contains("secret"));
        }
        assert!(read_text(std::io::repeat(b'a')).is_err());
    }
}

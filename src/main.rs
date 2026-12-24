#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod engine;
#[cfg(test)]
mod engine_tests;
mod library;
mod profile;
mod supervisor;
mod system_proxy;

use engine::{Engine, Options, Result};
use library::Entry;
use serde::{Deserialize, Serialize};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tauri::Manager;

struct App {
    dir: PathBuf,
    entries: Vec<Entry>,
    engine: Option<Engine>,
    warning: Option<String>,
    damaged: bool,
    closing: bool,
}
type Shared = Arc<Mutex<App>>;

// Dropping the engine while the OS still points at it would break connectivity.
// On shutdown or after a crash there is no live session to keep for a retry.
fn finish_stop<T>(engine: &mut Option<T>, restored: Result<()>, retryable: bool) -> Result<()> {
    if let Err(error) = &restored {
        if retryable {
            return Err(format!("{error} 代理仍在运行，请重试断开。"));
        }
    }
    engine.take();
    restored
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Action {
    Status,
    Import {
        title: String,
        source: String,
        value: String,
        save: bool,
    },
    Refresh {
        index: usize,
    },
    Delete {
        index: usize,
    },
    Start {
        options: Options,
    },
    Stop,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    core: Option<String>,
    system: bool,
    entries: Vec<serde_json::Value>,
    connection: Option<Options>,
    stats: Option<engine::Stats>,
    warning: Option<String>,
}

impl App {
    fn open(dir: PathBuf) -> Result<Self> {
        engine::private_dir(&dir)?;
        let recovery = system_proxy::restore(&dir).err();
        let loaded = library::load(&dir);
        let damaged = loaded.is_err();
        let warning = loaded.as_ref().err().cloned().or(recovery);
        Ok(Self {
            dir,
            entries: loaded.unwrap_or_default(),
            engine: None,
            warning,
            damaged,
            closing: false,
        })
    }
    fn stop(&mut self) -> Result<()> {
        let restored = system_proxy::restore(&self.dir);
        let retryable = !self.closing
            && self
                .engine
                .as_mut()
                .is_some_and(|e| e.options.scope == "system" && e.running());
        finish_stop(&mut self.engine, restored, retryable)
    }
    fn apply(&mut self, action: Action) -> Result<Snapshot> {
        if self.closing {
            return Err("正在退出客户端。".into());
        }
        if self.engine.as_mut().is_some_and(|e| !e.running()) {
            self.warning = Some(
                self.stop()
                    .err()
                    .unwrap_or_else(|| "内核意外退出，连接已断开。".into()),
            );
        }
        match action {
            Action::Stop => {
                self.stop()?;
                if !self.damaged {
                    self.warning = None;
                }
            }
            Action::Status => {}
            _ if self.engine.is_some() => return Err("请先断开当前连接。".into()),
            Action::Start { options } => {
                system_proxy::restore(&self.dir)?;
                let core =
                    engine::find_core().ok_or("未检测到 Mihomo。请前往设置查看安装方式。")?;
                let entry = self.entries.get(options.index).ok_or("请先导入配置。")?;
                let engine = Engine::start(&self.dir, &core, &entry.profile, options)?;
                if engine.options.scope == "system" {
                    system_proxy::enable(&self.dir, engine.options.port)?;
                }
                self.engine = Some(engine);
                self.warning = None;
            }
            edit => {
                if self.damaged {
                    return Err("请先修复本地配置，避免覆盖现有数据。".into());
                }
                let mut entries = self.entries.clone();
                match edit {
                    Action::Import {
                        title,
                        source,
                        value,
                        save,
                    } => {
                        if entries.len() >= 32 {
                            return Err("最多可导入 32 份配置。".into());
                        }
                        entries.push(Entry::import(&title, &source, &value, save)?);
                    }
                    Action::Refresh { index } => entries
                        .get_mut(index)
                        .ok_or("找不到这份订阅。")?
                        .refresh()?,
                    Action::Delete { index } if index < entries.len() => {
                        entries.remove(index);
                    }
                    _ => return Err("请重新选择配置。".into()),
                }
                library::save(&self.dir, &entries)?;
                self.entries = entries;
            }
        }
        Ok(Snapshot {
            core: engine::find_core().map(|p| p.display().to_string()),
            system: system_proxy::supported(),
            entries: self
                .entries
                .iter()
                .map(|e| serde_json::json!(e.summary()))
                .collect(),
            connection: self.engine.as_ref().map(|e| e.options.clone()),
            stats: self.engine.as_ref().map(Engine::stats),
            warning: self.warning.clone(),
        })
    }
}

#[tauri::command]
async fn request(state: tauri::State<'_, Shared>, action: Action) -> Result<Snapshot> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        // The native picker uses the UI thread, which also locks state during exit.
        // Never hold that lock while waiting for the user or accept a path over IPC.
        let action = match action {
            Action::Import {
                title,
                source,
                save,
                ..
            } if source == "file" => match library::pick_file()? {
                Some(value) => Action::Import {
                    title,
                    source: "text".into(),
                    value,
                    save,
                },
                None => Action::Status,
            },
            other => other,
        };
        state
            .lock()
            .map_err(|_| "请重新打开客户端。")?
            .apply(action)
    })
    .await
    .map_err(|_| "操作被中断。")?
}

#[tauri::command]
async fn test_node(state: tauri::State<'_, Shared>) -> Result<u64> {
    let controller = state
        .lock()
        .map_err(|_| "请重新打开客户端。")?
        .engine
        .as_ref()
        .filter(|e| e.options.mode != "direct")
        .ok_or("请先在规则或全局模式下启动代理。")?
        .controller
        .clone();
    tauri::async_runtime::spawn_blocking(move || controller.test())
        .await
        .map_err(|_| "测试被中断。")?
}

fn main() {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new(supervisor::FLAG)) {
        if supervisor::run().is_err() {
            std::process::exit(1);
        }
        return;
    }
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.set_focus();
            }
        }))
        .setup(|app| {
            let dir = app.path().app_data_dir()?;
            let state = App::open(dir).map_err(std::io::Error::other)?;
            app.manage(Arc::new(Mutex::new(state)));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![request, test_node])
        .build(tauri::generate_context!())
        .expect("无法启动 1516代理客户端")
        .run(|handle, event| {
            if matches!(
                event,
                tauri::RunEvent::ExitRequested { .. } | tauri::RunEvent::Exit
            ) {
                if let Some(state) = handle.try_state::<Shared>() {
                    let mut state = state.lock().unwrap_or_else(|err| err.into_inner());
                    if !state.closing {
                        state.closing = true;
                        if let Err(error) = state.stop() {
                            eprintln!("{error}");
                        }
                    }
                }
            }
        });
}

#[cfg(test)]
mod stop_tests {
    use super::finish_stop;

    #[test]
    fn failed_disconnect_keeps_the_same_session_for_retry() {
        let mut session = Some("active");
        let error = finish_stop(&mut session, Err("未获授权。".into()), true).unwrap_err();
        assert!(error.contains("重试断开"));
        assert_eq!(session, Some("active"));
        finish_stop(&mut session, Ok(()), true).unwrap();
        assert!(session.is_none());
    }

    #[test]
    fn cleanup_releases_the_session_and_reports_restore_failure() {
        let mut session = Some("closed");
        let error = finish_stop(&mut session, Err("恢复失败".into()), false).unwrap_err();
        assert_eq!(error, "恢复失败");
        assert!(session.is_none());
    }
}

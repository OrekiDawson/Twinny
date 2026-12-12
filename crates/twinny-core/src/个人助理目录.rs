use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const 权限配置文件: &str = "assistant-permission.json";
const 权限配置上限: usize = 1024;
static 权限写入序号: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub enum 个人助理权限 {
    #[default]
    #[serde(rename = "fullAccess")]
    完整访问,
    #[serde(rename = "workspaceWrite")]
    工作区写入,
    #[serde(rename = "autoReview")]
    自动审批,
    #[serde(rename = "readOnly")]
    只读,
}

impl 个人助理权限 {
    fn codex策略(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::完整访问 => ("danger-full-access", "never", "dangerFullAccess"),
            Self::工作区写入 | Self::自动审批 => {
                ("workspace-write", "on-request", "workspaceWrite")
            }
            Self::只读 => ("read-only", "on-request", "readOnly"),
        }
    }

    fn 审查者(self) -> &'static str {
        if self == Self::自动审批 {
            "auto_review"
        } else {
            "user"
        }
    }

    pub fn codex新线程参数(self, 工作目录: &Path) -> io::Result<Value> {
        let 工作目录 = 工作目录.to_str().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "Codex 工作目录须为有效的 Unicode",
            )
        })?;
        let (沙箱, 审批, _) = self.codex策略();
        Ok(
            json!({ "cwd": 工作目录, "sandbox": 沙箱, "approvalPolicy": 审批, "approvalsReviewer": self.审查者() }),
        )
    }

    #[cfg(windows)]
    pub async fn 核验受限沙箱(
        self,
        引擎: &mut crate::codex::app_server::AppServerProcess,
        请求编号: u64,
    ) -> Result<(), &'static str> {
        if self == Self::完整访问 {
            return Ok(());
        }
        let 响应 = 引擎
            .request(请求编号, "windowsSandbox/readiness", Value::Null)
            .await
            .map_err(|_| "assistant_sandbox_not_ready")?;
        if 响应.pointer("/result/status").and_then(Value::as_str) != Some("ready") {
            return Err("assistant_sandbox_not_ready");
        }
        Ok(())
    }

    /// 核对官方 thread/start 响应的 result，保留宿主及组织限制。
    pub fn 核对线程权限(self, 结果: &Value, 工作目录: &Path) -> bool {
        let (_, 审批, 沙箱类型) = self.codex策略();
        if 结果.get("approvalPolicy").and_then(Value::as_str) != Some(审批)
            || 结果.pointer("/sandbox/type").and_then(Value::as_str) != Some(沙箱类型)
            || !核验审批方式(&结果["approvalsReviewer"], self.审查者())
        {
            return false;
        }
        沙箱类型 != "workspaceWrite"
            || (结果
                .pointer("/sandbox/networkAccess")
                .and_then(Value::as_bool)
                == Some(false)
                && 结果
                    .pointer("/sandbox/writableRoots")
                    .and_then(Value::as_array)
                    .is_some_and(|目录| {
                        目录.iter().all(|路径| {
                            路径.as_str().map(Path::new).is_some_and(|路径| {
                                路径.is_absolute()
                                    && (路径 == 工作目录
                                        || same_file::is_same_file(路径, 工作目录).unwrap_or(false))
                            })
                        })
                    }))
    }

    pub fn 从线程回执读取(结果: &Value, 工作目录: &Path) -> Option<Self> {
        [Self::工作区写入, Self::自动审批, Self::只读, Self::完整访问]
            .into_iter()
            .find(|权限| 权限.核对线程权限(结果, 工作目录))
    }

    pub fn 更新线程权限(self, 会话: &str, 工作目录: &Path) -> Value {
        let (_, 审批, 沙箱类型) = self.codex策略();
        let mut 沙箱 = json!({"type":沙箱类型});
        if 沙箱类型 == "workspaceWrite" {
            沙箱["writableRoots"] = json!([工作目录]);
            沙箱["networkAccess"] = json!(false);
        }
        json!({"threadId":会话,"approvalPolicy":审批,"approvalsReviewer":self.审查者(),"sandboxPolicy":沙箱})
    }
}

pub fn 核验审批方式(实际: &Value, 预期: &str) -> bool {
    match 预期 {
        "user" => 实际.is_null() || 实际 == "user",
        "auto_review" => matches!(实际.as_str(), Some("auto_review" | "guardian_subagent")),
        _ => false,
    }
}

pub struct 个人助理目录 {
    数据目录: PathBuf,
    pub 工作目录: PathBuf,
}

impl 个人助理目录 {
    pub fn 独立配置域(数据目录: &Path) -> Self {
        Self {
            工作目录: 数据目录.join("workspace"),
            数据目录: 数据目录.to_path_buf(),
        }
    }

    /// 跟随实际账户主目录，解析当前进程的 Twinny 路径覆盖。
    pub fn 从环境解析() -> io::Result<Self> {
        let 数据覆盖 = match std::env::var_os("TWINNY_HOME") {
            Some(路径) => 路径,
            None => {
                crate::data_directory::解析配置域根(&crate::data_directory::解析数据根()?)?
                    .join("default")
                    .into_os_string()
            }
        };
        Self::解析(
            dirs::home_dir().as_deref(),
            Some(数据覆盖),
            std::env::var_os("TWINNY_WORKSPACE"),
        )
    }

    fn 解析(
        主目录: Option<&Path>,
        数据覆盖: Option<OsString>,
        工作区覆盖: Option<OsString>,
    ) -> io::Result<Self> {
        let 解析覆盖 = |覆盖: OsString| -> io::Result<PathBuf> {
            let 路径 = PathBuf::from(覆盖);
            if 路径.is_absolute() {
                return Ok(路径);
            }
            if let Ok(后缀) = 路径.strip_prefix("~") {
                return Ok(主目录
                    .ok_or_else(|| io::Error::other("用户主目录不可用"))?
                    .join(后缀));
            }
            Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Twinny 路径须为绝对路径或以 ~/ 开头",
            ))
        };
        let 数据目录 = match 数据覆盖 {
            Some(覆盖) => 解析覆盖(覆盖)?,
            None => 主目录
                .ok_or_else(|| io::Error::other("用户主目录不可用"))?
                .join(".twinny"),
        };
        let 工作目录 = match 工作区覆盖 {
            Some(覆盖) => 解析覆盖(覆盖)?,
            None => 数据目录.join("workspace"),
        };
        Ok(Self {
            数据目录, 工作目录
        })
    }

    pub fn 读取权限(&self) -> io::Result<个人助理权限> {
        let 路径 = self.数据目录.join(权限配置文件);
        match fs::symlink_metadata(&路径) {
            Ok(属性) if 属性.is_file() => {
                let mut 选项 = OpenOptions::new();
                选项.read(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    选项.custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK);
                }
                #[cfg(windows)]
                {
                    use std::os::windows::fs::OpenOptionsExt;
                    use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
                    选项.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
                }
                let 文件 = 选项.open(&路径)?;
                if !文件.metadata()?.is_file() {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                let mut 内容 = Vec::new();
                文件
                    .take((权限配置上限 + 1) as u64)
                    .read_to_end(&mut 内容)?;
                if 内容.len() > 权限配置上限 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "个人助理权限配置过大",
                    ));
                }
                serde_json::from_slice(&内容)
                    .map_err(|错误| io::Error::new(io::ErrorKind::InvalidData, 错误))
            }
            Ok(_) => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "个人助理权限配置须为普通文件",
            )),
            Err(错误) if 错误.kind() == io::ErrorKind::NotFound => Ok(个人助理权限::default()),
            Err(错误) => Err(错误),
        }
    }

    pub fn 保存权限(&self, 权限: 个人助理权限) -> io::Result<()> {
        #[cfg(unix)]
        let 最早已存在目录 = self.数据目录.ancestors().find(|目录| 目录.is_dir());
        fs::create_dir_all(&self.数据目录)?;
        #[cfg(unix)]
        let 父目录句柄 = {
            let mut 句柄 = Vec::new();
            for 目录 in self.数据目录.ancestors() {
                句柄.push(fs::File::open(目录)?);
                if Some(目录) == 最早已存在目录 {
                    break;
                }
            }
            句柄
        };
        let 编码 = serde_json::to_vec(&权限)?;
        let 时间 = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let 序号 = 权限写入序号.fetch_add(1, Ordering::Relaxed);
        let 临时 = self.数据目录.join(format!(
            ".{权限配置文件}.{}.{时间}.{序号}.tmp",
            std::process::id()
        ));
        let mut 文件 = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&临时)?;
        let 写入 = 文件.write_all(&编码).and_then(|()| 文件.sync_all());
        drop(文件);
        let 目标 = self.数据目录.join(权限配置文件);
        #[cfg(windows)]
        let 结果 = 写入.and_then(|()| twinny_win_process::持久替换文件(&临时, &目标));
        #[cfg(not(windows))]
        let 结果 = 写入.and_then(|()| fs::rename(&临时, &目标));
        if 结果.is_err() {
            let _ = fs::remove_file(&临时);
        }
        结果?;
        #[cfg(unix)]
        for 目录 in 父目录句柄 {
            目录.sync_all().map_err(|错误| {
                io::Error::other(format!(
                    "权限配置已替换，但无法确认父目录写入持久存储：{错误}"
                ))
            })?;
        }
        Ok(())
    }

    /// 创建持久目录，沿用已有文件和目录内容。
    pub fn 准备工作目录(&self) -> io::Result<PathBuf> {
        let 工作目录 = crate::project_directory::待建绝对路径(&self.工作目录)?;
        fs::create_dir_all(&工作目录)?;
        核验工作目录(&工作目录)
    }
}

/// 已指定的工作目录必须存在且可读取。检查不写入引擎或项目配置。
pub fn 核验工作目录(目录: &Path) -> io::Result<PathBuf> {
    if !目录.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "工作目录须为绝对路径",
        ));
    }
    let 路径 = 目录.canonicalize()?;
    // read_dir 同时检查目录类型和访问权限。
    fs::read_dir(&路径)?;
    Ok(路径)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 核对已解包官方线程权限() {
        let 结果 = json!({"thread":{"id":"assistant-thread"}, "approvalPolicy":"never", "sandbox":{"type":"dangerFullAccess"}});
        let 工作目录 = std::env::temp_dir().canonicalize().unwrap();
        assert!(个人助理权限::完整访问.核对线程权限(&结果, &工作目录));
        assert!(!个人助理权限::只读.核对线程权限(&结果, &工作目录));
        assert!(!个人助理权限::完整访问.核对线程权限(&json!({"result":结果}), &工作目录));

        let mut 受限 = json!({"approvalPolicy":"on-request","sandbox":{
            "type":"workspaceWrite", "networkAccess":false, "writableRoots":[工作目录],
        }});
        assert_eq!(
            个人助理权限::从线程回执读取(&受限, &工作目录),
            Some(个人助理权限::工作区写入)
        );
        受限["sandbox"]["networkAccess"] = json!(true);
        assert_eq!(个人助理权限::从线程回执读取(&受限, &工作目录), None);
        受限["sandbox"]["networkAccess"] = json!(false);
        受限["sandbox"]["writableRoots"] = json!([工作目录, 工作目录.join("不在批准范围的目录")]);
        assert_eq!(个人助理权限::从线程回执读取(&受限, &工作目录), None);
    }

    #[test]
    #[cfg(windows)]
    fn 深层工作区中的权限可保存并替换() {
        let 根 =
            std::env::temp_dir().join(format!("twinny-permission-long-{}", std::process::id()));
        let 数据目录 = 根.join("测试 目录".repeat(25)).join("a".repeat(180));
        assert!(数据目录.to_str().unwrap().len() > 260);
        let 路径 = 个人助理目录 {
            工作目录: 数据目录.join("workspace"),
            数据目录,
        };
        路径.保存权限(个人助理权限::只读).unwrap();
        路径.保存权限(个人助理权限::工作区写入).unwrap();
        assert_eq!(路径.读取权限().unwrap(), 个人助理权限::工作区写入);
        fs::remove_dir_all(根).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn 无法编码的工作目录返回可处理错误() {
        use std::os::unix::ffi::OsStringExt;
        let 目录 = PathBuf::from(OsString::from_vec(vec![b'/', 0xff]));
        assert_eq!(
            个人助理权限::完整访问
                .codex新线程参数(&目录)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
    }

    #[test]
    fn 解析默认位置和两种覆盖并保留已有文件() {
        let 主目录 = std::env::temp_dir().join(format!(
            "twinny-personal-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        fs::create_dir(&主目录).unwrap();
        let 默认 = 个人助理目录::解析(Some(&主目录), None, None).unwrap();
        assert_eq!(默认.工作目录, 主目录.join(".twinny/workspace"));
        assert_eq!(默认.读取权限().unwrap(), 个人助理权限::完整访问);
        默认.保存权限(个人助理权限::只读).unwrap();
        assert_eq!(默认.读取权限().unwrap(), 个人助理权限::只读);
        默认.保存权限(个人助理权限::工作区写入).unwrap();
        assert_eq!(默认.读取权限().unwrap(), 个人助理权限::工作区写入);
        fs::write(默认.数据目录.join(权限配置文件), "invalid").unwrap();
        assert_eq!(
            默认.读取权限().unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        fs::write(
            默认.数据目录.join(权限配置文件),
            vec![b' '; 权限配置上限 + 1],
        )
        .unwrap();
        assert_eq!(
            默认.读取权限().unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );

        assert!(!默认.工作目录.exists());
        let 指定根 =
            个人助理目录::解析(Some(&主目录), Some("~/自定义 Twinny".into()), None).unwrap();
        assert_eq!(
            指定根.工作目录,
            主目录.join("自定义 Twinny").join("workspace")
        );
        let 工作区 = 个人助理目录::解析(
            Some(&主目录),
            Some(主目录.join("自定义 Twinny").into_os_string()),
            Some(主目录.join("个人文件").into_os_string()),
        )
        .unwrap();
        let 目录 = 工作区.准备工作目录().unwrap();
        let 文档 = 目录.join("笔记.md");
        fs::write(&文档, "keep").unwrap();
        assert_eq!(工作区.准备工作目录().unwrap(), 目录);
        assert_eq!(fs::read_to_string(文档).unwrap(), "keep");
        assert!(!目录.join(".git").exists());
        assert!(!目录.join(".codex").exists());
        assert!(核验工作目录(&主目录.join("missing")).is_err());
        assert!(个人助理目录::解析(Some(&主目录), None, Some("relative".into())).is_err());
        fs::remove_dir_all(主目录).unwrap();
    }
}

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

const 配置文件: &str = "kody-appearance.json";
const 配置容量: u64 = 4096;
static 写入序号: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Kody外观设置 {
    #[serde(rename = "titleLogo")]
    pub 标题标识: bool,
    #[serde(rename = "collapsedIcon")]
    pub 折叠图标: bool,
    #[serde(rename = "screenScroll")]
    pub 屏幕滚动: bool,
    #[serde(rename = "typingAnimation")]
    pub 敲键盘: bool,
}

#[derive(Clone, Copy, Debug, Deserialize)]
pub enum Kody外观选项 {
    #[serde(rename = "titleLogo")]
    标题标识,
    #[serde(rename = "collapsedIcon")]
    折叠图标,
    #[serde(rename = "screenScroll")]
    屏幕滚动,
    #[serde(rename = "typingAnimation")]
    敲键盘,
}

impl Kody外观选项 {
    fn 值(self, 设置: &mut Kody外观设置) -> &mut bool {
        match self {
            Self::标题标识 => &mut 设置.标题标识,
            Self::折叠图标 => &mut 设置.折叠图标,
            Self::屏幕滚动 => &mut 设置.屏幕滚动,
            Self::敲键盘 => &mut 设置.敲键盘,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize)]
pub enum Kody外观选项组 {
    #[serde(rename = "branding")]
    品牌标识,
    #[serde(rename = "motion")]
    动态效果,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(tag = "action", deny_unknown_fields)]
pub enum Kody外观操作 {
    #[serde(rename = "read")]
    读取,
    #[serde(rename = "set")]
    设置 {
        #[serde(rename = "option")]
        选项: Kody外观选项,
        #[serde(rename = "enabled")]
        启用: bool,
    },
    #[serde(rename = "resetOption")]
    恢复单项 {
        #[serde(rename = "option")]
        选项: Kody外观选项,
    },
    #[serde(rename = "resetGroup")]
    恢复整组 {
        #[serde(rename = "group")]
        组: Kody外观选项组,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct Kody外观快照 {
    #[serde(rename = "current")]
    pub 当前: Kody外观设置,
    #[serde(rename = "defaults")]
    pub 默认: Kody外观设置,
}

pub struct Kody外观存储 {
    目录: PathBuf,
}

struct 外观写锁(File);

impl Drop for 外观写锁 {
    fn drop(&mut self) {
        // Linux can briefly share the file description with a concurrently forked child.
        let _ = self.0.unlock();
    }
}

impl Kody外观存储 {
    pub fn 打开(目录: &Path) -> io::Result<Self> {
        let 目录 = 目录.canonicalize()?;
        if !目录.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "配置位置必须是目录",
            ));
        }
        Ok(Self { 目录 })
    }

    pub fn 执行(&self, 操作: Kody外观操作) -> io::Result<Kody外观快照> {
        let 路径 = self.目录.join(配置文件);
        let mut 默认 = Kody外观设置::default();
        if matches!(操作, Kody外观操作::读取) {
            return Ok(Kody外观快照 {
                当前: 读取设置(&路径)?,
                默认,
            });
        }

        let 锁路径 = self.目录.join("kody-appearance.lock");
        检查文件(&锁路径)?;
        let 锁 = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(锁路径)?;
        锁.try_lock().map_err(|错误| match 错误 {
            TryLockError::WouldBlock => {
                io::Error::new(io::ErrorKind::WouldBlock, "Kody 外观配置正在更新")
            }
            TryLockError::Error(错误) => 错误,
        })?;
        let _写入锁 = 外观写锁(锁);
        let 原配置 = 读取设置(&路径)?;
        let mut 当前 = 原配置;
        match 操作 {
            Kody外观操作::读取 => unreachable!(),
            Kody外观操作::设置 { 选项, 启用 } => *选项.值(&mut 当前) = 启用,
            Kody外观操作::恢复单项 { 选项 } => *选项.值(&mut 当前) = *选项.值(&mut 默认),
            Kody外观操作::恢复整组 {
                组: Kody外观选项组::品牌标识,
            } => {
                当前.标题标识 = 默认.标题标识;
                当前.折叠图标 = 默认.折叠图标;
            }
            Kody外观操作::恢复整组 {
                组: Kody外观选项组::动态效果,
            } => {
                当前.屏幕滚动 = 默认.屏幕滚动;
                当前.敲键盘 = 默认.敲键盘;
            }
        }
        if 当前 != 原配置 {
            self.写入(&路径, 当前)?;
        }
        Ok(Kody外观快照 { 当前, 默认 })
    }

    fn 写入(&self, 路径: &Path, 设置: Kody外观设置) -> io::Result<()> {
        let 编码 = serde_json::to_vec(&设置)?;
        let 时刻 = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let 临时路径 = self.目录.join(format!(
            ".{配置文件}.{}.{时刻}.{}.tmp",
            std::process::id(),
            写入序号.fetch_add(1, Ordering::Relaxed),
        ));
        let mut 临时 = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&临时路径)?;
        let 写入 = 临时.write_all(&编码).and_then(|()| 临时.sync_all());
        drop(临时);
        let 结果 = 写入.and_then(|()| fs::rename(&临时路径, 路径));
        if 结果.is_err() {
            let _ = fs::remove_file(临时路径);
        }
        结果
    }
}

fn 检查文件(路径: &Path) -> io::Result<()> {
    match fs::symlink_metadata(路径) {
        Ok(属性) if 属性.is_file() => Ok(()),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Kody 外观配置须为普通文件",
        )),
        Err(错误) if 错误.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(错误) => Err(错误),
    }
}

fn 读取设置(路径: &Path) -> io::Result<Kody外观设置> {
    检查文件(路径)?;
    let 文件 = match File::open(路径) {
        Ok(文件) => 文件,
        Err(错误) if 错误.kind() == io::ErrorKind::NotFound => {
            return Ok(Kody外观设置::default());
        }
        Err(错误) => return Err(错误),
    };
    let mut 内容 = Vec::new();
    文件.take(配置容量 + 1).read_to_end(&mut 内容)?;
    if 内容.len() as u64 > 配置容量 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Kody 外观配置超过容量限制",
        ));
    }
    serde_json::from_slice(&内容).map_err(|错误| io::Error::new(io::ErrorKind::InvalidData, 错误))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn 默认关闭且单项和整组恢复保留其他设置() {
        let 目录 = std::env::temp_dir().join(format!(
            "twinny-kody-appearance-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&目录).unwrap();
        let 凭据 = 目录.join("auth.json");
        fs::write(&凭据, "fixture only").unwrap();
        let 操作 = |参数| {
            Kody外观存储::打开(&目录)
                .unwrap()
                .执行(serde_json::from_value(参数).unwrap())
                .unwrap()
        };
        let 初始 = 操作(json!({"action":"read"}));
        let 默认 = json!({"titleLogo":false,"collapsedIcon":false,"screenScroll":false,"typingAnimation":false});
        assert_eq!(
            serde_json::to_value(初始).unwrap(),
            json!({"current":默认,"defaults":默认})
        );
        assert!(!目录.join(配置文件).exists());
        for 选项 in [
            "titleLogo",
            "collapsedIcon",
            "screenScroll",
            "typingAnimation",
        ] {
            操作(json!({"action":"set","option":选项,"enabled":true}));
        }
        let 单项 = 操作(json!({"action":"resetOption","option":"collapsedIcon"}));
        assert!(
            单项.当前.标题标识 && !单项.当前.折叠图标 && 单项.当前.屏幕滚动 && 单项.当前.敲键盘
        );
        let 品牌 = 操作(json!({"action":"resetGroup","group":"branding"}));
        assert!(
            !品牌.当前.标题标识 && !品牌.当前.折叠图标 && 品牌.当前.屏幕滚动 && 品牌.当前.敲键盘
        );
        assert_eq!(操作(json!({"action":"read"})), 品牌);
        assert_eq!(操作(json!({"action":"resetGroup","group":"motion"})), 初始);
        assert_eq!(fs::read_to_string(凭据).unwrap(), "fixture only");
        let 文件 = 目录.join(配置文件);
        fs::write(&文件, r#"{"screenScroll":"true"}"#).unwrap();
        let 错误 = Kody外观存储::打开(&目录)
            .unwrap()
            .执行(Kody外观操作::恢复整组 {
                组: Kody外观选项组::动态效果,
            })
            .unwrap_err();
        assert_eq!(错误.kind(), io::ErrorKind::InvalidData);
        assert_eq!(
            fs::read_to_string(文件).unwrap(),
            r#"{"screenScroll":"true"}"#
        );
        fs::remove_dir_all(目录).unwrap();
    }
}

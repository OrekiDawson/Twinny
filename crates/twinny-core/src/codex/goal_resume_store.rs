//! WIP：只读取兼容的恢复状态；写入和跨进程租约尚未实现，禁止生产接入。

use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum 状态错误 {
    #[error("无法读取恢复状态")]
    文件(#[from] io::Error),
    #[error("恢复状态 JSON 无效")]
    Json(#[from] serde_json::Error),
    #[error("恢复状态文件冲突")]
    文件冲突,
    #[error("恢复状态格式无效")]
    格式无效,
    #[error("线程存在需要人工处理的旧恢复记录")]
    旧记录,
}

/// 与现有状态文件兼容的只读快照；它不能证明跨进程锁已持有。
pub struct 恢复状态 {
    文件: PathBuf,
    旧记录: Vec<String>,
    待恢复: BTreeMap<String, f64>,
}

impl 恢复状态 {
    pub fn 文件(&self) -> &Path {
        &self.文件
    }

    pub fn 标记(&self, 线程: &str) -> Result<Option<f64>, 状态错误> {
        if self.旧记录.iter().any(|记录| 记录 == 线程) {
            return Err(状态错误::旧记录);
        }
        Ok(self.待恢复.get(线程).copied())
    }
}

/// 原文件和 v2 同时存在时，仅原文件是旧字符串数组才允许选择 v2。
pub fn 读取状态(目录: &Path) -> Result<恢复状态, 状态错误> {
    let 原文件 = 目录.join("twinny-pending-goal-resumes.json");
    let 新文件 = 目录.join("twinny-pending-goal-resumes.json.v2");
    let 原值 = 读取文件(&原文件)?;
    let 新值 = 读取文件(&新文件)?;
    let 旧数组 = 原值
        .as_ref()
        .and_then(Value::as_array)
        .filter(|数组| 数组.iter().all(Value::is_string));
    let 旧记录 = 旧数组
        .map(|数组| {
            数组
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    if 旧数组.is_none() && 原值.is_some() && 新值.is_some() {
        return Err(状态错误::文件冲突);
    }
    let (文件, 值) = if 旧数组.is_some() || 新值.is_some() {
        (新文件, 新值)
    } else {
        (原文件, 原值)
    };
    let mut 待恢复 = BTreeMap::new();
    if let Some(值) = 值 {
        let 对象 = 值.as_object().ok_or(状态错误::格式无效)?;
        for (线程, 值) in 对象 {
            let 时间 = 值
                .as_f64()
                .filter(|值| 值.is_finite())
                .ok_or(状态错误::格式无效)?;
            待恢复.insert(线程.clone(), 时间);
        }
    }
    Ok(恢复状态 {
        文件,
        旧记录,
        待恢复,
    })
}

fn 读取文件(文件: &Path) -> Result<Option<Value>, 状态错误> {
    match fs::read(文件) {
        Ok(字节) => Ok(Some(serde_json::from_slice(&字节)?)),
        Err(错误) if 错误.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(错误) => Err(错误.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static 编号: AtomicU64 = AtomicU64::new(0);
    struct 临时目录(PathBuf);
    impl 临时目录 {
        fn 新建() -> Self {
            let 路径 = std::env::temp_dir().join(format!(
                "twinny-goal-store-{}-{}",
                std::process::id(),
                编号.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&路径).unwrap();
            Self(路径)
        }
        fn 写(&self, 文件: &str, 内容: &str) {
            fs::write(self.0.join(文件), 内容).unwrap();
        }
    }
    impl Drop for 临时目录 {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn 空状态与正常状态() {
        let 目录 = 临时目录::新建();
        let 状态 = 读取状态(&目录.0).unwrap();
        assert!(状态.文件().ends_with("twinny-pending-goal-resumes.json"));
        assert_eq!(状态.标记("t").unwrap(), None);
        目录.写("twinny-pending-goal-resumes.json", r#"{"t":42,"other":-1}"#);
        let 状态 = 读取状态(&目录.0).unwrap();
        assert_eq!(状态.标记("t").unwrap(), Some(42.0));
        assert_eq!(状态.标记("other").unwrap(), Some(-1.0));
    }

    #[test]
    fn 旧数组保留且阻止对应线程() {
        let 目录 = 临时目录::新建();
        let 原文 = r#"["legacy"]"#;
        目录.写("twinny-pending-goal-resumes.json", 原文);
        目录.写(
            "twinny-pending-goal-resumes.json.v2",
            r#"{"other":7,"legacy":9}"#,
        );
        let 状态 = 读取状态(&目录.0).unwrap();
        assert!(状态.文件().ends_with("twinny-pending-goal-resumes.json.v2"));
        assert!(matches!(状态.标记("legacy"), Err(状态错误::旧记录)));
        assert_eq!(状态.标记("other").unwrap(), Some(7.0));
        assert_eq!(
            fs::read_to_string(目录.0.join("twinny-pending-goal-resumes.json")).unwrap(),
            原文
        );
    }

    #[test]
    fn 冲突或损坏时拒绝读取且保留文件() {
        let 目录 = 临时目录::新建();
        let 文件 = "twinny-pending-goal-resumes.json";
        目录.写(文件, r#"{"a":1}"#);
        目录.写("twinny-pending-goal-resumes.json.v2", "{}");
        assert!(matches!(读取状态(&目录.0), Err(状态错误::文件冲突)));
        fs::remove_file(目录.0.join("twinny-pending-goal-resumes.json.v2")).unwrap();
        for 内容 in ["[1]", "null", r#"{"a":"1"}"#, "{"] {
            目录.写(文件, 内容);
            assert!(读取状态(&目录.0).is_err());
            assert_eq!(fs::read_to_string(目录.0.join(文件)).unwrap(), 内容);
        }
    }
}

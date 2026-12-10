use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};
use twinny_core::codex::app_server::AppServerProcess;
use twinny_core::codex::connection::Codex连接;
use twinny_core::codex::重试配置::{
    Codex重试配置, Provider重试配置, 原生最大重试次数, 重试类别, 重试配置修改, 重试配置错误,
};

use twinny_core::codex::重试默认值::{配置域重试默认值, 重试默认值存储};

const 命令用法: &str = "用法：twinny-retry <Codex程序> <CODEX_HOME> <工作目录> show <Provider>\n      twinny-retry <Codex程序> <CODEX_HOME> <工作目录> set <Provider> <request|stream> <次数|inherit>\n      twinny-retry <Codex程序> <CODEX_HOME> <工作目录> reset-provider <Provider>\n      twinny-retry <Codex程序> <CODEX_HOME> <工作目录> bound-connections\n      twinny-retry <Codex程序> <CODEX_HOME> <工作目录> reset-connections\n      twinny-retry <Codex程序> <CODEX_HOME> <工作目录> show-default\n      twinny-retry <Codex程序> <CODEX_HOME> <工作目录> set-default <request|stream> <次数|inherit>\n      twinny-retry <Codex程序> <CODEX_HOME> <工作目录> reset-defaults\n      为选定配置域启用有限连接重试，新会话按官方引擎配置载入。";

#[tokio::main(flavor = "current_thread")]
async fn main() -> std::process::ExitCode {
    if std::env::args_os()
        .nth(1)
        .is_some_and(|参数| 参数 == "--help" || 参数 == "-h")
    {
        println!("{命令用法}");
        return std::process::ExitCode::SUCCESS;
    }
    match 执行().await {
        Ok(结果) => {
            if 输出结果(&mut io::stdout().lock(), &结果).is_err() {
                let _ = writeln!(
                    io::stderr().lock(),
                    "输出失败，配置操作可能已经执行，请重新读取配置后再决定是否重试"
                );
                std::process::ExitCode::FAILURE
            } else {
                退出状态(&结果)
            }
        }
        Err(错误) => {
            eprintln!("{错误}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn 输出结果(输出: &mut impl Write, 结果: &Value) -> io::Result<()> {
    writeln!(输出, "{结果}")?;
    输出.flush()
}

fn 退出状态(结果: &Value) -> std::process::ExitCode {
    if 结果["requestedValueNotConfirmed"] == true {
        std::process::ExitCode::FAILURE
    } else {
        std::process::ExitCode::SUCCESS
    }
}

async fn 执行() -> Result<Value, Box<dyn std::error::Error>> {
    let mut 参数 = std::env::args_os().skip(1);
    let 程序 = 参数.next().map(PathBuf::from).ok_or(命令用法)?;
    let 配置域 = 目录参数(参数.next().map(PathBuf::from))?;
    let 工作目录 = 目录参数(参数.next().map(PathBuf::from))?;
    let 动作 = 参数
        .next()
        .and_then(|动作| 动作.into_string().ok())
        .ok_or(命令用法)?;
    let 默认值存储 = 重试默认值存储::打开(&配置域)?;
    match 动作.as_str() {
        "show-default" if 参数.next().is_none() => {
            return Ok(默认值存储.读取()?.展示());
        }
        "reset-defaults" if 参数.next().is_none() => {
            return Ok(默认值存储.恢复默认()?.展示());
        }
        "set-default" => {
            let 类别 = 解析类别(参数.next().as_deref().and_then(|类别| 类别.to_str()))?;
            let 值 = 参数.next().ok_or(命令用法)?;
            let 次数 = if 值 == "inherit" {
                None
            } else {
                Some(解析次数(值.to_str())?)
            };
            if 参数.next().is_some() {
                return Err(命令用法.into());
            }
            return Ok(默认值存储.设置(类别, 次数)?.展示());
        }
        _ => {}
    }
    let 默认值 = 默认值存储.读取()?;
    let 仅连接 = matches!(动作.as_str(), "bound-connections" | "reset-connections");
    let 供应商 = match 参数.next() {
        Some(名称) => 名称.into_string().map_err(|_| 命令用法)?,
        None if 仅连接 => String::new(),
        None => return Err(命令用法.into()),
    };
    let 编辑 = match 动作.as_str() {
        "show" => None,
        "reset-provider" => Some(重试配置修改::恢复Provider默认 { 类别: None }),
        "bound-connections" => Some(重试配置修改::启用有限连接重试),
        "reset-connections" => Some(重试配置修改::恢复连接重试默认),
        "set" => {
            let 类别 = 解析类别(参数.next().as_deref().and_then(|类别| 类别.to_str()))?;
            let 值 = 参数.next().ok_or(命令用法)?;
            Some(if 值 == "inherit" {
                重试配置修改::恢复Provider默认 {
                    类别: Some(类别)
                }
            } else {
                重试配置修改::Provider次数 {
                    类别,
                    次数: 解析次数(值.to_str())?,
                }
            })
        }
        _ => return Err(命令用法.into()),
    };
    if 参数.next().is_some() {
        return Err(命令用法.into());
    }
    let mut 进程 = AppServerProcess::spawn(&程序, &工作目录, Some(&配置域))
        .await
        .map_err(|_| "无法启动指定的官方 Codex App Server")?;
    tokio::time::timeout(
        Duration::from_secs(10),
        进程.initialize(
            1,
            json!({"clientInfo":{"name":"twinny-retry","version":env!("CARGO_PKG_VERSION")},"capabilities":null}),
        ),
    )
    .await
    .map_err(|_| "初始化官方 Codex App Server 超时")?
    .map_err(|_| "初始化官方 Codex App Server 失败")?;
    let (连接, mut 事件) = Codex连接::启动(进程);
    let 消费 = tokio::spawn(async move { while 事件.recv().await.is_some() {} });
    let 结果 = 异步执行(&连接, &配置域, &工作目录, &供应商, 编辑, 默认值).await;
    let 关闭 = tokio::time::timeout(Duration::from_secs(10), 连接.关闭()).await;
    消费.abort();
    let 结果 = 结果?;
    if !matches!(关闭, Ok(Ok(()))) {
        return Err("官方 Codex 配置进程关闭未确认，请核对实际配置".into());
    }
    Ok(结果)
}

async fn 异步执行(
    连接: &Codex连接,
    配置域: &Path,
    工作目录: &Path,
    供应商: &str,
    编辑: Option<重试配置修改>,
    默认值: 配置域重试默认值,
) -> Result<Value, Box<dyn std::error::Error>> {
    let 服务 = Codex重试配置::新建(连接, 配置域, 工作目录)?;
    let 仅连接 = matches!(
        编辑,
        Some(重试配置修改::启用有限连接重试 | 重试配置修改::恢复连接重试默认)
    );
    let 当前 = if 仅连接 {
        服务.读取域连接设置().await?
    } else {
        服务.读取(供应商).await?
    };
    let Some(修改) = 编辑 else {
        return Ok(展示配置(&当前, 默认值));
    };
    let 兼容输出 = if 仅连接 && !供应商.is_empty() {
        match 服务.读取(供应商).await {
            Ok(配置) => Some(展示配置(&配置, 默认值)),
            Err(错误 @ (重试配置错误::内置Provider不支持 | 重试配置错误::Provider不支持)) =>
            {
                let mut 结果 = 展示配置(&当前, 默认值);
                结果["provider"] = json!(供应商);
                if matches!(错误, 重试配置错误::Provider不支持) {
                    结果["providerAvailable"] = json!(false);
                    结果["atDefault"]["request"] = Value::Null;
                    结果["atDefault"]["stream"] = Value::Null;
                    结果["resolvedRequestMaxRetries"] = Value::Null;
                    结果["resolvedStreamMaxRetries"] = Value::Null;
                    结果["nativeDefaultsInheritedWhenUnset"] = json!(false);
                }
                Some(结果)
            }
            Err(错误) => return Err(错误.into()),
        }
    } else {
        None
    };
    let 版本 = 当前.用户配置版本.ok_or("选定配置域没有可编辑的用户配置")?;
    let 更新 = 服务.设置(供应商, 修改, &版本).await?;
    let mut 结果 = 展示配置(&更新.配置, 默认值);
    if let Some(mut 兼容) = 兼容输出 {
        for 字段 in [
            "configuredUnboundedConnectionRetries",
            "connectionRetryMode",
            "canEditUserConfig",
        ] {
            兼容[字段] = 结果[字段].take();
        }
        兼容["atDefault"]["connections"] = 结果["atDefault"]["connections"].take();
        结果 = 兼容;
    } else if 仅连接 {
        结果 = json!({
            "configuredUnboundedConnectionRetries":结果["configuredUnboundedConnectionRetries"],
            "connectionRetryMode":结果["connectionRetryMode"],
            "atDefault": {"connections": 结果["atDefault"]["connections"]},
            "canEditUserConfig":结果["canEditUserConfig"]
        });
    }
    结果["requestedValueNotConfirmed"] = json!(更新.请求值未确认);
    结果["activeThreadsReloaded"] = json!(false);
    Ok(结果)
}

fn 解析类别(类别: Option<&str>) -> Result<重试类别, &'static str> {
    match 类别 {
        Some("request") => Ok(重试类别::请求),
        Some("stream") => Ok(重试类别::流重连),
        _ => Err(命令用法),
    }
}

fn 解析次数(次数: Option<&str>) -> Result<u64, &'static str> {
    次数
        .and_then(|次数| 次数.parse::<u64>().ok())
        .filter(|次数| *次数 <= 原生最大重试次数)
        .ok_or("重试次数须为 0 到 100 之间的整数")
}

fn 目录参数(目录: Option<PathBuf>) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let 目录 = 目录
        .ok_or(命令用法)?
        .canonicalize()
        .map_err(|_| "指定目录不可用")?;
    if !目录.is_dir() {
        return Err("配置域和工作目录必须是现有目录".into());
    }
    Ok(目录)
}

fn 展示配置(配置: &Provider重试配置, 默认值: 配置域重试默认值) -> Value {
    let 连接重试模式 = match 配置.无界连接重试配置 {
        Some(false) => "explicitly-bounded",
        Some(true) => "explicitly-unbounded",
        None => "engine-default",
    };
    json!({
        "provider":配置.供应商,
        "configuredRequestMaxRetries":配置.请求,
        "configuredStreamMaxRetries":配置.流重连,
        "configuredUnboundedConnectionRetries":配置.无界连接重试配置,
        "connectionRetryMode":连接重试模式,
        "canEditUserConfig":配置.用户配置版本.is_some(),
        "atDefault": {
            "request": 配置.已继承(重试类别::请求),
            "stream": 配置.已继承(重试类别::流重连),
            "connections": !配置.连接重试有用户覆盖,
        },
        "domainDefaults": 默认值.展示(),
        "resolvedRequestMaxRetries": 配置.请求.or(默认值.请求),
        "resolvedStreamMaxRetries": 配置.流重连.or(默认值.流重连),
        "nativeDefaultsInheritedWhenUnset": true,
        "effectiveRetriesStatus": "unverified",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 输出或刷新失败时返回错误() {
        struct 失败输出(bool);
        impl Write for 失败输出 {
            fn write(&mut self, 数据: &[u8]) -> io::Result<usize> {
                if self.0 {
                    Ok(数据.len())
                } else {
                    Err(io::Error::other("write failed"))
                }
            }
            fn flush(&mut self) -> io::Result<()> {
                Err(io::Error::other("flush failed"))
            }
        }
        assert!(输出结果(&mut 失败输出(false), &json!({})).is_err());
        assert!(输出结果(&mut 失败输出(true), &json!({})).is_err());
    }

    #[test]
    fn 未确认的配置写入返回失败状态() {
        assert_eq!(
            退出状态(&json!({"requestedValueNotConfirmed":true})),
            std::process::ExitCode::FAILURE
        );
        assert_eq!(
            退出状态(&json!({"requestedValueNotConfirmed":false})),
            std::process::ExitCode::SUCCESS
        );
        assert_eq!(
            退出状态(&json!({"configuredRequestMaxRetries":0})),
            std::process::ExitCode::SUCCESS
        );
    }

    #[test]
    fn 展示配置值时不冒充实际生效次数() {
        let 展示 = 展示配置(
            &Provider重试配置 {
                供应商: "fixture".into(),
                请求: Some(101),
                流重连: None,
                无界连接重试配置: Some(false),
                连接重试有用户覆盖: true,
                用户配置版本: Some("version".into()),
                请求有用户覆盖: true,
                流重连有用户覆盖: false,
            },
            配置域重试默认值 {
                请求: Some(5),
                流重连: Some(0),
            },
        );
        assert_eq!(展示["configuredRequestMaxRetries"], 101);
        assert_eq!(展示["resolvedRequestMaxRetries"], 101);
        assert_eq!(展示["resolvedStreamMaxRetries"], 0);
        assert_eq!(展示["effectiveRetriesStatus"], "unverified");
        assert_eq!(展示["configuredUnboundedConnectionRetries"], false);
        assert_eq!(展示["connectionRetryMode"], "explicitly-bounded");
        assert_eq!(展示["atDefault"]["connections"], false);
        assert!(展示.get("requestMaxRetries").is_none());
    }
}

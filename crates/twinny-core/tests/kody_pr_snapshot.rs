#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};
use twinny_core::Kody服务::{Kody执行错误, Kody服务, Kody调用者, Kody运行上下文};

struct 夹具(PathBuf);

static 夹具序号: AtomicU64 = AtomicU64::new(0);

fn 创建夹具(前缀: &str, 编号: u128) -> 夹具 {
    let 序号 = 夹具序号.fetch_add(1, Ordering::Relaxed);
    let 路径 = std::env::temp_dir().join(format!("{前缀}-{}-{编号}-{序号}", std::process::id()));
    std::fs::create_dir(&路径).unwrap();
    夹具(路径)
}

impl Drop for 夹具 {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[tokio::test]
async fn 缺少远端提交时活动审查可返回但不得复用或触发() {
    let 编号 = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let 根 = 创建夹具("Kody缺少提交", 编号);
    assert!(
        std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&根.0)
            .status()
            .unwrap()
            .success()
    );
    let 仓库 = format!("fixture{编号}/repo");
    let gh = 程序(
        &根.0,
        "gh",
        r##"#!/bin/sh
case "$1 $2" in
  '--version '|'auth status') exit 0 ;;
  'pr view') printf '{"number":108,"headRefOid":"1111111111111111111111111111111111111111","baseRefOid":"2222222222222222222222222222222222222222","headRepository":{"nameWithOwner":"example/source"},"url":"https://github.com/example/repo/pull/108","isDraft":false,"state":"OPEN"}\n' ;;
  'api --hostname') [ "$3" = github.com ] && [ "$4" = --include ] || exit 11; printf 'HTTP/2 201\r\n\r\n{"id":1}\n'; printf 'comment\n' >> comments ;;
  *) exit 1 ;;
esac
"##,
    );
    let kodus = 程序(
        &根.0,
        "kodus",
        r##"#!/bin/sh
case "$1 $2" in
  '--version ') printf '1.0\n' ;;
  'config remote') printf '{}\n' ;;
  'pr reviews')
    if [ -f empty ]; then printf '{"runs":[],"truncated":false}\n';
    elif [ -f complete ]; then printf '{"runs":[{"reviewedCommitSha":"1111111111111111111111111111111111111111","automationExecution":{"status":"success"},"codeReviewTimeline":[{"stageName":"AgentReviewStage","status":"success"}]}],"truncated":false}\n';
    else printf '{"runs":[{"automationExecution":{"status":"in_progress"}}],"truncated":true}\n'; fi ;;
  *) exit 1 ;;
esac
"##,
    );
    let git = 程序(
        &根.0,
        "git-wrapper",
        r##"#!/bin/sh
case "$3" in
  branch) printf 'branch\n'; exit 0 ;;
  rev-parse) printf 'local-head\n'; exit 0 ;;
  diff)
    [ "$4" = --name-only ] && [ "$5" = "2222222222222222222222222222222222222222..1111111111111111111111111111111111111111" ] || exit 41
    printf 'diff\n' >> "$2/diff.log"
    exit 42 ;;
esac
exec git "$@"
"##,
    );
    let 服务 = Kody服务::使用程序(kodus, gh, git);
    let 上下文 = Kody运行上下文 {
        工作树: 根.0.clone(),
        配置指纹: String::new(),
        范围指纹: String::new(),
        调用者: Kody调用者::宿主,
        审查写入启动截止时间: None,
        截止时间: Instant::now() + Duration::from_secs(30),
    };
    let 命令 = format!("/kody review --repo {仓库} --pr 108");
    let 结果 = 服务.执行(&命令, &上下文).await.unwrap();
    assert_eq!(结果["status"], "existing_review");
    assert_eq!(结果["active"]["status"], "in_progress");
    assert_eq!(结果["coverage"], "unknown");
    assert_eq!(结果["submitted"], false);
    assert!(!根.0.join("diff.log").exists());
    assert!(!根.0.join("comments").exists());

    std::fs::write(根.0.join("complete"), "").unwrap();
    assert!(matches!(
        服务.执行(&命令, &上下文).await.unwrap_err(),
        Kody执行错误::命令失败("外部命令", 退出码) if 退出码 == "42"
    ));
    assert_eq!(
        std::fs::read_to_string(根.0.join("diff.log")).unwrap(),
        "diff\n"
    );
    std::fs::write(根.0.join("empty"), "").unwrap();
    assert!(matches!(
        服务.执行(&命令, &上下文).await.unwrap_err(),
        Kody执行错误::命令失败("外部命令", 退出码) if 退出码 == "42"
    ));
    assert_eq!(
        std::fs::read_to_string(根.0.join("diff.log")).unwrap(),
        "diff\ndiff\n"
    );
    assert!(!根.0.join("comments").exists());
}

fn 程序(目录: &Path, 名称: &str, 内容: &str) -> PathBuf {
    let 路径 = 目录.join(名称);
    std::fs::write(&路径, 内容).unwrap();
    std::fs::set_permissions(&路径, std::fs::Permissions::from_mode(0o700)).unwrap();
    路径
}

#[tokio::test]
async fn 远端历史回退不重复发送审查评论() {
    let 编号 = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let 根 = 创建夹具("Kody历史回退", 编号);
    let 仓库 = format!("fixture{编号}/repo");
    let gh = 程序(
        &根.0,
        "gh",
        r##"#!/bin/sh
case "$1 $2" in
  '--version '|'auth status') exit 0 ;;
  'pr view') printf '{"number":108,"headRefOid":"head","baseRefOid":"base","headRepository":{"nameWithOwner":"example/source"},"url":"https://github.com/example/repo/pull/108","isDraft":false,"state":"OPEN"}\n' ;;
  'api --hostname') [ "$3" = github.com ] && [ "$4" = --include ] || exit 11; printf 'HTTP/2 201\r\n\r\n{"id":1}\n'; printf 'comment\n' >> comments ;;
  *) exit 1 ;;
esac
"##,
    );
    let kodus = 程序(
        &根.0,
        "kodus",
        r##"#!/bin/sh
case "$1 $2" in
  '--version ') printf '1.0\n' ;;
  'config remote') printf '{}\n' ;;
  'pr reviews')
    if [ ! -f seen ]; then
      : > seen
      printf '{"runs":[{"reviewedCommitSha":"head","createdAt":"2026-12-08T00:00:02Z","url":"https://example.test/success","automationExecution":{"uuid":"success-id","status":"success"},"codeReviewTimeline":[{"stageName":"AgentReviewStage","status":"success"}]}],"truncated":false}\n'
    elif [ -f newer ]; then
      printf '{"runs":[{"reviewedCommitSha":"head","automationExecution":{"uuid":"failure-id","status":"error"}},{"reviewedCommitSha":"head","url":"https://example.test/success","automationExecution":{"uuid":"success-id","status":"success"},"codeReviewTimeline":[{"stageName":"AgentReviewStage","status":"success"}]}],"truncated":false}\n'
    else
      printf '{"runs":[{"reviewedCommitSha":"head","createdAt":"2026-12-08T00:00:01Z","url":"https://example.test/failure","automationExecution":{"status":"error"}}],"truncated":false}\n'
    fi ;;
  *) exit 1 ;;
esac
"##,
    );
    let git = 程序(
        &根.0,
        "git",
        r##"#!/bin/sh
case "$3" in
  branch) printf 'branch\n' ;;
  rev-parse) printf 'head\n' ;;
  diff) printf 'src/file.rs\n' ;;
  *) exit 1 ;;
esac
"##,
    );
    let 服务 = Kody服务::使用程序(kodus, gh, git);
    let 上下文 = Kody运行上下文 {
        工作树: 根.0.clone(),
        配置指纹: String::new(),
        范围指纹: String::new(),
        调用者: Kody调用者::宿主,
        审查写入启动截止时间: None,
        截止时间: Instant::now() + Duration::from_secs(30),
    };
    let 命令 = format!("/kody review --repo {仓库} --pr 108");
    let 首次 = 服务.执行(&命令, &上下文).await.unwrap();
    assert_eq!(首次["status"], "reused");
    assert!(matches!(
        服务.执行(&命令, &上下文).await,
        Err(Kody执行错误::输出无效(
            "同一提交存在成功缓存与失败记录，无法确认先后，未触发审查"
        ))
    ));
    assert!(!根.0.join("comments").exists());
    std::fs::write(根.0.join("newer"), "yes").unwrap();
    let 重试 = 服务.执行(&命令, &上下文).await.unwrap();
    assert_eq!(重试["status"], "accepted");
    assert_eq!(
        std::fs::read_to_string(根.0.join("comments")).unwrap(),
        "comment\n"
    );
}

async fn 执行场景(变化: &str) {
    let 编号 = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let 根 = 创建夹具("Kody拉取请求快照夹具", 编号);
    let 仓库 = format!("fixture{编号}/repo");
    std::fs::write(根.0.join("repo"), &仓库).unwrap();
    if 变化 == "lock" {
        std::fs::write(根.0.join("change-on-lock"), "yes").unwrap();
    }
    let gh = 程序(
        &根.0,
        "gh",
        r##"#!/bin/sh
case "$1 $2" in
  '--version '|'auth status') exit 0 ;;
  'pr view')
    printf 'view\n' >> gh.log
    pr_view_count=$(wc -l < gh.log)
    if [ "$pr_view_count" -eq 5 ] && [ "$TWINNY_TEST_SNAPSHOT_CHANGE" = last-view-active ]; then : > external-active; fi
    if [ "$pr_view_count" -eq 6 ] && [ "$TWINNY_TEST_SNAPSHOT_CHANGE" = 评论前快照入队 ]; then : > external-active; fi
    if [ "$pr_view_count" -eq 2 ] || { [ "$pr_view_count" -ge 3 ] && [ "$TWINNY_TEST_SNAPSHOT_CHANGE" != lock ] && [ "$TWINNY_TEST_SNAPSHOT_CHANGE" != timeout ]; }; then
      TWINNY_TEST_PROBE=locked "$TWINNY_TEST_BINARY" --exact 探测预留 --ignored > probe.log 2>&1 || exit 10
      printf 'contended\n' >> 预留锁竞争结果
      if [ "$pr_view_count" -eq 2 ] && [ "$TWINNY_TEST_SNAPSHOT_CHANGE" = timeout ]; then : > query-ready; sleep 120; fi
    fi
    head=old-head
    if [ -f changed ] || { [ -f seen ] && [ -f change-on-lock ]; }; then head=new-head; fi
    : > seen
    printf '{"number":108,"headRefOid":"%s","baseRefOid":"base","headRepository":{"nameWithOwner":"example/source"},"url":"https://github.com/example/repo/pull/108","isDraft":false,"state":"OPEN"}\n' "$head"
    ;;
  'api --hostname')
    [ "$3" = github.com ] && [ "$4" = --include ] && [ "$5" = -X ] && [ "$6" = POST ] && [ "$7" = "repos/$(cat repo)/issues/108/comments" ] && [ "$8" = -f ] && [ "$9" = 'body=@kody start-review' ] && [ "$#" -eq 9 ] || exit 11
    TWINNY_TEST_PROBE=locked "$TWINNY_TEST_BINARY" --exact 探测预留 --ignored > '评论时预留锁探测日志.log' 2>&1 || exit 10
    printf 'contended\n' > 评论时锁竞争结果
    printf 'HTTP/2 201\r\n\r\n{"id":1}\n'
    printf 'comment\n' >> gh.log ;;
  *) exit 1 ;;
esac
"##,
    );
    let kodus = 程序(
        &根.0,
        "kodus",
        r##"#!/bin/sh
case "$1 $2" in
  '--version ') printf '1.0\n' ;;
  'pr reviews')
    printf 'reviews\n' >> kodus.log
    count=$(wc -l < kodus.log | tr -d '[:space:]')
    if [ "$TWINNY_TEST_SNAPSHOT_CHANGE" = 写入前历史并发变化 ] && [ "$count" -eq 4 ]; then
      : > history-ready
      while [ ! -f history-continue ]; do sleep 0.01; done
    fi
    if [ "$TWINNY_TEST_SNAPSHOT_CHANGE" = 最终历史并发推送 ] && [ "$count" -eq 5 ]; then : > changed; fi
    if [ -f external-active ]; then printf '{"runs":[{"automationExecution":{"status":"pending"}}],"truncated":false}\n'; exit 0; fi
    if { [ "$TWINNY_TEST_SNAPSHOT_CHANGE" = 读取历史时头提交变化 ] && [ "$count" -eq 2 ]; } || { [ "$TWINNY_TEST_SNAPSHOT_CHANGE" = 最终历史时头提交变化 ] && [ "$count" -eq 3 ]; }; then : > changed; fi
    case "$TWINNY_TEST_SNAPSHOT_CHANGE:$count" in
      最终复核发现进行中审查:3) printf '{"runs":[{"automationExecution":{"status":"in_progress"}}]}\n' ;;
      截断1pending:1|截断2pending:2|截断3pending:3) printf '{"runs":[{"automationExecution":{"status":"pending"}}],"truncated":true}\n' ;;
      截断1running:1|截断2running:2|截断3running:3) printf '{"runs":[{"automationExecution":{"status":"in_progress"}}],"truncated":true}\n' ;;
      *) printf '{"runs":[],"truncated":false}\n' ;;
    esac ;;
  'config remote') printf '{}\n' ;;
  *) exit 1 ;;
esac
"##,
    );
    let git = 程序(
        &根.0,
        "git",
        r##"#!/bin/sh
case "$3" in
  branch) printf 'branch\n' ;;
  rev-parse) printf 'old-head\n' ;;
  diff) printf 'src/file.rs\n' ;;
  *) exit 1 ;;
esac
"##,
    );
    let 服务 = Kody服务::使用程序(kodus, gh, git);
    if 变化 == "timeout" {
        tokio::time::pause();
    }
    let 上下文 = Kody运行上下文 {
        工作树: 根.0.clone(),
        配置指纹: String::new(),
        范围指纹: String::new(),
        调用者: Kody调用者::宿主,
        审查写入启动截止时间: (变化 == "timeout")
            .then(|| Instant::now() + Duration::from_secs(10)),
        截止时间: Instant::now() + Duration::from_secs(30),
    };
    let 命令 = format!("/kody review --repo {仓库} --pr 108");
    let 结果 = if 变化 == "写入前历史并发变化" {
        let 任务 = tokio::spawn(async move { 服务.执行(&命令, &上下文).await });
        let 期限 = Instant::now() + Duration::from_secs(20);
        while !根.0.join("history-ready").exists() {
            assert!(Instant::now() < 期限, "写入前历史查询未就绪");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        std::fs::write(根.0.join("changed"), "").unwrap();
        std::fs::write(根.0.join("history-continue"), "").unwrap();
        任务.await.unwrap()
    } else if 变化 == "timeout" {
        let 任务 = tokio::spawn(async move { 服务.执行(&命令, &上下文).await });
        let 就绪期限 = Instant::now() + Duration::from_secs(60);
        while !根.0.join("query-ready").exists() {
            assert!(Instant::now() < 就绪期限, "锁内查询未就绪");
            std::thread::sleep(Duration::from_millis(10));
            tokio::task::yield_now().await;
        }
        tokio::time::advance(Duration::from_secs(11)).await;
        任务.await.unwrap()
    } else {
        服务.执行(&命令, &上下文).await
    };
    let 调用 = std::fs::read_to_string(根.0.join("gh.log")).unwrap();
    let 历史调用 = std::fs::read_to_string(根.0.join("kodus.log")).unwrap();
    if 变化.starts_with("截断1") {
        let 结果 = 结果.unwrap();
        assert_eq!(结果["status"], "existing_review");
        assert_eq!(结果["submitted"], false);
        assert_eq!(结果["coverage"], "unknown");
        assert_eq!(
            结果["active"]["status"],
            if 变化.ends_with("pending") {
                "pending"
            } else {
                "in_progress"
            }
        );
        assert_eq!(调用.lines().collect::<Vec<_>>(), ["view"]);
        assert_eq!(历史调用.lines().count(), 1);
        assert!(!根.0.join("预留锁竞争结果").exists());
        assert!(!根.0.join("评论时锁竞争结果").exists());
        return;
    }
    assert_eq!(
        std::fs::read_to_string(根.0.join("预留锁竞争结果")).unwrap(),
        if matches!(变化, "lock" | "timeout") {
            "contended\n"
        } else if matches!(变化, "none" | "最终历史并发推送" | "评论前快照入队") {
            "contended\ncontended\ncontended\ncontended\ncontended\n"
        } else if matches!(变化, "写入前历史并发变化" | "last-view-active") {
            "contended\ncontended\ncontended\ncontended\n"
        } else if 变化 == "最终历史时头提交变化" {
            "contended\ncontended\ncontended\n"
        } else if 变化.starts_with("截断2") {
            "contended\n"
        } else {
            "contended\ncontended\n"
        }
    );
    let 探测 = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "探测预留", "--ignored"])
        .current_dir(&根.0)
        .env("TWINNY_TEST_PROBE", "free")
        .output()
        .unwrap();
    assert!(
        探测.status.success(),
        "{}",
        String::from_utf8_lossy(&探测.stderr)
    );
    if 变化 == "timeout" {
        assert_eq!(
            结果.unwrap_err(),
            Kody执行错误::请求过期("锁内 Pull Request 查询")
        );
        assert_eq!(调用.lines().collect::<Vec<_>>(), ["view", "view"]);
    } else if 变化 == "最终复核发现进行中审查"
        || 变化 == "last-view-active"
        || 变化 == "评论前快照入队"
        || 变化.starts_with("截断")
    {
        let 结果 = 结果.unwrap();
        assert_eq!(结果["status"], "existing_review");
        assert_eq!(结果["submitted"], false);
        assert_eq!(结果["coverage"], "unknown");
        assert_eq!(
            结果["active"]["status"],
            if 变化.ends_with("pending") || matches!(变化, "last-view-active" | "评论前快照入队")
            {
                "pending"
            } else {
                "in_progress"
            }
        );
        let 次数 = if 变化.starts_with("截断2") {
            2
        } else if 变化 == "last-view-active" {
            5
        } else if 变化 == "评论前快照入队" {
            6
        } else {
            3
        };
        assert_eq!(调用.lines().collect::<Vec<_>>(), vec!["view"; 次数]);
        assert_eq!(历史调用.lines().count(), 次数);
        assert!(!根.0.join("评论时锁竞争结果").exists());
    } else if 变化 != "none" {
        assert_eq!(结果.unwrap_err(), Kody执行错误::拉取请求状态已变化);
        if 变化 == "lock" {
            assert_eq!(调用.lines().collect::<Vec<_>>(), ["view", "view"]);
            assert_eq!(历史调用.lines().count(), 1);
        } else if 变化 == "最终历史时头提交变化" {
            assert_eq!(
                调用.lines().collect::<Vec<_>>(),
                ["view", "view", "view", "view"]
            );
            assert_eq!(历史调用.lines().count(), 3);
        } else if 变化 == "最终历史并发推送" {
            assert_eq!(调用.lines().collect::<Vec<_>>(), ["view"; 6]);
            assert_eq!(历史调用.lines().count(), 5);
            assert!(!根.0.join("评论时锁竞争结果").exists());
        } else if 变化 == "写入前历史并发变化" {
            assert_eq!(
                调用.lines().collect::<Vec<_>>(),
                ["view", "view", "view", "view", "view"]
            );
            assert_eq!(历史调用.lines().count(), 4);
            assert!(!根.0.join("评论时锁竞争结果").exists());
        } else {
            assert_eq!(调用.lines().collect::<Vec<_>>(), ["view", "view", "view"]);
            assert_eq!(历史调用.lines().count(), 2);
        }
    } else {
        let 结果 = 结果.unwrap();
        assert_eq!(结果["submitted"], true);
        assert_eq!(
            std::fs::read_to_string(根.0.join("评论时锁竞争结果")).unwrap(),
            "contended\n"
        );
        assert_eq!(
            调用.lines().collect::<Vec<_>>(),
            ["view", "view", "view", "view", "view", "view", "comment"]
        );
        assert_eq!(历史调用.lines().count(), 6);
    }
}

fn 隔离运行(变化: &str) {
    let 编号 = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let 根 = 创建夹具("kody-isolated", 编号);
    let 状态目录 = 根.0.join("测试状态");
    let 输出 = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "隔离子进程", "--ignored", "--nocapture"])
        .env("XDG_STATE_HOME", &状态目录)
        .env("TMPDIR", &根.0)
        .env("TWINNY_TEST_BINARY", std::env::current_exe().unwrap())
        .env("TWINNY_TEST_SNAPSHOT_CHANGE", 变化)
        .output()
        .unwrap();
    assert!(
        输出.status.success(),
        "子进程失败：\n{}\n{}",
        String::from_utf8_lossy(&输出.stdout),
        String::from_utf8_lossy(&输出.stderr)
    );
    let 锁目录 = 状态目录.join("twinny").join("kody-review-locks");
    if 变化.starts_with("截断1") {
        assert!(!锁目录.exists());
    } else {
        assert!(std::fs::read_dir(锁目录).unwrap().any(|项| {
            项.unwrap()
                .path()
                .extension()
                .is_some_and(|扩展| 扩展 == "owner")
        }));
    }
    std::fs::remove_dir_all(&根.0).unwrap();
    assert!(!根.0.exists());
}

#[test]
fn 锁内头提交变化时不发送评论() {
    隔离运行("lock");
}

#[test]
fn 历史读取期间头提交变化时不发送评论() {
    隔离运行("读取历史时头提交变化");
}

#[test]
fn 最终历史读取期间头提交变化时不发送评论() {
    隔离运行("最终历史时头提交变化");
}

#[test]
fn 写入前历史读取期间并发推送时不发送评论() {
    隔离运行("写入前历史并发变化");
}

#[test]
fn 最终历史查询时头提交变化不发送评论() {
    隔离运行("最终历史并发推送");
}

#[test]
fn 锁内快照不变时可以发送评论() {
    隔离运行("none");
}

#[test]
fn 锁内查询超时后释放锁且不发送评论() {
    隔离运行("timeout");
}

#[test]
fn 最终复核发现进行中的审查时不发送评论() {
    隔离运行("最终复核发现进行中审查");
}

#[test]
fn 最后一次快照查询期间入队时不发送评论() {
    隔离运行("last-view-active");
}

#[test]
fn 写入前快照查询期间入队时不发送评论() {
    隔离运行("评论前快照入队");
}

#[test]
fn 活动审查出现在截断历史的各次查询时不发送评论() {
    for 阶段 in 1..=3 {
        for 状态 in ["pending", "running"] {
            隔离运行(&format!("截断{阶段}{状态}"));
        }
    }
}

#[tokio::test]
#[ignore]
async fn 隔离子进程() {
    let 变化 = match std::env::var("TWINNY_TEST_SNAPSHOT_CHANGE") {
        Ok(值) => 值,
        Err(std::env::VarError::NotPresent) => return,
        Err(错误) => panic!("无效的快照测试标记: {错误}"),
    };
    assert!(matches!(
        变化.as_str(),
        "none"
            | "lock"
            | "读取历史时头提交变化"
            | "最终历史时头提交变化"
            | "写入前历史并发变化"
            | "最终历史并发推送"
            | "timeout"
            | "最终复核发现进行中审查"
            | "last-view-active"
            | "评论前快照入队"
            | "截断1pending"
            | "截断1running"
            | "截断2pending"
            | "截断2running"
            | "截断3pending"
            | "截断3running"
    ));
    执行场景(&变化).await;
}

#[test]
#[ignore]
fn 探测预留() {
    let 模式 = match std::env::var("TWINNY_TEST_PROBE") {
        Ok(值) => 值,
        Err(std::env::VarError::NotPresent) => return,
        Err(错误) => panic!("无效的预留探测标记: {错误}"),
    };
    let 仓库 = std::fs::read_to_string("repo").unwrap();
    let 标识 = format!(
        "{:x}",
        Sha256::digest(format!("{仓库}\0{}", 108).as_bytes())
    );
    let 根 = PathBuf::from(std::env::var_os("XDG_STATE_HOME").unwrap())
        .join("twinny")
        .join("kody-review-locks");
    let 文件 = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(根.join(format!("{}.owner", &标识[..2])))
        .unwrap();
    match 模式.as_str() {
        "locked" => {
            assert!(根.join(&标识).is_dir());
            assert!(matches!(
                文件.try_lock(),
                Err(std::fs::TryLockError::WouldBlock)
            ));
        }
        "free" => {
            文件.try_lock().unwrap();
            let 场景 = std::env::var("TWINNY_TEST_SNAPSHOT_CHANGE").unwrap();
            if matches!(
                场景.as_str(),
                "lock" | "读取历史时头提交变化" | "最终历史时头提交变化" | "写入前历史并发变化"
            ) {
                assert!(
                    matches!(std::fs::symlink_metadata(根.join(&标识)), Err(错误) if 错误.kind() == std::io::ErrorKind::NotFound),
                    "快照冲突后预留目录仍存在"
                );
            }
        }
        _ => panic!("unexpected probe mode"),
    }
}

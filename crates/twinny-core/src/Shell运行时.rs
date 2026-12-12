use std::{
    env,
    ffi::{OsStr, OsString},
    io,
    path::{Path, PathBuf},
};

fn 外部应用目录(目录: &Path) -> bool {
    目录.components().any(|层| {
        let 名称 = 层.as_os_str().to_string_lossy().to_ascii_lowercase();
        名称 == "windowsapps"
            || 名称 == "codex-primary-runtime"
            || 名称.starts_with("openai.codexprimaryruntime.")
    })
}

fn 新版终端安装目录(目录: &Path) -> Option<PathBuf> {
    let 实际 = 目录.join("pwsh.exe").canonicalize().ok()?;
    let 父 = 实际.parent()?;
    (实际.is_file() && !外部应用目录(&实际) && 父.join("pwsh.dll").is_file())
        .then(|| 父.to_path_buf())
}

pub(crate) struct Shell环境 {
    pub(crate) 路径: OsString,
    pub(crate) 程序: PathBuf,
}

fn 选择环境(
    路径: &OsStr,
    受管: Option<&Path>,
    程序文件: Option<&Path>,
    系统目录: Option<&Path>,
) -> io::Result<Shell环境> {
    let 系统终端 = 系统目录
        .map(|目录| 目录.join("WindowsPowerShell/v1.0"))
        .filter(|目录| 目录.join("powershell.exe").is_file());
    let 继承: Vec<_> = env::split_paths(路径)
        .filter(|目录| 目录.is_absolute() && !外部应用目录(目录))
        .collect();
    let 受管终端 = 受管.map(|目录| 目录.join("powershell"));
    let 系统七 = 程序文件.map(|目录| 目录.join("PowerShell/7"));
    let 首选 = 受管终端
        .iter()
        .chain(系统七.iter())
        .chain(&继承)
        .find_map(|目录| 新版终端安装目录(目录));
    let 回退到系统终端 = 首选.is_none();
    let 首选 = 首选.or_else(|| 系统终端.clone()).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "Neither PowerShell 7 nor Windows PowerShell is available",
        )
    })?;
    let 程序 = 首选.join(if 回退到系统终端 {
        "powershell.exe"
    } else {
        "pwsh.exe"
    });
    let 路径 = std::iter::once(首选.clone())
        .chain(继承.into_iter().filter(|目录| {
            // Codex 先查找 pwsh。只有回退到 Windows PowerShell 时，
            // 才需要排除会抢占该回退的无效 pwsh shim。
            !(回退到系统终端
                && ["pwsh.exe", "pwsh.cmd", "pwsh.bat", "pwsh.com"]
                    .iter()
                    .any(|名称| 目录.join(名称).is_file()))
                && !目录
                    .canonicalize()
                    .ok()
                    .is_some_and(|实际| 外部应用目录(&实际))
        }))
        .chain(系统终端.filter(|目录| 目录 != &首选));
    Ok(Shell环境 {
        路径: env::join_paths(路径).map_err(io::Error::other)?,
        程序,
    })
}

pub(crate) fn 子进程环境(引擎: &Path) -> io::Result<Shell环境> {
    let 路径 = env::var_os("PATH").unwrap_or_default();
    let 程序文件 = env::var_os("ProgramFiles").map(PathBuf::from);
    let 系统目录 = twinny_win_process::系统目录();
    let 内嵌目录 = 引擎.parent().and_then(Path::parent).filter(|目录| {
        目录.is_absolute()
            && 目录
                .file_name()
                .is_some_and(|名称| 名称.eq_ignore_ascii_case("runtime"))
    });
    let 受管数据根 = env::var_os("TWINNY_DATA_DIR")
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|目录| 目录.join("Twinny")));
    let 受管数据 = 受管数据根
        .filter(|目录| 目录.is_absolute())
        .map(|目录| 目录.join("runtime"));
    let 受管目录 = 内嵌目录
        .filter(|目录| 新版终端安装目录(&目录.join("powershell")).is_some())
        .or(受管数据.as_deref());
    选择环境(&路径, 受管目录, 程序文件.as_deref(), 系统目录.as_deref())
}

#[cfg(test)]
mod 测试 {
    use super::*;
    use std::fs;

    #[test]
    fn 受管终端优先且系统回退不继承外部运行时() {
        let 目录 = env::temp_dir().join(format!(
            "twinny-shell-{:016x}",
            u64::from_le_bytes({
                let mut 值 = [0; 8];
                getrandom::fill(&mut 值).unwrap();
                值
            })
        ));
        let 受管 = 目录.join("runtime");
        let 系统 = 目录.join("system/System32");
        let 系统回退 = 系统.join("WindowsPowerShell/v1.0");
        let 系统程序 = 目录.join("programs");
        let 系统七 = 系统程序.join("PowerShell/7");
        let 外部 =
            目录.join("WindowsApps/OpenAI.CodexPrimaryRuntime.fixture/dependencies/powershell");
        let 工具 = 目录.join("tools");
        for 路径 in [&系统回退, &受管.join("powershell"), &系统七, &外部, &工具] {
            fs::create_dir_all(路径).unwrap();
        }
        fs::write(系统回退.join("powershell.exe"), []).unwrap();
        for 路径 in [&受管.join("powershell"), &系统七, &外部] {
            fs::write(路径.join("pwsh.exe"), []).unwrap();
            fs::write(路径.join("pwsh.dll"), []).unwrap();
        }
        fs::write(工具.join("pwsh.cmd"), []).unwrap();
        fs::write(工具.join("git.exe"), []).unwrap();
        let 路径值 = env::join_paths([&外部, &工具]).unwrap();
        let 获取 = |受管, 系统| -> Vec<PathBuf> {
            env::split_paths(&选择环境(&路径值, 受管, Some(&系统程序), 系统).unwrap().路径)
                .collect()
        };
        assert_eq!(
            获取(Some(受管.as_path()), None)[0],
            受管.join("powershell").canonicalize().unwrap()
        );
        assert_eq!(
            获取(None, None),
            vec![系统七.canonicalize().unwrap(), 工具.clone()]
        );
        fs::remove_file(系统七.join("pwsh.dll")).unwrap();
        assert_eq!(获取(None, Some(&系统)), vec![系统回退]);
        fs::remove_dir_all(目录).unwrap();
    }

    #[test]
    fn 系统终端实际保留标准流和退出码() {
        use std::{os::windows::process::CommandExt, process::Command};
        let 系统目录 = twinny_win_process::系统目录().unwrap();
        let 环境 = 选择环境(OsStr::new(""), None, None, Some(&系统目录)).unwrap();
        let 输出 = Command::new(环境.程序)
            .creation_flags(0x0800_0000)
            .env("PATH", 环境.路径)
            .args(["-NoProfile", "-NonInteractive", "-Command",
                "[Console]::Out.WriteLine('twinny-out'); [Console]::Error.WriteLine('twinny-err'); exit 23"])
            .output().unwrap();
        assert_eq!(输出.status.code(), Some(23));
        assert_eq!(String::from_utf8_lossy(&输出.stdout).trim(), "twinny-out");
        assert_eq!(String::from_utf8_lossy(&输出.stderr).trim(), "twinny-err");
    }
}

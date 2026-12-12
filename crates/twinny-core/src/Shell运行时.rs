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

fn 选择路径(
    路径: &OsStr,
    受管: Option<&Path>,
    程序文件: Option<&Path>,
    系统根: &Path,
) -> io::Result<OsString> {
    let 系统终端 = 系统根.join("System32/WindowsPowerShell/v1.0");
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
    let 首选 = match 首选 {
        Some(目录) => 目录,
        None if 系统终端.join("powershell.exe").is_file() => 系统终端.clone(),
        None => {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "Neither PowerShell 7 nor Windows PowerShell is available",
            ));
        }
    };
    let 路径 = std::iter::once(首选.clone())
        .chain(继承.into_iter().filter(|目录| {
            // Codex 先沿 PATH 查找 pwsh。保留其他工具目录，但排除其未获选的 Shell 和重定向。
            ![
                "pwsh.exe",
                "pwsh.cmd",
                "pwsh.bat",
                "pwsh.com",
                "powershell.exe",
                "powershell.cmd",
                "powershell.bat",
                "powershell.com",
            ]
            .iter()
            .any(|名称| 目录.join(名称).is_file())
                && !目录
                    .canonicalize()
                    .ok()
                    .is_some_and(|实际| 外部应用目录(&实际))
        }))
        .chain((首选 != 系统终端).then_some(系统终端));
    env::join_paths(路径).map_err(io::Error::other)
}

pub(crate) fn 子进程路径(引擎: &Path) -> io::Result<OsString> {
    let 路径 = env::var_os("PATH").unwrap_or_default();
    let 程序文件 = env::var_os("ProgramFiles").map(PathBuf::from);
    let 系统根 = env::var_os("SystemRoot")
        .map(PathBuf::from)
        .filter(|目录| 目录.is_absolute())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "Windows system root is unavailable",
            )
        })?;
    let 内嵌目录 = 引擎.parent().and_then(Path::parent).filter(|目录| {
        目录.is_absolute()
            && 目录
                .file_name()
                .is_some_and(|名称| 名称.eq_ignore_ascii_case("runtime"))
    });
    let 受管数据 = crate::data_directory::解析数据根()
        .ok()
        .map(|根| 根.join("runtime"));
    let 受管目录 = 内嵌目录
        .filter(|目录| 新版终端安装目录(&目录.join("powershell")).is_some())
        .or(受管数据.as_deref());
    选择路径(&路径, 受管目录, 程序文件.as_deref(), &系统根)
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
        let 系统 = 目录.join("system");
        let 系统回退 = 系统.join("System32/WindowsPowerShell/v1.0");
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
        let 路径值 = env::join_paths([&外部, &工具]).unwrap();
        let 获取 = |受管| -> Vec<PathBuf> {
            env::split_paths(&选择路径(&路径值, 受管, Some(&系统程序), &系统).unwrap()).collect()
        };
        assert_eq!(
            获取(Some(受管.as_path()))[0],
            受管.join("powershell").canonicalize().unwrap()
        );
        assert_eq!(获取(None)[0], 系统七.canonicalize().unwrap());
        fs::remove_file(系统七.join("pwsh.dll")).unwrap();
        assert_eq!(获取(None), vec![系统回退, 工具]);
        fs::remove_dir_all(目录).unwrap();
    }

    #[test]
    fn 系统终端实际保留标准流和退出码() {
        use std::{os::windows::process::CommandExt, process::Command};
        let 系统根 = PathBuf::from(env::var_os("SystemRoot").unwrap());
        let 路径 = 选择路径(OsStr::new(""), None, None, &系统根).unwrap();
        let 目录 = env::split_paths(&路径).next().unwrap();
        let 输出 = Command::new(目录.join("powershell.exe"))
            .creation_flags(0x0800_0000)
            .env("PATH", 路径)
            .args(["-NoProfile", "-NonInteractive", "-Command",
                "[Console]::Out.WriteLine('twinny-out'); [Console]::Error.WriteLine('twinny-err'); exit 23"])
            .output().unwrap();
        assert_eq!(输出.status.code(), Some(23));
        assert_eq!(String::from_utf8_lossy(&输出.stdout).trim(), "twinny-out");
        assert_eq!(String::from_utf8_lossy(&输出.stderr).trim(), "twinny-err");
    }
}

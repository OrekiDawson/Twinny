use std::ffi::c_void;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::MetadataExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::windows::named_pipe::{
    ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
};
use tokio::time::{Instant, sleep, timeout, timeout_at};
use windows_sys::Win32::Foundation::{
    ERROR_BROKEN_PIPE, ERROR_FILE_NOT_FOUND, ERROR_NO_DATA, ERROR_PIPE_BUSY,
    ERROR_PIPE_NOT_CONNECTED, ERROR_SHARING_VIOLATION, GENERIC_READ, GENERIC_WRITE, HANDLE,
    INVALID_HANDLE_VALUE, LocalFree,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo,
    SDDL_REVISION_1, SE_FILE_OBJECT,
};
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACE_HEADER, DACL_SECURITY_INFORMATION, GetAce,
    GetSecurityDescriptorControl, GetTokenInformation, OWNER_SECURITY_INFORMATION, PSID,
    SE_DACL_PROTECTED, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    CREATE_NEW, CreateFileW, DELETE, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_DISPOSITION_INFO, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, FileDispositionInfo, MoveFileExW, OPEN_EXISTING, SECURITY_IDENTIFICATION,
    SetFileInformationByHandle,
};
use windows_sys::Win32::System::Pipes::GetNamedPipeServerProcessId;
use windows_sys::Win32::System::SystemServices::ACCESS_ALLOWED_ACE_TYPE;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;

const 最大载荷: usize = 128 * 1024;
const 启动时限: Duration = Duration::from_secs(8);
const 接收时限: Duration = Duration::from_secs(2);
const 交接确认: u8 = 1;
const 随机名长度: usize = 32;

struct 本地内存(*mut c_void);

impl Drop for 本地内存 {
    fn drop(&mut self) {
        // SAFETY: 此指针由 Win32 分配，所有权随封装移交。
        unsafe { LocalFree(self.0) };
    }
}

fn sid字符串(sid: PSID) -> io::Result<String> {
    let mut 文本 = null_mut();
    // SAFETY: 调用方提供出自有效令牌或安全描述符的 SID，缓冲由系统分配。
    if unsafe { ConvertSidToStringSidW(sid, &mut 文本) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let _内存 = 本地内存(文本.cast());
    // SAFETY: 转换成功时 Windows 返回以 NUL 结尾的 UTF-16 字符串。
    let 长度 = (0..)
        .take_while(|&位置| unsafe { *文本.add(位置) != 0 })
        .count();
    String::from_utf16(unsafe { std::slice::from_raw_parts(文本, 长度) })
        .map_err(|错误| io::Error::new(io::ErrorKind::InvalidData, 错误))
}

fn 当前用户_sid() -> io::Result<String> {
    let mut 令牌 = null_mut();
    // SAFETY: 使用当前进程伪句柄，查询权限令牌通过有效指针传出。
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut 令牌) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let _令牌句柄 = unsafe { OwnedHandle::from_raw_handle(令牌) };
    let mut 大小 = 0;
    // SAFETY: 空缓冲只用于查询 TokenUser 所需空间。
    unsafe { GetTokenInformation(令牌, TokenUser, null_mut(), 0, &mut 大小) };
    if (大小 as usize) < size_of::<TOKEN_USER>() {
        return Err(io::Error::other("Windows token user unavailable"));
    }
    let mut 缓冲 = vec![0usize; (大小 as usize).div_ceil(size_of::<usize>())];
    // SAFETY: 缓冲有足够的空间和对齐，SID 在缓冲存活期间有效。
    if unsafe {
        GetTokenInformation(令牌, TokenUser, 缓冲.as_mut_ptr().cast(), 大小, &mut 大小)
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    sid字符串(unsafe { (*缓冲.as_ptr().cast::<TOKEN_USER>()).User.Sid })
}

fn 构造安全描述符(描述: &str) -> io::Result<本地内存> {
    let 描述: Vec<_> = 描述.encode_utf16().chain([0]).collect();
    let mut 安全描述符 = null_mut();
    // SAFETY: 输入是以 NUL 结尾的 SDDL，仅使用 Windows 生成的用户 SID。
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            描述.as_ptr(),
            SDDL_REVISION_1,
            &mut 安全描述符,
            null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(本地内存(安全描述符))
}

fn 用户安全描述符(用户: &str) -> io::Result<本地内存> {
    构造安全描述符(&format!("O:{用户}D:P(A;;GA;;;{用户})"))
}

fn 安全属性(描述符: &本地内存) -> SECURITY_ATTRIBUTES {
    SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: 描述符.0,
        bInheritHandle: 0,
    }
}

fn 建立服务(名称: &str, 用户: &str) -> io::Result<NamedPipeServer> {
    let 描述符 = 用户安全描述符(用户)?;
    let mut 属性 = 安全属性(&描述符);
    // SAFETY: 属性与安全描述符均保持有效，调用返回前系统复制描述符。
    unsafe {
        ServerOptions::new()
            .first_pipe_instance(true)
            .max_instances(1)
            .reject_remote_clients(true)
            .create_with_security_attributes_raw(
                名称,
                (&mut 属性 as *mut SECURITY_ATTRIBUTES).cast(),
            )
    }
}

fn 核验对象权限(句柄: HANDLE, 用户: &str, 校验独占访问: bool) -> io::Result<()> {
    let mut 所有者 = null_mut();
    let mut 描述符 = null_mut();
    let mut 访问列表 = null_mut();
    let 信息 = if 校验独占访问 {
        OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION
    } else {
        OWNER_SECURITY_INFORMATION
    };
    // SAFETY: 句柄由调用方持有，返回的所有者 SID 指向系统分配的描述符。
    let 状态 = unsafe {
        GetSecurityInfo(
            句柄,
            SE_FILE_OBJECT,
            信息,
            &mut 所有者,
            null_mut(),
            &mut 访问列表,
            null_mut(),
            &mut 描述符,
        )
    };
    if 状态 != 0 {
        return Err(io::Error::from_raw_os_error(状态 as i32));
    }
    let _内存 = 本地内存(描述符);
    if 所有者.is_null() || sid字符串(所有者)? != 用户 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Windows launch endpoint owner mismatch",
        ));
    }
    if 校验独占访问 {
        let 访问被拒绝 = || {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Twinny launch file must be private",
            )
        };
        let (mut 控制, mut 版本, mut 条目) = (0, 0, null_mut());
        // SAFETY: ACL、ACE 与控制字段均来自同一有效的 Windows 安全描述符。
        unsafe {
            if 访问列表.is_null()
                || GetSecurityDescriptorControl(描述符, &mut 控制, &mut 版本) == 0
                || 控制 & SE_DACL_PROTECTED == 0
                || (*访问列表).AceCount != 1
                || GetAce(访问列表, 0, &mut 条目) == 0
                || 条目.is_null()
                || u32::from((*条目.cast::<ACE_HEADER>()).AceType) != ACCESS_ALLOWED_ACE_TYPE
            {
                return Err(访问被拒绝());
            }
            let 条目用户 =
                std::ptr::addr_of_mut!((*条目.cast::<ACCESS_ALLOWED_ACE>()).SidStart).cast();
            if sid字符串(条目用户)? != 用户 {
                return Err(访问被拒绝());
            }
        }
    }
    Ok(())
}

fn 原生路径(路径: &Path) -> Vec<u16> {
    路径.as_os_str().encode_wide().chain([0]).collect()
}

#[cfg(feature = "device-identity")]
pub fn 核验设备存储权限(文件: &File) -> io::Result<()> {
    if 文件.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let 用户 = 当前用户_sid()?;
    let (mut 所有者, mut 列表, mut 描述符) = (null_mut(), null_mut(), null_mut());
    // SAFETY: 文件句柄有效，返回的 SID 与访问列表均由安全描述符持有。
    let 状态 = unsafe {
        GetSecurityInfo(
            文件.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut 所有者,
            null_mut(),
            &mut 列表,
            null_mut(),
            &mut 描述符,
        )
    };
    if 状态 != 0 {
        return Err(io::Error::from_raw_os_error(状态 as i32));
    }
    let _内存 = 本地内存(描述符);
    let 拒绝 = || {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Twinny device storage must be private",
        )
    };
    let 可信主体 = |主体: &str| 主体 == 用户 || matches!(主体, "S-1-5-18" | "S-1-5-32-544");
    if 所有者.is_null() || 列表.is_null() || !可信主体(&sid字符串(所有者)?) {
        return Err(拒绝());
    }
    // SAFETY: 列表、条目头部和标准允许条目均属于同一个有效描述符。
    unsafe {
        for 位置 in 0..u32::from((*列表).AceCount) {
            let mut 条目 = null_mut();
            if GetAce(列表, 位置, &mut 条目) == 0 || 条目.is_null() {
                return Err(拒绝());
            }
            if u32::from((*条目.cast::<ACE_HEADER>()).AceType) != ACCESS_ALLOWED_ACE_TYPE {
                return Err(拒绝());
            }
            let 主体 = std::ptr::addr_of_mut!((*条目.cast::<ACCESS_ALLOWED_ACE>()).SidStart).cast();
            let 主体 = sid字符串(主体)?;
            if !可信主体(&主体) {
                return Err(拒绝());
            }
        }
    }
    Ok(())
}

#[cfg(feature = "device-identity")]
pub fn 打开设备目录(目录: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES, READ_CONTROL,
    };
    let 文件 = std::fs::OpenOptions::new()
        .access_mode(READ_CONTROL | FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(目录)?;
    if !文件.metadata()?.is_dir() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    核验设备存储权限(&文件)?;
    Ok(文件)
}

#[cfg(feature = "device-identity")]
pub fn 创建设备目录(目录: &Path) -> io::Result<()> {
    let 用户 = 当前用户_sid()?;
    let 描述符 = 构造安全描述符(&format!("O:{用户}D:P(A;OICI;GA;;;{用户})"))?;
    以描述符创建目录(目录, &描述符)
}

#[cfg(feature = "device-identity")]
fn 以描述符创建目录(目录: &Path, 描述符: &本地内存) -> io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::CreateDirectoryW;
    let 属性 = 安全属性(描述符);
    let 路径 = 原生路径(目录);
    // SAFETY: 路径与安全属性在调用期间有效。创建时即应用用户独占的继承权限。
    if unsafe { CreateDirectoryW(路径.as_ptr(), &属性) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(all(test, feature = "device-identity"))]
#[test]
fn 拒绝其他主体可访问的设备目录() {
    let mut 随机 = [0; 8];
    getrandom::fill(&mut 随机).unwrap();
    let 目录 = std::env::temp_dir().join(format!(
        "twinny-device-acl-{:016x}",
        u64::from_le_bytes(随机)
    ));
    let 用户 = 当前用户_sid().unwrap();
    let 描述符 =
        构造安全描述符(&format!("O:{用户}D:P(A;OICI;GA;;;{用户})(A;OICI;GA;;;WD)")).unwrap();
    以描述符创建目录(&目录, &描述符).unwrap();
    assert_eq!(
        打开设备目录(&目录).unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
    std::fs::remove_dir(目录).unwrap();
}

fn 打开发现文件(
    路径: &Path, 创建描述符: Option<&本地内存>, 修复: bool
) -> io::Result<File> {
    let 路径 = 原生路径(路径);
    let 属性 = 创建描述符.map(安全属性);
    let 创建 = 属性.is_some();
    // SAFETY: 路径和可选的安全属性在本次调用期间均有效。
    let 句柄 = unsafe {
        CreateFileW(
            路径.as_ptr(),
            if 创建 {
                GENERIC_WRITE
            } else if 修复 {
                GENERIC_READ | DELETE
            } else {
                GENERIC_READ
            },
            if 修复 {
                0
            } else {
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE
            },
            属性.as_ref().map_or(std::ptr::null(), std::ptr::from_ref),
            if 创建 { CREATE_NEW } else { OPEN_EXISTING },
            FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
            null_mut(),
        )
    };
    if 句柄 == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_handle(句柄) })
}

fn 发现文件长度(文件: &File, 用户: &str) -> io::Result<u64> {
    核验对象权限(文件.as_raw_handle(), 用户, true)?;
    let 属性 = 文件.metadata()?;
    if !属性.is_file() || 属性.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid Twinny launch discovery file",
        ));
    }
    Ok(属性.len())
}

fn 读取发现文件(路径: &Path, 用户: &str) -> io::Result<Option<[u8; 随机名长度]>> {
    let mut 文件 = 打开发现文件(路径, None, false)?;
    if 发现文件长度(&文件, 用户)? != 随机名长度 as u64 {
        return Ok(None);
    }
    let mut 随机名 = [0; 随机名长度];
    文件.read_exact(&mut 随机名)?;
    Ok(Some(随机名))
}

fn 清除旧残缺文件(路径: &Path, 用户: &str) -> io::Result<()> {
    let 文件 = match 打开发现文件(路径, None, true) {
        Err(错误) if 错误.kind() == io::ErrorKind::NotFound => return Ok(()),
        结果 => 结果?,
    };
    if 发现文件长度(&文件, 用户)? == 随机名长度 as u64 {
        return Ok(());
    }
    let 处置 = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: 使用已复核权限和长度的独占句柄。关闭句柄后系统删除该文件。
    if unsafe {
        SetFileInformationByHandle(
            文件.as_raw_handle(),
            FileDispositionInfo,
            std::ptr::from_ref(&处置).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn 读取或初始化端点随机名(
    路径: &Path, 用户: &str
) -> io::Result<[u8; 随机名长度]> {
    let 修复 = match 读取发现文件(路径, 用户) {
        Ok(Some(随机名)) => return Ok(随机名),
        Ok(None) => true,
        Err(错误) if 错误.kind() == io::ErrorKind::NotFound => false,
        Err(错误) => return Err(错误),
    };
    let mut 随机名 = [0; 随机名长度];
    getrandom::fill(&mut 随机名)
        .map_err(|_| io::Error::other("Windows launch randomness unavailable"))?;
    let mut 暂存标识 = [0; 16];
    getrandom::fill(&mut 暂存标识)
        .map_err(|_| io::Error::other("Windows launch randomness unavailable"))?;
    let 后缀: String = 暂存标识.iter().map(|值| format!("{值:02x}")).collect();
    let 暂存 = 路径.with_extension(format!("v1.{后缀}.tmp"));
    let 描述符 = 用户安全描述符(用户)?;
    let mut 文件 = 打开发现文件(&暂存, Some(&描述符), false)?;
    let 写入 = 文件.write_all(&随机名).and_then(|()| 文件.sync_all());
    drop(文件);
    let 发布 = 写入.and_then(|()| {
        if 修复 {
            清除旧残缺文件(路径, 用户)?;
        }
        let 源 = 原生路径(&暂存);
        let 目标 = 原生路径(路径);
        // SAFETY: 两条路径有效且位于同一目录。零标志不替换现有文件。
        if unsafe { MoveFileExW(源.as_ptr(), 目标.as_ptr(), 0) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    });
    let _ = std::fs::remove_file(暂存);
    match 发布 {
        Ok(()) => Ok(随机名),
        Err(错误) if 错误.kind() == io::ErrorKind::AlreadyExists => {
            读取发现文件(路径, 用户)?
                .ok_or_else(|| io::Error::from_raw_os_error(ERROR_SHARING_VIOLATION as i32))
        }
        Err(错误) => Err(错误),
    }
}

async fn 发现端点(
    路径: PathBuf,
    用户: String,
    截止: Instant,
) -> io::Result<[u8; 随机名长度]> {
    let (发送, 接收) = tokio::sync::oneshot::channel();
    // 文件同步在私有暂存文件中进行，独立线程不阻塞 Tokio 关闭。
    std::thread::Builder::new().spawn(move || {
        loop {
            let 结果 = 读取或初始化端点随机名(&路径, &用户);
            if 结果
                .as_ref()
                .is_err_and(|错误| 错误.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32))
                && !发送.is_closed()
                && Instant::now() < 截止
            {
                std::thread::sleep(Duration::from_millis(25));
                continue;
            }
            let _ = 发送.send(结果);
            break;
        }
    })?;
    timeout_at(截止, 接收).await?.map_err(io::Error::other)?
}

fn 允许服务激活窗口(管道: HANDLE) {
    let mut 进程 = 0;
    // SAFETY: 管道所有者已经核验，进程号只交给系统处理前台窗口授权。
    unsafe {
        if GetNamedPipeServerProcessId(管道, &mut 进程) != 0 && 进程 != 0 {
            AllowSetForegroundWindow(进程);
        }
    }
}

fn 客户端已断开(错误: &io::Error) -> bool {
    [ERROR_BROKEN_PIPE, ERROR_NO_DATA, ERROR_PIPE_NOT_CONNECTED]
        .iter()
        .any(|&值| 错误.raw_os_error() == Some(值 as i32))
}

async fn 转发启动请求(
    客户端: &mut NamedPipeClient,
    载荷: &[u8],
    截止: Instant,
) -> io::Result<bool> {
    let 帧头 = (载荷.len() as u32).to_le_bytes();
    let 已写入 = match timeout_at(截止, 客户端.write(&帧头)).await? {
        Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
        Ok(已写入) => 已写入,
        Err(错误) if 客户端已断开(&错误) => return Ok(false),
        Err(错误) => return Err(错误),
    };
    // 任意字节写入后，失败即保留实际结果未知，不回到接管循环。
    let 响应 = timeout_at(截止, async {
        客户端.write_all(&帧头[已写入..]).await?;
        客户端.write_all(载荷).await?;
        客户端.read_u8().await
    })
    .await??;
    if 响应 != 交接确认 {
        return Err(io::Error::other("Twinny launch request was not accepted"));
    }
    Ok(true)
}

struct 接收连接<'a>(Option<&'a mut NamedPipeServer>);

impl 接收连接<'_> {
    fn 断开(&mut self) -> io::Result<()> {
        let Some(管道) = self.0.take() else {
            return Ok(());
        };
        match 管道.disconnect() {
            Err(错误) if 客户端已断开(&错误) => Ok(()),
            结果 => 结果,
        }
    }
}

impl Drop for 接收连接<'_> {
    fn drop(&mut self) {
        let _ = self.断开();
    }
}

pub enum 启动入口 {
    主实例(用户启动通道),
    已转发,
}

pub struct 用户启动通道(NamedPipeServer);

impl 用户启动通道 {
    pub async fn 打开(载荷: &[u8]) -> io::Result<启动入口> {
        let 用户 = 当前用户_sid()?;
        let 路径 = dirs::data_local_dir()
            .ok_or_else(|| io::Error::other("Local AppData unavailable"))?
            .join("Twinny.Launch.v1");
        let 截止 = Instant::now() + 启动时限;
        let 随机名 = 发现端点(路径, 用户.clone(), 截止).await?;
        let 后缀: String = 随机名.iter().map(|值| format!("{值:02x}")).collect();
        let 名称 = format!(r"\\.\pipe\Twinny.Launch.v1.{用户}.{后缀}");
        Self::按截止时间打开端点(&名称, &用户, 载荷, 截止).await
    }

    #[cfg(test)]
    async fn 打开端点(名称: &str, 用户: &str, 载荷: &[u8]) -> io::Result<启动入口> {
        Self::按截止时间打开端点(名称, 用户, 载荷, Instant::now() + 启动时限).await
    }

    async fn 按截止时间打开端点(
        名称: &str,
        用户: &str,
        载荷: &[u8],
        截止: Instant,
    ) -> io::Result<启动入口> {
        if 载荷.len() > 最大载荷 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Windows launch payload too large",
            ));
        }
        loop {
            if Instant::now() >= 截止 {
                return Err(io::ErrorKind::TimedOut.into());
            }
            match 建立服务(名称, 用户) {
                Ok(管道) => return Ok(启动入口::主实例(Self(管道))),
                Err(错误)
                    if 错误.kind() == io::ErrorKind::PermissionDenied
                        || 错误.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => {}
                Err(错误) => return Err(错误),
            }
            let mut 客户端 = match ClientOptions::new()
                .security_qos_flags(SECURITY_IDENTIFICATION)
                .open(名称)
            {
                Ok(客户端) => 客户端,
                Err(错误)
                    if [ERROR_FILE_NOT_FOUND as i32, ERROR_PIPE_BUSY as i32]
                        .iter()
                        .any(|&值| 错误.raw_os_error() == Some(值))
                        && Instant::now() < 截止 =>
                {
                    sleep(Duration::from_millis(25)).await;
                    continue;
                }
                Err(错误) => return Err(错误),
            };
            核验对象权限(客户端.as_raw_handle(), 用户, false)?;
            允许服务激活窗口(客户端.as_raw_handle());
            if 转发启动请求(&mut 客户端, 载荷, 截止).await? {
                return Ok(启动入口::已转发);
            }
            if Instant::now() >= 截止 {
                return Err(io::ErrorKind::TimedOut.into());
            }
            sleep(Duration::from_millis(25)).await;
        }
    }

    pub async fn 接收(&mut self, 提交: impl FnOnce(Vec<u8>) -> bool) -> io::Result<()> {
        let 已连接 = if let Err(错误) = self.0.connect().await {
            if !客户端已断开(&错误) {
                return Err(错误);
            }
            false
        } else {
            true
        };
        // 等待连接时取消不能丢弃 Windows 已接收但尚未交付的连接。
        let mut 连接 = 接收连接(Some(&mut self.0));
        if 已连接 {
            let 管道 = 连接.0.as_deref_mut().expect("launch connection present");
            let _ = timeout(接收时限, async {
                let 长度 = 管道.read_u32_le().await? as usize;
                if 长度 > 最大载荷 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Windows launch payload too large",
                    ));
                }
                let mut 载荷 = vec![0; 长度];
                管道.read_exact(&mut 载荷).await?;
                管道.write_u8(if 提交(载荷) { 交接确认 } else { 0 }).await?;
                // 先等客户端读取 ACK 并关闭连接，避免 DisconnectNamedPipe 丢弃未读数据。
                let _ = 管道.read_u8().await;
                Ok::<(), io::Error>(())
            })
            .await;
        }
        连接.断开()
    }
}

#[cfg(test)]
mod 测试 {
    use super::*;

    #[tokio::test]
    async fn 旧版释放独占文件后修复残缺内容() {
        let 用户 = 当前用户_sid().unwrap();
        let 路径 = std::env::temp_dir().join(format!(
            "Twinny.Test.旧版残缺发现文件.{}",
            std::process::id()
        ));
        let 描述符 = 用户安全描述符(&用户).unwrap();
        打开发现文件(&路径, Some(&描述符), false)
            .unwrap()
            .write_all(b"partial")
            .unwrap();
        let 旧实例句柄 = 打开发现文件(&路径, None, true).unwrap();
        let 截止 = Instant::now() + 接收时限;
        let (随机名, ()) = tokio::join!(发现端点(路径.clone(), 用户.clone(), 截止), async move {
            sleep(Duration::from_millis(100)).await;
            drop(旧实例句柄);
        });
        let 随机名 = 随机名.unwrap();
        assert_eq!(读取发现文件(&路径, &用户).unwrap(), Some(随机名));
        std::fs::remove_file(路径).unwrap();
    }

    #[test]
    fn 并发发布只使用一个完整端点名称() {
        let 用户 = 当前用户_sid().unwrap();
        let 路径 =
            std::env::temp_dir().join(format!("Twinny.Test.Endpoint.{}", std::process::id()));
        let 名称 = std::thread::scope(|作用域| {
            let 另一调用 = 作用域.spawn(|| 读取或初始化端点随机名(&路径, &用户));
            let 名称 = 读取或初始化端点随机名(&路径, &用户).unwrap();
            assert_eq!(另一调用.join().unwrap().unwrap(), 名称);
            名称
        });
        assert_eq!(读取或初始化端点随机名(&路径, &用户).unwrap(), 名称);
        std::fs::remove_file(路径).unwrap();
    }

    #[test]
    fn 拒绝具有额外访问条目的发现文件() {
        let 用户 = 当前用户_sid().unwrap();
        let 路径 =
            std::env::temp_dir().join(format!("Twinny.Test.额外访问条目.{}", std::process::id()));
        let 描述符 = 构造安全描述符(&format!("O:{用户}D:P(A;;GA;;;{用户})(A;;GR;;;WD)")).unwrap();
        打开发现文件(&路径, Some(&描述符), false)
            .unwrap()
            .write_all(&[42; 随机名长度])
            .unwrap();
        let 错误 = 读取或初始化端点随机名(&路径, &用户).unwrap_err();
        assert_eq!(错误.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(std::fs::read(&路径).unwrap(), [42; 随机名长度]);
        std::fs::remove_file(路径).unwrap();
    }

    #[tokio::test]
    async fn 首个字节发送前断开允许重新竞争首实例() {
        let 用户 = 当前用户_sid().unwrap();
        let 名称 = format!(
            r"\\.\pipe\Twinny.Test.发送前断开.{}.{用户}",
            std::process::id()
        );
        let 服务 = 建立服务(&名称, &用户).unwrap();
        let mut 客户端 = ClientOptions::new().open(&名称).unwrap();
        服务.connect().await.unwrap();
        drop(服务);
        assert!(
            !转发启动请求(&mut 客户端, b"test", Instant::now() + 接收时限)
                .await
                .unwrap()
        );
        drop(客户端);
        assert!(matches!(
            用户启动通道::打开端点(&名称, &用户, b"").await.unwrap(),
            启动入口::主实例(_)
        ));
    }

    #[tokio::test]
    async fn 取消等待连接后保留已经到达的完整请求() {
        use std::future::{Future, poll_fn};
        use std::task::Poll;

        let 用户 = 当前用户_sid().unwrap();
        let 名称 = format!(
            r"\\.\pipe\Twinny.Test.取消等待连接.{}.{用户}",
            std::process::id()
        );
        let mut 通道 = 用户启动通道(建立服务(&名称, &用户).unwrap());
        let mut 首次 = Box::pin(通道.接收(|_| panic!("waiting connection must not dispatch")));
        poll_fn(|上下文| {
            assert!(首次.as_mut().poll(上下文).is_pending());
            Poll::Ready(())
        })
        .await;
        let mut 客户端 = ClientOptions::new().open(&名称).unwrap();
        客户端.write_u32_le(3).await.unwrap();
        客户端.write_all(b"abc").await.unwrap();
        drop(首次);
        let (接收, 确认) = tokio::join!(通道.接收(|载荷| 载荷 == b"abc"), async move {
            timeout(接收时限, 客户端.read_u8()).await.unwrap()
        });
        接收.unwrap();
        assert_eq!(确认.unwrap(), 交接确认);
    }

    #[tokio::test]
    async fn 取消接收半帧后可接收下一个客户端() {
        let 用户 = 当前用户_sid().unwrap();
        let 名称 = format!(
            r"\\.\pipe\Twinny.Test.CancelRead.{}.{用户}",
            std::process::id()
        );
        let mut 命名管道 = 用户启动通道(建立服务(&名称, &用户).unwrap());
        let mut 客户端 = ClientOptions::new().open(&名称).unwrap();
        客户端.write_all(&[1, 0]).await.unwrap();
        assert!(
            timeout(
                Duration::from_millis(100),
                命名管道.接收(|_| panic!("partial frame dispatched"))
            )
            .await
            .is_err()
        );
        let (_, 第二实例) = timeout(启动时限, async {
            tokio::try_join!(
                命名管道.接收(|内容| 内容 == b"next"),
                用户启动通道::打开端点(&名称, &用户, b"next")
            )
        })
        .await
        .unwrap()
        .unwrap();
        assert!(matches!(第二实例, 启动入口::已转发));
    }

    #[tokio::test]
    async fn 同一用户重复启动收到交接确认并在原实例释放后接管() {
        let 用户 = 当前用户_sid().unwrap();
        let 名称 = format!(r"\\.\pipe\Twinny.Test.Launch.{}.{用户}", std::process::id());
        let 启动入口::主实例(mut 主实例) = 用户启动通道::打开端点(&名称, &用户, b"").await.unwrap()
        else {
            panic!("first launch must own the endpoint");
        };
        let 载荷 = "D:\\项目 A\\会话.md".as_bytes();
        let (接收, 第二实例) = tokio::join!(
            主实例.接收(|内容| 内容 == 载荷),
            用户启动通道::打开端点(&名称, &用户, 载荷)
        );
        接收.unwrap();
        assert!(matches!(第二实例.unwrap(), 启动入口::已转发));
        drop(主实例);
        assert!(matches!(
            用户启动通道::打开端点(&名称, &用户, b"").await.unwrap(),
            启动入口::主实例(_)
        ));
    }

    #[tokio::test]
    async fn 拒绝无效帧后原实例仍持有通道() {
        let 用户 = 当前用户_sid().unwrap();
        let 名称 = format!(
            r"\\.\pipe\Twinny.Test.InvalidLaunch.{}.{用户}",
            std::process::id()
        );
        let 启动入口::主实例(mut 实例) = 用户启动通道::打开端点(&名称, &用户, b"").await.unwrap()
        else {
            panic!("first launch must own the endpoint");
        };
        let mut 客户端 = ClientOptions::new().open(&名称).unwrap();
        let 错误 = 核验对象权限(客户端.as_raw_handle(), &format!("{用户}-1"), false).unwrap_err();
        assert_eq!(错误.kind(), io::ErrorKind::PermissionDenied);
        客户端.write_u32_le(最大载荷 as u32 + 1).await.unwrap();
        drop(客户端);
        实例
            .接收(|_| panic!("invalid frame reached the workbench"))
            .await
            .unwrap();
        let (接收, 后续) = tokio::join!(
            实例.接收(|载荷| 载荷.is_empty()),
            用户启动通道::打开端点(&名称, &用户, b"")
        );
        接收.unwrap();
        assert!(matches!(后续.unwrap(), 启动入口::已转发));
    }
}

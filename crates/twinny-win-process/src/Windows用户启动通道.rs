use std::ffi::c_void;
use std::fs::File;
use std::io::{self, Read, Seek, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::MetadataExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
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
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
    OPEN_ALWAYS, SECURITY_IDENTIFICATION,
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

fn 用户安全描述符(用户: &str) -> io::Result<本地内存> {
    let 描述: Vec<_> = format!("O:{用户}D:P(A;;GA;;;{用户})\0")
        .encode_utf16()
        .collect();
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

fn 读取或初始化端点随机名(
    路径: &Path, 用户: &str
) -> io::Result<[u8; 随机名长度]> {
    let 路径: Vec<_> = 路径.as_os_str().encode_wide().chain([0]).collect();
    let 描述符 = 用户安全描述符(用户)?;
    let 属性 = 安全属性(&描述符);
    // SAFETY: 路径及安全属性有效。独占句柄使并发启动串行读取或初始化固定路径下的随机值。
    let 句柄 = unsafe {
        CreateFileW(
            路径.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            0,
            &属性,
            OPEN_ALWAYS,
            FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
            null_mut(),
        )
    };
    if 句柄 == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let mut 文件 = unsafe { File::from_raw_handle(句柄) };
    核验对象权限(句柄, 用户, true)?;
    let 属性 = 文件.metadata()?;
    if !属性.is_file() || 属性.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid Twinny launch discovery file",
        ));
    }
    let mut 随机名 = [0; 随机名长度];
    if 属性.len() == 随机名长度 as u64 {
        文件.read_exact(&mut 随机名)?;
    } else {
        // 只有完成同步后才使用随机值。进程中断留下的未完成文件仍可重建。
        getrandom::fill(&mut 随机名)
            .map_err(|_| io::Error::other("Windows launch randomness unavailable"))?;
        文件.rewind()?;
        文件.write_all(&随机名)?;
        文件.set_len(随机名长度 as u64)?;
        文件.sync_all()?;
    }
    Ok(随机名)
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
        let 随机名 = loop {
            let 发现文件 = 路径.clone();
            let 预期用户 = 用户.clone();
            let 任务 = tokio::task::spawn_blocking(move || {
                读取或初始化端点随机名(&发现文件, &预期用户)
            });
            match timeout_at(截止, 任务).await?.map_err(io::Error::other)? {
                Ok(随机名) => break 随机名,
                Err(错误)
                    if 错误.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32)
                        && Instant::now() < 截止 =>
                {
                    sleep(Duration::from_millis(25)).await
                }
                Err(错误) => return Err(错误),
            }
        };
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

    #[test]
    fn 发现文件恢复不完整内容并保持端点名称稳定() {
        let 用户 = 当前用户_sid().unwrap();
        let 路径 =
            std::env::temp_dir().join(format!("Twinny.Test.Endpoint.{}", std::process::id()));
        读取或初始化端点随机名(&路径, &用户).unwrap();
        File::create(&路径).unwrap().write_all(b"partial").unwrap();
        let 名称 = 读取或初始化端点随机名(&路径, &用户).unwrap();
        assert_eq!(读取或初始化端点随机名(&路径, &用户).unwrap(), 名称);
        std::fs::remove_file(路径).unwrap();
    }

    #[test]
    fn 拒绝所有者相同但未保护访问列表的发现文件() {
        let 用户 = 当前用户_sid().unwrap();
        let 路径 =
            std::env::temp_dir().join(format!("Twinny.Test.PublicEndpoint.{}", std::process::id()));
        File::create_new(&路径)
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
            r"\\.\pipe\Twinny.Test.EarlyDisconnect.{}.{用户}",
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
        let (接收, 第二实例) = tokio::join!(
            命名管道.接收(|内容| 内容 == b"next"),
            用户启动通道::打开端点(&名称, &用户, b"next")
        );
        接收.unwrap();
        assert!(matches!(第二实例.unwrap(), 启动入口::已转发));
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

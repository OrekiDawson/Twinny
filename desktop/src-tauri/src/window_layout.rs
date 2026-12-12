use tauri::{LogicalSize, Manager, PhysicalPosition, PhysicalSize, WebviewWindow};

pub fn 居中显示(window: &WebviewWindow, parent: Option<&WebviewWindow>) -> tauri::Result<()> {
    if !系统管理定位()
        && !window.is_maximized().unwrap_or(false)
        && !window.is_fullscreen().unwrap_or(false)
    {
        let monitor = parent
            .and_then(|parent| parent.current_monitor().ok().flatten())
            .or_else(|| window.current_monitor().ok().flatten())
            .or_else(|| window.primary_monitor().ok().flatten());
        if let Some(monitor) = monitor
            && let Some(尺寸) = 定位尺寸(window, monitor.scale_factor())
        {
            let work = monitor.work_area();
            let parent_rect = parent.and_then(|parent| {
                let top = parent.outer_position().ok()?;
                let size = parent.outer_size().ok()?;
                Some((top, size))
            });
            let position = 窗口位置(work.position, work.size, parent_rect, 尺寸);
            let _ = window.set_position(position);
        }
    }
    window.show()?;
    Ok(())
}

fn 定位尺寸(window: &WebviewWindow, 显示器缩放: f64) -> Option<PhysicalSize<u32>> {
    let 有效 = |尺寸: &PhysicalSize<u32>| 尺寸.width > 1 && 尺寸.height > 1;
    window
        .outer_size()
        .ok()
        .filter(有效)
        .or_else(|| window.inner_size().ok().filter(有效))
        .or_else(|| {
            // GTK 在窗口首次显示前可能只报告 1×1，此时用已声明的初始尺寸。
            let 初始配置 = window
                .config()
                .app
                .windows
                .iter()
                .find(|配置| 配置.label == window.label())?;
            Some(LogicalSize::new(初始配置.width, 初始配置.height).to_physical(显示器缩放))
                .filter(有效)
        })
}

fn 系统管理定位() -> bool {
    #[cfg(target_os = "linux")]
    {
        std::env::var_os("GDK_BACKEND").is_none_or(|值| 值 != "x11")
            && (std::env::var_os("WAYLAND_DISPLAY").is_some()
                || std::env::var_os("XDG_SESSION_TYPE").is_some_and(|值| 值 == "wayland"))
    }
    #[cfg(not(target_os = "linux"))]
    false
}

fn 窗口位置(
    work_origin: PhysicalPosition<i32>,
    work_size: PhysicalSize<u32>,
    parent: Option<(PhysicalPosition<i32>, PhysicalSize<u32>)>,
    window_size: PhysicalSize<u32>,
) -> PhysicalPosition<i32> {
    let (origin, size) = parent.unwrap_or((work_origin, work_size));
    let axis =
        |coordinate: i32, length: u32, work_start: i32, work_length: u32, window_length: u32| {
            let preferred =
                i64::from(coordinate) + (i64::from(length) - i64::from(window_length)) / 2;
            let minimum = i64::from(work_start);
            let maximum = minimum + i64::from(work_length.saturating_sub(window_length));
            preferred
                .clamp(minimum, maximum)
                .clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
        };
    PhysicalPosition::new(
        axis(
            origin.x,
            size.width,
            work_origin.x,
            work_size.width,
            window_size.width,
        ),
        axis(
            origin.y,
            size.height,
            work_origin.y,
            work_size.height,
            window_size.height,
        ),
    )
}

#[cfg(test)]
mod 测试 {
    use super::*;

    #[test]
    fn 父窗居中并留出工作区边缘() {
        let area = PhysicalPosition::new(-1600, 24);
        let area_size = PhysicalSize::new(1600, 876);
        let size = PhysicalSize::new(680, 510);
        let parent = (
            PhysicalPosition::new(-1450, 75),
            PhysicalSize::new(900, 800),
        );
        assert_eq!(
            窗口位置(area, area_size, Some(parent), size),
            PhysicalPosition::new(-1340, 220)
        );
        assert_eq!(
            窗口位置(area, area_size, None, size),
            PhysicalPosition::new(-1140, 207)
        );
        let parent = (
            PhysicalPosition::new(-150, 700),
            PhysicalSize::new(200, 200),
        );
        assert_eq!(
            窗口位置(area, area_size, Some(parent), size),
            PhysicalPosition::new(-680, 390)
        );
    }
}

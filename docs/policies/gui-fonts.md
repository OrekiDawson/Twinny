# 字体资源规范

适用于 Twinny 自有工作台、会话、设置、个人助理、Kody、安装和其他界面。交互与排版见 [语言与字体](../acceptance/platform-matrix.md#语言与字体)。

## 来源与许可证

- MiSans Variable SC、TC、Latin 和 L3 来自小米 [MiSans Global 官方下载页](https://hyperos.mi.com/font/download)。已核对各变体在同一官方项目的下载清单及 [MiSans 字体知识产权许可协议](https://hyperos.mi.com/font-download/MiSans%E5%AD%97%E4%BD%93%E7%9F%A5%E8%AF%86%E4%BA%A7%E6%9D%83%E8%AE%B8%E5%8F%AF%E5%8D%8F%E8%AE%AE.pdf)。L3 官方字体仅提供常规字重。
- 应用内嵌小米官方原始字节，在「关于 Twinny」署名，随应用保留字体内部版权信息及完整许可。协议第二节第 2 项限制改编，第 3 项限制单独对外分发并允许发行使用字体创作的应用，第 4 项要求所有副本保留版权和协议。由同一许可使用者控制的私有构建资源用于内部存储与构建，访问范围不向第三方扩大。原字体、归档及许可材料不作为独立公开下载、公开缓存或 CI 工件。Twinny 的开源许可证不适用于 MiSans。
- 适用地区字形按语言标记选择。MiSans L3 提供生僻汉字，日文、韩文和缺字由 Noto Sans CJK 的适用变体补齐。代码块、终端及 Diff 以 JetBrains Mono 为首选，并显式使用 MiSans 和 Noto Sans CJK 提供中文无衬线回退。公式使用随 KaTeX 发行的数学字体，并随包保留 KaTeX 许可。功能图标使用 Material Symbols Rounded。分别保留 SIL OFL 1.1 和 Apache 2.0 授权。系统原生控件及 macOS 整组快捷键使用系统字体；macOS 快捷键使用统一系统回退（-apple-system、BlinkMacSystemFont、system-ui、sans-serif），不得逐符号混入 MiSans。普通 GUI、表单、Markdown 及中文代码回退不得落入宋体等意外衬线字体；保留用户明确指定的内容样式。实际用 WebView 检查字形与资源加载，不仅检查 CSS 声明。

## 构建

- [锁定清单](../../scripts/gui-fonts.json)记录官网地址、压缩包和原始文件的 SHA-256 与字节数。构建脚本仅从校验通过的缓存提取已锁定成员。更新资源前核对上游版本和适用许可。
- 完整全球包仅作内部离线归档，应用只嵌入锁定字形。简体、繁体和 Latin 使用可变 TTF；拉丁字符优先使用不足 500 KB 的 Latin 字形，混排中需要简体字形时按需加载约 20 MB 的简体字体。L3 使用单份官方 OTF，补齐生僻字。保留锁定资源已有字符覆盖，确有实际国际化需求再增加语言资源。
- 过渡期按[工程工具规范](ci-release.md#工程工具的-rust-迁移)使用锁定的 Python 工具链。从仓库根目录执行 `uv run --locked python scripts/prepare_gui_fonts.py --out <资源目录>`。同一用户或受控构建宿主可通过 `FONT_SOURCE_CACHE` 让项目使用同一个缓存位置。显式 `--cache`、项目级 `TWINNY_FONT_CACHE` 优先，未设置时复用已有的 `.cache/twinny/font-sources`。使用 `--seed <已取得的官方资源目录>` 校验并导入官方压缩包和许可证。离线执行 `uv run --offline --locked python scripts/prepare_gui_fonts.py --out <资源目录> --offline`，两个参数分别禁用 uv 和字体脚本的网络访问。
- 可信 GitHub Actions 仅用只读部署密钥从同账号的私有资源仓读取固定提交。构建脚本在 `TWINNY_MISANS_SOURCE` 指向的目录逐份核对原始字节、大小及 SHA-256。外部 Fork 和非所有者 PR 沿用官方来源与本地校验缓存，不能读取私有资源或凭据。CI 不写入公开可读的字体缓存。
- 生成的字体资源随应用包交付，从应用私有资源目录或同源应用资源加载。首启不向字体供应商或 CDN 下载。发行资产不得附带单独的 MiSans 字体下载项。各端共用清单和缓存校验逻辑，平台适配层按原生机制加载及映射。Android 和其他发布容器的接入随相应入口验收。

## 证据

发布前核对跟踪文件中无 MiSans 原始字体、随包字体和许可哈希一致、关于页署名可见。在 Windows 和 Linux 正式安装版本的 WebView 中验证离线字体资源请求和实际渲染字形，检查简体、繁体、生僻字、日文、韩文、英文、数字及中西标点混排。实际打开输入区、按钮和菜单、设置、对话框、Kody 和 Markdown，核对 400/500/600 字重、行高、换行、截断以及深浅主题和 DPI 缩放。代码与 Diff 核对等宽 ASCII 及中文无衬线回退。macOS 实机核对整组快捷键的原生字形、间距与基线。保留安装版本和取证记录。仅编译、解包或静态检查时保留安装验收待完成状态。

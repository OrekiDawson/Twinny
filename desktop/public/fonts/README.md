# Twinny 内置字体

| 文件 | 上游 Google Fonts 路径 | 许可证 |
| --- | --- | --- |
| `noto-sans-sc.woff2` | `ofl/notosanssc/NotoSansSC[wght].ttf` | `noto-sans-sc-OFL.txt` |
| `jetbrains-mono.woff2` | `ofl/jetbrainsmono/JetBrainsMono[wght].ttf` | `jetbrains-mono-OFL.txt` |

默认界面字体为小米 MiSans Variable。构建生成的 `bundled/` 内含小米原版 SC（4.009）、TC（4.009）、Latin（4.007）、L3（1.000）及完整协议 PDF。构建也准备 Noto Sans TC、JP、KR 及对应 SIL OFL 许可证。该目录由 [锁定清单](../../../scripts/gui-fonts.json) 按字节数和 SHA-256 生成，随应用打包并从本进程资源读取。详见 [字体资源规范](../../../docs/policies/gui-fonts.md)。

Noto Sans SC 缺字回退及 JetBrains Mono 代码字体使用固定的 [Google Fonts 源码版本](https://github.com/google/fonts/tree/1179807583d55291a13604e30b6affd988d08bb4)，按原分发方案以 FontTools 4.63.0 准备 WOFF2，保留对应 SIL OFL 1.1 文本和版权。小米字体原样使用。

`material-symbols-rounded.woff2` 来源于 [Google Material Symbols Rounded](https://github.com/google/material-design-icons/tree/10ecc14790612ca8fd164e3f4ffe9c16fc50d5b7/variablefont)。以 FontTools 4.63.0 按 `desktop/src/Icon.tsx` 的码点裁剪，固定字重 400、光学尺寸 24、级别 0，保留填充轴。Google 图标按随附的 `material-symbols-APACHE-2.0.txt` 分发。

`Icon.tsx` 内的停止和设置 SVG 使用同一提交的 [Stop](https://github.com/google/material-design-icons/blob/10ecc14790612ca8fd164e3f4ffe9c16fc50d5b7/symbols/web/stop/materialsymbolsrounded/stop_24px.svg) 与 [Settings](https://github.com/google/material-design-icons/blob/10ecc14790612ca8fd164e3f4ffe9c16fc50d5b7/symbols/web/settings/materialsymbolsrounded/settings_24px.svg)，沿用同一许可证。

附件入口和移除按钮使用同一提交的 [Attach File](https://github.com/google/material-design-icons/blob/10ecc14790612ca8fd164e3f4ffe9c16fc50d5b7/symbols/web/attach_file/materialsymbolsrounded/attach_file_24px.svg) 与 [Close](https://github.com/google/material-design-icons/blob/10ecc14790612ca8fd164e3f4ffe9c16fc50d5b7/symbols/web/close/materialsymbolsrounded/close_24px.svg)，沿用同一许可证。

输入区加号及项目自定义操作使用同一提交的 [Add](https://github.com/google/material-design-icons/blob/10ecc14790612ca8fd164e3f4ffe9c16fc50d5b7/symbols/web/add/materialsymbolsrounded/add_24px.svg) 与 [Edit](https://github.com/google/material-design-icons/blob/10ecc14790612ca8fd164e3f4ffe9c16fc50d5b7/symbols/web/edit/materialsymbolsrounded/edit_24px.svg)。

目标模式使用同一提交的 [Flag](https://github.com/google/material-design-icons/blob/10ecc14790612ca8fd164e3f4ffe9c16fc50d5b7/symbols/web/flag/materialsymbolsrounded/flag_24px.svg)。

计划模式使用同一提交的 [Checklist](https://github.com/google/material-design-icons/blob/10ecc14790612ca8fd164e3f4ffe9c16fc50d5b7/symbols/web/checklist/materialsymbolsrounded/checklist_24px.svg)。

远程会话入口使用同一提交的 [Devices](https://github.com/google/material-design-icons/blob/10ecc14790612ca8fd164e3f4ffe9c16fc50d5b7/symbols/web/devices/materialsymbolsrounded/devices_24px.svg)，沿用同一许可证。

GitHub 账户工具使用 [Primer Octicons v19.19.0 的 mark-github-24](https://github.com/primer/octicons/blob/v19.19.0/icons/mark-github-24.svg)，随包保留 `../licenses/Octicons-MIT.txt`。

GitHub 左栏使用 [Lucide 0.468.0 的 Github](https://github.com/lucide-icons/lucide/blob/0.468.0/icons/github.svg)，随包保留 `../licenses/Lucide-LICENSE.txt`。

故障状态使用同一提交的 [Cloud Off](https://github.com/google/material-design-icons/blob/10ecc14790612ca8fd164e3f4ffe9c16fc50d5b7/symbols/web/cloud_off/materialsymbolsrounded/cloud_off_24px.svg) 和 [Check Circle](https://github.com/google/material-design-icons/blob/10ecc14790612ca8fd164e3f4ffe9c16fc50d5b7/symbols/web/check_circle/materialsymbolsrounded/check_circle_24px.svg)。

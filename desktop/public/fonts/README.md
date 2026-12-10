# Twinny 内置字体

| 文件 | 上游 Google Fonts 路径 | 许可证 |
| --- | --- | --- |
| `roboto.woff2` | `ofl/roboto/Roboto[wdth,wght].ttf` | `roboto-OFL.txt` |
| `noto-sans-sc.woff2` | `ofl/notosanssc/NotoSansSC[wght].ttf` | `noto-sans-sc-OFL.txt` |
| `jetbrains-mono.woff2` | `ofl/jetbrainsmono/JetBrainsMono[wght].ttf` | `jetbrains-mono-OFL.txt` |

[Google Fonts 源码版本](https://github.com/google/fonts/tree/1179807583d55291a13604e30b6affd988d08bb4)。以 FontTools 4.63.0 转换 WOFF2，保留 400–700 字重。Roboto 使用标准字宽，Noto Sans SC 保留中文及相关 Unicode 区段，由同一字体栈的 Roboto 优先显示拉丁文字。700 保留给语义强调。分发时保留对应 SIL OFL 1.1 文本和原版权归属。桌面和 Web 直接使用静态文件。其他入口按其平台消费同一来源及设计令牌。

`material-symbols-rounded.woff2` 来源于 [Google Material Symbols Rounded](https://github.com/google/material-design-icons/tree/10ecc14790612ca8fd164e3f4ffe9c16fc50d5b7/variablefont)。以 FontTools 4.63.0 按 `desktop/src/Icon.tsx` 的码点裁剪，固定字重 400、光学尺寸 24、级别 0，保留填充轴。Google 图标按随附的 `material-symbols-APACHE-2.0.txt` 分发。

`Icon.tsx` 内的停止 SVG 使用同一提交的 [Material Symbols Rounded Stop](https://github.com/google/material-design-icons/blob/10ecc14790612ca8fd164e3f4ffe9c16fc50d5b7/symbols/web/stop/materialsymbolsrounded/stop_24px.svg)，沿用同一许可证。

附件入口和移除按钮使用同一提交的 [Attach File](https://github.com/google/material-design-icons/blob/10ecc14790612ca8fd164e3f4ffe9c16fc50d5b7/symbols/web/attach_file/materialsymbolsrounded/attach_file_24px.svg) 与 [Close](https://github.com/google/material-design-icons/blob/10ecc14790612ca8fd164e3f4ffe9c16fc50d5b7/symbols/web/close/materialsymbolsrounded/close_24px.svg)，沿用同一许可证。

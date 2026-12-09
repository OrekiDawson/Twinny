# Twinny 内置字体

[Material Symbols Rounded](https://developers.google.com/fonts/docs/material_symbols) 使用 Google Fonts v390 的官方 WOFF2 子集，包含共享图标组件使用的字形，保留 20 光学尺寸、400 字重和填充轴。应用离线分发该资源及 [Apache 2.0 许可证](LICENSE-MaterialSymbols.txt)。

| 文件 | 上游 Google Fonts 路径 | 许可证 |
| --- | --- | --- |
| `roboto.woff2` | `ofl/roboto/Roboto[wdth,wght].ttf` | `roboto-OFL.txt` |
| `noto-sans-sc.woff2` | `ofl/notosanssc/NotoSansSC[wght].ttf` | `noto-sans-sc-OFL.txt` |
| `jetbrains-mono.woff2` | `ofl/jetbrainsmono/JetBrainsMono[wght].ttf` | `jetbrains-mono-OFL.txt` |

[Google Fonts 源码版本](https://github.com/google/fonts/tree/1179807583d55291a13604e30b6affd988d08bb4)。以 FontTools 4.63.0 转换 WOFF2，保留 400–700 字重。Roboto 使用标准字宽，Noto Sans SC 保留中文及相关 Unicode 区段，由同一字体栈的 Roboto 优先显示拉丁文字。700 保留给语义强调。分发时保留对应 SIL OFL 1.1 文本和原版权归属。桌面和 Web 直接使用静态文件。其他入口按其平台消费同一来源及设计令牌。

# Lumen

一个用 **Rust + libghostty-vt + wgpu + winit** 构建的 GPU 终端，界面参考 macOS 风格的深色标签页终端。

![Lumen 截图](docs/screenshot-small.png)

## 特性

- **libghostty-vt 终端内核**：使用 Ghostty 官方的独立 VT 库（C ABI，版本 1.0.3）负责转义序列解析、网格/样式/光标/滚动历史/标题与模式状态。
- **wgpu 自绘界面**：窗口、标签栏、圆角、文字、光标全部由 wgpu 绘制，不依赖 AppKit 的终端控件。
- **色彩后处理**：终端场景先渲染到离屏 `Rgba8Unorm` 纹理，再由全屏片元着色器统一做 gamma / 对比度 / 饱和度 / 亮度调整（即方案中“复刻 WezTerm 色彩提亮”的部分），最后输出到屏幕。
- **真实 PTY**：`portable-pty` 启动登录 shell，支持窗口缩放、SIGWINCH、多标签页各自独立的 shell。
- **字体**：`swash` 光栅化 JetBrains Maple Mono（自动查找系统中文字体回退），动态 R8 字形图集。
- **滚动历史**：libghostty-vt 的 viewport API，鼠标滚轮/触控板滚动，输入时自动回到最新。
- **选择与剪贴板**：鼠标拖选、`Cmd+C` 复制、`Cmd+V` 粘贴（支持 bracketed paste）。
- **点击定位**：在当前 shell 输入行单击，即可把 shell 光标移动到点击位置（Ghostty 同款 cursor-click-to-move 思路，需要 zsh，集成自动启用）。
- **CJK / 宽字符**：中文与宽字符可正常显示（字体需覆盖相应字形）。
- **HiDPI**：按窗口 `scale_factor` 重新计算字号、图集和网格。
- **会话面板**：右侧可切换「文件 / 查找 / 会话 / Dock」，会话页聚合 Claude、Codex、OpenCode 的本地记录。
- **毛玻璃会话历史**：点击会话行弹出固定尺寸的历史浮层，背景由自绘 GPU 毛玻璃实现（降采样 + 可分离高斯 + vibrancy 合成），不依赖任何系统模糊 API。
- **参数调试窗口**：`Cmd+,` 打开独立窗口，实时调整毛玻璃的 12 个材质参数并立即预览。

## 架构

```
┌────────────────────────────── Lumen (Rust) ──────────────────────────────┐
│                                                                          │
│  winit 窗口/输入 ──► main.rs（标签页、布局、选择、快捷键）               │
│        │                     │                                           │
│        │                     ├──► session.rs ──► portable-pty ──► shell  │
│        │                     │            │                              │
│        │                     │            └──► terminal.rs ──► libghostty-vt
│        │                     │                        │ (C ABI)          │
│        │                     │                        ▼                  │
│        │                     │                 Snapshot（单元格/样式/光标）│
│        │                     ▼                                           │
│        └──────────────► render.rs                                        │
│                         ├─ SDF 圆角矩形管线（标签栏、背景、光标、选区）   │
│                         ├─ 字形图集管线（swash → 4096² R8 atlas）         │
│                         ├─ 离屏 Rgba8Unorm 场景纹理                      │
│                         ├─ frosted.rs 毛玻璃（1/8 降采样 + 两次高斯 +     │
│                         │   vibrancy 合成，见「毛玻璃背景」）              │
│                         └─ post.wgsl 全屏色彩后处理 → swapchain          │
│                                                                          │
│  settings.rs（Cmd+,）──► 第二个 winit 窗口 + 独立 Renderer，             │
│                          滑块实时写回 frosted::FrostedGlass              │
└──────────────────────────────────────────────────────────────────────────┘
```

### 毛玻璃背景

会话历史浮层的背景完全由 Lumen 自绘，没有调用 `NSVisualEffectView` 之类的系统材质。实现集中在三处：

| 位置 | 内容 |
| --- | --- |
| `src/frosted.rs` | `FrostedGlass`（12 个材质参数）+ `GlassRenderer`（管线、纹理、对外接口） |
| `src/shaders/blur.wgsl` | 8×8 盒式降采样 + 可分离高斯的一轴 |
| `src/shaders/glass.wgsl` | vibrancy 合成、色调、边框、边缘高光、抖动 |

每帧的处理链（只在浮层打开时执行）：

```
scene 纹理
  └─ 复制到 backdrop
      └─ 降采样到 1/8（精确 8×8 盒式，避免文字图形残留）
          └─ 横向高斯（17 taps，Rgba16Float 中间纹理）
              └─ 纵向高斯
                  └─ 合成：模糊背景 × glow 以 screen 叠到面板底色上，
                     再叠色调、1px 描边、内侧高光，最后加抖动消色带
```

对外接口只有 5 个，`render.rs` 只负责在正确的时机调用：

```rust
GlassRenderer::new(device, scene_format)
GlassRenderer::resize(device, screen_buf, w, h)
GlassRenderer::set_params(queue, params)   // 参数变化时调用
GlassRenderer::blur(encoder, scene_tex, w, h)
GlassRenderer::draw(pass, overlay_instances)
```

玻璃层是**不透明覆盖**而非 alpha 混合：透明感来自模糊结果本身，否则背后清晰的文字会透出来。

按 `Cmd+,` 打开的调参窗口会实时修改这些参数，滑块写回 `FrostedGlass` 后只更新 uniform，不重建管线。

### 为什么是 `libghostty-vt` 而不是 App 级 `libghostty`

最初的设想是“libghostty 产出终端画面纹理，wgpu 再后处理”。实际查看 Ghostty 的 C API 后可以确认：App 级的 `ghostty_surface_*` 自带 Metal/OpenGL 渲染器，只负责把画面画进它自己的 layer，**不暴露可采样的纹理**，因此无法在其上叠 wgpu 后处理。

Ghostty 另外发布了 **libghostty-vt**：独立、稳定 C ABI 的 VT 内核，专为“自己写渲染器”的宿主设计。它正好承担方案里“libghostty 负责 VT 解析与终端状态”的职责，渲染与后处理仍完全由 Rust/wgpu 掌握。这是对原方案的一处必要修正，其余分层（PTY、wgpu、winit、后处理）保持不变。

本仓库直接内置了官方 `ghostty-vt.xcframework`（macOS universal 静态库 + 头文件），版本 1.0.3，来源为 Ghostty `tip` release：

- <https://github.com/ghostty-org/ghostty/releases/tag/tip>
- 文件：`ghostty-vt.xcframework.zip`
- 许可证：MIT（见 `vendor/ghostty-vt.LICENSE`）

## 构建与运行

要求：macOS 12+、Rust 1.85+、Xcode Command Line Tools。

```bash
cargo build --release

# 打成 .app（图标、Info.plist、ad-hoc 签名）
./scripts/bundle.sh release

open dist/Lumen.app
```

调试运行：

```bash
cargo run
```

## 鼠标点击定位光标

在 shell 提示符的输入行上单击，光标会移动到点击的字符位置，可以直接在命令中间插入内容：

![点击定位演示](docs/click-to-move.png)

1. 输入 `echo abcdef`（先不要回车）；
2. 点击 `d` 的位置；
3. 输入 `X`，命令行变成 `echo abcXdef`；
4. 回车执行。

实现方式与 Ghostty 的 `cursor-click-to-move` 一致：

- zsh 通过内置的 OSC 133 语义提示符集成报告“提示符 / 输入区 / 命令输出”边界；
- 只有确认光标正停在 shell 输入区（`cursor_at_prompt`）时才响应点击，避免把方向键发给 `cat`、`vim` 等前台程序；
- 根据点击单元格与当前光标的字符数，向 PTY 发送左/右方向键，由 shell 自己的行编辑器完成移动；
- 拖拽仍然是文本选择，不会触发移动；
- `zsh` 集成通过 `ZDOTDIR` 垫片自动注入，不修改用户的任何 dotfile；bash/fish 暂不支持该功能。

## 快捷键

| 快捷键 | 动作 |
| --- | --- |
| `Cmd+T` | 新建标签页 |
| `Cmd+W` | 关闭当前标签页（最后一个则退出） |
| `Cmd+1…9` | 切换到第 N 个标签页 |
| `Cmd+Shift+[` / `]` | 上一个 / 下一个标签页 |
| `Cmd+Shift+Tab` | 上一个标签页 |
| `Cmd+C` | 复制选区（无选区时不做任何事） |
| `Cmd+V` | 粘贴（自动识别 bracketed paste） |
| `Cmd+Shift+L` | 切换深色 / 浅色背景 |
| `Cmd+,` | 打开 / 关闭毛玻璃参数窗口 |
| `Cmd+=` / `Cmd++` | 放大终端字体 |
| `Cmd+-` | 缩小终端字体 |
| `Cmd+Q` | 退出 |
| `Cmd+Alt+↑ / ↓` | 后处理亮度 ±0.02 |
| `Cmd+Alt+← / →` | 后处理饱和度 ±0.05 |
| `Cmd+Alt+[ / ]` | 后处理 gamma ±0.02 |
| `Cmd+Alt+, / .` | 后处理对比度 ±0.02 |
| `Cmd+Alt+0` | 重置后处理参数 |

调整后处理参数时，右下角会出现 HUD 显示当前数值。

## 目录

```
src/
  main.rs        窗口/事件循环、标签页、布局、输入、选择
  terminal.rs    libghostty-vt FFI 包装 + 渲染快照
  session.rs     PTY 会话（shell 进程 + 读写线程）
  render.rs      wgpu 渲染器（场景 + 叠加层 + 后处理）
  frosted.rs     毛玻璃：材质参数 + GPU 资源 + 对外接口
  history.rs     会话历史浮层（转录 / 检查点）
  transcript.rs  Claude / Codex JSONL 与 OpenCode SQLite 解析
  settings.rs    毛玻璃参数调试窗口（Cmd+,）
  menu.rs        菜单模型（跨平台命令表）
  native_menu.rs macOS 原生 NSMenu 绑定
  popup_menu.rs  非 macOS 的自绘右键菜单
  font.rs        swash 字形光栅化与动态图集
  input.rs       按键 → VT 字节序列
  theme.rs       配色
  shaders/
    rect.wgsl       SDF 圆角矩形
    text.wgsl       灰度字形图集采样
    text_color.wgsl 彩色字形图集采样（agent 图标）
    blur.wgsl       毛玻璃：降采样 + 可分离高斯
    glass.wgsl      毛玻璃：vibrancy 合成 + 边框/高光
    post.wgsl       全屏色彩分级
vendor/
  ghostty-vt.xcframework/   官方 libghostty-vt 1.0.3（macOS universal）
assets/                     Info.plist、图标
scripts/bundle.sh           生成 dist/Lumen.app
```

## 跨平台说明

所有上层代码（winit、wgpu、portable-pty、swash、界面绘制、后处理）都是跨平台的，`libghostty-vt` 本身也提供 Windows/Linux/macOS 构建。当前仓库只内置了 macOS 的官方静态库，`build.rs` 已经按目标系统预留了路径：

- macOS：`vendor/ghostty-vt.xcframework/macos-arm64_x86_64/`
- Linux：`vendor/libghostty-vt-linux/libghostty-vt.a`
- Windows：`vendor/libghostty-vt-windows/lib/ghostty-vt-static.lib`

把对应平台的官方二进制放入上述目录即可交叉构建；Linux/Windows 的窗口装饰、快捷键习惯（`Ctrl` vs `Cmd`）还需要少量适配。

## 已知限制

- 目前不实现鼠标上报（vim/htop 的鼠标模式）、Kitty 图形协议、连字（ligature），彩色 emoji（COLR/CBDT）也不会渲染。
- IME 只处理提交文本，不绘制预编辑串。
- 使用系统原生标题栏，因此标题栏高度与参考图中的“加高自定义标题栏”略有差异。
- 选择暂不支持双击选词/三击选行。
- 点击定位目前只处理光标所在的单条可视输入行；跨软换行的多行命令暂不支持整段定位。
- 点击定位依赖 zsh 的 OSC 133 集成；bash/fish 或其他 shell 下该功能自动禁用。
- 毛玻璃是自绘近似材质（非系统 `NSVisualEffectView`），观感与原生材质仍有差异，可用 `Cmd+,` 调参。

## 参考与致谢

- [Ghostty](https://github.com/ghostty-org/ghostty) / [libghostty-vt](https://lib.ghostty.org/vt/)：VT 内核与 C API。
- [wgpu](https://wgpu.rs/)、[winit](https://github.com/rust-windowing/winit)、[swash](https://github.com/dfrg/swash)、[portable-pty](https://github.com/wez/wezterm/tree/main/pty)、[arboard](https://github.com/1Password/arboard)。
- 参考 WEZTERM 的亮度/对比度调节思路，后处理参数在 `src/render.rs` 的 `PostParams` 中可调。

> 参考 Ghostty 源码时只拉取了最后提交的少量头文件与官方示例（`ghostty.h`、`include/ghostty/vt/*`、`example/c-vt-*`），没有把完整上游仓库复制进项目；运行时依赖的是官方发布的 libghostty-vt 二进制包。

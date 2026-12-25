# StegSolve-rs

StegSolve-rs 是一个基于 Rust + egui 重构的图像隐写分析工具，复刻了 Java 版 StegSolve 的主要功能。

> 0.2 版本因跨平台原因全面重构为 egui。
>
> **0.3 版本**用 `egui_dock` 把原先 5 个独立系统子窗口收进同一个窗口的可停靠标签页，
> 同时把隐写算法抽成独立的 `stegsolve-core` crate，并修复了一批对照原版 Java
> 发现的提取和合成问题（见下文「0.3 修复」）。

## 项目结构

```
stegsolve-core/   # 算法与文件分析（GUI 无关）
  src/transform.rs   位平面 / 通道掩码 / 反色 / 随机映射 / 灰度
  src/extract.rs     LSB/MSB 数据提取
  src/stereo.rs      立体图
  src/combine.rs     双图合成（13 模式）
  src/fileanalysis/  BMP / PNG / GIF / JPEG 文件格式分析
  src/recovery.rs    PNG / BMP 图像尺寸恢复
src/              # egui + egui_dock 单窗口 UI
  app.rs             应用主体 + 各标签页
  frames.rs          GIF / APNG 帧加载
  fileanalysis.rs    文件格式报告显示
  i18n.rs            中英文界面
  mcp.rs             本地 MCP 服务
```

## 主要功能

将图片拖入窗口，用左右方向键切换位平面、反色、通道掩码等变换。打开「分析」菜单，
可以提取数据、查看立体图、逐帧浏览动画，或用图像合成器对两张图做 XOR 等运算。
拖动标签页到窗口边缘，就能并排查看原图和分析结果。

![StegSolve-rs 中文界面，左侧为图像和分析菜单，右侧为 RGB 最低位提取与十六进制预览](img/overview.png)

「文件格式」可查看文件结构、定位并导出附加数据。如果 PNG 或 BMP 的尺寸与图像数据不符，
可以在「几何恢复」中调整宽高、预览并另存为 PNG。PNG 还支持按范围搜索候选尺寸。

界面和文件报告默认使用中文，点击右上角的 **English** 即可切换到英文。

## 功能截图

### 位平面与立体视图

将 `challenge.bmp` 的红色通道第 6 位与水平偏移 4 像素的立体图并排显示，对比星空中的明暗细节。

![左侧为红色位平面，右侧为立体视图，可分别调整位平面和偏移量](img/bit-plane-stereo.png)

### 恢复 BMP 图像高度

左侧的 `challenge.bmp` 按文件头中的尺寸显示为 500 × 332。「分析 → 文件格式」检测到
像素区后还有 67,500 字节，正好能存放 45 行像素。打开「分析 → 几何恢复」，
按建议将高度恢复到 377，右侧预览顶部就能看到隐藏的 flag。

![左侧为原始星空图，右侧为恢复到 500 × 377 后的预览，顶部显示隐藏的 flag](img/bmp-recovery.png)

## 如何运行
可以直接下载 [Release 版本](https://github.com/jiayuqi7813/Stegsolve-rs/releases) 运行。
需要更多平台可以提交 issue。

从源码运行需要 Rust 1.95 或更高版本：

```sh
git clone https://github.com/jiayuqi7813/Stegsolve-rs.git
cd Stegsolve-rs
cargo run
```

运行测试：

```shell
cargo test --workspace
```

Debian / Ubuntu 需要如下依赖（0.3 起 rfd 改用 xdg-portal 后端，**不再需要 gtk3**）
```shell
sudo apt-get install -y libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev libxkbcommon-dev libssl-dev
```

## Why Rust+egui?
egui确实文明，gtk坑太多了（0.3 起连 gtk 运行时依赖也一并去掉了。）

## MCP 服务（供大模型调用）

内置一个本地 MCP 服务，让任意支持 MCP 的大模型客户端（Claude Desktop / Cline 等）
直接调用本工具的隐写分析能力。

用法：打开软件 → 菜单「工具 → MCP 服务」→ 点「启动」→ 把显示的 URL（如
`http://127.0.0.1:7878/mcp`）和令牌加到你的 MCP 客户端即可。

提供的工具：`analyze_format`（文件格式与尺寸检查）、`list_transforms`、`render_transform`、
`bit_plane`（位平面，**返回图片让模型直接看**）、`extract_data`（LSB/MSB 提取）、
`auto_lsb`（自动尝试常见配置、找 flag）、`combine_images`、`stereo`、
`frame_count` / `extract_frame`。

实现：官方 Rust SDK `rmcp` 的 Streamable-HTTP 传输，GUI 进程内托管；
绑定 `127.0.0.1`，默认开启 Bearer 令牌鉴权；工具逻辑复用 `stegsolve-core`。

## 0.3 修复（对照原版 Java StegSolve）

- **数据提取 · LSB-First 多通道顺序**：旧实现 LSB 优先时通道顺序写反（红蓝对调），
  多通道 LSB 提取结果错误。已修复，并用"嵌入→还原"集成测试固化。
- **图像合成器 · 6 个模式缺失**：SUB / SUB(分通道) / MUL / MUL(分通道) / Lightest /
  Darkest 此前全部退化为"显示图1"，现已全部按原版补齐。
- **变换 · Full alpha**：此前恒为纯红、丢失真实透明度，现正确读取 alpha 通道。
- **变换 · 索引调色板随机映射**：补充 distinct-color 随机置换，可揭示调色板隐写。
- 预览控制符不再破坏 hexdump 对齐；另存为无扩展名默认 `.png`；移除立体图调试输出。

## todo

- [x] 自动流水线打包全平台
    - [x] 全平台预编译打包支持
- [x] 项目结构重构（0.3：core/UI 分层 + 单测）
- [x] 多语言支持（中文 / English）

## 贡献
感谢以下贡献者的贡献

[@b3nguang](https://github.com/b3nguang)

## 许可证
[MIT OR Apache-2.0](Cargo.toml)

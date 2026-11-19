# Sekai

Sekai 是使用 Rust、egui 和 wgpu 构建的幻想世界地图生成器。产品是一份可检查、可复现的
**最终当前态**，而不是历史回放或预测级气候模拟器。

> 默认用 Civ Atlas 来源格确定全球海陆湖，以真实床面上的海洋连通区确定细海岸。用户视觉验收和部分气候质量问题仍开放。
> 生成成本与原生地图见[海岸连通修复实测](docs/superpowers/measurements/2026-11-18-connected-atlas-coast.md)。
> 逐月汇流与滞留量的口径见[水体效率实测](docs/superpowers/measurements/2026-11-18-atlas-water-efficiency.md)。

## 当前候选可以做什么

新建世界默认采用 **Civ Atlas 地形 + Sekai 当前 C2 气候与水文**。
原生成器固定在提交 `176cc9168a69be30d1e09bfd85db84a5f3fb99da`；这是 AGPL-3.0-only
源码移植，来源与许可见 [NOTICE](crates/civ-atlas-terrain/NOTICE.md)。旧形成链仍可在
“地形来源”中选择，旧配方和旧本地恢复不会自动转成新来源。

Atlas 的来源格数、地形形状参数、固定规范床面与 C2 工作质量分别有明确含义。
海、陆、湖的来源格字段读取上游分类。细海岸、点选、海水面积与气候边界共用海源连通查询，
床高直接来自原始细地形。全球河段在来源格上按当前 C2 降水汇流。
左侧已发布世界摘要可逐月查看来水、入海和滞留流率。
没有发布旧 P2/P3 历史，也没有湖蒸发、地下水或长期稳态。站点导出 V2 标明来源、固定地形
尺度和实际 C2 质量；统计采用来源格中心水类与面积高程，不冒称局地精确气候。

原生首帧计入当前视图的 LOD 和 GPU 安装。网格直岸的原生前后图、同床采样、当前耗时及支持尺度见
[海岸连通修复实测](docs/superpowers/measurements/2026-11-18-connected-atlas-coast.md)。

- 在球面上生成板块、地壳、基底/初级地形、全球环流，以及水文、侵蚀和沉积后的最终地图。
  二维投影与三维球体读取同一已验证产物。
- 选择大陆、群岛等形成预设；额外提供**程序化海岸（实验）**，把程序化形状作为真实地壳
  初态，再进入既有物理过程。该实验预设当前只开放草稿档，不承诺局地气候或细海峡真实性。
- 放大查看派生地形、水岸、河口并点选字段。细岸着色和点选共用已发布地形。
  旧 Formation 来源的个别湖泊仍有格边直岸，个别入湖河口尚待定位。
- 编辑作者输入、撤销/重做、显式重建，以及在生成中取消；旧有效世界保留到新产物原子发布。
- 在原生桌面通过“文件”菜单保存、打开配方。项目保存输入与兼容身份，**不保存世界快照**；
  重开时重新生成。不兼容配方必须显式升级副本，不静默冒充原来的世界。
- 在“站点气候”面板选择区域、查看月值、显示采样足迹并导出带指纹的 JSON。
  不可得能力有明确标记；旧青岚冻结导出保留原身份，新构建不会覆盖成“同一世界”。
- 复用启动时的内存几何预热、求解工作区和已验证快照，减少重复构建、校验与指纹计算。
  不使用磁盘世界缓存掩盖生成成本，当前仍不能宣称达到全部时延目标。

## 当前边界

正式生成使用 C2 气候。修正海上气温季相和来源格风场后，四个代表场景通过这两项质量建议。
Atlas High/42 仍有中纬西风比例和背风雨影建议，左侧世界摘要显示实际发布报告。
[C2 实测](docs/superpowers/measurements/2026-11-18-c2-climate-advisories.md)

全球物理在已声明的真值层发布。更细的水岸由当前床面与水体规则派生，小岛、狭窄海峡与小湖
仍受支持尺度限制。湖岸、降阶气候、构造与海冰五条分支的实测和恢复信息见
[非主分支研究收口](docs/PROGRESS.md#2026-11-18-非主分支研究收口)。
完整生态、魔法、社会与历史系统也不属于本轮已实现范围。

## 原生桌面启动

在当前整合目录运行：

```powershell
cargo run --release --bin sekai
```

已构建的可执行文件是 `target/release/sekai.exe`。推荐这样验收：

1. 用“文件 → 新建”进入 Civ Atlas 来源；选择 C2 草稿档、种子 42，保留默认形状参数。
2. 点击重建，等待完整原子发布。根种子在此来源须能表示为 u32；旧来源仍支持完整 u64。
3. 先点“重置地图”恢复全图，再查看高程、降水和风，放大海岸/湖泊，比较二维、三维、
   河口与点击读数。
   展开左侧「全球逐月汇流（m³/s）」，切换月份，核对陆地径流、湖面降水、入海和两类滞留。
4. 修改参数并撤销/重做，在生成中取消；确认不会发布旧请求或丢失此前有效地图。
5. 保存配方，打开后等待重新生成。若提示兼容差异，只在确认后升级为新副本。
6. 向下滚动展开“站点气候”，采用推荐锚点或当前选择，查看足迹/月表并导出。
   原生输出在工作目录的 `site-climatology/`；切换世界时旧锚点和足迹不能留在新地图上。

算法最终交付仍以用户本人在 UI 的结果为准，测试通过不替代这一步。

## Web 构建

共享 Rust 代码已通过 WASM 检查并重新生成 Trunk Release 产物。本轮以原生桌面为验收目标，
**未完成浏览器交互、后台生成或文件体验的用户验收**，不把构建通过写成 Web 全功能交付。

```powershell
rustup target add wasm32-unknown-unknown
cargo install --locked trunk
trunk serve --release
```

## 验证与文档

工程门禁是 `cargo fmt --all -- --check`、严格 workspace/all-targets/all-features Clippy、
WASM lib check。测试按影响面选择；共享几何、身份及编排整合使用 Release 回归，GPU 测试
串行。高成本语料与参考探针保持 ignored/offline，不默认扩大调试档全量或模型时域。

本轮全量命令超时、未执行套件的有界续跑、既有审计身份基线恢复、真实配方重开和当前
导出身份的结果均如实记录在[整合验证记录](docs/superpowers/plans/2026-11-01-integration-validation.md)。

- [唯一协作规则](AGENTS.md)
- [项目进度与未完成范围](docs/PROGRESS.md)
- [产品收口与清理计划](docs/superpowers/plans/2026-10-31-product-consolidation.md)
- [程序化海岸规格及支持域](docs/superpowers/specs/2026-10-30-procedural-coast-climate-spike.md)
- [作者配方闭环](docs/superpowers/specs/2026-09-30-phase-a-authoring-loop-design.md)
- [站点气候导出](docs/superpowers/specs/2026-10-26-site-climatology-export-design.md)
- [Civ Atlas 接入规格](docs/superpowers/specs/2026-11-01-civ-atlas-terrain-adoption-design.md)
- [配方版本与来源兼容](docs/atlas-recipe-compatibility.md)

设计事实在 `docs/superpowers/specs/`，冻结内容通过显式修订变更。较早的平面生成与性能
记录保留为历史，不代表当前球面管线的能力、质量或耗时。

# Sekai 人文地理 M1 实施计划（地理承载底座、陆路阻力与地貌关隘 + UI 同步交付）

日期：2026-12-02  
分支：`research/cities-and-roads`  
设计真相：[2026-12-02-cities-and-roads-m1-m2-design.md](../specs/2026-12-02-cities-and-roads-m1-m2-design.md)（已冻结）  
实测基线：[2026-12-02-human-geography-baseline.md](../measurements/2026-12-02-human-geography-baseline.md)  
上位：`AGENTS.md`（极简哲学、SSOT、出处纪律、单层真值 T + 纯呈现 LOD、算法与 UI 同步交付、一任务一提交）。

---

## 任务清单（一任务一提交）

### Task 1：`src/world/human/` 领域契约、SSOT 常量与字段注册
- 新增 `src/world/human/constants.rs`：集中定义全部有出处且经先测后钉标定的 M1 常量，含 `HUMAN_HABITAT_MODEL_VERSION = 1`、`HABITABILITY_THEORETICAL_MAX = 228.0`、`HABITABILITY_DISPLAY_MAX = 150.0`、`RIVER_DISCHARGE_REF_M3_S = 250.0`、`MAJOR_RIVER_DISCHARGE_M3_S = 1500.0`、`LAND_SLOPE_REF_M_PER_KM = 2.5`、`PASS_MIN_ELEVATION_M = 600.0`、`PASS_MIN_RIDGE_PROMINENCE_M = 150.0`、`PASS_MIN_VALLEY_DROP_M = 120.0` 等。
- 新增 `src/world/human/habitat.rs`：
  - `HabitabilityVeto`、`HabitabilityEvaluation`、`MountainPass`、`HabitatSnapshot`、`HabitatValidationError`；
  - 单一生产纯函数 `evaluate_cell_habitability(atlas, cell, &context)`（供生成器、检视器与单元测试共用，SSOT）、`compute_cell_mean_slope`、`compute_land_edge_static_cost`；
  - 二进制 BLAKE3 指纹计算与 `HabitatSnapshot::validate()` 校验（绑定 `AtlasTerrainSnapshot::fingerprint()`）。
- 新增 `src/world/human/fields.rs`：注册 `sekai.core.human.habitability`（格元标量 `0.0..=228.0`）与 `sekai.core.human.land_route_cost`（边标量，无界正标量），暴露 `register_human_habitat_schemas(&mut FieldRegistryBuilder)`。
- 修改 `src/world/natural/fields.rs`：暴露 `pub(crate) fn register_atlas_natural_schemas(&mut FieldRegistryBuilder, plate_count: u16)`（零反向依赖 `world::human`）。
- 单元测试：覆盖 `EF` 冰盖硬否决、干盆地负高程不加分、孤岛 0 陆邻关闭冲积平原、开敞淡水湖(+30) vs 闭湖(+10)、理论极大值 `228.0` 合法不越界、静态边权对称正定及下界性质。

### Task 2：`src/generators/human/` 阶段生成与独立组合图
- 新增 `src/generators/human/habitat.rs`：`HabitatGenerator::generate(&AtlasTerrainSnapshot, &BuildCancellation)` 计算每格 `habitability`、每边 `land_edge_cost` 及 4 强臂严格环序拓扑鞍点 `mountain_passes` + 2-ring 非极大值抑制。
- 新增 `src/generators/human/mod.rs`：
  - `HabitatArtifact`（手写 `Serialize` 仅输出 `(KEY, model_version, fingerprint)`，照搬 `AtlasTerrainArtifact`）；
  - `HabitatStage`（`namespace = "sekai.human"`, `id = "human.habitat-current"`, `version = HUMAN_HABITAT_MODEL_VERSION`），只读依赖 `AtlasTerrainArtifact`；
  - `civ_atlas_world_graph()`（组合 `AtlasTerrainRequestArtifact` + `AtlasTerrainStage` + `HabitatStage`，零侵入 `atlas_terrain_graph()`）。
- 单元测试：覆盖 4 强臂关隘正例与弱脊假阳性反例 `[1300, 990, 1290, 780, 1050, 770]`、中心硬否决与水/冰缺口不合并、2-ring NMS、身份序列化校验，及 `#[ignore]` Release 种子 `42` / `27276201` 实测校验。

### Task 3：`app` / `view` / `gpu` / `ui` 同步接入与验收闭环
- **引擎与配方接线**：
  - `src/app/project_file.rs` 与 `src/app/spherical_presentation.rs` 切换 `CivAtlas` 至 `civ_atlas_world_graph()`（并将 `MemoryStageCache` 容量由 `1` 调至 `3`）；不修改 `PRODUCT_RECIPE_GENERATOR_VERSION`。
  - 配方兼容回归测试：旧 `CivAtlas` 配方判 `UpgradeRequired`（阶段列表变化），旧 `Formation` 配方保持 `Exact`。
- **文档、字段与本地化**：
  - `src/app/atlas_display.rs` 的 `AtlasFieldDocument` 持有 `Arc<HabitatArtifact>`，在应用层组合自然与人文 `FieldRegistry`，绑定 `habitability` 与有限显示载荷 `land_route_cost_display`（`INFINITY -> 0.0`，不绘海/冰边），为 `habitability` 设置 `preferred_range = 0.0..=150.0`。
  - `src/ui/field/localization.rs` 补全字段与检视器中文本地化。
- **双视图关隘渲染与 UI 交互**：
  - `src/view/palette.rs` 定义关隘标记颜色（SSOT，明/暗主题清晰可见）；
  - `src/view/human_overlay.rs` 计算关隘呈现干锚点（批量实查 `cell.site` + 落水格同源 `ATLAS_SUPPORT_DEPTH = 2` 求积叶回退 + `centroid` 兜底）；
  - `src/gpu/spherical/renderer.rs` 与 `assets/shaders/spherical_field.wgsl` 新增独立点符号 billboard SDF 渲染单元（支持 2D 投影与 3D 地球仪地平线剔除，直接为 M2 聚落标铺平基础设施）；
  - `src/ui/spherical.rs` 在「要素」菜单新增 `关隘` 开关（仅 `CivAtlas` 可见），在右侧检视器（经 `SphericalInspectorModel`）新增默认折叠的「人文地理」区块展示格元宜居度算式与 6 项归因、关隘高程/显著度/落差及不可通行边「不可通行」提示；左侧摘要卡新增 `关隘` 计数。

### Task 4：全套门禁与 Release 验证
- `cargo fmt --all -- --check`
- `cargo clippy --workspace --all-targets --all-features -- -D warnings`
- `cargo check --target wasm32-unknown-unknown --all-features --lib`
- 运行新增单元/配方回归测试与种子 `42` / `27276201` Release 验收测试，核对 M1 耗时与关隘/宜居度指标，交付用户 UI 验收步骤。

---

## 每项承重技术的出处

- **Köppen–Geiger `EF` 极地冰盖判据**：Peel, M. C., Finlayson, B. L. & McMahon, T. A. (2007), *HESS* 11, 1633–1644（复用 `src/world/natural/biome.rs` SSOT）。
- **Whittaker 潜在植被分类**：Whittaker, R. H. (1975); Ricklefs, R. E. (2008), Fig. 5.5（复用 `AtlasTerrainSnapshot::potential_biomes()`）。
- **物理宜居度与干旱灌溉替代框架**：Azgaar (`d28e477`, MIT, `population-generator.ts`)；Civ Atlas (`4b66a21`, AGPL-3.0-only, `src/gen/civ/habitat.ts`)。
- **轮式车辆平方坡度陆路阻力**：Herzog, I. (2013), in *Computational Approaches to Archaeological Spaces*, 179–211; Herzog, I. (2014), *Internet Archaeology* 36; Verhagen, P. et al. (2019), Springer；136 km 尺度参数经基线实测标定。
- **地貌拓扑鞍点（关隘）检测**：Maxwell, J. C. (1870), *Phil. Mag.* 40(269), 421–427; Peucker, T. K. & Douglas, D. H. (1975), *CGIP* 4(4), 375–387。

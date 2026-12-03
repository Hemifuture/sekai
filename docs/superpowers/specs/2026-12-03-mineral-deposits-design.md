# Civ Atlas 可配置矿藏系统与「世界数据配置」面板设计规格

日期：2026-12-03
状态：阶段 2（完成 Opus 5.5 架构/工程审查与 GPT-6.2-Astra 算法审查并按共识全部整改，待 Release 实测与用户 UI 验收）
上位：`AGENTS.md`（极简哲学、DRY/SSOT、功能正交、出处纪律、2026-10-30 允许程序化初态修订、2026-11-03 单层真值、验收纪律）。

---

## 1. 目标、产品定位与显式边界

- **定位**：为 Civ Atlas 球面世界提供数据驱动、可实时配置的矿藏分布层，并建立左侧可折叠面板组「世界数据配置」，作为后续城镇、文化、贸易等世界数据配置面板的统一承接区。
- **物理与地质诚实声明**：Civ Atlas 固定基底快照不包含地层年代、沉积厚度、烃源岩热成熟度或圈闭演化历史。因此，矿藏层表达的是**基于现今板块构造、地形、水文与气候的地质许可远景区与作者配置资源点**（USGS permissive-tract 思路），不宣称模拟了完整地质成矿或油气成藏历史。
- **默认预设裁定**：用户于 2026-12-02 明确确认以 `FantasyWorld`（8 种写实矿藏 + 5 种奇幻矿藏，共 13 种）作为产品默认预设，同时提供 `RealisticEarth`（8 种）预设、单矿种属性编辑、增删矿种与 JSON 导入/导出。

---

## 2. 架构、两级配方身份与版本契约

### 2.1 两级配方身份（解除编辑世界数据对地形构建的干扰）
- **工程文件格式升级**：`PROJECT_FORMAT_VERSION` 升至 `3`。
  - V1 读路径继续使用 `legacy_canonical_bytes()`；
  - V2 读路径使用不含矿藏的 `canonical_bytes_v2()`（读取时缺省补齐默认目录）；
  - V3 路径通过手写确定性 `MineralCatalogSpec::encode_canonical_full()` 无条件编码矿藏目录（绝不使用 `!= default()` 条件分支，绝不将算法版本混入配方校验和，绝不用 `serde_json` 输出做哈希）。
  - *开发期说明*：本轮开发期间曾短暂写出过“V2 + 非默认矿藏目录”的未发布测试文件，该类未发布文件在新 V2 校验路径下将按预期报校验和不匹配。
- **地形与世界数据分离**：
  - `AuthorInputs::terrain_recipe_id()` 仅哈希 V2 地形/气候输入；`AuthorInputs::recipe_id()` 哈希完整 V3 输入（用于保存脏标记与撤销去重）。
  - `AuthoringSession` 维护独立的 `terrain_revision` 与 `capture_build_stamp()`（`BuildStamp`）。`BuildToken`、`pending_open_build`、`pending_rebuild` 与 `accepts()` 均绑定地形级身份；编辑矿藏仅推进全量 `revision`，绝不取消在途地形构建或清空待执行重建意图。

### 2.2 引擎阶段与产物身份（遵守「改变产物必须升版本」）
- **上游权威扩展**：
  - `civ-atlas-terrain` 暴露严格来自 `SIDE_ARC` 极性的 `subduction_arc_influence`（洋-洋俯冲亦可区分上盘岩浆弧与下盘海沟），不改动上游地形高程或 RNG，身份域升至 `civ-atlas.author-content.v3`。
  - `AtlasCellFields` 通过既有精细叶积分同步累计 `shelf_ocean_fraction`（`water == Ocean && 0 <= depth <= CONTINENTAL_SHELF_MAX_DEPTH_M`，排除湖泊）。
  - `ATLAS_TERRAIN_MODEL_VERSION` 升至 `11`，`ATLAS_CURRENT_VERSION` 升至 `23`。
- **矿藏双阶段设计**：
  1. `AtlasMetallogenicEnvStage`（`natural.atlas-metallogenic-env`，版本 `METALLOGENIC_ENV_VERSION = 1`）：挂在 `atlas_terrain_graph()` 末尾，依赖 `AtlasTerrainArtifact`，随地形构建一次性产出并随 `AtlasFieldDocument` 以 `PreparedArtifact` 持有。
  2. `AtlasMineralsStage`（`natural.atlas-minerals`，版本 `MINERAL_MODEL_VERSION = 2`）：独立轻量图 `atlas_minerals_graph()`，依赖 `(AtlasTerrainArtifact, AtlasMetallogenicEnvArtifact, MineralCatalogRequestArtifact)`。请求产物仅哈希影响生成的字段（`generation_hash()`，不含 `name`/`color_srgb`/`category`），从而重命名或改色不会令下游产物失效。
  3. **交互预览与发布分离**：滑条拖动/键入复用现有 `input_edit` + `finish_author_input` 暂存机制；拖动期间调用同一纯函数核 `generate_atlas_minerals_preview` 生成显式无指纹（`fingerprint = None`）的 UI 瞬态预览；松手/失焦提交时经 `BuildEngine` 运行 `atlas_minerals_graph()` 发布带引擎指纹的 `AtlasMineralsArtifact`。
  4. `current_generator_identity()` 对 `WorldPipeline::CivAtlas` 同时收录 `atlas_terrain_graph()` 与 `atlas_minerals_graph()` 的阶段版本（因此旧 Atlas 工程将按规则提示 `Compatibility::UpgradeRequired`）。

### 2.3 规格修订：`FieldDocument` 边界说明
- `AGENTS.md` §4 规定静态自然展示字段走不可变 `FieldDocument`。矿藏潜力图属于**可在已发布世界上实时编辑的世界数据层**，而非随地形构建一次冻结的自然场；强行重建整份 `FieldDocument` 会引入不必要的全量呈现重建开销。
- 本规格显式裁定：保持 `FieldDocument` 仅承载已发布自然场；矿藏显示状态独立为 `ui::spherical::MineralViewState`（消除 `ui -> app` 反向依赖），顶部快捷视图收敛为统一 `enum QuickView`，热力图叠加经 `composite_overlay::resolve_mineral_heatmap` 独立函数接入，并与悬浮探针共享 `view::palette::MINERAL_DISPLAY_MIN_SUITABILITY` 唯一可见阈值。

---

## 3. 成矿环境场与生成算法

全部数值常量归口 `src/world/natural/minerals.rs`（以及 `CONTINENTAL_SHELF_MAX_DEPTH_M` 归口 `atlas_terrain.rs`、`unep_aridity_index` 归口 `global_circulation.rs`）。

### 3.1 文献背书的物理/地质判据与算法
| 项目 | 常量 / 实现 | 依据与出处 |
|---|---|---|
| 大陆架水深上限 | `CONTINENTAL_SHELF_MAX_DEPTH_M = 200.0` m（精细积分 `shelf_ocean_fraction`，排除湖泊） | 全球大陆架坡折均深 ~200 m；Harris et al. (2014), *Marine Geology* 352, 4–24；Robb (2020) §7 |
| 俯冲岩浆弧 | 直接读取上游 `SIDE_ARC` 导出的 `subduction_arc_influence` | Sillitoe (2010), *Econ. Geol.* 105, 3–41（斑岩铜金系统严格发育于上盘岩浆弧） |
| 构造边界指数衰减传播 | 精确单标签对数空间 Dijkstra：`D(u) = min_j { -ln(s_j) + d(u,j)/L }`，起始半距取 `edge.center_distances_to_midpoint[side]`，步长取 `edge.center_distance`，按成本 `D <= -ln(0.01)` 截断 | 精确等价 `max_j s_j exp(-d/L)`，消除弱源覆盖强源与硬半径支配反例；复用 `SphericalSurfaceSnapshot::cell_edges` |
| 碰撞造山带宽度 | `MINERAL_COLLISION_OROGEN_DECAY_KM = 320.0` km | 造山型金矿/变质带典型宽度 250–350 km；Goldfarb et al. (2005)；Groves et al. (2018), *Geosci. Front.* 9 |
| 大陆裂谷带宽度 | `MINERAL_CONTINENTAL_RIFT_DECAY_KM = 200.0` km（严格仅取 `ContinentalRift`，不混入 `Transform`） | 裂谷盆地与肩部典型宽度 150–250 km；Robb (2020) §6 |
| 洋中脊热液 VMS 走廊 | `MINERAL_OCEANIC_RIDGE_DECAY_KM = 160.0` km（`OceanicRidge`，需海底环境） | USGS SIR 2010-5070-C（VMS 矿床发生模型），适配 ~122 km 来源格距 |
| 稳定克拉通与前陆盆地 | `MINERAL_ACTIVE_MARGIN_CRATON_DECAY_KM = 450.0` km；`MINERAL_FORELAND_BASIN_DECAY_KM = 380.0` km | Groves et al. (2018)；Robb (2020) §7（前陆挠曲盆地尺度 ~300–450 km） |
| 沉积盆地必要背景 | 陆上要求低坡度 × 低海拔 ×（被动陆缘/陆架邻接 或 前陆盆地 或 裂谷盆地）；浅海陆架单独计分 | 防止普通内陆平地无条件判为油气许可区；USGS Bull. 2007（石油系统）；Robb (2020) §7 |
| 河道冲积砂矿 | 从陆上原生金源（`max(arc, orogen, 0.6*volc)`）沿 `rivers` 拓扑顺序 `from_cell -> to_cell` 下游输运衰减 `MINERAL_PLACER_TRANSPORT_DECAY_KM = 240.0` km，无跨分水岭邻格扩散 | USGS Bull. 1857-G（砂金矿床模型）；零上游及本地供源时严格为零 |
| 年干旱指数（SSOT） | `world::natural::unep_aridity_index(P_yr, PET_yr)` 返回 `Finite(P/PET) | WetLimit | Undefined`，与展示层同源，无人工 120 mm PET 下限 | UNEP (1997)；Zomer et al. (2022), *Scientific Data* 9:409 |
| 通路适宜度合成（方案 B） | 选定 `S = max_k (w_k * E_k_mod)`，避免相关场（弧与综合火山）双重计数；海拔/气温/干湿门槛为严格闭区间硬限制 | 单调、透明、无魔数；整格热力显示 `f_domain * S`，避免与抽样重复计入 `f_domain` |
| 面积加权随机选址 | Efraimidis & Spirakis (2006) 顺序加权抽样 `w_i = A_i * f_domain_i * S_i^gamma`（`gamma = 1.0`），开区间 `U in (0, 1)`，按 `-ln(U)/w_i` 升序 | USGS PP 1640-A（单位许可面积密度）；Efraimidis & Spirakis (2006), *Inf. Process. Lett.* 97, 181–185 |
| 细床水类/水深与大圆排斥 | 候选点（含混合岸格内最多 6 个确定性扇形子点）经 `sample_surface_batch` 核查细床水类与水深后，以实测单位方向施加球面大圆最小间距 | 确保仅陆/陆架/仅海矿点坐标 100% 自洽，且不系统性遗漏小岛与岸带 |

### 3.2 明确声明的作者 / 玩法先验（AGENTS.md 2026-10-30 修订）
- 5 种奇幻矿藏（`mithril`、`aether_crystal`、`dragonbone_amber`、`frost_marrow`、`star_iron`）的地质锚定规则与数值权重；
- 省域空间非均质性调制（`MINERAL_PROVINCE_MODULATION_FLOOR = 0.62`、`SPAN = 0.38`，三档谐波频率 `4.5 / 7.0 / 11.5`）；
- 世界级陨击异常场（固定派生自 `terrain_fingerprint`，编辑目录不重掷，阈值 `MINERAL_METEORITIC_IMPACT_THRESHOLD = 0.90`）；
- 各矿种默认 `target_count` 作者配额上限、`min_spacing_km`、玩法品位分级（`Poor/Moderate/Rich/Bonanza`）及与之解耦的对数正态规模指数 `size_index`（`median = 18.0, sigma = 0.72`，范围 `[1.0, 100.0]`，允许低品位大型矿床存在）。

---

## 4. Release 实测记录（先测后钉）

通过离线探针 `cargo test --release --lib atlas_minerals_release_census_probe -- --ignored --nocapture --test-threads=1` 在两颗标准 34k 格 Atlas 世界（`FantasyWorld` 13 矿种）上实测：

| 指标 | Seed 42（34,031 格） | Seed 27276201（34,029 格） |
|---|---|---|
| 成矿环境构场耗时（`AtlasMetallogenicEnvStage`） | **45.92 ms** | **44.79 ms** |
| 全 13 矿种生成耗时（含细床批量校验）p50 / p95 | **45.29 ms / 47.32 ms** | **40.91 ms / 42.17 ms** |
| 总矿点数 / 细床水类与水深校验通过率 | **254 / 100%** | **254 / 100%** |
| 品位分布（贫 / 中 / 富 / 特富） | **49 / 136 / 65 / 4** | **63 / 128 / 54 / 9** |
| 各矿种产出（写实 8 种 + 奇幻 5 种） | 铁 42、铜 34、金 24、煤 32、油 26、盐 22、宝石 16、硫 16；秘银 10、以太 10、龙骨 8、寒霜 8、星铁 6 | 铁 42、铜 34、金 24、煤 32、油 26、盐 22、宝石 16、硫 16；秘银 10、以太 10、龙骨 8、寒霜 8、星铁 6 |

所有 508 处已放置矿点均通过 `AtlasTerrainSnapshot::sample_surface_batch` 权威细床复验，无一处水陆/陆架/湖泊错位；品位分布呈自然的金字塔形（特富矿仅占 1.6%–3.5%）。

---

## 5. UI 接入与用户验收步骤

1. 启动 `cargo run --release --bin sekai`，等待默认 Civ Atlas 世界发布；
2. 点击顶部工具栏 **「矿藏」** 按钮：确认进入矿藏子栏、显示矿点与右下角图例（含预设名/自定义标记与形状图例），再次点击 **「矿藏」** 可退出；
3. 在子栏切换分类（金属 / 贵金属与宝石 / 能源 / 化工与盐类 / 奇幻矿藏）并开启 **「成矿潜力图」**：核对矿点与热力图同步按分类过滤，且悬浮探针潜力列表与热力图可见阈值一致；
4. 展开左侧 **「世界数据配置 → 矿藏配置」**：
   - 拖动任一矿种滑条期间地图实时预览，松手后仅产生一次撤销记录，且不会中断正在进行的地形构建；
   - 尝试清空矿种名称或把全部亲和度拖到 0：确认输入框保留非法态并在对应字段下持续内联报错，不回弹；
   - 切换预设（已自定义时应弹出覆盖确认）、新增/删除矿种、打开 JSON 抽屉导出并重新导入；
5. 放大至海岸线与岛屿区域，核对仅陆矿点落在干陆地、浅海油气/岩盐落在干地或浅海陆架、海底铜矿 VMS 落在海洋洋中脊，无水陆错位。

---

## 6. 每项承重技术的出处

- **矿床类型与地质许可远景区（Permissive Tracts）**：Cox, D. P. & Singer, D. A. (1986), *Mineral Deposit Models*, USGS Bulletin 1693；Singer, D. A. & Menzie, W. D. (2010), *Quantitative Mineral Resource Assessments*；USGS PP 1640-A（单位许可面积密度）。
- **斑岩铜金与火山弧成矿**：Sillitoe, R. H. (2010), *Porphyry Copper Systems*, *Economic Geology* 105, 3–41；USGS SIR 2010-5070-B。
- **海底热液硫化物（VMS）**：Shanks, W. C. P. & Thurston, R. (2012), *Volcanogenic Massive Sulfide Occurrence Model*, USGS SIR 2010-5070-C。
- **造山型金矿与稳定克拉通**：Goldfarb, R. J. et al. (2005), *Economic Geology 100th Anniversary Volume*；Groves, D. I. et al. (2018), *Geoscience Frontiers* 9, 1163–1177。
- **沉积盆地、油气、煤、蒸发岩与砂矿**：Robb, L. (2020), *Introduction to Ore-Forming Processes* (2nd ed.), Wiley-Blackwell, §§6–7；Magoon, L. B. & Dow, W. G. (1994), USGS Bulletin 2007；USGS Circular 1143（煤）；USGS Bulletin 1857-G（砂金）。
- **大陆架水深界线**：Harris, P. T. et al. (2014), *Geomorphology of the oceans*, *Marine Geology* 352, 4–24。
- **年干旱指数（UNEP AI）**：UNEP (1997), *World Atlas of Desertification* (2nd ed.)；Zomer, R. J. et al. (2022), *Scientific Data* 9:409。
- **面积加权随机顺序抽样**：Efraimidis, P. S. & Spirakis, P. G. (2006), *Weighted random sampling with a reservoir*, *Information Processing Letters* 97(5), 181–185。

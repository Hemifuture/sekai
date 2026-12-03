# Sekai 人文地理层设计规格：M1 地理承载底座 + M2 聚落与球面主干路网（Rev 3）

日期：2026-12-02（Rev 3：完成 Opus 5.5 与 6.2 Astra 两轮审阅全部 P0/P1/P2 闭环）
状态：已冻结（2026-12-02 用户确认开始实施；实现期偏离须以显式修订条目记录）  
分支：`research/cities-and-roads`  
前置文档：
- [AGENTS.md](../../../AGENTS.md)
- [2026-11-03-world-truth-scope-design.md](./2026-11-03-world-truth-scope-design.md)（单层真值 T + 纯呈现 LOD）
- [2026-12-02-cities-and-roads-research.md](./2026-12-02-cities-and-roads-research.md)（Azgaar & Civ Atlas 源码剖析）
- [2026-12-02-human-geography-baseline.md](../measurements/2026-12-02-human-geography-baseline.md)（种子 `42`、`27276201` M1+M2 实测数据）

---

## 1. 目标、范围与边界声明

本规格定义 Sekai 人文地理层首期（**M1 + M2**）的权威数据契约、物理-空间算法、阶段拆分与版本策略、独立呈现层管线与 UI 验收标准。

### 1.1 已裁定架构方向
1. **路网分级策略**：采用 **「多源地形代价邻城图 + 规范 Urquhart + Althöfer (1993) 贪心 Spanner + 对称可采纳球面 A\* + Brandes (2001) 引力客流分配 + 固定枢纽连通骨架」**，输出三档陆路（`Trunk` 主干大道 / `Regional` 区域干道 / `Local` 地方支路），并单向反哺城市相对规模指数与三档层级（**严格无环单遍执行，不迭代**）。
2. **首期交付范围**：首期聚焦 **M1（地理宜居度、静态陆路边权、4 强臂地貌关隘）+ M2（聚落网络、球面陆路三档骨架与双视图 UI 同步交付）**，并拆分为两个独立引擎阶段以便 M1 单独验收；M3 水运（海运 + 通航内河 + 矿产联动）在首期 UI 验收后再正交追加。
3. **M4 文明层粒度导向**：M4 将聚合约 900 个自然地理州驱动文化与国家扩张。本规格通过 **两阶段拆分（`HabitatStage` → `SettlementRouteStage`）** 及 **构网引擎与分级器解耦**，使未来 M4 可直接插在两者之间复用同一构网求解器，同时 M1/M2 严守 YAGNI，不引入任何无人消费的死字段。

### 1.2 产品边界、时延口径与版本纪律
- **零侵入自然管线**：新增平行领域模块 `src/world/human/` 与 `src/generators/human/`；**不修改 `src/generators/natural/formation/atlas_terrain.rs` 中的 `atlas_terrain_graph()`**，也不引入 `natural -> human` 的反向依赖。在 `src/generators/human/mod.rs` 新增组合图 `civ_atlas_world_graph()`，由应用装配层 `src/app/project_file.rs:196` 与 `src/app/spherical_presentation.rs:1890` 调用（并将 `MemoryStageCache` 容量按 3 阶段图设为至少 `3`，防止同一次构建中途淘汰上游 `AtlasTerrainArtifact` 或 `HabitatArtifact`）。
- **单层真值 T 承诺**：所有宜居度、关隘、聚落与道路拓扑**仅定义在真值层 T**（约 34,031 格球面 Voronoi 网格，边中心距均值 `136.1 km`）。道路代表真值层 T 上的**宏观陆路走廊**，不宣称在任意更细亚格尺度上都存在连续干地通道；混合海岸/湖岸格内的曲折峡湾、桥梁与街巷属于未解析细节（遵循 `2026-11-03-world-truth-scope-design.md`）。若某混合格在 `LandOceanKind` 上判为 `Ocean`（即便 `dry_fraction > 0`），按 T 层归属不可定居且不可陆行，狭长地峡在当前真值分辨率下属未解析细节。
- **三口径实测时延预算**（基线实测自然阶段 Draft 为 `2,351 ms`、Standard 为 `2,536–2,820 ms`，本规格不虚报全链 Draft `<= 1 s`，只对人文层增量作承诺）：
  1. **M1+M2 阶段纯生成耗时**（单线程 Release）：无岸侧探针基线实测 `42.0–45.3 ms`，**增量目标 `<= 60 ms`**，**回归硬上限 `<= 100 ms`**（实现期补测含岸侧渡河状态后的实际耗时）；
  2. **呈现层准备耗时**（全量唯一路网/城/关隘格批查 `cell.site` + 落水格求积叶回退 + 3 轮球面 Chaikin + 跨缝切分 + GPU 实例构建）：全量 `site` 批查实测 `~19.4–20.5 ms`，落水格（`~54` 格）回查预估 `~2–4 ms`，**增量目标 `<= 30 ms`**；
  3. **端到端首帧可交互时延**：在 M1/M2 实现后同机 Release 实测记录（对齐预热、缓存与首帧口径）。
- **配方与版本身份（不误伤非 CivAtlas 管线）**：
  - `HabitatStage`：`namespace = "sekai.human"`, `id = "human.habitat-current"`, `version = HUMAN_HABITAT_MODEL_VERSION (1)`；
  - `SettlementRouteStage`：`namespace = "sekai.human"`, `id = "human.settlement-routes-current"`, `version = HUMAN_SETTLEMENT_ROUTES_MODEL_VERSION (1)`；
  - **不提升 `PRODUCT_RECIPE_GENERATOR_VERSION`**：`project_file.rs:201-209` 与 `compare_generator`（第 335 行）会比对 `GeneratorIdentity.stages` 列表，接入两个新阶段本身就会令旧 `CivAtlas` 配方精确报告 `UpgradeRequired`（阶段列表变化），同时保持 `Formation` 与 `LegacyFoundation` 旧配方维持 `Exact` 而不被误伤。

---

## 2. 模块布局与跨层数据契约

```text
src/world/human/
  ├── mod.rs                // 公开导出与模型版本常量
  ├── constants.rs          // 全部物理/算法/作者先验常量（SSOT），含 HABITABILITY_THEORETICAL_MAX
  ├── habitat.rs            // M1: HabitabilityEvaluation, HabitabilityVeto, MountainPass, HabitatSnapshot
  ├── routes.rs             // M2: Settlement, SettlementTier, RouteTier, RouteSegment,
  │                         //     RouteCitySeed, RouteNetworkInput, RouteNetwork, SettlementRouteSnapshot
  └── fields.rs             // 注册 sekai.core.human.habitability 与 sekai.core.human.land_route_cost

src/generators/human/
  ├── mod.rs                // HabitatArtifact, HabitatStage, SettlementRouteArtifact,
  │                         // SettlementRouteStage, civ_atlas_world_graph()
  ├── habitat.rs            // M1: 物理宜居度（调用 world 侧单一纯函数）、陆路静态边权、4 强臂地貌关隘
  ├── settlements.rs        // M2-A: 地理驱动对称可变半径测地泊松撒点 + 流域载荷 W_i + 初始枢纽选取
  ├── routing.rs            // M2-B: 纯构网引擎 build_route_network（邻城图 + 规范 Urquhart +
  │                         //       Althöfer 1993 贪心 Spanner + 对称岸侧 A* + 见证路径平行抑制 + 切段）
  └── gravity.rs            // M2-C: M2 地理驱动分级器（Brandes 2001 引力流 + 固定枢纽骨架闭合 + 城市反哺）
```

### 2.1 身份序列化与零冗余真值原则（SSOT / YAGNI）
- **身份序列化（照搬 `AtlasTerrainArtifact`）**：`HabitatArtifact` 与 `SettlementRouteArtifact` 均手写 `Serialize`，只输出 `(KEY, model_version, fingerprint)`，杜绝引擎 `serde_json` 对数万格元/十万边做冗余全量序列化哈希。指纹采用定长二进制字段顺序输入 `blake3::Hasher` 计算。
- **M1 权威产物 `HabitatSnapshot`**：
  - `model_version: u32`、`atlas_fingerprint: [u8; 32]`（绑定 `AtlasTerrainSnapshot::fingerprint()`）、`fingerprint: [u8; 32]`；
  - `habitability: Vec<f32>`：每格最终宜居度（不重复存储 34k×6 归因数组；单格归因明细由生产侧同一纯函数 `evaluate_cell_habitability(atlas, cell) -> HabitabilityEvaluation` 在生成、检视器与测试中共同调用）；
  - `land_edge_cost: Vec<f32>`：每条 `SphericalSurfaceEdge` 的静态陆路地形代价（公里等效距离，`f32::INFINITY` 唯一表示不可通行；在 `AtlasFieldDocument` 构建边标量显示字段 `sekai.core.human.land_route_cost` 时派生一份有限载荷，将 `f32::INFINITY` 映射为 `0.0` 以匹配 `MissingValuePolicy::Forbidden` 与 `overlay.rs`「`0.0` 不绘制」约定，点击检视器读真值若为 `INFINITY` 则显式展示「不可通行」，无死字段）；
  - `mountain_passes: Vec<MountainPass>`：`{ cell: CellId, elevation_m: f32, ridge_prominence_m: f32, valley_drop_m: f32 }`。
- **M2/M4 正交分界契约 `RouteNetworkInput` 与构网输出 `RouteNetwork`**：
  ```rust
  pub struct RouteCitySeed {
      pub cell: CellId,
      /// 覆盖区总宜居面积载荷 W_i（km²·分）
      pub catchment_weight: f64,
      /// 是否作为第一轮骨架枢纽（M2 为陆块分散头部枢纽；M4 为国家首都）
      pub is_major: bool,
  }

  pub struct RouteNetworkInput<'a> {
      pub cities: &'a [RouteCitySeed],
      /// 每条规范无向边的静态通行代价（有限值即可通行，无重复 traversable 掩码）
      pub edge_cost: &'a [f32],
      /// 每条规范无向边上的大河流量（0.0 表示非大河边，用于建设期岸侧扇区渡河一次计费）
      pub major_river_edge_q: &'a [f64],
  }
  ```
  （严守 YAGNI：首期 `RouteNetworkInput` 不含永远为 `true` 的 `reuse_discount` 旋钮，M3 引入海陆纯地形对照时再按需加参。）
  - 纯构网引擎 `build_route_network(surface, input) -> RouteNetwork` 只负责产出无向拓扑骨架（锚点、`built_edges`、压缩拓扑路段与每段静态里程/旅行代价）；
  - 引力流分级 `classify_by_gravity(surface, &network, &input.cities)` 作为 M2 地理驱动侧的独立分级器；未来 M4 接入时可直接在 `HabitatStage` 与 `SettlementRouteStage` 之间插入自然州/文化/政权阶段，传入国都 `is_major`、自定义 `edge_cost`（叠加国界阻力）与政权分级器，**零重构构网引擎**。
- **M2 权威产物 `SettlementRouteSnapshot`**：
  - `model_version: u32`、`atlas_fingerprint: [u8; 32]`、`habitat_fingerprint: [u8; 32]`、`fingerprint: [u8; 32]`；
  - `settlements: Vec<Settlement>`：
    `{ id: SettlementId, cell: CellId, tier: SettlementTier, size_index: f32, catchment_weight: f32, connectivity: u16, traffic_centrality: f32, is_major_hub: bool, is_natural_harbor: bool, is_pass_town: bool }`
    （`SettlementTier`：`Metropolis` / `RegionalCenter` / `Town`；**使用无量纲 `size_index`，不伪造无出处的绝对“千人”人口**）；
  - `routes: Vec<RouteSegment>`：
    `{ id: RouteSegmentId, tier: RouteTier, cells: Vec<CellId>, edges: Vec<EdgeId>, start_settlement: Option<SettlementId>, end_settlement: Option<SettlementId>, length_km: f32, travel_cost_km: f32, gravity_flow: f32 }`
    （`RouteTier`：`Trunk` / `Regional` / `Local`）；
  - `cell_settlement: Vec<Option<SettlementId>>`；
  - `cell_routes_offsets: Vec<u32>` + `cell_routes_ids: Vec<RouteSegmentId>`（紧凑 CSR 索引，去重首尾格，供检视器 `O(1)` 查询）。

---

## 3. M1 算法与实测钉值常量（地理承载与通行底座）

所有常量集中定义于 `src/world/human/constants.rs`，严禁在算法、测试或 UI 中重复硬编码。

### 3.1 物理宜居度单一生产函数 `evaluate_cell_habitability`

严格遵守恒等式：
$$H(c) = \begin{cases} 0, & \text{触发硬否决} \\ \max\!\big(0,\; (B + I + A + W - P) \cdot d_c\big), & \text{否则} \end{cases}$$
其中 $d_c = \text{dry\_fraction}[c]$ 直接引用上游 `AtlasCellFields::dry_fraction()`。

1. **硬否决条件（记录 `HabitabilityVeto` 供检视器展示）**：
   - `OceanCell`：`land_ocean[c] != LandOceanKind::Land`；
   - `PolarIceCap`：调用生产 SSOT `biome::classify_koppen_peel_2007(...) == 14`（Peel et al. 2007 Köppen `EF`，实测占陆地 `8.4%–10.4%`）；
   - `InsufficientDryLand`：`dry_fraction[c] <= 0.05`。
2. **农垦生物群落底分 $B$**（映射自 `AtlasTerrainSnapshot::potential_biomes()`，年降水 `MAP` 复用 `climatological_annual_total_mm`）：
   - `0: tundra -> 4.0`；`1: boreal_forest -> 12.0`；`2: temperate_grassland_desert -> 10.0`（`MAP < 250 mm/yr` 寒漠先验）否则 `35.0`；`3: woodland_shrubland -> 65.0`；`4: temperate_seasonal_forest -> 100.0`；`5: temperate_rain_forest -> 60.0`；`6: tropical_rain_forest -> 35.0`（Civ Atlas 下调）；`7: tropical_seasonal_forest_savanna -> 75.0`（`MAP >= 1000 mm/yr`）否则 `30.0`（Civ Atlas 稀树草原原值）；`8: subtropical_desert -> 4.0`。上限 $B_{\max} = 100.0$。
3. **干旱加权河流灌溉 $I$**：
   - 格元河道流量 $Q_c$ 仅统计 `r.from_cell == c` 的已发布 `AtlasRiverSegment::mean_discharge_m3_s` 最大值（规避入海 `to_cell` 与湖泊歧义）；
   - 锚定 Sekai 默认河网发布下界 `RIVER_DISCHARGE_REF_M3_S = 250.0 m³/s`（固定物理灌溉参照，独立于用户可选河道发布门槛）：
     $$f(Q) = \begin{cases} 0, & Q < Q_{\text{ref}} \\ \min\!\left(40.0,\; 12.0 \log_2\!\left(1 + \frac{Q}{Q_{\text{ref}}}\right)\right), & Q \ge Q_{\text{ref}} \end{cases}$$
   - 若本格无河但 1-ring 陆地邻格有 $Q_{\text{nb}} \ge Q_{\text{ref}}$，取百公里尺度河谷辐射代理 `0.75 * f(Q_nb)`；
   - 干旱权重 $w_{\text{irr}} = \operatorname{lerp}(1.0 \to 0.35, \operatorname{clamp}((\text{MAP} - 600)/1400, 0, 1))$；$I = \text{river\_fresh} \cdot w_{\text{irr}}$，上限 $I_{\max} = 40.0$。
4. **冲积平原加分 $A$**：
   - `mean_slope(c)` 明确定义为：仅对陆地 1-ring 邻格的规范边求 $|z_c - z_{\text{nb}}| / L_{\text{km}}$ 的算术均值（高程取 `exposed_elevation_m`）；若某孤岛无任何陆地邻格，标记 `has_land_slope_sample = false`，关闭冲积平原判定且坡度扣分为 `0`；
   - 当 `has_land_slope_sample == true`、本格或 1-ring 陆邻有大河（$Q \ge Q_{\text{major}} = 1{,}500.0\text{ m}^3/\text{s} = 6 Q_{\text{ref}}$，实测 Strahler 1/2 交界）、`exposed_elevation_m < 250.0` 且 `mean_slope < 3.0 m/km` 时，$A = 18.0$（上限 $A_{\max} = 18.0$）。
5. **滨水与良港加分 $W$**：
   - **湖岸**：区分开敞淡水湖（`monthly_outflow_m3_s` 任一月 `> 0`，且本格年均温 `MAT > -2.0 °C`）`+30.0` 与内流闭湖（`outflow == 0`，参照 Azgaar 咸湖口径）`+10.0`（通过 `AtlasSiteWater` 湖 ID 精确关联 `AtlasLake`，避免多湖重复累加只取最大项）；
   - **不冻海岸**：判定邻接海洋格中是否存在至少一格的逐月表温 `monthly_surface_temperature_c >= SEA_ICE_FREEZING_C (-1.8 °C)` 达到至少 `6` 个月（复用 `SEA_ICE_FREEZING_C` SSOT，与未来 M3 海冰禁航同源；`6` 个月阈值列于 §8 开放问题）。若不冻：基础海岸 `+5.0`；天然良港代理（恰好相邻 1 个海洋格，`sea_n == 1`，注：136 km 尺度下约占海岸格 `30%–33%`，见 §8 开放问题）`+20.0`；入海河口（存在 `from_cell == c` 且 `to_cell` 为海洋格的河段）`+15.0`。
   - 上限 $W_{\max} = 30 + 5 + 20 + 15 = 70.0$。
6. **高程与坡度扣分 $P$**：
   - $P = \max(0.0, \text{exposed\_elevation\_m}) / 150.0 + \mathbb{I}[\text{has\_land\_slope\_sample}] \cdot \min(30.0, 1.6 \cdot \text{mean\_slope})$。
7. **字段值域 SSOT（消除越界崩图）**：
   - 理论严格上界由常量相加生成：`HABITABILITY_THEORETICAL_MAX = B_max + I_max + A_max + W_max = 228.0`；`FieldSchema.valid_range` 设为 `0.0..=HABITABILITY_THEORETICAL_MAX`（任何合法组合永不触发 `ScalarOutOfRange`）；色板显示范围通过 `preferred_range` 独立设为 `0.0..=150.0`。

### 3.2 规范边静态陆路代价 `land_edge_cost` 与河谷/渡河分工

1. **规范无向边静态地形代价（严格对称、正定且 $C_{\text{static}}(e) \ge L_e > 0$）**：
   - 两端均未被硬否决（即非海、非 `EF` 冰盖、`dry_fraction > 0.05`）时有限，否则 `f32::INFINITY`；
   - **去掉真值层沿河 `×1.45` 惩罚**（136 km 格元即整个河谷，道路顺河谷而行才符合地理逻辑；“画面上路不压河蓝线”归入 §5.1 呈现层法向微移）：
     $$C_{\text{static}}(e) = L_e \cdot \min\!\left(40.0,\; 1.0 + \left(\frac{s_e}{s_c}\right)^2\right) \cdot \left(1.0 + \frac{\max(0, \bar{z}_e)}{3000.0}\right) \cdot \frac{B_u + B_v}{2}$$
     其中 $L_e = \text{edge.center\_distance.get()} / 1000.0$（km），$s_e = |z_u - z_v| / L_e$（m/km），$s_c = 2.5\text{ m/km}$（宏观线路阻抗参数，实测对应本网格 `p82` 坡度分位），群落通行阻抗 $B \in [1.0, 1.5]$（草原/疏林/温带林 `1.0`、季雨林/稀树草原 `1.1`、温带雨林/针叶林 `1.2`、荒漠/苔原 `1.35`、热带雨林 `1.5`）。
   - 数值契约：存储为 `f32` 时使用 `f32::from_bits` / `next_up` 或在 A\* 中以 `(1.0 - 1e-6)` 余量校验下界，保证任何有限边均严格满足 `C_static(e) >= (1.0 - 1e-6) * L_e`。
2. **大河渡口一次计费（仅用于建设期选线，消除同岸双收费、沿河偷渡与压缩图语义失配）**：
   - **明确分工**：大河渡河代价是**建设期 A\* 选线阻抗**（刻画修桥/摆渡的建造成本，引导道路尽量沿单岸推进并在较少桥位或上游窄口跨河）；道路建成通桥后，终态路网的平行见证检验、Brandes 引力客流分配与能量守恒均严格采用边可加静态旅行代价 `travel_cost_km = Σ C_static(e)`，确保压缩节点图无转向状态失配；
   - 将每条大河河段（$Q_r \ge Q_{\text{major}} = 1{,}500\text{ m}^3/\text{s}$）精确绑定至其唯一无向 `EdgeId`，记录 `major_river_edge_q[edge_id]`；
   - 在 M2-B 建设期 A\* 的私有搜索状态中使用 **岸侧扇区状态 `(cell, bank_sector)`**：
     - 非大河格或仅含 `<= 1` 条入射大河边的格元只有 `1` 个扇区，退化为普通 `cell`；
     - 含 `>= 2` 条入射大河边的河谷格，按 `boundary_edges` 逆时针环序把相邻大河射线之间的普通陆地边划入独立岸侧扇区：
       - 从同一岸侧扇区进入并从同扇区离开（同岸拐弯 `W1-R-W2`）渡河附加费为 **`0.0`**；
       - 在同一格内跨过一条大河射线 $e_r$ 切换岸侧扇区，按 Civ Atlas 原比例加收**一次**渡河代价：$C_{\text{ford}}(e_r) = 0.25 \cdot L_{e_r} \cdot \sqrt{Q_{e_r} / Q_{\text{ref}}}$（跨越多个扇区取顺/逆时针所越河段渡费之和较小者）；
       - **沿大河边顺行（`R1 → R2`）保持岸侧不变**：大河规范边 `e_r = (R1, R2)` 拥有两个 Voronoi 端点顶点 `(v_a, v_b)`；处于 `R1` 上紧邻顶点 `v_a`（或 `v_b`）那一侧岸扇区的状态沿 `e_r` 移动到 `R2` 后，**必须严格落入 `R2` 上紧邻同一 Voronoi 顶点 `v_a`（或 `v_b`）的对应同侧岸扇区**（若从 `R1` 不紧邻 `e_r` 的扇区出发，须先在 `R1` 内支付跨扇区渡费切换至紧邻 `e_r` 的某一岸侧再沿河行进）。在两端均恰有 2 条入射大河射线的普通河段上，由此必有 `W1-R1-R2-W2` 严格 `0` 次渡费、`W1-R1-R2-E` 严格恰好 `1` 次渡费，彻底杜绝沿河免费偷渡；在 3 条及以上大河射线交汇的汇流口，统一按上述跨扇区规则取顺/逆时针实际所越各河段渡费之和的较小者；
       - **河道格城市起终点限定**：若城市位于大河格上，**仅当该城市是本次 A\* 查询的起点 `start` 或终点 `goal` 时**才允许零费绑定其任意岸侧扇区（起终点本身都在该城内）；当该河城作为路径的**中间途经格**时，严格遵守普通岸侧扇区转移与渡费规则，彻底杜绝经中间河城免费换岸。

### 3.3 有序 4 强臂地貌关隘检测（M1 独立实现）

在**自身未触发硬否决（即非海、非 `EF` 冰盖、`dry_fraction > 0.05`）**、`exposed_elevation_m >= PASS_MIN_ELEVATION_M (600.0 m)` 且全部 1-ring 邻格均为可通行干地（剔除海岸格、临冰盖格与含水缺口，防止把缺口两侧合并为连续扇区）的格元上，沿 `boundary_edges` 逆时针环序检测二阶拓扑鞍点（Maxwell 1870；Peucker & Douglas 1975）：
1. 将每个环邻格按高差分类：强高臂 `e >= z + 150.0 m`（`+1`）、强低臂 `e <= z - 120.0 m`（`-1`）、弱臂或等高 `dz == 0` 记为中性（跳过不贡献振幅）；
2. 过滤出非中性强臂序列，合并环状连续同号段（含首尾回绕合并），记各段最大振幅；
3. 仅当合并后存在 **至少 2 个强高段与 2 个强低段交替出现**（确保真实几何上两脊夹两谷，彻底杜绝 `[1300, 990, 1290, 780, 1050, 770]` 类弱脊假阳性）时判为关隘候选，`ridge_prominence_m` 取次高强脊振幅、`valley_drop_m` 取次深强谷振幅；
4. 按 `(ridge_prominence_m 降序, cell_id 升序)` 做 **2-ring 非极大值抑制**；实测 Seed `42` 产出 `14` 座（7 座承接道路）、Seed `27276201` 产出 `8` 座（3 座承接道路）。（宽 2-ring 山口与平顶鞍在首期声明为真值层 T 未解析特征。）

---

## 4. M2 算法设计（聚落网络、纯球面构网引擎与引力分级）

### 4.1 阶段 2A：地理驱动对称可变半径测地泊松撒点（`settlements.rs`）

1. **可通行连通陆块划分**：仅在有限 `land_edge_cost` 边上做 BFS 划分连通陆块 `component_id`（冰盖与纯水格自动剥离）。
2. **对称排斥测地泊松盘采样**（遵循 Civ Atlas `regions.ts` 比例 `2.3 → 0.7`，距离 $d_T$ 严格采用可通行陆边大圆中心距 `edge.center_distance` 之和，严禁跨海直线距离）：
   - 排斥半径：$R(c) = R_{\text{base}} \cdot \operatorname{lerp}(2.3 \to 0.7, \operatorname{clamp}(H_c / 120.0, 0, 1))$，基准半径 $R_{\text{base}} = 460.0\text{ km}$（实测沃土密至 `322 km`、荒原疏至 `1,058 km`，产出 `462–464` 城）；
   - 候选格：`H_c >= SETTLEMENT_MIN_HABITABILITY (10.0)`，排序键为 `(H_c * jitter(seed, cell_id) 降序, cell_id 升序)`，其中 `jitter` 为 SplitMix64 确定性 `[0.92, 1.08]` 扰动；
   - **成对对称约束 $d_T(i, j) \ge \max(R_i, R_j)$**：每接受城市 $i$ 时，在陆路距离图上跑截断上限为 $R_{\max} = 2.3 R_{\text{base}}$ 的局部 Dijkstra，对距离 `< R_i` 的格标 `blocked[u] = true`，并对所有访问格更新 `nearest_city_dist[u] = min(nearest_city_dist[u], dist)`；后续候选 $j$ 必须**同时满足 `!blocked[j]` 且 `nearest_city_dist[j] >= R_j`**；
   - **孤岛与空分量契约**：每个至少存在 1 个 `H >= 10` 格元的连通陆块保底选入 1 座最高宜居度聚落；无任何 `H >= 10` 格元的纯冰盖/荒礁小岛合法产出 `0` 座聚落；
   - **关隘镇特许**：对每座 `MountainPass`（按显著度降序），若该格已建城则直接标记 `is_pass_town = true`；否则若该格 `H >= 5.0` 且 `nearest_city_dist[pass] >= 220.0 km`（显式批准的关隘间距特许），增补为关隘镇并同步执行局部距离更新，防止相邻关隘冲突。
3. **流域宜居载荷 $W_i$ 与初始骨架枢纽选取（`is_major`）**：
   - 以全部已建城为源在陆路距离图上跑单次多源 Voronoi，每格归属最近城 `owner[c]`（同距按城 ID 破平），精确计算每城覆盖区总宜居面积载荷：
     $$W_i = \sum_{c:\,\text{owner}[c] = i} H_c \cdot A_c\text{ (km}^2\text{)}$$
     （因 $H_c$ 已乘过 `dry_fraction`，此处不重复乘；单城面积差异达 5 倍，使用面积积分彻底消除单格分数偏差）。
   - **主要大陆（Major Landmass）唯一事实源定义**：`is_major_landmass(city_count) = city_count >= MAJOR_LANDMASS_MIN_CITIES (8)`（全规格统一引用此单一定义，实测 Seed `42` 为 9 个、Seed `27276201` 为 5 个）；
   - 在每个主要大陆上，目标枢纽数 $k_b = \min(n_b, \max(2, \operatorname{round}(n_b / 12)))$，采用 Civ Atlas 间距系数 `0.6 * sqrt(comp_area_km2 / k_b)`（仅在 `k_b > 0` 时求根号）按 `W_i` 降序筛选，若间距过严导致不足 2 座则按 `W_i` 降序补足至 2 座（因此每个主要大陆按构造必恰有 `>= 2` 座枢纽）；非主要大陆（`< 8` 城）不设 `is_major` 枢纽。

### 4.2 阶段 2B：纯球面构网引擎 `build_route_network`（`routing.rs`）

严格分两轮（第一轮枢纽集 `is_major`、第二轮全体城镇），均在无向边表 `built_edges` 上累积：

1. **多源地形代价邻城图（Mehlhorn 1988 引理 2.2）**：
   - 仅对包含 `>= 2` 个当前轮目标城市的连通分量，在对称非负静态边权 $C_{\text{static}}$ 上跑多源 Dijkstra，堆键 `(cost, owner, cell)`，记录每对相邻领区 `(a, b)` 的最小边界交会代价 $w(a,b) = \min(d[u] + C_{\text{static}}(u,v) + d[v])$。由 Mehlhorn (1988) 引理 2.2，该邻城图的一棵最小生成树与终端真实最短路完备图的一棵 MST 同权且保连通。
2. **规范加权 Urquhart 剪枝（Urquhart 1980）**：
   - 全图统一无向边键 `(w.to_bits(), min_id, max_id)`，枚举邻城图所有三角形 `(a, b, c)`（采用低退化度定向，线性量级），标记删除每三角中键最大的边。由环性质，所删边必不属于该全序对应的 Kruskal MST，故保留子图 `U` 严格保持每有城连通分量的 MST 与连通性。
3. **Althöfer et al. (1993) 贪心 1.6-Spanner 剪枝（杜绝断桥）**：
   - 从仅含城节点的**空边集 `H`** 起步，将 `U` 按 `(w, min_id, max_id)` 升序逐条检验：在当前生长图 `H` 上跑截断上限为 `1.6 * w` 的最短路（不可达为 `+∞`）；仅当 `dist_H(a, b) > 1.6 * w` 时将边加入 `H`。每条跳过边均有永久保留在 `H` 中的替代路径，故绝不断桥、严格保留 MST；`1.6` 伸长比明确覆盖对象为 `U`。
4. **方向无关的对称球面可采纳 A\*（含岸侧渡河状态）**：
   - 每对待铺城市统一按 `(min_cell_id, max_cell_id)` 单向规范寻路（彻底消除反向寻路不对称）；
   - 单步基础转移代价采用**对称端点均值**：
     $$C_{\text{build}}(u, v) = C_{\text{static}}(e) \cdot m_{\text{reuse}}(e) \cdot \frac{m_{\text{city}}(u) + m_{\text{city}}(v)}{2} + C_{\text{ford\_turn}}$$
     其中 $m_{\text{reuse}} = 0.5$（若 `built_edges[e]`）否则 `1.0`；$m_{\text{city}}(x) = 1.0$（有城）否则 `2.0`；$C_{\text{ford\_turn}} \ge 0$ 为建设期跨大河岸侧扇区渡费。
   - **严格数值安全可采纳启发式**：
     - 搜索累计与堆权全部采用 **`f64`**，目标节点强制 `h(goal) = 0.0`，出堆判终；
     - 非目标节点采用生产 `sphere_geometry::central_angle` 与球半径（米除以 `1000.0`）：
       $$h(u, g) = 0.5 \cdot (1 - 10^{-6}) \cdot R_{\text{km}} \cdot \text{central\_angle}(\hat{p}_u, \hat{p}_g)$$
       乘以 `(1 - 1e-6)` 吸收 `f32` 边表向零舍入误差；单元测试对全图每条可行边校验 $0.5 \cdot C_{\text{static}}(e) \ge 0.5(1-10^{-6}) L_e$ 成立，从而在实数与浮点实现两个层面均严格可采纳且一致。
5. **具体见证路径平行冗余小路抑制（二轮支路保护）**：
   - 冻结本任务开始前的已有路网边集 `B`；将新路径按城市及所有接触 `B` 的顶点（含仅共点不共边）切分为最大无城无岔自由片段 `P = (s..t)`；
   - 对每条长度 `>= 2` 边且两端均落于 `B` 的自由段 `P`，在 `B` 中约束于 1-ring 邻域 $N_1(P)$（仅经有限 `edge_cost` 可通行边）内搜寻具体见证路径 `Q`（与 `P` 使用同一静态代价度量）；仅当找到 `Q` 且同时满足 $P \subseteq N_1(Q)$ 与 $\text{cost}(Q) \le 1.6 \cdot \text{cost}(P)$ 时判定为平行双轨并丢弃。
6. **无锚闭环校验与压缩路段提取**：
   - 锚点 = 全部有路聚落 $\cup$ 道路度数 `!= 2` 的岔口；从每个锚点出发沿每条未访 `built_edges` 步行至下一个锚点，产出 `RouteSegment`（保留两锚点间的并行独立路段及各自 `RouteSegmentId`）；
   - 孤岛单城合法产出 `0` 路段；校验器断言所有路段边无重复且并集严格等于 `built_edges`——若出现完全无城、全度为 2 的孤立闭环，校验器返回带 `EdgeId` 的确定性错误（因城到城并集构造不应产生此类环，实测两颗种子均为 `0`）。

### 4.3 阶段 2C：Brandes 引力客流分配、固定枢纽三档闭合与单向城市反哺（`gravity.rs`）

严格按以下 **单向无环三步** 执行，只跑一遍不迭代：

1. **Brandes (2001) 逆序依赖引力客流分配**：
   - 在压缩拓扑图上以每条路段的**终态静态旅行代价** `travel_cost_km`（对称正定，不含建设期动态复用折扣）作为边权；
   - `f64` 预计算每城 $A_i = W_i^{\alpha}$（$\alpha = 0.75$）；对每座含路城市 $s$ 跑一次单源 Dijkstra，按逆出堆次序聚合无序城对 $j > s$ 的引力流：
     $$F_{sj} = \frac{A_s \cdot A_j}{(C_{sj} + C_0)^{\beta}}, \qquad \beta = 1.5,\; C_0 = 250.0\text{ km}$$
     等价最短路按路径条数比例 $\sigma[u]/\sigma[v]$ 分流（`f64` 计数防窄整数溢出）；每城过境流量 `transit[v]` 严格排除以 `v` 为起终点的需求（`+= dep[v] - demand[v]`）；
   - **恒等式守恒校验（限定同连通分量可达无序城对，防跨海 `0 × ∞`）**：令 $\mathcal{R} = \{(i, j) \mid i < j,\; \text{comp}[i] = \text{comp}[j],\; C_{ij} < \infty\}$，全网必满足：
     $$\left|\sum_e \text{flow}_e \cdot \text{travel}_e - \sum_{(i,j)\in\mathcal{R}} F_{ij} \cdot C_{ij}\right| \le 10^{-6} \sum_{(i,j)\in\mathcal{R}} F_{ij} \cdot C_{ij}$$
2. **基于固定枢纽集 `is_major` 的三档定级与必然终止闭合（彻底消除循环依赖）**：
   - 仅在 §4.1 定义的**主要大陆**（`is_major_landmass`，按构造拥有 `>= 2` 座 `is_major` 枢纽）上产生 `Trunk`：
     1. 在该主要大陆内按路段流量降序累计里程，标记前 **`20%` 里程**（且流量 `> 0`）为高流量主干候选 `H_flow`，前 `20%–55%` 里程为 `Regional` 候选；
     2. 选取该大陆 `W_i` 最大的固定枢纽为根，在正 `travel_cost_km` 锚点图上构建单源最短路树 `T`；
     3. 构造初始 `Trunk` 边集 = `T` 中从所有 `is_major` 枢纽到根的路径并集 $\cup$ `H_flow` 全部边及其两端点到根的树路径（保证所有枢纽与高流量走廊均连通至同一棵骨架）；
     4. **确定性队列剥叶**：将所有度为 `1` 且**不是 `is_major` 枢纽**的 `Trunk` 端点入队，反复移除其所连 `Trunk` 边（降回 `Regional`）并检查新暴露的度 `1` 非枢纽端点；因边数有限且严格单调递减，必然在 $O(|E|)$ 步内终止；剩余 `Trunk` 子图必然连通全部 `is_major` 枢纽且所有叶节点皆为合法枢纽！
   - 非主要大陆（`< 2` 座枢纽）：不设 `Trunk`；若路段数 `>= 3`，按陆块内长度加权流量前 `40%` 里程划为 `Regional`，其余 `Local`；`< 3` 条路段全为 `Local`。实测两颗种子三档里程极为稳定：**Trunk `30.6%–31.7%` / Regional `25.4%–25.9%` / Local `42.5%–44.0%`**。
3. **单向反哺城市相对规模指数与三档层级（不再回改道路）**：
   - 仅收集**严格大于 0 的过境流量**构成正样本集 $T^+$；若 $T^+$ 非空取其 `p95` 为 $T_{95}$（此时必有 $T_{95} > 0$），过境乘子 $m_{\text{tr}}(i) = 1 + 0.6 \cdot \ln(1 + \text{transit}_i) / \ln(1 + T_{95})$；若 $T^+$ 为空（如全为双城孤岛），$m_{\text{tr}}(i) \equiv 1.0$，**数学杜绝 `0/0` NaN**；
   - 无量纲相对规模指数：
     $$\text{size\_index}(i) = \left(\frac{W_i}{\bar{W}}\right)^{0.5} \cdot \left(0.8 + 0.25\,N_{\text{trunk}} + 0.12\,N_{\text{regional}} + 0.05\,N_{\text{local}}\right) \cdot m_{\text{tr}}(i)$$
   - 三档聚落划分：
     - **`Metropolis`（大都市）**：仅分配给主要大陆，全球目标约占总城数 `5%`，按各主要大陆总 $W$ 比例分配名额（每个主要大陆至少 `1` 座），在大陆内按 `size_index` 降序选定；
     - **`RegionalCenter`（区域中心）**：所有未获 `Metropolis` 的 `is_major` 枢纽自动保底为 `RegionalCenter`，再按陆块内 `size_index` 补足至约 `25%`；
     - **`Town`（城镇）**：其余聚落。

---

## 5. 纯呈现层、独立 GPU 渲染单元与 UI 同步交付

### 5.1 干地锚点、沿河偏移、球面 Chaikin 与 ±180° 接缝真切分（`src/view/human_overlay.rs`）

1. **实查 `cell.site` + 同源求积叶中心回退的确定性干地锚点**：
   - 对每个含聚落、关隘或道路的唯一 `CellId`（去重缓存，城市/岔口/道路共用同一锚点）：
     - 先对**全部唯一路网/城/关隘格**批量调用一次 `AtlasTerrainSnapshot::sample_surface_batch` 实查 `cell.site`（因为 `ocean_fraction == 0 && lake_fraction == 0` 仅证明求积叶中心全干，不能证明 `site` 本身必干；实测 2,475 格批查约 `19.4–20.5 ms`）；
     - 仅对 `site` 落入 `Ocean` 或 `Lake` 的少数格元（实测每颗行星仅 `54–55` 格），批量查询其原 `ATLAS_SUPPORT_DEPTH = 2` 扇形求积叶中心（同源求积支撑），取距 `cell.site` 最近的 `DryLand` 叶中心作为呈现锚点（不把港口推向内陆高地）；若极端站点水体校正导致所有叶中心均未命中干地，按确定性兜底回退至 `cell.centroid` 并记录呈现层诊断，不宣称无条件 100% 保证。
2. **沿河段呈现层法向微移**：
   - 若某路段边与 `AtlasRiverSegment` 共用同一 `EdgeId`，在呈现层将中间点沿边法向轻推半个视觉线宽，实现“真值顺河谷、画面不压蓝线”。
3. **锚定 3 轮球面 Chaikin 与 ±180° 中央经线接缝真切分**：
   - 每条 `RouteSegment` 端点（城与岔口干锚点）严格锁定不动，中间点在 $S^2$ 上执行 3 轮球面归一化 Chaikin；对位于混合格上的平滑中点批量核查细床，若落水则回退至原陆地锚点连线（不改变真值 T 归属，亚格狭湾属未解析细节）；
   - **2D 投影跨缝真切分**：相对当前中央经线展开经度，对跨越背面接缝（±π）的球面短弧复用 `src/view/spherical_mesh.rs:857` 的 `arc_intersection` 几何逻辑求交点，并在两侧分别以相对经度 `+π` 与 `-π` 输出两段非零半段，彻底避免现有河流在接缝处丢段留缺口的问题。

### 5.2 独立人文要素 GPU 渲染单元（不混入 `overlay.rs`）

`src/gpu/spherical/overlay.rs` 仅服务「当前选中字段的单一叠加层」且受 `overlay_visible` 门控。为严格保持模块正交并支持双层描边与点符号，在 `src/gpu/spherical/renderer.rs` 新增与河流/海岸线平行的**独立人文要素渲染单元**（复用河流的 `detail_transform` 相机相对重定基，深度放大零抖动）：
- **绘制顺序（严格分层，后绘盖前绘）**：
  1. 格元填色 → 2. 海岸线 → 3. 河流 → 4. **道路底边层**（仅 `Trunk` 深褐底边 `3.4 px`）→ 5. **道路芯线层**（`Local 1.0 px` → `Regional 1.5 px` → `Trunk 2.0 px` 暖琥珀芯线，全部分两段实例区间绘制，岔口芯线绝不被底边截断）→ 6. **聚落分级标** → 7. **关隘标**。
- **着色器增量（`assets/shaders/spherical_field.wgsl`）**：
  - 道路线段四角形沿切向两端延长半个线宽（方/圆端帽），消除 `3.4 px` 主干折点缺口；
  - 新增点符号 billboard SDF `kind`（支持双环大都市标、实心描边区域中心、柔和城镇点与关隘菱形标），3D 地球仪视图带背面地平线剔除；
  - 通过统一缩放阈值 uniform 在着色器中按聚落层级控制远景城镇自动淡隐（无需缩放时重新上传缓冲）；
  - **全部颜色常量集中定义于 `src/view/palette.rs`**（明/暗主题自适应，严禁硬编码在 `renderer.rs`）。

### 5.3 字段注册、UI 开关与同源拾取

1. **字段注册与文档装配（不制造 `natural -> human` 依赖）**：
   - `src/world/natural/fields.rs` 暴露 `register_atlas_natural_schemas(&mut FieldRegistryBuilder, plate_count)`；
   - `src/world/human/fields.rs` 暴露 `register_human_schemas(&mut FieldRegistryBuilder)`，注册 `sekai.core.human.habitability`（格元标量 `0.0..=228.0`，默认显示范围 `0.0..=150.0`）与 `sekai.core.human.land_route_cost`（边标量，可直接用现有「叠加层」可视化全图陆路阻力）；
   - `src/app/atlas_display.rs` 的 `AtlasFieldDocument` 同时持有 `Arc<HabitatArtifact>` 与 `Arc<SettlementRouteArtifact>`，在应用层组合两者注册表并绑定载荷；本地化文案接入 `src/ui/field/localization.rs`。
2. **UI 控制与检视器**：
   - 在 `SphericalCanvasAction` 与「要素」菜单（`src/ui/spherical.rs:1815`）新增独立开关：**`道路`**、**`聚落`**、**`关隘`**（在 `Formation` / `LegacyFoundation` 文档上自动隐藏）；补充道路等级与聚落符号图例（走本地化表）；
   - **同源屏幕空间拾取（消除平滑偏离格元的点不中问题）**：扩展 `SelectedSurfaceEntity` 增加 `Settlement(SettlementId)` 与 `Route(RouteSegmentId)`；在 `view` 层对呈现用干锚点与平滑后折线（携带 `RouteSegmentId`）执行屏幕空间命中测试（复用 `EDGE_PICK_TOLERANCE_LOGICAL_PIXELS`），优先级 `Settlement > MountainPass > Route > Cell`，确保用户点在任意画出来的城标或平滑道路上必命中同源真值；
   - 右侧检视器经 `SphericalInspectorModel` 格式化展示（UI 不直读快照）：默认折叠的「人文地理」区块展示格元宜居度算式 `H = max(0, (B+I+A+W−P)·dry)` 及硬否决原因、关隘双侧显著度/落差、聚落层级/相对规模指数/连通度/过境中心性/良港与关隘标签、路段等级/里程/静态旅行代价/引力流。左侧摘要卡新增 `聚落 / 道路 / 关隘` 一行。

---

## 6. 分阶段测试计划与用户 UI 验收步骤

### 6.1 最小充分验证矩阵
- **M1 单元测试**：合成小图覆盖 `EF` 冰盖归零、干盆地负高程、孤岛无邻坡关闭冲积、开敞湖(+30) vs 闭湖(+10)、宜居度理论极大组合（228 不越界）、静态边权对称与下界、4 强臂反例 `[1300, 990, 1290, 780, 1050, 770]` 必判为非关隘。
- **M2 单元测试（合成受控小图）**：
  - 双城桥与矩形 10/1 边反例（验证 Althöfer 贪心 Spanner 不删桥）；
  - 菱形不对称城/非城边反例（验证端点均值 + 规范方向 A\* 交换起终点走完全同一条路，且与无启发 Dijkstra 严格同价）；
  - 普通河段（两端各 2 条大河射线）同岸 `W1-R-W2`（0 次渡费）、跨岸 `W1-R-E`（1 次渡费）、沿河顺行同岸 `W1-R1-R2-W2`（0 次渡费）与沿河跨岸 `W1-R1-R2-E`（恰好 1 次渡费）、中间河城途经跨岸（不免费换岸），以及汇流口按顺/逆时针实际所越河段渡费之和取较小者；
  - 平行冗余小路抑制正例夹具（受控双轨合成图验证 `parallel_dropped >= 1`，补足生产种子上因 1.6-Spanner + 0.5 复用导致计数为 0 的覆盖）；
  - 单岛双城（0 过境不产生 `0/0` NaN）、百城星图（正过境 `p95` 安全）、跨分量城对（不产生 `0 × ∞`）、双环低级桥闭合与队列剥叶终止性、Brandes 能量守恒校验 `Σ flow·travel == Σ_{reachable} F·C`；
  - 跨 ±180° 中央经线切分（含高纬）与平滑折线屏幕空间命中测试；
  - `land_route_cost` 显示载荷无非有限值（海洋/冰盖映射 `0.0` 不绘制，检视器显示「不可通行」）；
  - 配方兼容回归：旧 `CivAtlas` 配方判 `UpgradeRequired`（阶段列表变更），旧 `Formation` 配方保持 `Exact`。
- **代表性 Release 验收（种子 `42`、`27276201`）**：`validate()` 全通过、平台金丝雀保护的确定性指纹、实测含岸侧渡河状态后的 M1+M2 纯计算 `<= 60 ms`、实测含落水回退后的呈现干锚点准备耗时与干地命中率。
- **提交前门禁**：`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --all-features -- -D warnings`、`cargo check --target wasm32-unknown-unknown --all-features --lib` 及目标 Release 套件。

### 6.2 用户 UI 验收步骤
1. **M1 交付验收**（可独立先验）：`cargo run --release` 打开默认 `CivAtlas` 种子 `42`：
   - 切换主填色字段至「宜居度」，确认沃土沿温带平原、大河谷地与河口分布，极地冰盖与高寒山脊归零，点击任意陆格核对右侧 `H = max(0, (B+I+A+W−P)·dry)` 归因明细；
   - 在「叠加层」选择「陆路通行代价」，确认山脉呈高阻力、平原呈低阻力；开启「关隘」确认关隘标位于真实山脉垭口。
2. **M2 交付验收**：在地形/植被底图上开启「道路」与「聚落」（叠加「河流」对照）：
   - **2D 地图**：观察各大洲涌现连贯双层描边主干大道（串联主要枢纽、穿越山脉关隘、顺河谷延伸不压蓝线），无主干旁平行双轨；拖动中央经线使主干道跨过左右边界，确认接缝切分连续无缺口；放大海岸城镇确认城标落于干地；
   - **3D 地球仪**：旋转球面跨 ±180° 经线，确认道路与分级城标无接缝、无背面穿透；
   - 点击主干道、支路与各级城市，确认点在平滑曲线上也能精准命中，右侧检视器读数与画面严格同源；切至种子 `27276201` 复验。

---

## 7. 每项承重技术的出处

- **Köppen–Geiger `EF` 冰盖与气候分类**：Peel, M. C., Finlayson, B. L. & McMahon, T. A. (2007), *Hydrology and Earth System Sciences* 11, 1633–1644（复用 `src/world/natural/biome.rs` SSOT）。
- **Whittaker 潜在植被**：Whittaker, R. H. (1975); Ricklefs, R. E. (2008), Fig. 5.5（复用 `AtlasTerrainSnapshot::potential_biomes()` SSOT）。
- **物理宜居度与干旱灌溉模型**：Azgaar's Fantasy Map Generator (`d28e477`, MIT, `population-generator.ts`)；Civ Atlas (`4b66a21`, AGPL-3.0-only, `src/gen/civ/habitat.ts`)。
- **平方坡度陆路阻力模型**：Herzog, I. (2013), in *Computational Approaches to Archaeological Spaces*, 179–211; Herzog, I. (2014), *Internet Archaeology* 36; Verhagen, P., Nuninger, L. & Groenhuijzen, M. R. (2019), Springer；136 km 尺度参考坡度经本仓库基线实测（`2026-12-02-human-geography-baseline.md` §2）。
- **地貌拓扑鞍点检测**：Maxwell, J. C. (1870), *Phil. Mag.* 40(269), 421–427; Peucker, T. K. & Douglas, D. H. (1975), *CGIP* 4(4), 375–387。
- **测地可变半径泊松盘采样**：Bridson, R. (2007), *SIGGRAPH Sketches*（恒半径思想）；Wei, L.-Y. (2008) / Ebeida et al. / Bowers et al. 可变半径对称排斥约束；Civ Atlas (`4b66a21`, `src/gen/civ/regions.ts`)。
- **多源 Voronoi 邻城图 MST 保证**：Mehlhorn, K. (1988), "A faster approximation algorithm for the Steiner problem in graphs", *Information Processing Letters* 27(3), 125–128（Lemma 2.2）。
- **Urquhart 图与贪心加权 Spanner**：Urquhart, R. B. (1980), *Electronics Letters* 16(14), 556–557; Althöfer, I., Das, G., Dobkin, D., Joseph, D. & Soares, J. (1993), "On sparse spanners of weighted graphs", *Discrete & Computational Geometry* 9, 81–100; Peleg, D. & Schäffer, A. A. (1989), *J. Graph Theory* 13(1), 99–116。
- **可采纳 A\*、复用折扣与平行见证抑制**：Hart, P. E., Nilsson, N. J. & Raphael, B. (1968), *IEEE Trans. SSC* 4(2), 100–107; Azgaar (`d28e477`, `routes-generator.ts`); Civ Atlas (`4b66a21`, `src/gen/civ/routes.ts`); Galin, E. et al. (2011), *Computer Graphics Forum* 30(7), 2021–2030。
- **引力模型与逆序依赖流量累积**：Zipf, G. K. (1946), *American Sociological Review* 11(6), 677–686; Tobler, W. & Wineburg, S. (1971), *Nature* 231, 39–41（采用 $P_i P_j / d^2$ 空间引力假设）；Brandes, U. (2001), "A faster algorithm for betweenness centrality", *Journal of Mathematical Sociology* 25(2), 163–177；Barthélemy, M. (2011), *Physics Reports* 499(1–3), 1–101。
- **锚定曲线切角平滑**：Chaikin, G. M. (1974), *CGIP* 3(4), 346–349。

---

## 8. 开放问题与作者先验声明（按 `AGENTS.md` 出处纪律显式列示）

以下参数无直接对口的单一学术常数，基于最接近的一手依据与类比/基线实测暂定默认值；如用户在首期 UI 验收中认为观感需调整，仅改 `src/world/human/constants.rs` 并同步升级对应模型版本：

1. **引力模型指数与软化项（`α = 0.75, β = 1.5, C_0 = 250 km`）**：Zipf (1946) 为 $\alpha = 1, \beta = 1$，Tobler & Wineburg (1971) 用 $\beta = 2$ 拟合青铜时代安纳托利亚贸易。本规格取亚线性规模弹性 `0.75`（防单一大城吸干全洲流量）与中值阻抗 `1.5` 及约 2 格软化项 `250 km`，实测在两颗种子上均给出健康单峰流量分布（`p50..p95` 跨度约 `5–6×`）。
2. **三档里程分位与城市连通度权重（`Trunk 20% / Regional 55%`；连通度 `0.8 + 0.25/0.12/0.05`；过境权重 `0.6`；大都市 `5%` / 区域中心 `25%`）**：系将 Azgaar 两档连通度公式（`0.8 + 0.2 N_main + 0.1 N_trail`）推广至三档的作者先验，实测最终三档里程稳定在 `31% / 26% / 43%`。
3. **聚落基准半径与枢纽密度（`R_base = 460 km`、`±8%` 确定性抖动、`1/12` 枢纽占比、关隘镇 `>= 5.0 / 220 km`）**：沿用 Civ Atlas `2.3 → 0.7` 缩放与 `0.6` 枢纽间距系数，在 34k 球面网格上经实测选定 `460 km` 使全球总城数落在 `~460` 座、枢纽 `36–39` 座；待 UI 实机目视确认疏密。
4. **宏观网格尺度代理项（`s_c = 2.5 m/km`、海拔项 `1 + z̄/3000`、寒漠 `MAP < 250 mm/yr`、天然良港 `sea_n == 1`、不冻海岸无冰月 `>= 6`）**：沿用 Civ Atlas 宏观网格参数先验；其中 `sea_n == 1` 在 136 km 网格上占海岸格 `30%–33%`，首期作为宏观海湾潜力代理保留，未来 M3 引入港口盆地时可升级为细床海湾闭合度；不冻海岸采用邻海格 `monthly_surface_temperature_c >= SEA_ICE_FREEZING_C` 达到半年的作者先验（与 M3 海冰通航期共享同一物理场）。
5. **城市规模标尺**：首期只展示无量纲相对 `size_index` 与三档等级，不虚构绝对人口数；是否引入前现代人口密度常数（人/km²）换算为绝对人口，留待 M4 文明与政权层统一裁定。

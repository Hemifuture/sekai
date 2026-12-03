# 城市与道路生成调研报告（Azgaar & Civ Atlas 源码剖析与 Sekai 球面方案）

日期：2026-12-02  
状态：调研完成，待用户审阅裁定开放问题后进入规格与实现阶段  
分支：`research/cities-and-roads`（基于 `db93463` 独立 worktree 隔离调研）  
上位：`AGENTS.md`「极简哲学」「出处纪律」「产品边界：最终态与科学近似」「验收纪律」；`2026-11-03-world-truth-scope-design.md`（单层真值 T + 纯呈现 LOD）；`2026-11-30-atlas-diagnostic-climate-design.md`。

---

## 1. 调研目标与源码基线

本调研面向 Sekai 的球面世界地图生成器，评估如何在现有自然真值层（约 34,031 个球面 Voronoi 格元、米制高程与细床、物理径流与 Strahler 河网、12 月诊断/C2 气候、Whittaker 潜在植被与 Köppen-Geiger 气候）之上，构建**高质量、可解释、低时延的城市聚落与道路网络（重点是主干道路骨架的涌现）**。

本报告全部结论均经一手源码核实，锁定的上游基线如下：

| 参照项目 | 仓库与锁定提交 | 许可证 | 重点审阅文件 |
|---|---|---|---|
| **Azgaar's Fantasy Map Generator**（重点） | `Azgaar/Fantasy-Map-Generator` @ `d28e477` | MIT | `src/model/economy/routes-generator.ts`、`src/model/political/burgs-generator.ts`、`src/model/society/population-generator.ts`、`src/model/economy/trade-routes.ts`、`src/model/physical/features-generator.ts`、`src/utils/path-utils.ts`、`src/renderers/draw-routes.ts`、`docs/updates/v1.99.0/v1.99.0 - Routes Rework.md`、`docs/prd/navigable-river-routes.md` |
| **Civ Atlas** | `guaner-334/civ-atlas` @ `4b66a21` | AGPL-3.0-only | `src/gen/civ/routes.ts`、`src/gen/civ/habitat.ts`、`src/gen/civ/regions.ts`、`src/gen/civ/passes.ts`、`src/gen/civ/cities.ts`、`src/gen/civ/growth.ts`、`src/gen/civ/polities.ts`、`src/gen/civ/trade.ts`、`src/gen/biomes.ts`、`src/render/civ/routes.ts`、`src/render/globeLines.ts` |

> **核心发现先行**：  
> 1. **Azgaar v1.99+ 的路网重构**用「**Urquhart 图拓扑 + 首都/全城两级寻路 + 已有路段五折复用 + 穿城三倍偏好 + 内河通航并入航线 + 连通度反哺城市人口**」这套极简机制，优雅解决了早期“链式/蜘蛛网道路”痛点，自然涌现出清晰的主干公路骨架。  
> 2. **Civ Atlas 已有非常成熟的球面城市与道路系统**（且与 Sekai 共享同一球面测地 Voronoi 网格底座）。它在 Azgaar 理念上做了四项关键球面与物理升级：**多源地形代价邻城图（取代平面 Delaunay）**、**球面可采纳 A\* + 平方坡度/跨河/沿河代价**、**平行冗余小路抑制**、**同陆块海陆竞争与山脊关隘检测**。  
> 3. **两者的互补点正是 Sekai 的最佳落点**：球面拓扑与物理陆路代价取 Civ Atlas，内河通航与路网反哺城市规模取 Azgaar，再引入有学术出处的**引力模型流量分配（Gravity Model）**实现“无需国家/历史模拟也能自动涌现主干道”的物理-经济分级。

---

## 2. 重点剖析一：Azgaar 的城市与主干道路生成机制

### 2.1 管线执行顺序（关键设计：路网在城市定级之前）

Azgaar 在 `generation-pipeline.ts` 中的执行顺序非常讲究因果闭环：

```text
Population.rankCells()      // 1. 计算每格宜居度 cells.s 与乡村人口 cells.pop
        ↓
Burgs.generate()            // 2. 放置首都 → 放置普通城镇 → 分配海港/湖港/通航河港
        ↓
Routes.generate()           // 3. 依次生成：水运航线 → 主干道路(首都间) → 支路(全城镇间)
        ↓
Burgs.specify()             // 4. 用路网连通度反哺城市人口、城防/集市特征与城镇分层分组
```

这一顺序意味着：**城市位置决定道路走向，但道路网络的交汇程度又反向决定哪些城市成长为大都市与商业枢纽**。

### 2.2 聚落选址、间距与港口机制

1. **格元宜居度评分 `cells.s`（`population-generator.ts`）**：
   - 水体格与不可居生物群落（`habitability === 0`，如冰盖）直接为 `0`。
   - 基础分取 `biomes[biome].habitability`（温带落叶林 `100`、温带雨林 `90`、热带雨林 `80`、热带季雨林 `50`、草原 `30`、稀树草原 `22`、针叶林 `12`、寒漠 `10`、热漠/苔原 `4`）。
   - **水系加分**：`normalize(flux + confluence, medianFlux, maxFlux) * 250`，大河与汇流口权重极高。
   - **海拔罚分**：`-(h - 50) / 5`（无坡度项，纯按归一化高程扣分）。
   - **滨水与良港加分**（仅海岸格 `t === 1`）：河口 `+15`、淡水湖岸 `+30`、咸水湖 `+10`、普通海岸 `+5`、**天然良港 `+20`**。其中天然良港由 `features-generator.ts` 定义为 `harbor === 1`——即该陆地格元**仅与 1 个水体格元相邻**（几何上对应三面环陆的避风港湾）。
   - 归一化 `cells.s = score / 5`，并叠加本地及邻居格元的物产价值加成。
2. **两阶段四叉树最小间距撒点（`burgs-generator.ts`）**：
   - **首都（Capitals）**：`cells.s * Uniform(0.5, 1.0)` 降序排列；初始最小间距 `spacing = (W + H) / 2 / capitalsNumber`；用 D3 `quadtree.find(x, y, spacing)` 排重；若遍历完仍放不满则 `spacing /= 1.2` 清空重来。
   - **城镇（Towns）**：`cells.s * gauss(1, 3, 0, 20, 3)` 降序；初始间距 `(W + H) / 150 / (burgsNumber^0.7 / 66)`，每次判定叠加高斯抖动 `gauss(1, 0.3, 0.2, 2, 2)` 避免过于均匀的蜂窝阵列；每轮放不满则 `spacing *= 0.5` 继续追加。
3. **港口提升与锚点微移（`assignPorts`）**：
   - **海/湖港候选**：邻接格 `haven` 属于多格可通航水体、气温 `> 0 °C`；若为有出水口的开敞湖泊，通过 `Rivers.resolveLakeDrainFeature` 将其 `portFeatureId` **提升至最终入海大洋 ID**（使“五大湖”类内陆湖港并入全球海运网；内流闭湖保留自身湖泊 ID 形成独立湖运网）。
   - **河港候选**（`navigable-river-routes.md`）：凡位于河流上且 `flux >= MIN_NAVIGABLE_FLUX (100)` 的城镇自动成为河港，归入该流域最终汇入的大洋或闭湖 ID。
   - **筛选规则**：天然良港（`harbor === 1`）、滨海首都、通航河港无条件晋升；其余每个独立陆块至少保底选 1 个最优港；单个水体至少需 2 个港口才生效。
   - **视觉锚点**：海港坐标移向与 `haven` 共享 Voronoi 边中点的 `95%` 处（贴岸）；河港按河道切线的法向微移至河岸一侧（不压河心）。

### 2.3 主干道路（Main Roads）与全路网的五步算法

Azgaar 在 v1.99 重构中彻底抛弃了“串联式”旧路网，改用以下五步机制（`routes-generator.ts`）：

#### 第一步：连通域分桶（`sortBurgsByFeature`）
- 陆地按连通陆块 `feature` 分别归类出 `capitalsByFeature`（首都）与 `burgsByFeature`（全部城镇）。
- 水运按最终可达水体 `portFeatureId` 归类出 `portsByFeature`。

#### 第二步：Urquhart 图拓扑选边（`calculateUrquhartEdges`）
- 对桶内点集调用 `Delaunator.from(points)` 构建平面 Delaunay 三角剖分；
- 遍历每个三角形 `(p0, p1, p2)`，按欧氏距离平方找出**最长边并标记删除**；
- 剩余无向边即为 **Urquhart 图**（Urquhart 1980）。
- **几何性质**：Urquhart 图必包含欧氏最小生成树（EMST，保证绝对连通），是相对邻域图（RNG, Toussaint 1980）的紧致超图，度均值约 `2.5–3.2`，既避免“单链”也避免 Delaunay 的锐角长边与密集蜘蛛网。

#### 第三步：三层顺序寻路与主干涌现机制（核心）
生成严格按顺序执行，并共用同一张双向边集合 `this.connections`：
1. **`generateSeaRoutes()`**：在 `portsByFeature` 的 Urquhart 边上做水路寻路；
2. **`generateMainRoads()`（主干道路）**：仅在 `capitalsByFeature` 的 Urquhart 边上做陆路寻路；
3. **`generateTrails()`（次级支路）**：在 `burgsByFeature`（全部城镇）的 Urquhart 边上做陆路寻路。

单步陆路转移代价 `getLandPathCost(current, next)` 为：
$$\text{cost}(u \to v) = d^2(u, v) \times \underbrace{\left(1 + \frac{\max(100 - H_v, 0)}{1000}\right)}_{\text{宜居度 } [1.0,\, 1.1]} \times \underbrace{\left(1 + \frac{\max(h_v - 25,\, 25)}{25}\right)}_{\text{海拔 } [2.0,\, 4.0]} \times \underbrace{m_{\text{conn}}}_{\text{已有路 } 0.5 \text{ else } 1.0} \times \underbrace{m_{\text{burg}}}_{\text{有城 } 1.0 \text{ else } 3.0}$$
（水域 `h < 20` 或不可居群落 `H_v == 0` 返回 `∞`。）

这里隐藏着 Azgaar 主干道路好看的**三个关键机理**：
1. **已有路段五折复用（`connectionModifier = 0.5`）**：当第二条首都主干道或后续支路寻路时，借道已有主干道只需半价，从而强烈倾向于**先就近汇入主干、共线一段、再分岔**，自然形成干支分明的树-网混合走廊，而非彼此平行的多条孤立路径。
2. **穿城三倍吸引（`burgModifier = 1` vs `3`）**：非城镇格代价是城镇格的 3 倍，因此首都之间的主干公路会自动微微弯曲去串联沿途的中小城镇，形成真实的“国道穿镇”地理效果。
3. **重合段切分与段级去重（`getRouteSegments`）**：寻出路径后，凡已存在于 `this.connections` 中的连续边全部剥离，只把**尚未铺路的新增片段**登记为当前层级的路段。因此：
   - 首都之间先铺出完整的 `roads` 主干网并占满 `connections`；
   - 城镇支路 `trails` 在接入主干道的岔口处自然截断，绝不在主干道上重复绘制支路。

#### 第四步：内河通航与海路统一寻路（`getWaterPathCost` + `buildRiverEdges`）
- **严防跨分水岭跳河**：`buildRiverEdges()` 从 `pack.rivers[*].cells` 构建严格的河道顺序邻接表。陆地格仅当 `Rivers.isNavigable(next)`（`flux >= 100`）**且** `(current, next)` 属于同一条河的连续河段（或在汇流口相接）时才可通行，代价倍率 `1.5`。
- **港口合法出入**：海岸港必须经其 `haven` 水格进出（`createWaterExitCheck`），避免航线切角穿过陆地。
- **近岸优先与海冰禁航**：海温 `< -4 °C` 禁航；海面按离岸步数 `t` 分档加权：近岸 `-1`（`1.0`）→ 近海 `-2`（`1.8`）→ 外海 `-3`（`4.0`）→ 大洋 `-4`（`6.0`）→ 远洋（`8.0`），同样享受 `0.5×` 航线复用折扣，自然形成主航道。

#### 第五步：同组拼接、几何平滑与人口反哺
- **路段拼接（`mergeRoutes`）**：递归合并同组中“前段终点 = 后段起点”的片段，形成连续长路线供命名（如 `The Old Royal Highway`）和标注。
- **锐角平滑与样条（`getPoints` & `getPath`）**：跳过城镇锚点，对夹角 `< 135°` 的中间点向相邻点中点拉近 `1/2`（`< 115°` 拉近 `2/3`），并以 `Pack.findCell(newX, newY) === cellId` 校验不越出原格元；渲染采用 `d3.curveCatmullRom.alpha(0.1)`（陆路）和 `alpha(0.5)`（水路），通航河段直接复用河道蜿蜒点列（`addMeandering`）。
- **连通度反哺城市规模（`getConnectivityRate` & `Burgs.definePopulation`）**：
  $$\text{connectivityRate}(c) = 0.8 + 0.2 \times N_{\text{roads+searoutes}}(c) + 0.1 \times N_{\text{trails}}(c)$$
  城市基础人口直接乘以 `connectivityRate`，且度数 `> 3` 或主干连接 `> 2` 的城镇被标记为交通枢纽（`isCrossroad`），驱动集市广场与城市形态分级。
- **多式联运贸易图（`trade-routes.ts`）**：在生成的路网之上构筑状态扩展图（`cell * 2 + isWater`），水运单价为陆运的 `0.2×`，正规港口换装成本 `4 × spacing`，非港口野渡惩罚 `40 × spacing`。

### 2.4 Azgaar 方案在 Sekai 球面场景中的五大短板

1. **平面 Delaunay 不能直接上球面**：球面存在 180° 经线接缝与两极拉伸；更重要的是纯欧氏 Delaunay 对海湾、山脉“视而不见”，经常在隔着深海湾或喜马拉雅级山脉的两城之间强行连出一条 Urquhart 边，逼着寻路器绕大圈修出不自然的“幽灵长路”。
2. **陆路代价缺失坡度与跨河物理**：`getLandPathCost` 只惩罚绝对海拔 `h[next]`，不惩罚相邻格元高差（坡度），导致平坦高原代价高、而急升陡坡与缓坡同价；也不区分沿河、跨河与平地，道路容易直接压在河道上。
3. **无启发纯 Dijkstra 与早停近似**：`path-utils.ts` 的 `findPath` 没有启发函数，每次查询需在全图向四周扩散（且在邻居循环中一碰到 `exit` 就直接返回，并非严格出堆最优）。
4. **缺少平行冗余支路抑制**：当两城镇间已有稍绕一点的主干道时，支路可能紧挨着主干道 1 格平行铺设，产生双轨伪影。
5. **主干道强依赖政治“首都”**：若没有国家/首都概念，Azgaar 无法直接区分哪些陆路是主干道。

---

## 3. 重点剖析二：Civ Atlas 的球面城市与道路方案

令人惊喜的是，Civ Atlas 并非只有地形——其 `src/gen/civ/` 已经围绕**与 Sekai 同构的球面测地 Voronoi 网格**实现了一整套工业级聚落、关隘与道路/航线生成管线，直接修补了 Azgaar 的多项短板。

### 3.1 物理宜居度与无历史城址选址

1. **物理量宜居度（`habitat.ts`）**：
   显式声明“量级沿用 Azgaar，换成真实物理量”：
   - 群落农垦底分（`biomes.ts:habitability`：温带森林 `100`、热带季雨林 `75`、温带雨林 `60`、草原/热带雨林/湿地 `35`、稀树草原 `30`、针叶林 `12`、寒漠 `10`、温带荒漠 `7`、热漠/苔原 `4`、冰原 `0`）。注意 Civ Atlas 刻意把**热带雨林从 Azgaar 的 80 下调到 35**（理由：热带雨林淋溶土贫瘠、多疫病、农耕承载力远低于温带森林与季雨林）。
   - **干旱依赖的河流灌溉项**：
     $$\text{fresh}(r) = \min(40,\, 12 \log_2(1 + r)), \qquad r = \frac{\text{flux}}{\text{riverThreshold}}$$
     $$\text{irrigation}(P) = \operatorname{lerp}_{[600,\, 2000]\text{ mm/yr}}(1.0 \to 0.35)$$
     干旱区（如尼罗河/两河流域）完全依赖大河绿洲，湿润区（年降水 ≥ 2000 mm）河流的额外农业增益降至 `0.35×`；大河岸边格按相邻大河淡水分的 `0.75×` 计分。
   - **冲积平原加分**：大河（`≥ 6×` 阈值）流经或邻接、且海拔 `< 250 m`、平均坡度 `< 3 m/km` 时 `+18`。
   - **滨水与良港**：不冻湖岸 `+30`（冰湖 `+1`）、不冻海（非海冰且年均温 `≥ -8 °C`）海岸 `+5`、河口 `+15`、单邻海良港（`seaN === 1`）`+20`。
   - **真实海拔与坡度扣分**：`-max(0, elev) / 150 - min(30, 1.6 * meanSlope_m_per_km)`。
2. **邻接版可变半径泊松撒点与大城选取（`regions.ts` & `routes.ts:seatCities`）**：
   - 陆地按宜居度降序遍历，跳过大河河道格（城市建在岸边，大河作天然界线；孤岛兜底）。
   - 每撒一颗种子，以**随宜居度缩放的半径**（沃土半径小 `0.7×`、荒原半径大 `2.3×`）在网格上做带上限 Dijkstra 覆盖——沃野城镇密、荒原城镇疏，且覆盖不跨水保证每座岛都有聚落。
   - **无历史模拟时的大城选取（`seatCities`）**：不依赖国家，直接按人口上限降序选取总城数的 `MAJOR_SHARE = 1/40` 作为“大城（`major`）”，要求沿陆地测地间距 `≥ 0.6 × sqrt(landArea / majorCount)`。

### 3.2 球面地形代价邻城图 + 加权 Urquhart（核心球面升级）

Civ Atlas 彻底摒弃了平面 Delaunay，改用**网格纯邻接算法**（`routes.ts:neighborGraph` + `urquhart` + `GrowingGraph`）：

1. **多源地形代价 Voronoi 扩张（`neighborGraph`）**：
   - 把当前层级的全部城市（或港口）同时压入最小堆，在静态地形边权 `landCost`（或 `seaCost`）上做一次全局多源 Dijkstra，每块格元归属最先到达它的城市 `lab[i]` 及最短代价 `d[i]`。
   - 扫描所有邻接边 `(i, j)`：若 `lab[i] !== lab[j]`，说明两城在**地形通行代价空间**中势力范围直接相邻，记录候选连边 `(a, b)`，边权取全边界上最小交会代价 `min(d[i] + cost(i,j) + d[j])`。
2. **加权 Urquhart 剪枝（`urquhart`）**：
   - 枚举邻城图中的所有三角形 `(a, b, c)`，删除**地形代价边权最大**的那条边（平权按节点编号确定性破平，严格保证代价空间最小生成树留存）。
3. **绕行倍比剪枝（`GrowingGraph` 的 `DETOUR = 1.6`）**：
   - 按边权由近到远校验：若两端城市沿已保留连线绕行的总代价 `≤ 1.6 × w(a, b)`，则不再新增直连边，进一步收敛出干净的骨架。

**球面优势**：完全不依赖二维投影坐标，天然无 180° 经线接缝、无极点畸变，且自动尊重高山、海湾与海峡的真实阻隔；多源 Dijkstra 复杂度仅 $O(E \log V)$，在 3.4 万格上单次耗时仅数毫秒。

### 3.3 球面可采纳 A\*、物理陆路代价与反冗余机制

1. **完整物理单步陆路代价（`routes.ts` L358–370）**：
   $$\text{landCost}(u \to v) = L_{uv} \cdot \underbrace{\min\!\left(40,\, 1 + \left(\frac{s_{uv}}{2.5}\right)^2\right)}_{\text{平方坡度 } s_{uv}\text{ (m/km)}} \cdot \underbrace{\left(1 + \frac{\bar{z}_{uv}}{3000}\right)}_{\text{高海拔缺氧/寒}} \cdot \underbrace{\frac{B_u + B_v}{2}}_{\text{群落修路难度 } 1.0\text{–}1.5} \cdot m_{\text{river}}$$
   - **河流回避与渡口物理**：若两端皆为河道格，乘以 `RIVER_ALONG = 1.5`（迫使道路**沿河谷两岸修筑**而不压在河心）；若恰好一端为河，额外加跨河代价 `+0.25 * sqrt(flux / threshold)`（优先找小河上游或窄口渡河）。
   - **寻路动态因子**：已有路网边 `REUSE = 0.5`；非城格 `NO_CITY = 2.0`（与 Azgaar 异曲同工，促成主干汇流与穿城）。
2. **球面可采纳 A\*（`findLand` / `findSea`）**：
   - 启发函数取 `hf * geo.dist(i, goal)`，其中 `geo.dist` 是球面大圆弧长（或弦长下界），在启用复用折扣时令 **`hf = REUSE = 0.5`**，保证启发式永不高估真实剩余代价（严格可采纳），同时用 `stamp` 版本号数组避免每次 A\* 清零 `O(N)` 内存。
3. **修路顺序与支路升级（`lay`）**：
   - 同批任务按 `大路(road) 优先 → 边权由近到远` 执行（局部骨架先成型，远距离干道自然吸附）；若后修的大路经过已有小路，自动将该段升级为大路。
4. **平行冗余小路抑制（`parallel`）**：
   - 对新寻出小路的每一无城无岔自由段，在已有路网上跑受限 Dijkstra（上限 `PARALLEL_RATIO = 1.6 × length`）。若能连通两端、**且新小路的每个中间格都落在旧路或其 1-ring 邻域内**，直接判定为冗余平行路并丢弃！彻底消灭主干道旁的“双轨伪影”。
5. **海路与同陆块海陆竞争（`SEA_DEPTH` & `SEA_VS_LAND = 2.5`）**：
   - 海面离岸 1..5+ 格代价倍数 `[1, 1, 1.4, 2, 3]`，海冰 `≥ 0.5` 禁航，航线势力上限 `SEA_MAX_STEPS = 45`。
   - 若两港口属于同一陆地连通分量，先跑一次纯地形陆路 A\*（`reuse = false`）：**仅当陆路地形代价 `> 2.5 ×` 海路代价时才开航线**（平直海岸走陆路，跨海湾、绕半岛或跨高山走海运）。
6. **山脊关隘检测（`passes.ts`）**：
   - 在区域交界线上统计每对相邻格的翻越海拔 `max(0, e_i, e_j)`，取中位数作山脊高度；当 `ridge ≥ 900 m`、最低垭口比山脊低 `≥ 500 m` 且 `≤ 0.6 × ridge`、低谷宽度 `≤ 2` 对格元时，识别为战略**关隘**。
7. **锚定平滑与 3D 球面绘制（`render/civ/routes.ts` & `globeLines.ts`）**：
   - 将同级路段按**城镇与度数 `≠ 2` 的岔口**拆分为折链，执行 3 轮 **Chaikin 切角平滑**（端点城/岔口严格不动，保证道路严丝合缝穿过城标与 T/十字路口）；3D 地球仪转为单位向量、按 48 顶点分块做背面与视锥剔除。

### 3.4 Civ Atlas 方案的局限

- **未支持内河通航水路**：只有海洋航线，大河流域缺乏类似 Azgaar 的内河航运网（也未与闭湖航运打通）。
- **静态大城划分缺乏流量驱动**：脱离政治历史推演后，大城仅为静态 Top `1/40` 治所，无法识别因处于山脉关隘、地峡咽喉或跨陆走廊而承担海量过境客流的“流量型主干道”。
- **常数来源偏向视觉调参**：`SLOPE_REF = 2.5`、`NO_CITY = 2` 等未系统对照 GIS 坡度成本模型与实测分布标定。

---

## 4. 横向对比：Azgaar vs Civ Atlas vs 学术/GIS 最佳实践

| 维度 | Azgaar FMG (`d28e477`, MIT) | Civ Atlas (`4b66a21`, AGPL-3.0) | 学术 / GIS 最佳实践出处 | 对 Sekai 的启示 |
|---|---|---|---|---|
| **空间域** | 2D 平面不规则 Voronoi（`10k–100k` 格） | 球面测地 Voronoi（`~34k` 格，**与 Sekai 同源**） | 球面测地网 / $S^2$ 图论 | **必须采用纯球面邻接方案**，拒绝平面投影 Delaunay |
| **宜居度模型** | 群落底分 + 河流线性归一化 + 海拔线性扣分 + 良港/湖/河口 | 真实物理量：农垦群落 + 对数径流×干旱灌溉权重 + 冲积平原 + 良港 − 海拔 − 坡度 | 历史地理承载力；降水-灌溉替代律；冲积平原宜居性 | 直接复用 Sekai 权威物理场（高程、坡度、径流、年降水、生物群落），并预留矿产加权位 |
| **聚落间距与分级** | 首都/城镇两轮 2D 四叉树撒点；路网连通度反哺人口再分级 | 宜居度自适应半径测地泊松撒点；无历史时按 `1/40` 容量 + 测地间距选大城 | Christaller (1933) 中心地理论；Zipf (1949) 位序-规模律；Bridson (2007) 泊松盘采样 | **可变半径测地泊松撒点 + 路网中心性/流量反哺城市等级** |
| **城际连边拓扑** | 平面 `Delaunator` → Urquhart 图 | 多源地形代价 Voronoi 邻城图 → 加权 Urquhart + `DETOUR=1.6` 剪枝 | Urquhart (1980)；Toussaint (1980) RNG；Peleg & Schäffer (1989) 图扩张器 (Spanner) | **采纳 Civ Atlas 地形代价邻城图 + 加权 Urquhart + 绕行剪枝** |
| **主干道涌现机制** | ① 首都层先寻路成 `roads`；② 已有边 `0.5×` 复用；③ 穿城 `1:3` 偏好 | ① 大城层先寻路成 `road`；② 已有边 `0.5×` 复用；③ 非城 `2×`；④ 大路覆盖小路自动升格 | Barthélemy (2011) 空间网络；Zipf (1946) / Tobler & Wineburg (1971) 引力模型；Galin et al. (2011) | **两层 Urquhart 骨架 + 复用折扣 + 引力流/介数升格**（无需国家也能自动识别跨区大动脉） |
| **陆路寻路与代价** | 无启发 Dijkstra；`dist² × 宜居 × 绝对海拔 × 复用 × 穿城`（**无坡度、无跨河**） | 球面可采纳 A\*（`hf=0.5`）；`dist × 平方坡度 × 高海拔 × 群落 × 沿河/跨河 × 复用 × 非城` | Tobler (1993) 徒步函数；Herzog (2013, 2014) 轮式车辆平方坡度代价 `1+(s/s_c)²`；Verhagen et al. (2019) | **采用球面可采纳 A\* + Herzog 平方坡度（按 122 km 格距标定）+ 河谷岸行/跨河代价** |
| **平行冗余抑制** | 仅边级精确重合剥离（`getRouteSegments`），可能留平行双轨 | 边重合剥离 + `parallel()` 1-ring 邻域冗余小路剪枝（`1.6×`） | 路网拓扑化简 / 干支融合 | **采纳 `parallel()` 抑制主干旁平行双轨** |
| **海运与内河通航** | **强项**：海路 + 开敞湖提升 + 通航内河（严格沿河道邻接，防跨分水岭） | 海路（近岸分级 + 海冰禁航 + `SEA_VS_LAND=2.5` 海陆竞争）；**无内河通航** | ORBIS 罗马交通成本模型（Scheidel 2014：海运 ≈ 陆运 1/5，内河 ≈ 1/3） | **融合两者**：Civ Atlas 海路与海陆竞争 + Azgaar 通航内河与开敞湖提升 |
| **地形关隘** | 无 | 显式山脊窄垭口检测（`passes.ts`） | 地貌鞍点 / 最小代价通道 bottleneck 识别 | 可低成本附加，既服务主干道咽喉命名，也服务关隘要塞型城镇 |
| **曲线平滑与呈现** | 锐角缓和 + Catmull-Rom（`α=0.1/0.5`）+ 河道蜿蜒复用 | 城/岔口锚定切链 + 3 轮 Chaikin 平滑 + 3D 球面单位向量分块绘制 | Chaikin (1974) 切角细分；纯呈现 LOD 分离原则 | 严格落入 Sekai **纯呈现层**，复现城/岔口严密锚定并接入 `gpu/spherical/overlay.rs` |

---

## 5. Sekai 落地架构建议（严格对齐 `AGENTS.md`）

### 5.1 盘点 Sekai 真值层 T 的现成物理输入

审计当前 `AtlasTerrainSnapshot`（`src/world/natural/atlas_terrain.rs`）与 `SphericalSurfaceSnapshot`（`src/world/spatial/spherical_snapshot.rs`），Sekai 真值层 T **已经完备提供**城市与道路生成所需的全部基础物理场，无需复制或重算任何自然过程：

- **球面图拓扑与精确测地几何**：`SphericalSurfaceSnapshot`（~34,031 格元、每条规范无向边 `SphericalSurfaceEdge` 的大圆中心距 `center_distance`、边长 `length`、格元面积 `area`、单位方向 `site`/`centroid`）。
- **海陆湖与高程**：`AtlasCellFields`（`land_ocean`、`bed_elevation_m`、`exposed_elevation_m`、`ocean_fraction`、`lake_fraction`、`dry_fraction`）与 `AtlasLake`（湖面高程、月入流/出流——天然区分**开敞湖** `outflow > 0` 与**内流闭湖** `outflow == 0`！）。
- **物理河网**：`AtlasRiverSegment`（`from_cell`、`to_cell`、12 月平均流量 `mean_discharge_m3_s`、集水面积 `drainage_area_km2`、Strahler 分级 `strahler_order`、河宽 `width_m`）——比 Azgaar 与 Civ Atlas 的无量纲 `flux` 更具物理口径，可直接用于通航判定（如 `mean_discharge_m3_s` + `strahler_order`）与跨河渡口代价。
- **真实 12 月气候与生物群落**：`GlobalCirculationSnapshot`（12 月气温/降水/海表温，复用 SSOT `SEA_ICE_FREEZING_C = -1.8 °C` 判海冰通航期）+ `potential_biomes()`（Whittaker 9 类潜在植被带）+ `classify_koppen_peel_2007`（14 类 Köppen-Geiger 气候）。
- **地质与未来资源扩展位**：`AtlasTectonicFields`（板块边界/火山影响——可用于避险或火山肥沃土壤加权）以及 `main` 分支正在推进的矿产模块（`src/world/natural/minerals.rs`，未来只需在宜居度/资源锚点里加一个正交加权项即可自然催生矿业城镇与运矿干道）。

### 5.2 推荐的混合管线设计（四阶段，正交解耦）

遵循 Sekai 的“极简哲学 + 单层真值 T + 模块正交”，建议新增平行的**人文地理初态阶段**（例如 `world::settlement` + `generators::settlement`，不侵入自然管线求解器，仅只读消费已验证的 `AtlasTerrainSnapshot`）：

```text
已发布 AtlasTerrainSnapshot（真值层 T：34k 球面网格 + 水体 + 物理河网 + 气候 + 群落）
        │
        ├─ 阶段 1：地理宜居度与聚落网络（Habitat & Settlements）
        │    ├─ 物理宜居度评分（农垦群落 + 干旱加权河水 + 冲积平原 + 良港/河口/湖岸 − 海拔 − 坡度）
        │    ├─ 球面可变半径测地泊松撒点（避开大河河心、每宜居陆块保底）
        │    └─ 港口与水系盆地解析（海港 + 开敞湖泊提升 + 通航内河港）
        │
        ├─ 阶段 2：球面代价邻城图与分层道路生成（Urquhart + Admissible Spherical A*）
        │    ├─ Pass 1（水运）：按最终通航水体构海运+内河邻城图 → Urquhart → 海陆竞争(2.5×) → A*
        │    ├─ Pass 2（主干骨架）：在初步核心枢纽城上构地形邻城图 → 加权 Urquhart + 绕行剪枝 → A*
        │    └─ Pass 3（地方支路）：在全体城镇上构地形邻城图 → 加权 Urquhart + 绕行剪枝 → A* + 平行冗余抑制
        │
        ├─ 阶段 3：引力流主干升格与中心性反哺（Gravity Flow & Hierarchy Closure）
        │    ├─ 在已建成的多式/陆路网络上计算引力模型客流 F_ij ∝ (P_i P_j)^α / C_ij^β
        │    ├─ 按路段累计流量分位自动划分三档：主干大道(Trunk) / 区域干道(Regional) / 地方支路(Local)
        │    └─ 按连通度与过境枢纽度（介数/流量）反哺最终城市人口与层级（大都市 / 区域中心 / 城镇 / 港口 / 关隘镇）
        │
        └─ 阶段 4：真值发布与纯呈现 LOD / UI
             ├─ 真值快照（确定性、带版本与内容指纹）：Settlement[]、Route[]、细胞级路网索引
             └─ 纯呈现层：城/岔口锚定 3 轮球面 Chaikin 平滑 → 复用 gpu/spherical/overlay.rs 双视图（平面+地球仪）绘制
```

#### 为什么“阶段 3：引力流主干升格”对 Sekai 特别关键？

- 纯 Azgaar / Civ Atlas 的做法把“主干道”硬绑定到第一遍的“首都/大城 Urquhart 边”。一旦某座中小城镇恰好卡在**两个大经济区之间的唯一山脉关隘或地峡**上，若它没被选入首批大城，其连接路段在静态层级里可能只算“支路”。
- 引入**引力模型流量分配**（Zipf 1946；Tobler & Wineburg 1971）后，我们在**已经建成的稀疏路网图**（仅几百个节点、几百条边，全对最短路在 Rust 里耗时 `< 1 ms`！）上把所有城对间的引力流累加到对应路段上：
  - 跨大陆走廊、山脉关隘咽喉、大河桥头堡会自动汇聚极高流量，**自然升格为洲际主干道（Trunk）**；
  - 偏远大城之间的死角连线若几乎无沿途客流，则自然降回区域干道；
  - 城市规模受“本地农业承载力 × 路网枢纽流量”共同决定，真正做到**过程成因、无需硬编政治首都也能长出丝绸之路 / 罗马大道级别的主干骨架**。

### 5.3 关键物理尺度适配注意事项（先测后钉）

1. **坡度代价的尺度校准**：Herzog (2013) 的轮式车辆临界坡度 $s_c \approx 8\%\text{–}12\%$（`80–120 m/km`）对应米级实地道路；而 Sekai 真值层 T 的 Voronoi 格距约 `122 km`，相邻格元平均高差被空间平滑了约 20–40 倍（Civ Atlas 因此取 `SLOPE_REF = 2.5 m/km`）。具体值须按 `AGENTS.md`「先测后钉」原则，在 Sekai 固定种子（42、27276201）上实测格间坡度分位数后再钉入 `src/world/`。
2. **通航河道物理阈值**：Azgaar 的 `MIN_NAVIGABLE_FLUX = 100` 是无量纲值；Sekai 拥有真实的 `mean_discharge_m3_s`（m³/s）与 `width_m`（m）。可参照历史木船/内河航运水文基准（如年均流量 `≥ 100–300 m³/s` 且连续河段坡降低于通航上限，具体数值待在 Sekai 4,700+ 条实测河网分布上测量分位后锁定）。
3. **单层真值 T 与细床岸线一致性（`2026-11-03-world-truth-scope-design.md`）**：
   - 城市格元与道路拓扑**只定义在真值层 T**；比 T 更细的街巷、局部桥位属于未解析细节（未来若 Voxim 区域嵌套精化需要，再以 T 上的入境道路方位与等级为边界条件局部生成）。
   - **视觉防穿水检查**：真值层格元中心在混合海岸格中可能落在细床 `B < 0` 的水下！城市视觉锚点与平滑曲线中间点在呈现层应做轻量细床校正（沿干地梯度推回 `B > 0` 且留在原格元内），避免城市图标漂浮在海湾里或陆路切过狭长海湾。

### 5.4 性能预算评估（~34,031 格 Draft / Standard 档）

Sekai 时延红线为 Draft ≤ 1 s、Standard ≤ 3 s。以 Rust 零分配扁平数组实现本方案（典型 `N = 34,031` 格、`M ≈ 400` 城镇、`K ≈ 35` 核心枢纽、`P ≈ 100` 港口）：

| 子步骤 | 算法与复杂度 | Rust 预估耗时（单线程 Release） |
|---|---|---|
| 宜居度 + 海岸 BFS + 边静态地形代价 | 线性扫描 `N` 格与 `2E ≈ 204k` 半边 | `~1–2 ms` |
| 可变半径测地泊松撒点（~400 城） | 400 次受限局部 Dijkstra（平均访问 ~120 格） | `~3–6 ms` |
| 3 次多源 `neighborGraph` + 加权 Urquhart | 3 次全图 Dijkstra（`O(E log V)`）+ 小图三角枚举 | `~8–15 ms` |
| 球面可采纳 A\* 寻路（~60 主干 + ~700 支路 + ~150 水路） | 带时间戳复用 `Finder`，支路平均 5–15 跳 | `~15–35 ms` |
| 平行冗余小路检查 + 引力模型流量分配 | 局部受限 Dijkstra + 400 节点稀疏城图全对最短路 | `~2–5 ms` |
| 3 轮球面 Chaikin 平滑 + GPU 覆盖层实例准备 | 线性遍历 ~3,000–6,000 路段顶点 | `~1–3 ms` |
| **端到端总计** | — | **`~30–66 ms`（< 1 s 预算的 7%）** |

（上述为量级估算；正式落地须按「先测后钉」在 Release 档实测记录。）

### 5.5 渲染与 UI 同步交付路径

- **复用既有 GPU 管线**：`src/gpu/spherical/overlay.rs` 已具备 `GpuMapOverlayInstance`（平面等面积投影）与 `GpuGlobeOverlayInstance`（3D 地球仪），只需扩展线型/颜色分级（主干道实线描边、区域干道细线、支路虚线、水运/航线蓝色点线）及城市圆点/图标实例即可双视图同步清晰呈现，放大不糊。
- **点选同源读数**：点击任一城市或路段时，右侧检视器直接读取真值层 T 的同一份快照——展示城市层级、估算人口、宜居度分项归因（群落/淡水/良港/高程/坡度）、路网连通度与港口状态，以及路段等级、长度（km）、估算通行耗时与过境流量权重。
- **版本与配方身份**：新增阶段纳入版本指纹，旧配方不静默变更。

---

## 6. 开放问题（交用户裁定）

在进入正式设计与编码之前，以下五项设计边界建议由您拍板：

1. **产品作用域（纯地理路网 vs 政治实体前置）**：  
   第一期是否做**纯地理-经济聚落与路网**（不引入国家、国界与历史编年史），让城市等级与主干道完全由自然地理与交通引力涌现？还是希望同步预留/规划国家首都层？
2. **主干道涌现策略**：  
   - **选项 A（稳健极简）**：两层 Urquhart（核心枢纽城间 = 主干道，全部城镇间 = 支路）+ 复用五折 + 平行去重（Azgaar + Civ Atlas 核心）。  
   - **选项 B（推荐：流量驱动真主干）**：在选项 A 构网基础上，增加**引力模型客流分配**，按真实过境流量动态分级为三档（洲际主干 / 区域干道 / 地方支路）并反哺枢纽城市等级。
3. **水运（海运 + 通航内河）的交付节奏**：  
   第一期是一并交付「陆路主干/支路 + 海岸航线 + 通航内河」，还是先交付陆路系统与 UI 验收、第二期再接水运与关隘？
4. **与 `main` 在研矿产模块的耦合方式**：  
   当前 `main` 分支已有未提交的矿产生成雏形。您希望城市与道路模块先仅依赖已合并的自然地形/气候/水文，待矿产合入后再作为可选加权因子接入，还是本轮就预留资源锚点接口？
5. **许可与实现规范**：  
   算法在 Rust 中从零干净重写（不直接搬运 TS 代码）：Azgaar 属 MIT 许可，Civ Atlas 属 AGPL-3.0-only（本项目已于 2026-11-01 确认地形模块的 AGPL 路线）。城市与道路模块若参考 Civ Atlas 的球面邻城图与平行去重思路，建议在规格与文件头如实标注思想出处与学术文献背书。

---

## 7. 每项承重技术的出处

- **Urquhart 图与相对邻域空间路网**：Urquhart, R. B. (1980), "Algorithms for computation of relative neighbourhood graph", *Electronics Letters* 16(14), 556–557; Toussaint, G. T. (1980), "The relative neighbourhood graph of a finite planar set", *Pattern Recognition* 12(4), 261–268; Andrade, D. V. & de Figueiredo, L. H. (2001), "Good approximations for the relative neighborhood graph", *Proc. 13th CCCG*, 25–28.
- **图扩张器（Spanner）与绕行剪枝**：Peleg, D. & Schäffer, A. A. (1989), "Graph spanners", *Journal of Graph Theory* 13(1), 99–116; Barthélemy, M. (2011), "Spatial networks", *Physics Reports* 499(1–3), 1–101.
- **地形坡度与历史最小代价路网**：Tobler, W. (1993), "Three presentations on geographical analysis and modeling", *NCGIA Technical Report* 93-1; Minetti, A. E. et al. (2002), "Energy cost of walking and running at extreme uphill and downhill slopes", *J. Appl. Physiol.* 93(3), 1039–1046; Herzog, I. (2013), "The potential and limits of optimal path analysis", in *Computational Approaches to Archaeological Spaces*, 179–211; Herzog, I. (2014), "Least-cost paths — some methodological issues", *Internet Archaeology* 36; Verhagen, P., Nuninger, L. & Groenhuijzen, M. R. (2019), *Finding the Limits of the Limes*, Springer.
- **前现代陆运/内河/海运成本比**：Scheidel, W. (2014), "The shape of the Roman world: modelling imperial connectivity", *Journal of Roman Archaeology* 27, 7–32（ORBIS Stanford Geospatial Network Model）.
- **中心地理论、位序-规模律、引力模型与自适应泊松采样**：Christaller, W. (1933), *Die zentralen Orte in Süddeutschland*; Zipf, G. K. (1946), "The $P_1 P_2 / D$ hypothesis: on the intercity movement of persons", *American Sociological Review* 11(6), 677–686; Zipf, G. K. (1949), *Human Behavior and the Principle of Least Effort*; Tobler, W. & Wineburg, S. (1971), "A Cappadocian speculation", *Nature* 231, 39–41; Bridson, R. (2007), "Fast Poisson disk sampling in arbitrary dimensions", *SIGGRAPH Sketches*; Galin, E., Peytavie, A., Guérin, E. & Beneš, B. (2011), "Authoring hierarchical road networks", *Computer Graphics Forum* 30(7), 2021–2030.
- **路径曲线平滑**：Chaikin, G. M. (1974), "An algorithm for high-speed curve generation", *Computer Graphics and Image Processing* 3(4), 346–349; Catmull, E. & Rom, R. (1974), "A class of local interpolating splines", in *Computer Aided Geometric Design*, 317–326.
- **开源工业参考实现**：
  - `Azgaar/Fantasy-Map-Generator` @ `d28e477`（MIT）：`routes-generator.ts`、`burgs-generator.ts`、`population-generator.ts`、`trade-routes.ts`、`path-utils.ts`、`docs/prd/navigable-river-routes.md`。
  - `guaner-334/civ-atlas` @ `4b66a21`（AGPL-3.0-only）：`src/gen/civ/routes.ts`、`habitat.ts`、`regions.ts`、`passes.ts`、`render/civ/routes.ts`、`render/globeLines.ts`。

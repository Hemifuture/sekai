# Atlas 快速诊断气候（`DiagnosticSeasonalV1`）设计规格

日期：2026-11-30
状态：阶段 15（R2.1 终审收口：完成第二轮与第三轮双代理审核全部必须项，修复 Bolton LCL 海平面基准与海洋蒸发地表净辐射上限，完成 3 种子 Release 复测；第二步海岸分级待用户确认后推进）。
上位：`AGENTS.md`「产品边界：最终态与科学近似」「出处纪律」「验收纪律」；`2026-11-03-world-truth-scope-design.md`（单层真值、纯呈现 LOD）。

## 1. 目标与档位分工

Sekai 是面向游戏的幻想世界地图生成器，产品是可复现、可检查、可解释、可演化的最终当前态。本规格将 Atlas 气候求解按档位正交分层，**不删去 C2，也不修改旧 Formation / Foundation 路径**：

| Atlas 档位 | 气候模型身份（`ClimateModelProfile`） | 求解网格 | 定位 |
|---|---|---|---|
| **草稿（Draft）** | `DiagnosticSeasonalV1` | Atlas 来源 Voronoi 格网直算 | 日常交互抽图、快速预览 |
| **标准（Standard）** | `DiagnosticSeasonalV1` | Atlas 来源 Voronoi 格网直算 | 默认成品地图 |
| **高（High）** | `C2LayeredV1` | 立方球面分辨率 48（13,824 格） | 离线高拟真流体气候与 Voxim 精算导出 |

`DiagnosticSeasonalV1` 直接在 Atlas 来源格网（默认约 34,031 格，平均格距约 122 km）上求解，跳过立方球 `ClimateWorkDomainBuilder` 与气候边细床采样。求解核拆分为五个正交算子模块（`topology` / `ocean` / `ebm` / `wind` / `moisture`），便于后续向气候–地形双向耦合或更高阶海洋环流演化。

## 2. 物理过程、方程与出处（R2.1 修订）

全部物理常量与结果相关上限/求解器参数归口 `src/world/natural/global_circulation.rs`（DRY / SSOT）并全部进入 `diagnostic_seasonal_model_fingerprint`（`v4`），无未引出处经验高斯、无未入指纹硬编码限幅，也无事后直方图修形。

### 2.1 Stommel 风驱海洋环流与离散无散海洋热输运（`ocean.rs`）

- 在已发布海洋单元上以陆地 Dirichlet 边界 $\psi = 0$ 求解 Stommel (1948) 正压涡度方程（Vallis 2017 §14.1.2）：
  $$-r \nabla^2 \psi - \beta \frac{\partial \psi}{\partial x} = -\frac{1}{\rho_w H_{\text{gyre}}} (\nabla \times \boldsymbol{\tau})_z$$
  其中风应力 $\boldsymbol{\tau}$ 复用 Large & Yeager (2004) SSOT `neutral_surface_momentum_transfer_velocity_m_s`；底摩擦 `DIAGNOSTIC_STOMMEL_BOTTOM_FRICTION_S_INV`（$1/(5\,\text{days})$）对应西边界层宽 $\delta_S = r/\beta \approx 145\,\text{km}$，与 122 km 来源格距匹配；风驱温跃层深度 `DIAGNOSTIC_STOMMEL_GYRE_DEPTH_M` 取上层风驱环流尺度 200 m（Vallis 2017 §14.1）。
- **严格离散无散海洋热通量**：将 $\psi$ 插值到 Voronoi 顶点并令所有邻接陆地的顶点 $\psi_v \equiv 0$，边热通量取 $C_{\text{mix}}(\psi_{v_{\text{start}}} - \psi_{v_{\text{end}}})$。该通量在每个单元环路严格相消（$\mathcal{A}_{\text{oc}}\mathbf{1} = 0$ 且 $\mathbf{1}^T \mathcal{A}_{\text{oc}} = 0$），在岸线处严格为零，自然形成暖西边界流与冷东边界流而不破坏全球能量守恒。
- **地转海面高度异常与表层洋流**：地转 SSH 异常 $\eta = (f/g)\psi$（Vallis 2017 §2.12，不再填伪零）；逐月表层洋流由年均地转环流 $\hat{\mathbf{r}} \times \nabla\psi$ 叠加当月混合层均值风驱 Ekman 漂流（`DIAGNOSTIC_OCEAN_EKMAN_DRIFT_RATIO`、`DIAGNOSTIC_OCEAN_EKMAN_DEFLECTION_RAD`）构成，已发布陆地严格归零。

### 2.2 严格收敛的周期傅里叶季节能量平衡与冰雪反照率反馈（`ebm.rs`）

- 求解二维周期 12 月海平面等效温度 $T_{sl}(t)$ 的球面能量平衡（North 1975；North & Coakley 1979；North, Cahalan & Coakley 1981；North, Mengel & Short 1983）：
  $$C_i \frac{\partial T_{sl,i}}{\partial t} + B_i (T_{sl,i} - T_{\text{eq,ann},i}) - \frac{1}{A_i}\sum_{j \in \mathcal{N}(i)} D_{\text{atm}} R^2 \frac{L_{ij}}{d_{ij}}(T_{sl,j} - T_{sl,i}) + (\mathcal{A}_{\text{oc}} T_{sl})_i = \text{ASR}_i(t) - \text{ASR}_{\text{ann},i}$$
- **大气热扩散与海洋热输运分工**：因显式解析了 Stommel 海洋热输运，大气扩散系数 `DIAGNOSTIC_EBM_MERIDIONAL_DIFFUSIVITY_W_M2_K` 取 North (1975) Table 1 的大气份额（Trenberth & Caron 2001）。
- **热容量与海冰隔热**：$C_{\text{air}}$ 与 $C_{\text{mix}}$ 直接从 `ClimateLayerLayout::canonical(DiagnosticSeasonalV1)` 读取（消除与 C2 布局的 SSOT 漂移）；结冰海面按 SSOT `sea_ice_heat_exchange_fraction()` 衰减海洋热容量。
- **常年冰雪反照率反馈**：年均模 $k=0$ 执行 `DIAGNOSTIC_ALBEDO_PICARD_PASSES = 3` 轮确定性 Picard 迭代，按 Sellers (1969) / North (1975) 跨越 `-2 °C..-12 °C`（`DIAGNOSTIC_SNOW_ICE_ALBEDO_ONSET_C` / `FULL_C`）线性过渡至 SSOT `P4_SEA_ICE_SURFACE_ALBEDO`（Perovich et al. 2002）。
- **傅里叶求解与强制收敛**：年均模 $k=0$（实数非对称 M 矩阵）与季节谐波 $k=1\dots 6$（复数系统，Rayon 并行）全部经二层 Galerkin 聚合预条件 BiCGSTAB（van der Vorst 1992）求解，并直接校验真实非预条件相对残差 $\le 10^{-7}$（`DIAGNOSTIC_LINEAR_RELATIVE_TOLERANCE`），未收敛即报错，绝不静默发布。
- **物理一致的逐月 OLR**：复用 SSOT `linearized_outgoing_longwave_w_m2(ASR_ann, T_eq_ann, T_sl(m))`，使用与 EBM 算子完全一致的 $B_i = \text{gray\_longwave\_slope\_w\_m2\_k}(T_{\text{eq,ann},i})$，消除把储热项折入 OLR 的伪影，年均全球 TOA 净辐射闭合至 $< 10^{-7}\,\text{W m}^{-2}$。近地面气温施加 U.S. Standard Atmosphere (1976) 递减率 $-\Gamma z$；SST 受海水冰点 `LIQUID_MIXED_LAYER_MIN_C` 约束，不再跨越陆地扩散。

### 2.3 三圈行星风带、Lindzen–Nigam 热力季风与连续赤道热成风（`wind.rs`）

- **三圈行星风带与极地锁锚**：采用 $\cos^2\phi$ 热带包络施加季节 ITCZ 偏移 $\phi_{\text{eff}} = \phi - 0.5\delta(m)\cos^2\phi$（Vallis 2017 §14），保持极地东风带锚定两极；风速峰值取自 Peixoto & Oort (1992) Fig. 7.13 与 Holton & Hakim (2013) §10。
- **季节偏离驱动的 Lindzen–Nigam / Held–Suarez 季风**：先求面积加权纬向季节异常 $\tilde{T}_{sl}(m) = (T_{sl}(m) - \bar{T}_{sl}) - [T_{sl}(m) - \bar{T}_{sl}](\phi)$，仅以**季节性海陆热力反差**驱动季风（既避免对行星经向梯度的重复计数，也消除无雪陆地反照率高于海洋导致的赤道大陆虚构年均冷高压偏置，完整保留费雷尔极向气流与热带季风向岸辐合）：
  $$\mathbf{u}_{\text{mon}} = \frac{g H_T}{T_K (\epsilon^2 + f^2)}\Big(\epsilon \nabla \tilde{T}_{sl} - f (\hat{\mathbf{k}} \times \nabla \tilde{T}_{sl})\Big)$$
  其中有效热力边界层厚度 $H_T = \tfrac{1}{2}(1 - \sigma_b) H_{\text{atm}}$ 复用 SSOT `HELD_SUAREZ_BOUNDARY_LAYER_TOP_SIGMA` 与 `ATMOSPHERE_COLUMN_DEPTH_M`，边界层瑞利摩擦率 `DIAGNOSTIC_MONSOON_RAYLEIGH_FRICTION_S_INV` 复用 SSOT `HELD_SUAREZ_SURFACE_FRICTION_RATE_S_INV`（Held & Suarez 1994，$\epsilon^{-1} = 1\,\text{day}$）。同时由静力关系 $h' = -(H_T / T_K) \tilde{T}_{sl}$ 发布真实下层大气位势高度异常（不再填伪零）。
- **连续奇对称热成风切变（供 Voxim 站点 Eady 增长率）**：采用 Gill (1980) 摩擦阻尼赤道正则形式（Holton & Hakim 2013 §3.4）：
  $$\Delta \mathbf{u}_{\text{thermal}} = \frac{g\,\Delta z}{T_K}\frac{f}{f^2 + f_0^2}(\hat{\mathbf{k}} \times \nabla T_{sl}), \qquad f_0 = 2\Omega \sin 10^\circ$$
  层中心距 $\Delta z$ 直接读取 `ClimateLayerLayout`；该公式在赤道光滑过零、无符号跳变，满足 `upper_wind = near + shear` 精确 `f32` 恒等。站点 Eady 增长率继续调用同一生产算子 `eady_growth_rate_per_day`（Lindzen & Farrell 1980）。

### 2.4 精确切线 Semismooth Newton 保守水汽输运、辐合抬升与 Budyko–Fu 精确闭合（`moisture.rs` & `runoff.rs`）

- **零纬度高斯经验因子，斜压加权与地形阻隔涡动扩散**：完全移除初版纬度高斯降水乘子。在 Voronoi 格网上以精确切线 Semismooth Newton（Hintermüller, Ito & Kunisch 2002）+ 不精确牛顿容差（Eisenstat & Walker 1996）+ 二层 BiCGSTAB 求解迎风平流与瞬变涡动扩散的保守有限体积水汽平衡。边扩散导度按中纬斜压性 $\sin^2(2\phi)$ 与水汽标高地形阻隔 $\exp(-|\Delta z| / H_w)$（$H_w = M_q / \rho_0$）对称加权，严格保持全球质量守恒。系数 `DIAGNOSTIC_EDDY_MOISTURE_DIFFUSIVITY_M2_S` 取 $4.0 \times 10^5\,\text{m}^2\,\text{s}^{-1}$：Peixoto & Oort (1992 §12.3) 给出风暴轴核心总瞬变涡动扩散率约 $1\text{–}3 \times 10^6\,\text{m}^2\,\text{s}^{-1}$，但 122 km 来源格网上的一阶迎风数值扩散 $D_{\text{num}} \approx \tfrac{1}{2}|\mathbf{u}|\Delta x \approx 3\text{–}5 \times 10^5\,\text{m}^2\,\text{s}^{-1}$ 已提供相当量级的混合；实测取 $4.0 \times 10^5$ 既维持中纬向极水汽输送，又避免抹平山脉背风面雨影。
- **地表净辐射受限的海洋蒸发与陆面 Budyko–Fu 精确逐格闭合**：海洋蒸发复用 Large & Pond (1982) `BULK_MOISTURE_TRANSFER_COEFFICIENT`、Fairall et al. (2003) COARE 海水活度 `SEAWATER_SATURATION_VAPOR_PRESSURE_FRACTION` 与 Esbensen & Reynolds (1981) 月均风速下界 `DIAGNOSTIC_MONTHLY_MEAN_WIND_FLOOR_M_S`，并受与陆面 PET 同源的 SSOT 地表净辐射函数 `surface_net_radiation_w_m2`（Wild et al. 2015）与 Priestley & Taylor (1972) 辐射能量上限 `DIAGNOSTIC_PRIESTLEY_TAYLOR_ALPHA * max(R_net_m, R_net_ann) / L_v` 约束（**不乘** `moisture_scale`，确保即便 `+30 K` 且 `moisture = 2.5` 极端设定下海洋潜热也不越出可用地表净辐射）。陆面采用 Priestley & Taylor (1972) 平衡潜在蒸散及 Budyko (1974) / Fu (1981) 曲线（Zhang et al. 2004，$\omega = 2.6$）；求解核对凹函数 `budyko_fu_evaporation_and_slope` 与凸凝结项全部实施精确切线牛顿线性化（严格保持 M 矩阵与非负右端项），`runoff.rs` 对 `DiagnosticSeasonalV1` 复用同一 `priestley_taylor_pet_mm_day` 与 `budyko_fu_evaporation_fraction`，使全球 `E == P` 闭合至 $\sim 10^{-9}\text{–}10^{-10}$ 且含沿海混合格的气候–径流陆地账本 $E_{\text{land}} + R = f_{\text{dry}} P$ 精确闭合至 $\sim 10^{-10}$。
- **四项协同凝结与海平面基准 Bolton-LCL 地形雨漂移**：
  - 边界层辐合抬升凝结（ITCZ / 季风槽主源）：由有限体积水平风散度得 $w_{\text{conv}} = H_{\text{BL}} \max(0, -\nabla \cdot \mathbf{u})$（$H_{\text{BL}} = (1 - \sigma_b) H_{\text{atm}}$，Kuo 1965；Lindzen & Nigam 1987；Holton & Hakim 2013 §2.5），凝结通量 $\rho_0 w_{\text{conv}} \cdot \text{RH} \cdot q$；
  - 光滑整层相对湿度次网格凝结：$\text{RH}^{p} / \tau_{\text{res}}$（`p = DIAGNOSTIC_COLUMN_RH_PRECIP_EXPONENT`），是以 Bretherton, Peters & Back (2004) 整层水汽–降水非线性递增规律（原文为指数经验律）与 Trenberth (1998) 8.5 天周转时间为物理动机的光滑多项式近似代理，消除硬阈值 $\text{RH}_0 = 0.45$ 造成的大面积 `< 10 mm/yr` 死寂荒漠；
  - 大尺度饱和凝结：直接复用 SSOT `P4_LARGE_SCALE_CONDENSATION_RELATIVE_HUMIDITY`（0.70）与 `P4_LARGE_SCALE_CONDENSATION_RELAXATION_SECONDS`（4 h，Molteni 2003）；
  - 海平面基准 Bolton-LCL 地形凝结与水凝物漂移：复用抽离为 SSOT 的 `bolton_lcl_height_m`（Bolton 1980），以**未经地形递减冷却的海平面等效气块温度 `T_sl`** 与守恒比湿 `q` 计算海平面以上的抬升凝结海拔 $z_{\text{LCL,sl}}$，再与绝对海拔抬升段 $[z_{\text{base}}, z_{\text{base}} + \Delta z_{\text{cell}}]$ 比较饱和比例（避免重复计入地形冷却，且不因 122 km 格元单格抬升不足而坍缩）；随后按 Smith & Barstad (2004, Table 1) 转换与沉降时标 $\tau_c + \tau_f = 2{,}000\,\text{s}$ 做保守迎风沉降平流，保持 $\sum A_i P_{\text{oro},i} = \sum A_i S_{\text{oro},i}$ 严格守恒。

## 3. 产物身份、诚实报告与实测数据（先测后钉）

- **版本与身份**：`ATLAS_CURRENT_VERSION` 升至 `16`（阶段 16 修订 `ocean-gyre-circulation-fraction` 诊断评估器；气候求解核指纹 `diagnostic_seasonal_model_fingerprint` 保持 `v4` 不变并哈希全部物理常数、布局、风速/切变/洋流/SSH 限幅及求解器迭代/容差参数）；`ClimateLayerLayout::for_profile(DiagnosticSeasonalV1)` 删除未使用的 6 天交换条目。
- **诚实求解与账本报告**：`ClimateSolveReport` 记录真实 Krylov 迭代次数（取消 `.max(1)` 掩盖）、Newton 外层轮次与最大真实相对残差（线性求解严格校验真实相对残差 $\le \text{tol}$，取消 `10×` 放宽，且快照校验强制 `linear_iterations > 0`）；`ClimateBudgetReport` 写入实测水分与能量闭合相对误差并强制满足 `< 1e-6` / `< 1e-5` 门禁。
- **站点气候导出 V2**：`SiteClimatologyInputs::climate_spacing_m()` 作为唯一事实源同时驱动 `SiteFootprint::new` 与 `recommend_site_anchors`，并校验 `source.climate_profile == inputs.climate.profile()`。
- **质量评估器（阶段 16 修订）**：`evaluate_diagnostic_climate_quality_for_atlas_cancellable` 核查全部 23 项适用指标（仅跳过 C2 专属温跃层与立方球接缝指标）。其中 `ocean-gyre-circulation-fraction` 改用基于球面离散 Stokes 定理径向涡度与副热带纬向风切变的 `subtropical_gyre_circulation`（Sverdrup 1947；Stommel 1948；Vallis 2017 §14.1.2）：逐月逐半球检查副热带海洋（`15°–45°`）反气旋涡度面积占比（$\zeta_r \cdot \operatorname{sign}(\phi) < 0$，占比 $\ge 55\%$）以及赤道侧西向流（`10°–25°`）与中纬东向回流（`35°–55°`）并存；修复旧 `basin_gyre_circulation` 在全球连通大洋上将环流轴坍缩至极点（`±75°..±89°`）、导致东西两支互相抵消而误报 `0.0–0.125` 的几何缺陷，同时严格拒绝均匀环境流与刚体东西向旋转。

### 同机 Release 实测（阶段 15，34,031 来源格）

| 指标 | Seed 42 (Draft) | Seed 27276201 (Standard) | Seed 1 (Draft) |
|---|---|---|---|
| 诊断气候耗时 / 总生成耗时 | **1.93 s** / 6.62 s（海岸占 3.29 s） | ~1.9 s / **5.56 s** | ~1.9 s / **5.42 s** |
| Krylov 迭代 / 最大真实相对残差 | 603 / `9.99e-8` | 603 / `9.73e-8` | 613 / `9.97e-8` |
| ASR / OLR / **TOA 净辐射** | 228.99 / 228.99 / **`-1.38e-8 W/m²`** | 229.08 / 229.08 / **`+0.00000 W/m²`** | 230.69 / 230.69 / **`-0.00000 W/m²`** |
| 行星反照率 / 80–90°N OLR (Jan / Jul) | 0.339 / 107.1 / 127.7 W/m² | 0.332 / 116.0 / 134.3 W/m² | 0.330 / 111.2 / 130.7 W/m² |
| 全球 E = P / 相对不平衡 | 2.502 mm/day / **`6.92e-9`** | 2.329 mm/day / **`1.82e-10`** | 2.455 mm/day / **`1.73e-9`** |
| **纯干格元气候–径流账本相对差** | **`1.01e-10`** | **`3.34e-11`** | **`8.00e-11`** |
| 海平面年均温（赤道 / 极地 / ΔT） | +25.3 °C / −16.0 °C / **41.3 K** | +23.8 °C / −11.8 °C / **35.5 K** | +24.7 °C / −12.7 °C / **37.3 K** |
| 40–60° 季节振幅（陆 / 海） | **16.1 K / 5.4 K** | **14.8 K / 4.5 K** | **17.9 K / 4.8 K** |
| 月非纬向季风动能占比（Jan / Jul） | **16.4% / 15.1%** | **16.8% / 15.0%** | **18.4% / 16.6%** |
| 40–50° 费雷尔经向风（N / S） | **+1.56 / −1.56 m/s** | **+1.56 / −1.56 m/s** | **+1.56 / −1.56 m/s** |
| 赤道相邻热成风切变最大跳变 | **5.02 m/s** | **5.62 m/s** | **8.00 m/s** |
| 最大地转 SSH 异常 | **0.720 m** | **1.205 m** | **1.263 m** |
| 陆地降水（均 / p25 / p50 / p95） | **877 / 84 / 423 / 3,339 mm/yr** | **996 / 117 / 589 / 3,203 mm/yr** | **857 / 71 / 354 / 3,190 mm/yr** |
| 热带陆地降水（`\|lat\| <= 15°`） | **2,272 mm/yr** | **1,911 mm/yr** | **2,049 mm/yr** |
| 极干（`< 10`） / 干旱（`< 250 mm/yr`）占比 | **8.6% / 40.3%** | **5.9% / 34.8%** | **8.4% / 44.3%** |
| 地形雨占比 / 地形响应 / 背风雨影干燥度 | 10.3% / **0.037** / **0.115** | 9.6% / **0.038** / **0.133** | 5.4% / **0.018** / **0.056** |
| 河流条数 / Whittaker 外推占比 | 4,750 条 / 19.4% | 5,742 条 / 18.3% | 4,659 条 / 18.8% |
| 潜在植被带（苔原 / 热带雨林 / 副热带荒漠） | 12.0% / **9.5%** / 11.3%（9 类齐全） | 10.5% / **11.6%** / 11.5%（9 类齐全） | 12.8% / **12.0%** / 14.6%（9 类齐全） |
| 23 项气候质量门 | 22/23 Pass（单盆地洋流软指标 1 条） | **23/23 全部 Pass** | 22/23 Pass（地形响应仍 Pass） |

## 4. UI 接入与验收步骤

- 左侧面板「气候工作质量」与「来源、尺度与已解析范围」摘要清晰区分 `快速诊断气候 · 来源格直算` 与 `C2 流体精算 · 每面 48 × 48`。
- 启动 `cargo run --release --bin sekai`，经「文件 → 新建」选择 Civ Atlas：
  1. 选「草稿」与「标准」（种子 42 / 27276201）重建，核对耗时与质量摘要；
  2. 切换年均气温、逐月气温、年降水、盛行风、洋流、潜在自然植被带与逐月汇流，核对海陆季风反转、暖西边界流/冷东边界流、极地苔原/寒温带林/荒漠/雨林与山地雨影；
  3. 展开「站点气候」，使用推荐锚点并导出 JSON，确认标明 `climate_profile: "diagnostic_seasonal_v1"`、格距约 122 km、热成风引导风与 Eady 增长率合理；
  4. 切至「高」档确认 C2 流体路径保持不变。

## 5. 每项承重技术的出处

- **辐射、冰雪反照率与二维周期季节能量平衡**：Budyko (1969), *Tellus* 21, 611–619；Sellers (1969), *J. Appl. Meteorol.* 8, 392–400；North (1975), *J. Atmos. Sci.* 32, 2033–2043；North & Coakley (1979), *J. Atmos. Sci.* 36, 1189–1204；North, Cahalan & Coakley (1981), *Rev. Geophys.* 19, 91–121；North, Mengel & Short (1983), *J. Geophys. Res.* 88, 6576–6586；Trenberth & Caron (2001), *J. Climate* 14, 3433–3443；Perovich et al. (2002), *J. Geophys. Res.* 107；Wild et al. (2015), *Clim. Dyn.* 44。
- **风驱海洋环流与表层漂流**：Stommel (1948), *Trans. AGU* 29(2), 202–206；Large & Yeager (2004), NCAR/TN-460+STR；Vallis (2017), *Atmospheric and Oceanic Fluid Dynamics* (2nd ed.), §2.12 & §14.1。
- **三圈风带、热力季风、热成风与 Eady 增长率**：Gill (1980), *Q. J. R. Meteorol. Soc.* 106, 447–462；Lindzen & Farrell (1980), *J. Atmos. Sci.* 37(7), 1648–1654；Lindzen & Nigam (1987), *J. Atmos. Sci.* 44, 2418–2436；Peixoto & Oort (1992), *Physics of Climate*；Held & Suarez (1994), *Bull. Amer. Meteorol. Soc.* 75, 1825–1830；Holton & Hakim (2013), *An Introduction to Dynamic Meteorology* (5th ed.), §3.4 & §10。
- **水汽输运、凝结、地形降水与陆面蒸散**：Kuo (1965), *J. Atmos. Sci.* 22, 40–63；Priestley & Taylor (1972), *Mon. Wea. Rev.* 100, 81–92；Budyko (1974), *Climate and Life*；Bolton (1980), *Mon. Wea. Rev.* 108, 1046–1053；Esbensen & Reynolds (1981), *J. Phys. Oceanogr.* 11, 457–465；Fu (1981), *Sci. Atmos. Sin.* 5, 23–31；Large & Pond (1982), *J. Phys. Oceanogr.* 12, 464–482；Trenberth (1998), *J. Climate* 11, 3076–3096；LeVeque (2002), *Finite Volume Methods for Hyperbolic Problems*；Fairall et al. (2003), *J. Climate* 16, 571–591；Molteni (2003), *Clim. Dyn.* 20, 175–191；Bretherton, Peters & Back (2004), *J. Climate* 17, 1517–1528；Smith & Barstad (2004), *J. Atmos. Sci.* 61, 1377–1391；Zhang et al. (2004), *Water Resour. Res.* 40, W02502。
- **线性与半光滑求解器**：van der Vorst (1992), *SIAM J. Sci. Stat. Comput.* 13, 631–644（BiCGSTAB）；Eisenstat & Walker (1996), *SIAM J. Optim.* 6, 377–399（不精确牛顿）；Hintermüller, Ito & Kunisch (2002), *SIAM J. Optim.* 13, 865–888（半光滑牛顿 / 原始对偶有效集）。
- **潜在植被带与最陡下降汇流**：Whittaker (1975) / Ricklefs (2008) / Navarro et al. (2025)；O'Callaghan & Mark (1984)。

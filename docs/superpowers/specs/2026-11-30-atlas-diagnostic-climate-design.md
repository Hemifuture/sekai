# Atlas 快速诊断气候（`DiagnosticSeasonalV1`）设计规格

日期：2026-11-30
状态：阶段 13（R1 修订落地：响应双代理内核审查全部 P0 与高杠杆 P1 项，完成实测验证；第二步海岸分级待确认后推进）。
上位：`AGENTS.md`「产品边界：最终态与科学近似」「出处纪律」「验收纪律」；`2026-11-03-world-truth-scope-design.md`（单层真值、纯呈现 LOD）。

## 1. 目标与档位分工

Sekai 是面向游戏的幻想世界地图生成器，产品是可复现、可检查、可解释、可演化的最终当前态。本规格将 Atlas 气候求解按档位正交分层，**不删去 C2，也不修改旧 Formation / Foundation 路径**：

| Atlas 档位 | 气候模型身份（`ClimateModelProfile`） | 求解网格 | 定位 |
|---|---|---|---|
| **草稿（Draft）** | `DiagnosticSeasonalV1` | Atlas 来源 Voronoi 格网直算 | 日常交互抽图、快速预览 |
| **标准（Standard）** | `DiagnosticSeasonalV1` | Atlas 来源 Voronoi 格网直算 | 默认成品地图 |
| **高（High）** | `C2LayeredV1` | 立方球面分辨率 48（13,824 格） | 离线高拟真流体气候与 Voxim 精算导出 |

`DiagnosticSeasonalV1` 直接在 Atlas 来源格网（默认约 34,031 格，平均格距约 122 km）上求解，跳过立方球 `ClimateWorkDomainBuilder` 与气候边细床采样。求解核拆分为五个正交算子模块（`topology` / `ocean` / `ebm` / `wind` / `moisture`），便于后续向气候–地形双向耦合或更高阶海洋环流演化。

## 2. 物理过程、方程与出处（R1 修订）

全部物理常量归口 `src/world/natural/global_circulation.rs`（DRY / SSOT）并全部进入 `diagnostic_seasonal_model_fingerprint`（`v2`），无未引出处经验高斯或事后直方图修形。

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
- **纬向异常驱动的 Lindzen–Nigam / Held–Suarez 季风**：先求面积加权纬向均温 $[T_{sl}](\phi)$，仅以**纬向热力异常** $T'_{sl} = T_{sl} - [T_{sl}](\phi)$ 驱动季风（消除对行星经向梯度的重复计数，完整保留费雷尔极向气流）：
  $$\mathbf{u}_{\text{mon}} = \frac{g H_T}{T_K (\epsilon^2 + f^2)}\Big(\epsilon \nabla T'_{sl} - f (\hat{\mathbf{k}} \times \nabla T'_{sl})\Big)$$
  其中有效热力边界层厚度 $H_T = \tfrac{1}{2}(1 - \sigma_b) H_{\text{atm}}$ 复用 SSOT `HELD_SUAREZ_BOUNDARY_LAYER_TOP_SIGMA` 与 `ATMOSPHERE_COLUMN_DEPTH_M`，阻尼率 `DIAGNOSTIC_MONSOON_RAYLEIGH_FRICTION_S_INV` 取 Lindzen & Nigam (1987) Table 1（$\epsilon^{-1} = 0.5\,\text{day}$）。同时由静力关系 $h' = -(H_T / T_K) T'_{sl}$ 发布真实下层大气位势高度异常（不再填伪零）。
- **连续奇对称热成风切变（供 Voxim 站点 Eady 增长率）**：采用 Gill (1980) 摩擦阻尼赤道正则形式（Holton & Hakim 2013 §3.4）：
  $$\Delta \mathbf{u}_{\text{thermal}} = \frac{g\,\Delta z}{T_K}\frac{f}{f^2 + f_0^2}(\hat{\mathbf{k}} \times \nabla T_{sl}), \qquad f_0 = 2\Omega \sin 10^\circ$$
  层中心距 $\Delta z$ 直接读取 `ClimateLayerLayout`；该公式在赤道光滑过零、无符号跳变，满足 `upper_wind = near + shear` 精确 `f32` 恒等。站点 Eady 增长率继续调用同一生产算子 `eady_growth_rate_per_day`（Lindzen & Farrell 1980）。

### 2.4 Semismooth Newton 保守水汽输运、Bolton-LCL 地形雨与 Budyko–Fu 蒸散/径流（`moisture.rs` & `runoff.rs`）

- **零纬度高斯经验因子**：完全移除初版纬度高斯降水乘子。在 Voronoi 格网上以 Semismooth Newton（Hintermüller, Ito & Kunisch 2002）+ 不精确牛顿容差（Eisenstat & Walker 1996）+ 二层 BiCGSTAB 求解迎风平流与中纬瞬变涡动扩散（`DIAGNOSTIC_EDDY_MOISTURE_DIFFUSIVITY_M2_S`，Peixoto & Oort 1992 §12.3）的保守有限体积水汽平衡。
- **海洋蒸发与陆面 Budyko–Fu 闭合**：海洋蒸发复用 Large & Pond (1982) `BULK_MOISTURE_TRANSFER_COEFFICIENT`、Fairall et al. (2003) COARE 海水活度 `SEAWATER_SATURATION_VAPOR_PRESSURE_FRACTION` 与 Esbensen & Reynolds (1981) 月均风速下界 `DIAGNOSTIC_MONTHLY_MEAN_WIND_FLOOR_M_S`。陆面采用 Priestley & Taylor (1972) 平衡潜在蒸散（Wild et al. 2015 地表净辐射与 Stefan–Boltzmann 长波缩放）及 Budyko (1974) / Fu (1981) 曲线（Zhang et al. 2004，$\omega = 2.6$）；`runoff.rs` 对 `DiagnosticSeasonalV1` 复用同一 `priestley_taylor_pet_mm_day` 与 `budyko_fu_evaporation_fraction`，保证陆地逐格 $E_{\text{land}} + R = f_{\text{dry}} P$ 精确闭合且荒漠不虚生大河。
- **凝结与地形雨漂移**：
  - 次网格对流/锋面凝结：仅在 $\text{RH} > 0.45$（Sundqvist 1978）启动，按 $(1 - \text{RH}_0)$ 归一化至 Trenberth (1998) 8.5 天周转时间；
  - 大尺度饱和凝结：直接复用 SSOT `P4_LARGE_SCALE_CONDENSATION_RELATIVE_HUMIDITY`（0.70）与 `P4_LARGE_SCALE_CONDENSATION_RELAXATION_SECONDS`（4 h）；
  - 地形凝结与水凝物沉降漂移：直接复用 SSOT Bolton-LCL 算子 `lcl_adjusted_orographic_condensation_kg_m2_s`（消除无出处 650 m 尺度高），并以 Smith & Barstad (2004, Table 1) 转换与沉降时标 $\tau_c + \tau_f = 2{,}000\,\text{s}$ 做保守迎风沉降平流，保持 $\sum A_i P_{\text{oro},i} = \sum A_i S_{\text{oro},i}$ 严格守恒。

## 3. 产物身份、诚实报告与实测数据（先测后钉）

- **版本与身份**：`ATLAS_CURRENT_VERSION` 升至 `13`，`diagnostic_seasonal_model_fingerprint` 升至 `v2` 并哈希全部物理常数、布局与求解器上限；`ClimateLayerLayout::for_profile(DiagnosticSeasonalV1)` 删除未使用的 6 天交换条目。
- **诚实求解与账本报告**：`ClimateSolveReport` 记录真实 Krylov 迭代次数、Newton 外层轮次与最大真实相对残差（且快照校验强制 `linear_iterations > 0`）；`ClimateBudgetReport` 写入实测水分与能量闭合相对误差并强制满足 `< 1e-6` / `< 1e-5` 门禁。
- **站点气候导出 V2**：`SiteClimatologyInputs::climate_spacing_m()` 作为唯一事实源同时驱动 `SiteFootprint::new` 与 `recommend_site_anchors`，并校验 `source.climate_profile == inputs.climate.profile()`。
- **质量评估器**：`evaluate_diagnostic_climate_quality_for_atlas_cancellable` 核查全部 23 项适用指标（新增 `ocean-gyre-circulation-fraction` 与 `sea-surface-height-max-absolute-m`，仅跳过 C2 专属温跃层与立方球接缝指标）。

### 同机 Release 实测（阶段 13，34,031 来源格）

| 指标 | Seed 42 (Draft) | Seed 27276201 (Standard) |
|---|---|---|
| 诊断气候耗时 / 总生成耗时 | **1.30 s** / 5.94 s（海岸连通占 3.5 s） | ~1.3 s / 4.91 s |
| Krylov 迭代 / 最大真实相对残差 | 514 / `9.99e-8` | 533 / `9.66e-8` |
| ASR / OLR / **TOA 净辐射** | 228.99 / 228.99 / **`-1.38e-8 W/m²`** | 229.08 / 229.08 / **`+0.00000 W/m²`** |
| 行星反照率 / 80–90°N OLR (Jan / Jul) | 0.339 / 107.1 / 127.7 W/m² | 0.332 / 116.0 / 134.3 W/m² |
| 全球 E = P / 相对不平衡 | 2.391 mm/day / **`1.78e-9`** | 2.197 mm/day / **`4.07e-10`** |
| 海平面年均温（赤道 / 极地 / ΔT） | +25.3 °C / −16.0 °C / **41.3 K** | +23.8 °C / −11.8 °C / **35.5 K** |
| 40–60° 季节振幅（陆 / 海） | **16.1 K / 5.4 K**（3.0× 大陆性） | **14.8 K / 4.5 K**（3.3× 大陆性） |
| 月非纬向季风动能占比（Jan / Jul） | **19.7% / 18.4%** | **24.9% / 19.2%** |
| 40–50° 费雷尔经向风（N / S） | **+1.55 / −1.55 m/s**（双半球极向） | **+1.54 / −1.54 m/s** |
| 赤道相邻热成风切变最大跳变 | **5.02 m/s** | **5.62 m/s** |
| 最大地转 SSH 异常 | **0.720 m** | **1.205 m** |
| 陆地降水（均 / p50 / p95 / max） | 630 / 208 / 2,684 / 14,891 mm/yr | 624 / 161 / 2,439 / 20,902 mm/yr |
| 地形雨占陆地降水比 / 陆地径流 / 河流 | 6.9% / 475 mm/yr / 4,064 条 | 4.1% / 429 mm/yr / 4,256 条 |
| 潜在植被带（苔原 / 寒温带林 / 热带雨林） | 10.2% / 8.3% / 3.9%（9 类齐全） | 8.5% / 7.0% / 5.4%（9 类齐全） |
| 23 项气候质量门 | 22/23 Pass（单连通洋盆软指标建议 1 条） | **23/23 全部 Pass** |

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
- **水汽输运、凝结、地形降水与陆面蒸散**：Priestley & Taylor (1972), *Mon. Wea. Rev.* 100, 81–92；Budyko (1974), *Climate and Life*；Sundqvist (1978), *Q. J. R. Meteorol. Soc.* 104, 677–690；Bolton (1980), *Mon. Wea. Rev.* 108, 1046–1053；Esbensen & Reynolds (1981), *J. Phys. Oceanogr.* 11, 457–465；Fu (1981), *Sci. Atmos. Sin.* 5, 23–31；Large & Pond (1982), *J. Phys. Oceanogr.* 12, 464–482；Trenberth (1998), *J. Climate* 11, 3076–3096；LeVeque (2002), *Finite Volume Methods for Hyperbolic Problems*；Fairall et al. (2003), *J. Climate* 16, 571–591；Molteni (2003), *Clim. Dyn.* 20, 175–191；Smith & Barstad (2004), *J. Atmos. Sci.* 61, 1377–1391；Zhang et al. (2004), *Water Resour. Res.* 40, W02502。
- **线性与半光滑求解器**：van der Vorst (1992), *SIAM J. Sci. Stat. Comput.* 13, 631–644（BiCGSTAB）；Eisenstat & Walker (1996), *SIAM J. Optim.* 6, 377–399（不精确牛顿）；Hintermüller, Ito & Kunisch (2002), *SIAM J. Optim.* 13, 865–888（半光滑牛顿 / 原始对偶有效集）。
- **潜在植被带与最陡下降汇流**：Whittaker (1975) / Ricklefs (2008) / Navarro et al. (2025)；O'Callaghan & Mark (1984)。

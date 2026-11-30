# Atlas 快速诊断气候（`DiagnosticSeasonalV1`）设计规格

日期：2026-11-30
状态：实施中（用户 2026-11-30 确认：草稿档 + 标准档走快速诊断气候，高档保留 C2 流体精算；Voxim 站点导出采用热成风诊断近似并标明模型来源；先落地快速诊断气候，再推进海岸分级）。
上位：`AGENTS.md`「产品边界：最终态与科学近似」「出处纪律」「验收纪律」；`2026-11-03-world-truth-scope-design.md`（单层真值、纯呈现 LOD）。

## 1. 目标与档位分工

Sekai 是面向游戏的幻想世界地图生成器，产品是可复现、可检查的最终当前态。原 Atlas 标准档采用 16 格 C2 双层流体时间积分后，虽把冷首帧压至 7.6–8.4 s，但相对 20 格参考已有约 60% 的局地降水与风场差异，同时仍消耗 ~2.6–3.0 s 的 C2 与强迫构建时间。

本规格将 Atlas 的气候求解按档位正交分层，**不删去 C2，也不修改旧 Formation / Foundation 路径**：

| Atlas 档位 | 气候模型身份（`ClimateModelProfile`） | 求解网格 | 定位 |
|---|---|---|---|
| **草稿（Draft）** | `DiagnosticSeasonalV1` | Atlas 来源 Voronoi 格网直算 | 日常交互抽图、快速预览 |
| **标准（Standard）** | `DiagnosticSeasonalV1` | Atlas 来源 Voronoi 格网直算 | 默认成品地图（消除此前 Draft 反而比 Standard 慢的倒挂） |
| **高（High）** | `C2LayeredV1` | 立方球面分辨率 48（13,824 格） | 离线高拟真流体气候与 Voxim 精算导出 |

`DiagnosticSeasonalV1` 直接在 Atlas 来源格网（默认约 34,031 格，平均格距约 122 km）上求解，跳过立方球 `ClimateWorkDomainBuilder` 与气候边细床采样，12 个月通过 Rayon 并行独立求解（WASM 顺序执行）。

## 2. 物理过程与出处

全部公式复用 `src/world/natural/` 既有物理常量（DRY / SSOT），不引入无出处的经验修形或事后直方图重映射。

### 2.1 太阳辐射、反照率与季节储热能量平衡温度

- **日均天文日照与吸收短波（ASR）**：直接调用既有 `absorbed_shortwave_w_m2` 与反照率参数（`P4_OPEN_OCEAN_SURFACE_ALBEDO`、`P4_SNOW_FREE_LAND_SURFACE_ALBEDO_INCREMENT`、`P4_HIGHLAND_SURFACE_ALBEDO_INCREMENT` 及高地渐变区间），复用 CERES 校准行星反照率公式。
- **单柱季节储热平衡温度**：直接调用既有 `seasonal_storage_equilibrium_temperature_c` 与 `p4_seasonal_storage_heat_capacities_j_m2_k`（Budyko 1969；North & Coakley 1979），以陆/海有效热容量给出 12 个月精确周期解与自然的海陆季相滞后。
- **海平面位温的球面扩散输热**：为表达低纬向高纬的大气与海洋经向热量输送，在来源 Voronoi 邻接图上对海平面等效温度求解通量守恒的二维球面扩散能量平衡（North 1975；North, Cahalan & Coakley 1981）：
  $$B_i (T_{sl,i} - T_{eq,sl,i}) - \frac{1}{A_i} \sum_{j \in \mathcal{N}(i)} D_{\text{eff}} \frac{L_{ij}}{d_{ij}} (T_{sl,j} - T_{sl,i}) = 0$$
  其中 $B_i = \text{gray\_longwave\_slope\_w\_m2\_k}$，扩散系数取 North (1975) 经典经向热输运尺度 $D = 0.60\,\text{W m}^{-2}\,\text{K}^{-1}$（换算球面几何尺度 $D_{\text{eff}} = D R^2$）。由于边通量对称反号，球面面积加权净热输送严格为零，保证行星尺度 TOA 辐射闭合。
- **地形递减率与海表温度（SST）**：近地面气温施加 U.S. Standard Atmosphere (1976) 对流层递减率 $-\Gamma z$（复用 `CLIMATE_OROGRAPHIC_LAPSE_RATE_C_PER_M = 6.5e-3 K/m`）；海表温度使用海洋混合层热容量并受液态海水冰点 `LIQUID_MIXED_LAYER_MIN_C = -1.8 °C` 限制。
- **出射长波辐射（OLR）**：直接调用既有 `linearized_outgoing_longwave_w_m2`，围绕局部辐射平衡靶值线性化，保证全球年均 TOA 净辐射满足 `GLOBAL_CIRCULATION_TOA_NET_ABS_MAX_W_M2`（10 W/m²）。

### 2.2 诊断近地面风、季风、热成风切变与表层洋流

- **三圈行星风带基态 + 季节 ITCZ 迁移**：在热赤道纬度 $\phi_{\text{ITCZ}}(m) = 0.5\,\delta(m)$（$\delta(m)$ 为太阳赤纬）相对坐标系中构造平滑三圈风带：低纬信风（东风 + 向 ITCZ 辐合）、中纬盛行西风（西风 + 极向分量）、高纬极地东风（Holton & Hakim 2013 §10；Vallis 2017 §14）。
- **热力季风（海陆气压梯度 + Ekman 摩擦平衡）**：从平滑后的海平面温度场在 Voronoi 格网上求球面切向梯度 $\nabla T_{sl}$；按 Gill (1980) 浅热力响应与 Holton & Hakim (2013 §4.3) 边界层 Ekman 摩擦平衡，气流在水平温度梯度驱动下偏向低压并受科氏力向右（北半球）/向左（南半球）偏转约 30°，自然形成夏季向陆季风与冬季离陆季风。
- **热成风上层风与垂直风切变（满足 Voxim 站点导出 Eady 增长率）**：依据热成风方程（Holton & Hakim 2013 §3.4；Vallis 2017 §2.4）：
  $$\Delta \mathbf{u}_{\text{thermal}} = \frac{g\,\Delta z}{f_{\text{eff}}\,T_K}\,(\hat{\mathbf{k}} \times \nabla T_{sl})$$
  其中层中心距 $\Delta z = \tfrac{1}{2}(H_{\text{lower}} + H_{\text{upper}}) = 6{,}000\,\text{m}$ 复用 `ClimateLayerLayout`，赤道正则化科氏参数 $f_{\text{eff}} = \text{sign}_+(\phi)\sqrt{f^2 + f_0^2}$（$f_0 = 2\Omega\sin 10^\circ$，避免赤道奇异，兼容 Lindzen & Farrell 1980）。上层引导风发布为 $\mathbf{u}_{\text{upper}} = \mathbf{u}_{\text{near}} + \Delta \mathbf{u}_{\text{thermal}}$，与 `validate_shear_identity` 恒等一致。站点气候继续复用同一生产算子 `eady_growth_rate_per_day`。
- **表层风驱洋流**：海洋单元按 Ekman 表层漂流（约 3% 风速、北半球右偏 / 南半球左偏 35°）计算，并按已发布海陆类别在陆地单元严格归零，满足 `ocean-current-land-leakage-max-m-s == 0.0`。

### 2.3 保守迎风水汽输运、地形雨与背风雨影

- **饱和比湿与蒸发**：饱和比湿复用 Bolton (1980) `saturation_specific_humidity_kg_kg`。海洋单元蒸发采用块体空气动力学公式（复用 `BULK_MOISTURE_TRANSFER_COEFFICIENT`），陆地单元按已有径流/蒸散分配 `1 - formation_runoff_fraction(permeability)`（Budyko 1974 陆面再循环近似）回馈蒸散。
- **有限体积迎风水汽平衡**：在来源 Voronoi 邻接图上对整层水汽通量求解稳态迎风有限体积方程（LeVeque 2002）：
  $$\frac{1}{A_i} \sum_{j \in \mathcal{N}(i)} M_q L_{ij} \left(u_{ij}^+ q_i + u_{ij}^- q_j\right) = E_i - P_i$$
  其中 $M_q$ 复用 `ClimateLayerLayout::moisture_column_mass_per_area(LowerAtmosphere)`；总降水 $P_i = P_{\text{bg},i} + P_{\text{oro},i}$：
  - 背景对流/锋面凝结 $P_{\text{bg},i}$ 随比湿、相对湿度过饱和度及 ITCZ/风暴轴辐合带增强；
  - 迎风地形抬升降水 $P_{\text{oro},i}$（Smith & Barstad 2004 线性地形降水近似）正比于迎风抬升速率 $w_{\text{oro}} = \max(0, \mathbf{u}_i \cdot \nabla z_i)$ 与局地水汽，并**真正消耗该单元水汽柱**；因此山脉背风侧在迎风输运下自然变干，形成物理背风雨影，无需事后衰减系数。
  - 由于有限体积边通量严格反对称，稳态解自动闭合全球水量收支（`E == P` 相对差远小于 `GLOBAL_CIRCULATION_WATER_CYCLE_RELATIVE_IMBALANCE_MAX = 5%`），且严格保证 $0 \le P_{\text{oro}} \le P$。

## 3. 产物身份、能力清单与质量报告

- **版本升级**：新增 `ClimateModelProfile::DiagnosticSeasonalV1`（tag 3）与 `ProductionIntegratorId::DiagnosticSeasonalV1`（tag 3）；`ATLAS_CURRENT_VERSION` 从 `11` 升至 `12`。旧配方打开时通过既有升级副本流程显式提示，不静默替换。
- **诚实能力边界**：`GlobalCirculationFields` 保留 13 个核心场及 `upper_wind_m_s`、`vertical_wind_shear_m_s`；深海与温跃层字段（`monthly_thermocline_*`、`monthly_upper_atmosphere_height_anomaly_m`、`monthly_deep_ocean_temperature_c`）保持 `None`，不填伪零。
- **站点气候导出 V2**：`SiteClimatologySource.climate_profile` 写出 `diagnostic_seasonal_v1`；`SiteMethods.eady_growth_rate` 标注为 `thermal_wind_lindzen_farrell_1980_v1`；`climate_grid_spacing_m` 报告实际来源格平均格距。
- **质量报告**：针对 `DiagnosticSeasonalV1` 提供独立正交的质量评估器，核查硬性守恒门（`evaporation-precipitation-relative-imbalance`、`toa-net-radiation-global-mean-w-m2`、`ocean-current-land-leakage-max-m-s`）及可验证宏观规律（信风/西风占比、南北半球季相、地形抬升与背风雨影、垂直切变 RMS、暖洋湿度对比），不伪造温跃层或立方球接缝指标。

## 4. UI 接入与验收步骤

- 左侧面板「气候工作质量」下拉与「来源、尺度与已解析范围」摘要清晰区分：
  - 草稿 / 标准 → `快速诊断气候 · 来源格直算`（显示来源平均格距）
  - 高 → `C2 流体精算 · 每面 48 × 48`（显示立方球平均格距）
- 启动 `cargo run --release --bin sekai`，经「文件 → 新建」选择 Civ Atlas：
  1. 选「草稿」与「标准」（种子 42 / 27276201）重建，核对耗时显著下降；
  2. 切换年均气温、年降水、盛行风、潜在自然植被带与逐月汇流，核对信风/西风带、山地雨影、热带雨林/亚热带荒漠/温带林/苔原分布及陆海点选读数；
  3. 展开「站点气候」，选定锚点并导出 JSON，确认导出文件标明 `climate_profile: "diagnostic_seasonal_v1"` 且包含热成风引导风与 Eady 增长率；
  4. 切至「高」档确认 C2 流体路径仍可正常工作。

## 5. 每项承重技术的出处

- **辐射与季节储热能量平衡**：Budyko (1969), *Tellus* 21, 611–619；North (1975), *J. Atmos. Sci.* 32, 2033–2043；North & Coakley (1979), *J. Atmos. Sci.* 36, 1189–1204；North, Cahalan & Coakley (1981), *Rev. Geophys.* 19, 91–121。
- **对流层标准递减率**：U.S. Standard Atmosphere (1976), NOAA/NASA/USAF。
- **诊断风、季风与热成风关系**：Gill (1980), *Q. J. R. Meteorol. Soc.* 106, 447–462；Holton & Hakim (2013), *An Introduction to Dynamic Meteorology* (5th ed.), §3.4 & §4.3；Vallis (2017), *Atmospheric and Oceanic Fluid Dynamics* (2nd ed.), §2.4 & §14。
- **Eady 斜压增长率**：Lindzen & Farrell (1980), *J. Atmos. Sci.* 37(7), 1648–1654；Hoskins & Valdes (1990), *J. Atmos. Sci.* 47(15)。
- **饱和比湿、水汽迎风有限体积输运、地形降水与陆面蒸散**：Bolton (1980), *Mon. Wea. Rev.* 108, 1046–1053；LeVeque (2002), *Finite Volume Methods for Hyperbolic Problems*；Smith & Barstad (2004), *J. Atmos. Sci.* 61, 1377–1391；Budyko (1974), *Climate and Life*。
- **潜在植被带与最陡下降汇流**：Whittaker (1975) / Ricklefs (2008) / Navarro et al. (2025)；O'Callaghan & Mark (1984)（项目已采用）。

# Atlas 配方与来源兼容

## Atlas 当前态阶段 22 的球面板块构造暴露（草稿／标准／高）

从固定上游 Civ Atlas `tectonics.rs` 零额外求解开销保留并发布现存球面板块构造真值字段：`plate_id`（板块编号）、`crust_kind`（洋壳／陆壳）、`plate_velocity`（板块速度，按 MORVEL 尺度映射为 `cm/year`，DeMets et al. 2010）、`boundary_kind`（7 类构造边界，基于源 Voronoi 边中点相对法向／切向速度与 Civ Atlas `±0.25` 汇聚阈值）、`boundary_strength`（`[0, 1]`）与 `volcanic_influence`（俯冲岛弧 + 地幔柱热点链 + 裂谷／洋中脊）。上游粗细地形、水体分类、气候与河网算法零改动；因新增权威产物字段并写入内容身份流，`ATLAS_TERRAIN_MODEL_VERSION` 升至 10，`ATLAS_CURRENT_VERSION` 升至 22，阶段 21 及更早版本的配方经现有流程提示升级副本。

## Atlas 当前态阶段 21 的海岸分级核查与诊断气候求解加速（草稿／标准／高）

引入正交的海岸连通核查分级 `AtlasCoastProfile`（草稿 `12 / 12× / 1×`、标准 `6 / 4× / 4×`、高档保留全量 `4 / 1× / 16×`），窄于各档位声明核查尺度的海峡与分水岭属未解析细节并在 UI 中明示；同步优化细床符号早停、未分裂中点采样、分水岭阶梯筛选与二层 Galerkin 预条件器（粗网 V-cycle 容差/步数 `1e-1 / 8` 归口 `src/world/natural/global_circulation.rs` 并入 `v5` 气候模型指纹，外层仍严格校验真实相对残差 `≤ 1e-7`）。`ATLAS_TERRAIN_MODEL_VERSION` 升至 9，`ATLAS_CURRENT_VERSION` 升至 21，`diagnostic_seasonal_model_fingerprint` 升至 `v5`，阶段 20 及更早版本的配方经现有流程提示升级副本。[快速诊断气候规格](superpowers/specs/2026-11-30-atlas-diagnostic-climate-design.md)

## Atlas 当前态阶段 15 的快速诊断气候（R2.1 LCL 基准与地表辐射上限收口，草稿／标准）

草稿与标准档继续在 Atlas 来源 Voronoi 格网上求解 `DiagnosticSeasonalV1`，修复阶段 14 中 Bolton LCL 地形凝结的海拔基准重复计入（改用海平面等效气块温度 `T_sl` 计算海平面以上 LCL 再与 `[z_base, z_top]` 比较），并将海洋蒸发辐射上限统一为与陆面 PET 同源的 SSOT `surface_net_radiation_w_m2`（不乘 `moisture_scale`）。`ATLAS_CURRENT_VERSION` 升至 15，`diagnostic_seasonal_model_fingerprint` 升至 `v4`，阶段 14 及更早版本的配方经现有流程提示升级副本。[快速诊断气候规格](superpowers/specs/2026-11-30-atlas-diagnostic-climate-design.md)

## Atlas 当前态阶段 14 的快速诊断气候（R2 水文与闭合修订，已被阶段 15 取代）

草稿与标准档继续在 Atlas 来源 Voronoi 格网上求解 `DiagnosticSeasonalV1`，并在阶段 13 基础上完成 R2 水文修订：季节偏离驱动的 Held–Suarez 摩擦季风（消除赤道大陆年均反照率冷高压偏置）、边界层辐合抬升凝结（Kuo 1965 / Lindzen & Nigam 1987）、光滑列相对湿度凝结（Bretherton, Peters & Back 2004）、中纬斜压加权与地形阻隔涡动水汽扩散、海拔感知 Bolton-LCL Smith–Barstad 地形降水漂移、Priestley–Taylor 辐射上限约束的海洋蒸发、以及精确切线 Semismooth Newton Budyko–Fu 逐格闭合（`E_land + R = f_dry P` 至 `~1e-11`）。全部结果相关常数与限幅纳入 `diagnostic_seasonal_model_fingerprint`（`v3`），`ATLAS_CURRENT_VERSION` 升至 14，阶段 13 及更早版本的配方经现有流程提示升级副本。[快速诊断气候规格](superpowers/specs/2026-11-30-atlas-diagnostic-climate-design.md)

## Atlas 当前态阶段 13 的快速诊断气候（R1 内核重构，已被阶段 14 取代）

草稿与标准档在 Atlas 来源 Voronoi 格网上求解重构后的 `DiagnosticSeasonalV1`（二层 Galerkin 预条件 BiCGSTAB 严格收敛的周期傅里叶季节能量平衡、Sellers/North 冰雪反照率、Stommel 风驱海洋环流与离散无散海洋热输运、纬向异常驱动的 Lindzen–Nigam 季风、连续赤道热成风、Semismooth Newton 迎风+涡动扩散水汽平衡、Bolton-LCL Smith–Barstad 地形降水漂移与 Priestley–Taylor / Budyko–Fu 蒸散径流闭合），高档保留 C2 流体精算。`ATLAS_CURRENT_VERSION` 升至 13，`diagnostic_seasonal_model_fingerprint` 升至 `v2`，阶段 12 及更早版本的配方经现有流程提示升级副本。[快速诊断气候规格](superpowers/specs/2026-11-30-atlas-diagnostic-climate-design.md)

## Atlas 当前态阶段 12 的快速诊断气候（初版，已被阶段 13 取代）

草稿与标准档在 Atlas 来源 Voronoi 格网上直接求解 `DiagnosticSeasonalV1`（North 扩散季节能量平衡、Gill/Ekman 诊断风、Holton–Hakim 热成风垂直切变、Smith–Barstad 迎风有限体积水汽输运与背风雨影），高档保留 C2 流体精算。站点导出 V2 标明 `climate_profile: "diagnostic_seasonal_v1"` 与热成风 Eady 近似方法。`ATLAS_CURRENT_VERSION` 升至 12，保存为阶段 11 及更早版本的配方经现有流程提示升级副本。[快速诊断气候规格](superpowers/specs/2026-11-30-atlas-diagnostic-climate-design.md)

## Atlas 当前态阶段 9 的 Standard 气候早停

Standard 的 Atlas 机械初猜在现有粗网格上按实测条件停止。候选气候经既有水热和质量检查，随后重算径流、河网及潜在植被。ATLAS_CURRENT_VERSION 进入配方的阶段身份，保存为阶段 8 的配方经现有流程提示升级副本。固定上游来源和海岸连通采用模型 5。[停止规则](superpowers/specs/2026-11-19-atlas-standard-coarse-stopping.md)

## Atlas 模型 5：由连通地形决定海岸

海源使用真实位于海平面以下的上游海站点。细床上的过水路径决定海水能进入哪些低地，
格元比例和库存、C2 海洋边界、汇流和显示同步重建。基底求值及作者形状参数保持原定义。
模型 4 的配方会显示阶段和生成器身份差异，用户可以另存升级副本。原始配方仍标识原来的世界。
站点导出继续使用 V2，新的构建和气候指纹随导出记录。

## Atlas 模型 4：水类尺度和月度账本

按世界真值规格 R2，格元分类直接供给站点和格元字段，干比例取干样点面积，湖泊记录保留
上游初始水面和逐月通量。模型 2、3 配方打开时均经已有身份比较提示升级副本。站点导出的
字段格式仍为 V2，新行星的构建指纹标识其来源。边求积并行单独与模型 3 串行路径作位级对照。

## Atlas 模型 3：上游水体分类（world-truth-scope R1）

`ATLAS_TERRAIN_MODEL_VERSION` 升为 3：水体拓扑改取上游粗格元分类，格元量改为固定扇形
求积，汇流改在源站点图上进行（规格 `specs/2026-11-03-world-truth-scope-design.md` R1）。
同一种子与参数生成的海岸、湖泊、水量、气候与河网都会变化，模型 2 配方读取后显示
身份差异并走升级副本流程，不判为“完全兼容”。配方字段 `support_depth` 保留原名，
现表示 `ATLAS_SUPPORT_DEPTH` 定义的格元求积层。作者输入、种子与来源语义不变。

## 来源身份事实更正

初版工程候选误把固定上游 `src/gen/edits.ts::GENERATOR_VERSION` 记为 7；实际声明为 57。
现已更正唯一事实源 `UPSTREAM_GENERATOR_VERSION`，并提升 `ATLAS_TERRAIN_MODEL_VERSION`，
因为该值进入上游内容身份流，进而改变 Atlas artifact / forcing / 构建身份。
细、粗地形数值算法与既有数值 fixture 没有修改，`FINE_TERRAIN_VERSION` 未变。

旧候选保存的上游7/Atlas模型1配方保持原文件和 checksum，读取后必须显示生成器身份
差异并显式升级副本，不能判为“完全兼容”。旧配方记录的是历史错误标签，不把它改写成
已经由当前模型生成的世界。此前 UI 和性能证据仍归属各自实际运行的候选身份。
本更正不改变旧 Formation/Foundation 来源的生成语义，也不等于时延或科学质量已达标。

## 传输与作者输入

新配方格式为 V2，作者 canonical encoding 为 V2，本地自动恢复写入 schema V2。
V1 配方仍使用原 canonical encoding 校验原 checksum；读入时只补齐未生效的 Atlas
形状默认值，保留原来源、u64 种子和旧参数。旧本地恢复缺少来源时按旧 Formation 解释，
新建世界才默认 Civ Atlas。保存的新项目写当前格式；算法不兼容仍通过现有升级副本流程。

根 `world_seed` 是唯一可编辑种子。Atlas 请求用 checked u32 转换，手输越界报错，随机
按钮生成有效 u32 后提升为根 u64。来源形状由纯包 `TerrainShape` 持有，默认值与校验
复用原 `TerrainParams`；后者保留上游扁平序列化。旧来源的完整 u64 语义不变。

Atlas 配方记录来源 stage 身份，显式保存固定上游提交、包版本、生成器版本、细地形版本、
Sekai Atlas 模型版本及固定 scale/support；当前气候/水文模型和 C2 quality 保存内容哈希。
形状与根种子属于作者输入身份。相机 LOD 不改变地形尺度、床面、水体或气候身份。
运行时发布身份仍来自真实 BuildOutcome，不使用旧 Formation/P2/P3 占位。

站点导出 V2 增加真实地形来源和可选固定地形尺度，quality 表示 C2 工作域。
既有 V1 导出保持历史 V1，不声称新导出是同一个世界；本项目没有为迁移新增无消费者读取器。
新源站点高程为来源格 exposed 面积均值，水类为同一 snapshot 的格中心采样；月降水和
蒸发沿用实际 source-cell 月均日率与已有归约、单位和能力声明。

验收：保存 Atlas 配方，关闭后打开，确认来源、种子、形状和固定版本；再打开 V1 旧配方，
确认仍为原来源。生成期间切换来源、取消或重开项目，旧 epoch/request 的晚到结果不得发布。
完整世界只在最终当前态、显示几何与 GPU 候选全部准备成功后原子替换。

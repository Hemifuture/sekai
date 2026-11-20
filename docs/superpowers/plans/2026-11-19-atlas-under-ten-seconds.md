# Atlas Standard 十秒内冷生成

- [x] 复测 `ac50eec` 的两个原生场景：默认平面种子 42、海湾球体种子 27276201。
- [x] 分离海岸采样与工作网格重扫的成本，复用不随这一轮局部细化而变化的计算。
- [x] 分离 C2 耦合积分和机械初猜成本，共享同一状态的算子结果与工作空间；保留原账本和发布门禁。
- [x] 在原有 UI 发布链路串行实测冷配方的首帧、分段耗时与峰值工作集，核对产物身份、GPU 回读和点选。
- [x] 记录适用范围与用户复核入口，见[本轮实测](../measurements/2026-11-19-atlas-standard-latency-followup.md)。
- [ ] 从 C2 端点和海岸局部细化继续缩短冷生成，使两个 Standard 场景均低于十秒。数值若需改变，先在声明尺度做离线物理对照，再修订规格、提升产物及配方身份，并复核界面。

## 有界迭代与海岸局部更新

- [x] 在同一 Atlas 地形与强迫上，对照固定粗网格预算并测量大气修正残差。记录最终月温、降水、近地风、产流、既有质量指标、细网格轮数与 C2 净耗时。标准档取种子 42 和第 5 轮遇到水循环收支门的海湾种子 27276201。
- [x] 比较有界早停及两种短历史 Anderson 外推。早停已按实测接入 Atlas Standard，使用既有物理和气候检查回退。外推保留为离线结论。
- [x] 对照局部更新分界和复用细床查询。两组完整产物或地形强迫指纹复现，未测出稳定海岸收益。
- [x] 在 Atlas 生产入口完成 Standard 的数值、阶段身份和原生首帧验证。海湾端到端实测有收益，默认平面仍受海岸阶段的耗时波动影响。[本轮测量](../measurements/2026-11-19-atlas-adaptive-generation.md)

## 细网格耦合与海岸首轮

- [x] 分离两个 Standard 配方每个细网格周期的入口倾向、积分推进、账本与月场记录，记录首轮海岸局部细化及分界水道处理。
- [x] 离线比较细床河谷周期索引与沟蚀核候选点复用，核对完整产物指纹。
- [x] 接入原生 UI，对照首帧、当前视图 LOD、GPU 回读和海陆点选。补跑默认 13.477 s、海湾 13.067–13.090 s，十秒目标继续保留。 [实测与验收入口](../measurements/2026-11-19-atlas-coast-sampling-cost.md)

## 十秒验收（2026-11-20）

- [x] 在 `541a881` 的 Atlas 终态与两个原生配方上定位 C2 分裂积分成本。将快张量的层内动力、压力、动量输运、层间应力、海温输运，与重力波小步及状态推进分别计时。
- [x] 用工作区 `target/atlas-under-ten/` 的临时副本比较工作网格及步长。优先复测已有面尺度候选和整强迫步长，并在完整 Atlas 入口检查生产门限、质量、月温雨风、河网与水热账本。以等值优化和通过对照的最小策略为发布候选。
- [ ] 以相同配方交替运行原生 Release。从请求计至当前视图提交，包含完整终态校验、LOD 与 GPU 安装。默认平面、海湾球体均需低于十秒。16 格试验达到时间目标，正式标准档的尺度选择待用户裁定。 [本轮配对](../measurements/2026-11-20-atlas-under-ten.md)
- [x] 将通过回归的 20 格改动接入正常生成入口，提升 Atlas 阶段和配方绑定版本。记录 UI 回读、终态账本、直接回归和用户验收入口。十秒目标仍待正式版本验收。

## 每项承重技术的出处

- 海岸查询与发布保持[真值范围规格 R3](../specs/2026-11-03-world-truth-scope-design.md)；采样器复用基于现有 Civ Atlas `Gullies` 的局部噪声缓存，索引并行见 [Rayon `IndexedParallelIterator`](https://docs.rs/rayon/latest/rayon/iter/trait.IndexedParallelIterator.html)。球面归一化仍按既有最大分量缩放与 `hypot` 补偿路径，保留派生格网直接路径的舍入顺序。
- C2 分裂积分保持 [A7 规格](../specs/2026-10-06-a7-gravity-wave-time-splitting-design.md)及 Wicker 与 Skamarock（2002）；机械初猜的 FAS 与最终态门禁见 [A8b 规格](../specs/2026-10-08-a8b-endpoint-fas-reuse-design.md)。
- 首帧、运行环境、配方及冷缓存判定沿用[上轮实测记录](../measurements/2026-11-19-atlas-standard-latency.md)。

- 自适应收敛判定见 [PETSc SNES 手册](https://petsc.org/release/manual/snes/)。机械粗解是现有 FAS 的季节周期固定点。Anderson 外推与接受判定的候选依据为 Walker 与 Ni（2011）及 [Zhang、O'Donoghue 与 Boyd（2020）](https://web.stanford.edu/~boyd/papers/nonexp_global_aa1.html)，C2 的可接受域需要用生产算子实测。

- 细床的周期分箱借鉴 LAMMPS，立方体候选排除采用 Geometric Tools 的点到轴对齐盒距离下界。 [规格 R4](../specs/2026-11-03-world-truth-scope-design.md) · [细床查询实测](../measurements/2026-11-19-atlas-coast-sampling-cost.md)

- 本轮的工作尺度对照延续 [10 月 14 日共同工作域修订](../specs/2026-10-14-resolution-bounded-optimization-design.md)，面通量与保守重映射继续参考 LeVeque（2002）与 Jones（1999）。分裂步长适用域和重力波连续算子以 A7 的 Wicker–Skamarock RK3 与 Störmer–Verlet 对照为基础。

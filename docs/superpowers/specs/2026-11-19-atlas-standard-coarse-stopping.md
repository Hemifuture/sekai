# Atlas Standard 的 C2 粗网格早停

本规格补充 C2 现有非线性多重网格（FAS）机械初猜的 Atlas Standard 路径。Atlas 在粗工作域求初猜，在 C2 的既有气候工作域求并验证耦合终态。Atlas 的来源格、海岸连通尺度和气候工作域取现行规格。[单层真值与海岸连通](2026-11-03-world-truth-scope-design.md) · [C2 质量修订](2026-11-18-c2-climate-advisories.md)

## 停止条件

FAS 粗网格延用现有季节周期映射及亏量修正。对大气上下两层分别计算体积和矢量动量的面积加权范数。对每个量，比较单次更新量与从受限初始态开始的累计修正量。内部坐标为格元广延量。范数先将差除以格元面积，再对平方差按面积积分。每层体积与动量须分别达标。累计修正为零时，该量的更新也须为零。收敛判据的尺度化和有界迭代参照 PETSc 的 SNES 收敛规则。[FAS 现行规格](2026-10-08-a8b-endpoint-fas-reuse-design.md) · [PETSc SNES](https://petsc.org/release/manual/snes/)

停止判据从 ATLAS_MECHANICAL_COARSE_MIN_CYCLES 开始，沿用 GLOBAL_CIRCULATION_MECHANICAL_COARSE_CYCLES 上限。最早检查轮对应两个 Standard 场景都完成的较短预算，ATLAS_MECHANICAL_COARSE_RELATIVE_UPDATE_MAX 取该轮两场景最大归一更新量中的较小值，向下取整，实际落在已对照的后段。该量描述粗解的进展。最终地图质量由发布条件和字段对照检验。[预算与终态实测](../measurements/2026-11-19-atlas-adaptive-generation.md)

## 发布与回退

短预算候选经现有 FAS 大气注入、细网格耦合、水热账本、产物校验和来源格质量报告。粗网格达到上限即完成固定预算。早停候选遇到与初猜有关的求解失败或任一已求得的气候质量指标失败时，使用固定预算重试一次。取消与无关的输入错误按现有路径传播。只有最终选择的气候参与径流、河流和潜在植被生成，并随 Atlas 一次发布。适用范围为 Atlas Standard，其他档位及独立 Formation 沿用固定预算。

提升原子 Atlas 产物阶段 ATLAS_CURRENT_VERSION，配方生成器据此走身份比较。测量用同一地形与强迫比较月温、降水、风、河段及径流。原生 UI 从「文件 → 新建」选择 Civ Atlas 和「标准」，分别生成默认种子 42 与球体海湾种子 27276201。对照年降水、近地风、河口及点选水类，确认新世界完成后地图可以平移缩放。最终验收使用者在原生窗口完成。

## 修订 R1（2026-11-20） 十秒首帧的 C2 预算

Atlas Standard 的生产候选继续使用原工作域和热湿慢步。季节周期和最终质量门继续消费生产校验。一次失败的候选后，以旧时步和完整粗预算重试。机械初猜仍只注入两层大气的广延量。

- 重力波小步依照 A7 的 Störmer–Verlet 积分与原冻系数。本轮试过 Courant 目标 0.4，海湾提前停止且有明显终态偏差。0.3 的两个对照都保留原细网格周期，降水和近地风变化小于 1%。用 `ATLAS_GRAVITY_WAVE_SMALL_STEP_CFL_TARGET` 表达这个 Atlas Standard 取值，仅参与该候选的粗、细积分。 [A7](2026-10-06-a7-gravity-wave-time-splitting-design.md) · [本轮测量](../measurements/2026-11-20-atlas-under-ten.md)
- `ATLAS_MECHANICAL_COARSE_MIN_CYCLES` 按新的第一个测过且可用的预算设置。采用四像素海岸初筛及选定的小步时，第 24 轮的四个归一更新量最大值为 0.015932 和 0.015825。`ATLAS_MECHANICAL_COARSE_RELATIVE_UPDATE_MAX` 取覆盖两例的向上舍入值。粗修正不替代完全耦合后的水热账本、温度域、状态增量和质量报告。
- 快层海洋温度共用同一状态的供体体积通量，每个格元原有的汇集顺序不变。完整倾向仍在已有物理顺序计算输热和位势力。海洋混合层和温跃层原有热容量及源项继续参与最终账本。 [Shchepetkin 与 McWilliams（2005）](https://doi.org/10.1016/j.ocemod.2004.08.002)
- 小步推进后的两层大气直接进入 RK 装配，省去随后会覆盖的试算。切向黏性复用一次求出的柱厚与投影节点速度，原三角形装配及求和顺序继续用于同一应变算子。现有工作区容纳这两列工作值。 [A7 小步算子](2026-10-06-a7-gravity-wave-time-splitting-design.md) · [黏性算子与依据](../../../src/generators/natural/formation/global_circulation/tendency/viscosity.rs)

`ATLAS_CURRENT_VERSION` 升版。采用该策略的气候输入还记录同一个 Atlas 阶段版本。原生验收包含世界校验、当前 LOD、GPU 安装及点选。


## 修订 R2（2026-11-20） Atlas 标准档的工作域与更新频率

Atlas 标准档采用两组原生冷启动及独立种子都已试验的工作域。16 格环流初猜使用每面 5 格和已测的 24 个机械周期预算。保守映射仍以面积交叠建立，强迫和守恒账本取实际工作域。两组验收配方以原 20 格终态为参考，在相同来源格和月份上用面积加权 RMS 计算降水及近地风矢量差，再分别除以参考场的 RMS。按上下文将用户给出的 70% 作为此离线对照的上限。两个 RMS 描述相对于参考的场差。 [工作域试验](../measurements/2026-11-20-atlas-under-ten.md)

16 格候选将每个 `GLOBAL_CIRCULATION_MACRO_STEP_SECONDS` 强迫阶段的两次慢倾向更新合为一次。粗、细求解及湿度初猜探针使用相同的热湿更新频率。原阶段总时长、热湿源项、快动力步长规划、重力波小步控制和水热账本继续使用。月场仍汇集该强迫阶段内实际计算的倾向和状态。较低更新频率会改变温度、降水、风与河网，实测包络见工作域与步长对照。依据为 A7 冻结慢倾向的分裂及其 Wicker–Skamarock RK3。 [A7 分裂](2026-10-06-a7-gravity-wave-time-splitting-design.md)

工作域尺寸、机械预算和分裂步长进入该档气候模型身份，读取阶段按实际模型身份重建对应的规范网格和稠密所有权账本。显示和站点尺度读取实际发布网格。Atlas 阶段及配方生成器版本递增。16 格求解出现可重试的数值拒绝或质量指标失败时，在同一份来源地形、水体和材料上重建 20 格工作域及强迫，再按上一版标准档求解。取消和输入身份错误直接返回。其他生产路径继续使用各自原工作域和步长。

尺度和预算来自同机实测。面面积和通量沿用 LeVeque（2002）的有限体积实现，格间面积映射沿用 Jones（1999）。非嵌套网格的 FAS 缺陷通过重建映射传递，沿用 PETSc SNESFAS 的粗问题思想。完整终态的数值范围和质量门沿用 R1。 [LeVeque（2002）](https://doi.org/10.1017/CBO9780511791253) · [Jones（1999）](https://doi.org/10.1175/1520-0493%281999%29127%3C2204:FASOCR%3E2.0.CO%3B2) · [PETSc SNESFAS](https://petsc.org/release/manualpages/SNESFAS/SNESFAS/)

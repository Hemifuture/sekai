# Atlas Standard 的 C2 粗网格早停

本规格补充 C2 现有非线性多重网格（FAS）机械初猜的 Atlas Standard 路径。Atlas 在粗工作域求初猜，在 C2 的既有气候工作域求并验证耦合终态。Atlas 的来源格、海岸连通尺度和气候工作域取现行规格。[单层真值与海岸连通](2026-11-03-world-truth-scope-design.md) · [C2 质量修订](2026-11-18-c2-climate-advisories.md)

## 停止条件

FAS 粗网格延用现有季节周期映射及亏量修正。对大气上下两层分别计算体积和矢量动量的面积加权范数。对每个量，比较单次更新量与从受限初始态开始的累计修正量。内部坐标为格元广延量。范数先将差除以格元面积，再对平方差按面积积分。每层体积与动量须分别达标。累计修正为零时，该量的更新也须为零。收敛判据的尺度化和有界迭代参照 PETSc 的 SNES 收敛规则。[FAS 现行规格](2026-10-08-a8b-endpoint-fas-reuse-design.md) · [PETSc SNES](https://petsc.org/release/manual/snes/)

停止判据从 ATLAS_MECHANICAL_COARSE_MIN_CYCLES 开始，沿用 GLOBAL_CIRCULATION_MECHANICAL_COARSE_CYCLES 上限。最早检查轮对应两个 Standard 场景都完成的较短预算，ATLAS_MECHANICAL_COARSE_RELATIVE_UPDATE_MAX 取该轮两场景最大归一更新量中的较小值，向下取整，实际落在已对照的后段。该量描述粗解的进展。最终地图质量由发布条件和字段对照检验。[预算与终态实测](../measurements/2026-11-19-atlas-adaptive-generation.md)

## 发布与回退

短预算候选经现有 FAS 大气注入、细网格耦合、水热账本、产物校验和来源格质量报告。粗网格达到上限即完成固定预算。早停候选遇到与初猜有关的求解失败或任一已求得的气候质量指标失败时，使用固定预算重试一次。取消与无关的输入错误按现有路径传播。只有最终选择的气候参与径流、河流和潜在植被生成，并随 Atlas 一次发布。适用范围为 Atlas Standard，其他档位及独立 Formation 沿用固定预算。

提升原子 Atlas 产物阶段 ATLAS_CURRENT_VERSION，配方生成器据此走身份比较。测量用同一地形与强迫比较月温、降水、风、河段及径流。原生 UI 从「文件 → 新建」选择 Civ Atlas 和「标准」，分别生成默认种子 42 与球体海湾种子 27276201。对照年降水、近地风、河口及点选水类，确认新世界完成后地图可以平移缩放。最终验收使用者在原生窗口完成。

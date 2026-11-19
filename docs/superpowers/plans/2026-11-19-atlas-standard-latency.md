# 缩短 Atlas Standard 首帧耗时

- [x] 用现有 Civ Atlas 原生路径测量 Standard 的冷生成。种子 42 使用平面默认视图，种子 27276201 使用已有的海湾球体场景。记录气候、海岸、几何、首视图细化和 GPU 安装的分段耗时。
- [x] 按实测热点减少重复工作。沿用床高求值、C2 物理和离散算子。对独立工作并行时保持逐格元运算与归约顺序。以串行基准测试比较工作池配置。
- [x] 接入 UI。通过原有 Atlas 重建路径原子发布完整世界，用同一原生窗口、配方与视图取得前后对照。以应用首帧提交作为时延代理，另核对 GPU 回读及点选。
- [x] 核对完整世界指纹与直接消费者。最终两组 Standard 冷生成首帧约为 16.68 s，较基线缩短约 21%。记录峰值工作集和 UI 复核入口。

分段耗时、界面复核入口及适用范围见[实测记录](../measurements/2026-11-19-atlas-standard-latency.md)。

## 每项承重技术的出处

- C2 离散和时间分裂沿用 [A7 规格](../specs/2026-10-06-a7-gravity-wave-time-splitting-design.md) 与 [Wicker 和 Skamarock（2002）](https://doi.org/10.1175/1520-0493%282002%29130%3C2088%3ATSMFEM%3E2.0.CO%3B2)。
- 独立任务用已有的 [Rayon `join` 与工作窃取](https://docs.rs/rayon/latest/rayon/fn.join.html)，发布有顺序的数据时沿用 [Rayon 的有索引并行迭代](https://docs.rs/rayon/latest/rayon/iter/trait.IndexedParallelIterator.html)。
- 参考水汽柱维持[现有成形水热规格](../specs/2026-09-03-p4-water-heat-correction-design.md)中的参考温湿剖面，采用 [Rust `OnceLock`](https://doc.rust-lang.org/std/sync/struct.OnceLock.html) 复用对固定层定义积分所得的结果。
- 编译优化等级用同机冷生成对照确定，按 [Cargo 的包级 Release 配置](https://doc.rust-lang.org/cargo/reference/profiles.html) 生效。
- 海岸拓扑与采样范围沿用[单层真值规格的 R3 修订](../specs/2026-11-03-world-truth-scope-design.md)与项目固定版本的 Civ Atlas 地形求值。
- 生成、发布及取消的测量口径沿用[原生构建阶段记录](../measurements/2026-09-30-phase-a-performance.md)。

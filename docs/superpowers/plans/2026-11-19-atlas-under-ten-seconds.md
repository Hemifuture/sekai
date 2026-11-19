# Atlas Standard 十秒内冷生成

- [x] 复测 `ac50eec` 的两个原生场景：默认平面种子 42、海湾球体种子 27276201。
- [x] 分离海岸采样与工作网格重扫的成本，复用不随这一轮局部细化而变化的计算。
- [x] 分离 C2 耦合积分和机械初猜成本，共享同一状态的算子结果与工作空间；保留原账本和发布门禁。
- [x] 在原有 UI 发布链路串行实测冷配方的首帧、分段耗时与峰值工作集，核对产物身份、GPU 回读和点选。
- [x] 记录适用范围与用户复核入口，见[本轮实测](../measurements/2026-11-19-atlas-standard-latency-followup.md)。
- [ ] 从 C2 端点和海岸局部细化继续缩短冷生成，使两个 Standard 场景均低于十秒。数值若需改变，先在声明尺度做离线物理对照，再修订规格、提升产物及配方身份，并复核界面。

## 每项承重技术的出处

- 海岸查询与发布保持[真值范围规格 R3](../specs/2026-11-03-world-truth-scope-design.md)；采样器复用基于现有 Civ Atlas `Gullies` 的局部噪声缓存，索引并行见 [Rayon `IndexedParallelIterator`](https://docs.rs/rayon/latest/rayon/iter/trait.IndexedParallelIterator.html)。球面归一化仍按既有最大分量缩放与 `hypot` 补偿路径，保留派生格网直接路径的舍入顺序。
- C2 分裂积分保持 [A7 规格](../specs/2026-10-06-a7-gravity-wave-time-splitting-design.md)及 Wicker 与 Skamarock（2002）；机械初猜的 FAS 与最终态门禁见 [A8b 规格](../specs/2026-10-08-a8b-endpoint-fas-reuse-design.md)。
- 首帧、运行环境、配方及冷缓存判定沿用[上轮实测记录](../measurements/2026-11-19-atlas-standard-latency.md)。

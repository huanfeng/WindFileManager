# 贡献指南

欢迎为 WindFM 提交问题反馈、功能建议和 Pull Request。

## 签署贡献者许可协议

首次提交代码或文档的 Pull Request 后，请阅读 [WindFM CLA](CLA.md)，然后在 PR 中评论：

```
I have read the CLA Document and I hereby sign the CLA
```

CLA Assistant 会记录签署并重新检查该 PR。签署后检查状态未更新时，请单独评论 `recheck`。
CLA 允许维护者以其他开源或商业条款再许可贡献，贡献者保留对其贡献的著作权。

## 提交 Pull Request

1. 参照 [README](README.md) 配置 Rust、Windows 构建环境及独立的 WindUI 依赖。
2. 运行 `cargo fmt --all -- --check` 和 `cargo test --workspace`。
3. 在 PR 中说明变更、验证方式以及第三方代码或素材的来源和许可限制。

问题反馈和功能建议可提交到 [GitHub Issues](https://github.com/huanfeng/wind-filemanager/issues)。
报告 Bug 时请附上 WindFM 和 Windows 版本、重现步骤、预期行为与实际行为。
# 给 AI 助手的项目约定

<!-- 本文件只存在于 personal fork 的 local 分支，不属于上游 wezterm -->

## CodeGraph

本仓库已建索引（`.codegraph/`，已被 `.git/info/exclude` 排除，不入库）。
结构性代码分析先用它定位，再读必要源码验证实际实现。

必须先用 CodeGraph 的场景：

1. 分析功能实现流程、模块间调用关系；
2. 查某函数/结构体的调用者和被调用者；
3. 改、删、重命名之前评估影响范围；
4. 分析跨文件、跨模块的代码依赖；
5. 定位某功能的入口和完整调用链。

工具对应关系（MCP 名字与 shell 子命令输出一致，任选其一）：

| 要做的事 | MCP | shell |
|---|---|---|
| 一次拿到相关符号源码 + 调用路径（首选） | `codegraph_explore` | `codegraph explore "<符号名或问题>"` |
| 按名字找符号 | `codegraph_explore` | `codegraph query <name> [-k kind]` |
| 读单个符号源码 + 调用轨迹 | — | `codegraph node <name>` |
| 谁调用它 | explore 返回的 blast radius | `codegraph callers <name>` |
| 它调用谁 | 同上 | `codegraph callees <name>` |
| 改它的影响面 | 同上 | `codegraph impact <name> [-f 文件] [-d 深度]` |
| 谁实现了这个 trait | — | `codegraph implementations <name>` |
| 变更影响哪些测试 | — | `codegraph affected [files...]` |

**别名**：`symbol_search` / `get_callers` / `get_callees` / `analyze_impact`
是别家的叫法，本机没有同名工具，按上表换算即可。

**不要**为了这些调用 CodeGraph：纯字面量搜索（日志文案、配置键名、用户可见
字符串）、单文件的局部修改、读一个已知路径的文件——rg/grep/Read 更快。

索引滞后约 1 秒；报 "not in index" 或怀疑过期时先 `codegraph sync`。
CodeGraph 不可用或索引不完整时退回 rg/grep，并在回复里说明原因。

## 其他约定

- 提交信息格式见 `docs-internal/commits.md`；同步上游 / 推送 / 发布见
  `docs-internal/push-and-release.md`。
- 功能文档在 `docs-internal/<feature>.md`，改代码时同一次提交里一并更新。

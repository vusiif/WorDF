# KindProbe 与 WorDF：`cfb` 0.10 → 0.17 升级任务书

日期：2026-12-26。`cfb` 负责读 `.doc`、`.xls`、`.msi` 这类旧式复合文件。

**完成记录（2026-12-27）**：WorDF 已在 `windows-sync`（`b236ba9`）和 `toss-integration`（`64bc518`）升级直接依赖 `cfb` 至 0.17.0，并移除旧 DOC 渲染入口。Toss `master`（`e5806635`）已锁定 WorDF `64bc518` 与 KindProbe `9ee79955`，其锁文件中只保留 `cfb` 0.17.0，Windows 和 Linux CI 均通过。下文保留升级前的基线与验收要求。

## 为什么要升

Toss 自己、`rwml`、`calamine` 都已改用 `cfb` 0.17。现在只剩 KindProbe 和 WorDF 还用 0.10，
所以 Toss 里仍带着两份。两边都升完，旧的那份（连同 `byteorder` 的这条引用）就能去掉。

## KindProbe

- 起点：分支 `toss-integration`，Toss 目前用的提交是 `2233899a8a71c0ad14505cf7fe69d895bc444209`。
- `Cargo.toml`：`cfb = "0.10.0"` 改为 `cfb = "0.17"`。
- 运行 `cargo update -p cfb`，提交 `Cargo.lock`。
- 源码不用改。

## WorDF

### 1. 升 `cfb`

- 起点：分支 `toss-integration`，Toss 目前用的提交是 `faa53a28316b80b411b58670738bfb5814a9e8fb`。
  `windows-sync` 分支同样改。
- `Cargo.toml`：`cfb = "=0.10.0"` 改为 `cfb = "=0.17.0"`。
- 源码不用改。
- WorDF 单独构建时，来自 crates.io 的 `rwml` 0.1.5 仍会带着 `cfb` 0.10，暂时会有两份，这是正常的。
  在 Toss 里不会，因为 Toss 用的是自己维护的 `rwml`。
- **`rwml` 请继续写 `=0.1.5`。** Toss 靠这个版本号换成自己的那份；单方面改版本号，替换就会失效。

### 2. 删掉会崩溃的旧转换入口（建议）

`src/compat.rs` 里的 `convert_route_a_doc_rwml` 和 `convert_route_a_doc_rwml_with_fonts`
调用 `rwml` 自带的 PDF 渲染。上游 `rwml` 0.1.7 的更新说明承认，之前所有版本读特制文件时可能让程序崩溃。

我用 `rwml` 0.1.5 直接试了 8 份特制 `.doc`：其中 5 份在 PDF 渲染时栈溢出，程序直接退出；
只读取内容、或只写成 DOCX，8 份都正常。

- 影响范围：WorDF 源码里没有别处调用这两个函数，命令行走不到；只有把 WorDF 当库、直接调用它们的程序会受影响。
- Toss 不受影响：它的 `rwml` 里没有这段渲染代码。
- 做法：删掉这两个函数，再去掉 `rwml` 的 `render` 特性
  （`toss-integration` 分支上是 `rwml-render` 特性，`windows-sync` 分支上直接写在依赖里）。
- 这是公开接口，删除属于不兼容改动，请在更新说明里写明。
- 这一步我没有试做，删完请跑全部测试。

## 验证

已经在导出的副本里试升过，原仓库没有动过：

| 项目 | 升级前 | 升级后 |
|---|---|---|
| KindProbe（`2233899a`，默认特性） | 275 通过，0 失败 | 275 通过，0 失败 |
| WorDF（`faa53a28`，默认特性） | 134 通过，0 失败，1 忽略 | 134 通过，0 失败，1 忽略 |

只在 Windows 上试过，没有在 Linux 上跑，也没有测速度。

## 完成后告诉 Toss

给出两个仓库各自的新提交号。Toss 这边会换上新提交，确认 `cfb` 0.10 已经消失，再跑两个平台的全套测试。

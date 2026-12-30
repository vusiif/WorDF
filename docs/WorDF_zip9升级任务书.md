# WorDF 升级任务书：`zip` 9 与 `rwml` 0.1.5

> **历史任务，已完成。** 当前 `master` 的锁文件已统一到 `zip 9.10.1` 与 `rwml 0.1.5`。下方保留当时的分支和迁移背景，当前状态以 [Cargo.lock](../Cargo.lock) 和交接文档为准。

2026-12-25，由 Toss 一侧提出。改动已在 WorDF 的临时副本里完整试过，附两份可直接套用的补丁。

## 要做什么

把 WorDF 里的两份旧 `zip`（2.6.1 和 8.6.0）统一到 9.x，同时把 `rwml` 从 0.1.4 升到 0.1.5。

**原因**

- `cargo audit` 对这两份旧 `zip` 共报 14 条漏洞公告。WorDF 目前在 `.cargo/audit.toml` 里忽略了它们，理由是漏洞代码走不到。升级后这些公告直接消失，不必再忽略。
- `rwml` 0.1.5 的更新记录写明，9.0.3 之前的 `zip` 已全部从 crates.io 撤回（yank）。现有锁文件还能用，但没有锁文件时无法重新解析依赖。
- `rwml` 0.1.4 要求 `zip` 2.x，0.1.5 改为 9.x，所以两者要一起升。
- Toss 固定使用 WorDF 的提交。WorDF 不升，Toss 就清不掉这两份旧 `zip`。

## 先看清分支

| 分支 | 提交 | 说明 |
|---|---|---|
| `toss-integration` | `550fb3b` | **Toss 实际使用的分支**，含 `toss-preview` feature |
| `windows-sync`（默认分支） | `7c7cede` | 没有 `toss-preview` |

两个分支从 `fe2a82e` 分开，互不包含。**Toss 需要的是 `toss-integration` 上的提交。** 只改 `windows-sync`，Toss 用不上。

建议两个分支都改，至少先改 `toss-integration`。

## 怎么改

### 1. 依赖版本

| 文件 | 原来 | 改为 |
|---|---|---|
| `Cargo.toml` | `rwml = "=0.1.4"` | `"=0.1.5"` |
| `Cargo.toml` | `zip = "2.6.1"` | `"9.9"` |
| `patches/docxide-pdf/Cargo.toml` | `zip = "8.1.0"` | `"9.9"` |

feature 都不变，`zip` 继续用 `default-features = false, features = ["deflate"]`。

`zip` 请写 `"9.9"`，不要写成 `"=9.9.0"` 这样的精确版本。Toss 里另有组件也用 `zip` 9，精确版本容易互相冲突。锁文件会解析到 9.10.1。

`cfb` 保持 `=0.10.0`，`quick-xml` 保持 `0.41`。`rwml` 0.1.5 仍依赖这两个版本，单独升只会多出一份重复依赖。

### 2. 代码

只有一类不兼容：`ZipFile::name()` 和 `ZipArchive::file_names()` 过去直接给出字符串，现在返回 `Result`，名字无法解码时会报错。

在 `src/format/docx.rs` 加一个辅助函数：

```rust
/// An entry's name, or a `CorruptInput` error when it cannot be decoded.
pub(crate) fn zip_entry_name<R: std::io::Read>(
    file: &zip::read::ZipFile<'_, R>,
) -> Result<String, ConversionError> {
    file.name()
        .map(|name| name.into_owned())
        .map_err(|e| ConversionError {
            kind: ConversionErrorKind::CorruptInput,
            message: format!("Undecodable zip entry name: {}", e),
        })
}
```

然后把 `file.name().to_string()` 换成 `zip_entry_name(&file)?`：

| 文件 | `toss-integration` | `windows-sync` |
|---|---|---|
| `src/format/docx.rs` | 1 处 | 1 处 |
| `src/docx_adapt/mod.rs` | 2 处 | 1 处 |
| `src/metadata/docx.rs` | 1 处 | 1 处 |
| `src/analyze/mod.rs` | 1 处 | 1 处 |
| `tests/perf_stage_bench.rs` | 1 处，见补丁 | 没有这个文件 |

**这里不能用 `unwrap_or_default()`，也不能跳过读不出名字的条目。** `validate_docx_package` 靠名字检查路径穿越和重复条目，读不出名字就必须拒绝整个文件。

`patches/docxide-pdf/src/docx/styles.rs` 的 `parse_theme` 是例外。它只是在找主题文件，跳过读不出的名字即可：

```rust
let names: Vec<String> = zip
    .file_names()
    .filter_map(|name| name.ok().map(|name| name.into_owned()))
    .collect();
```

### 3. 清理忽略清单

`.cargo/audit.toml` 里忽略的 8 条公告（`RUSTSEC-2026-0367`、`0368`、`0369`、`0429`、`0545`、`0546`、`0547`、`0548`）都可以删掉，连同上面的说明注释。补丁没有包含这一步。

## 套用补丁

补丁和本文件放在一起，不含 `Cargo.lock`。在对应分支的干净工作树里执行，路径换成实际位置：

```powershell
git apply <补丁所在目录>\toss-integration.patch
```

```powershell
cargo update -p rwml -p zip@2.6.1 -p zip@8.6.0
```

第二条命令只更新这几项及其必需的依赖。`windows-sync` 用 `windows-sync.patch`，步骤相同。

## 已经验证的

环境为 Windows x64、Rust 1.101.0。

| 项目 | 结果 |
|---|---|
| `toss-integration` 全部测试 | 124 项通过，0 失败，与升级前数量相同 |
| `windows-sync` 全部测试 | 119 项通过，0 失败 |
| 两个分支的 Clippy（`-D warnings`） | 通过 |
| 转换结果对比（`toss-integration`） | 43 份 DOCX 和 9 份 DOC，升级前后的 PDF **逐字节相同** |
| 去掉忽略清单后的 `cargo audit` | 14 条漏洞降为 0。剩下 `rustybuzz`、`ttf-parser` 等提醒，升级前就有 |
| 接回 Toss 的临时副本 | 能编译，Word、PDF、EPUB、表格相关的 332 项测试通过 |

## 还没验证的

- WorDF 在 Linux 和 macOS 上的编译与测试，需要靠 WorDF 的 CI 或本机补上。
- WorDF 目前固定的 Rust 1.100.1。`zip` 9.10.1 声明的最低版本是 1.89，应当没有问题，但没有实际编过。
- 体积和转换速度的变化。
- 名字无法解码的 ZIP 条目没有现成测试，建议补一个：条目名损坏的 DOCX 应返回 `CorruptInput`。

## 行为上的变化

以下来自 `rwml` 0.1.5 的更新记录，针对它自己读取 DOCX 的部分：

- 解压后超过声明大小的条目现在会读取失败。
- ZIP 附加字段被截断的文件不再能打开。

都是对损坏文件更严格，正常文档不受影响。

## 完成后交给 Toss 什么

请给出 `toss-integration` 上的**新提交号**，并确认已推送到 GitHub。Toss 一侧会自行完成：

- 更新 `wordf` 和 `docxide-pdf` 两处固定的提交号，必须是同一个提交。
- 把自己的 `zip` 升到 9.10.1、`rwml` 升到 0.1.5。
- 修改 `src/backend/word_pdf.rs` 和 `src/backend/epub.rs` 各一处同类调用。

做完后，Toss 的漏洞公告会从 20 条降到 6 条。剩下 6 条来自 `docx-rs` 带入的 `zip` 0.6.6，与 WorDF 无关。

## 顺带一提

`toss-integration` 上有几个文件没有通过 `cargo fmt --check`，升级前就是这样：`src/backend.rs`、`src/docx_adapt/mod.rs`、`src/font/system.rs`、`tests/perf_stage_bench.rs`。补丁没有动这些排版，建议另开一次提交处理。

# WorDF 第三轮代码审查与优化建议

> 审查日期：2026-12-25  
> 项目：`WorDF`（Rust 独立离线 DOC / DOCX 转 PDF 引擎）  
> 审查分支：`windows-sync`  
> 锁定提交：`7c7cede13d2601b7170b3a781c7920cafa87b886`  
> Cargo 版本：`1.1.0`  
> 工具链：`rustc 1.100.1` / `cargo 1.100.1`（Windows 实测）  
> 审查方式：5 路 Swarm 独立分域静态源码审计（核心与加密、CLI 与事务、字体与 XML 适配、Vendor 补丁与供应链/CI/发布脚本、测试体系）+ 本机实跑格式化、Clippy、双 Feature 全量测试、文档构建、依赖树分析与安全审计。

---

## 0. 执行摘要与实测基线

### 0.1 总体评价

相较于第二轮审查（`v1.0.0` 末期），WorDF `v1.1.0` 已落地了结构化 Agile XML 解析、HMAC 数据完整性校验、安全密码输入载体、`FontResolver` 统一入口、SHA-256 `--resume` 指纹、单遍 DOCX ZIP 改写、DOC `rwml` 分析桥接以及三平台 CI，工程成熟度有明显跃升。

但本轮结合源码逐行核验、`patches/docxide-pdf` 深度审计与实机测试，仍暴露出 **7 项 P0 级高危问题**（含任意文件/符号链接覆盖、ZIP/图片/XML 单元素多 GB OOM Abort、Core API 重复页码越界 Abort、解密前 CFB 防护缺口、已消费流 `raw_copy_file` 损坏及 CMap 整数溢出），以及 **17 项 P1 级安全、正确性与合规缺陷**。同时，`v1.1.0` 引入的新机制（如 `.wordf-fingerprint` 旁车文件、`FontResolver` 多级回退、`--resume`、单遍适配）在边界场景下存在显著的“部分修复”或新引入的回归风险。

建议将下一小版本定位为 **`v1.1.1` 安全止血与正确性加固版**（清空全部 P0 与高危 P1），再规划 **`v1.2.0` 架构收敛与供应链瘦身版**。

**优先级定义：**
- **P0**：任意文件覆盖/数据丢失、可触发进程 Abort/OOM 的 DoS 向量、严重安全边界绕过；
- **P1**：密码学/正确性缺陷、线程安全/事务持久性隐患、许可证合规违规、CI/发布脚本不可用；
- **P2**：明显性能与内存浪费、供应链臃肿、错误处理与文档漂移、批量资源控制缺失；
- **P3**：防御纵深加固、边界体验与仓库卫生。

### 0.2 本机实测验证基线（Windows, `rustc 1.100.1`）

| 命令 | 退出码 | 结果（通过/失败/忽略） | 警告数 | 关键观察 |
|---|---:|---|---:|---|
| `git status --short`（前后核对） | 0 | — | 0 | 工作区无已跟踪变更（仅存既有未跟踪 `docs/WORDF_TOSS_BRANCH.md`） |
| `cargo fmt --check` | 0 | — | 0 | 格式完全合规 |
| `cargo clippy --all-targets -- -D warnings` | 0 | — | 0 | 4.40s 通过 |
| `cargo clippy --all-targets --no-default-features -- -D warnings` | 0 | — | 0 | 0.63s 通过 |
| `cargo test --all-targets` | 0 | 119 / 0 / 0 | 0 | lib 39（**45.99s**）、bin 12、集成测试 68（5 个 `#[cfg(unix)]` 未编译） |
| `cargo test --all-targets --no-default-features` | 0 | 113 / 0 / 0 | 0 | lib 39（**40.19s**）、bin 12、集成测试 62 |
| `cargo test --doc` | 0 | 0 / 0 / 0 | 0 | 仓库尚无文档测试 |
| `cargo doc --no-deps` | 0 | — | 0 | 10.94s 通过，0 警告 |
| `cargo tree -d` | 0 | — | — | 存在 **11 组重复依赖族**（含 `zip v2/v8`、双字体栈、`pdf-writer`、`zstd`） |
| `cargo audit` | 0 | 0 阻断漏洞（198 deps） | 6 允许警告 | 2 个 unmaintained（`rustybuzz`、`ttf-parser`），4 个 yanked（`serde*` 1.0.229、`pin-project-lite` 0.2.17）；8 项 `zip` 公告由 `.cargo/audit.toml` 全局忽略 |

---

## 1. 第二轮审查问题修复情况逐项核验

| 第二轮编号 | 问题描述 | 本轮核验状态 | 源码与实测证据 |
|---|---|---|---|
| **2.1 [P0]** | 批量 JSON 报告可能覆盖输入或 PDF | **部分修复** | `create_and_validate_batch_plan`（`src/cli/batch/paths.rs:94-189`）已在启动前校验报告与输入/PDF 冲突；**残留**：无条件写入 `.wordf-fingerprint` 旁车绕过全部校验（P0-1）；批量未拒绝 `--report-json -`（P1-8）；ASCII-only 大小写折叠遗漏 Unicode（P1-10）；`--resume` 强行覆写报告（P1-5）。 |
| **2.2 [P0]** | 加密处理发生在核心输入限制之前 | **部分修复** | `MAX_INPUT_BYTES` 已提前至 `decrypt_office_document` 之前（`src/lib.rs:227`、`src/crypto/mod.rs:21`）；**残留**：解密前 `comp.walk()` 无 `MAX_DOC_STREAMS` 上限，吞掉 `read_to_end` 错误且未检查 `+1` 溢出哨兵（P0-5）。 |
| **2.3 [P1]** | Agile Encryption XML 解析不够健壮 | **部分修复** | 已改用 `quick-xml`（`src/crypto/agile/parser.rs`）；**残留**：无效/缺失属性静默回退默认值、非 8 倍数 `keyBits` 与未校验 `blockSize`、部分 `<dataIntegrity>` 静默跳过 HMAC、`Event::Empty` 作用域泄漏与非密码加密器误解析（P1-2）。 |
| **2.4 [P1]** | 加密数据完整性校验不足 | **部分修复** | 已实现 `dataIntegrity` HMAC 与常量时间比较（`src/crypto/agile/mod.rs:139-181`）及 `ZeroizeBuffer`；**残留**：`package_key` 错用 `p_enc.key_bytes`（P1-1）、截断 HMAC 密钥未拒、密文上界未校验、`ZeroizeBuffer` 非 volatile 易被 LTO 消除且多处中间缓冲区未清理（P1-3）、缺真实 Word 加密样本（§3.1）。 |
| **2.5 [P0]** | `--analyze` 可能覆盖源文件且无界读取 | **部分修复** | `src/cli/analyze_route.rs:29-52,71` 已补齐隔离、`-` 拒绝与有界读取；**残留**：未检查 `is_file()` 会被 FIFO/设备挂起（P1-9）；检查未解密原始字节导致加密 `.docx` 误报 `input.extension_mismatch`（P1-7）。 |
| **2.6 [P1]** | 多级字体回退尚未贯通 PDF 转换 | **部分修复** | 已引入 `FontResolver`（`src/font/resolver.rs`）并接入 `analyze` 与 `docx_adapt`；**残留**：混排 Run 未拆分、Core API 字体字节未注入 `docxide-pdf`、`w:eastAsiaTheme` 覆写、`DOCXIDE_FONTS` 单文件失效、预检扫描原始 XML 且忽略文档可用字体（P1-11 ~ P1-13）。 |
| **2.7 [P1]** | `--resume` 可能错误跳过转换 | **部分修复** | 已改用 SHA-256 指纹与 `%PDF-`/`%%EOF` 校验，加密文件跳过前先验证密码；**残留**：未验证旁车覆盖风险（P0-1）、静态盐单轮 SHA-256 密码哈希泄露（P1-4）、强制开启 `overwrite`（P1-5）、元数据拼接碰撞/漏输入扩展名/未校验输出 PDF 哈希（P1-6）。 |
| **2.8 [P1]** | 批量冲突检测文件系统边界问题 | **部分修复** | 已增加动态 `is_dir_case_insensitive` 与 `OsString` 映射；**残留**：仅 ASCII 折叠遗漏 Unicode 与 NFC/NFD、`to_string_lossy()` 造成 `\u{FFFD}` 假碰撞、探测文件名仅含 PID 易竞争且只探测根目录（P1-10）。 |
| **2.9 [P1]** | 文档分析统计不准确 | **部分修复** | `count_xml_element_starts` 已校验标签边界，`analyze_doc_package` 已桥接 `rwml`；**残留**：硬编码 `w:` 前缀且计入 XML 注释/CDATA，与 `convert()` 存在 5 处诊断分歧（P1-15）。 |
| **2.10 [P1]** | 依赖安全问题尚需正式处理 | **未解决** | `zip 2.6.1` 与 `8.6.0` 双版本并存，`.cargo/audit.toml` 全局静默忽略 8 项公告且无期限/责任人；`rustybuzz` 与 `ttf-parser` 仍未处理；新增 4 个 yanked crate（P2-2、P2-3）。 |
| **2.11 [P2]** | 页面范围解析边界与 Core API 绕过 | **部分修复** | `PageRange::parse` 已先去重再判限，`convert()` 已调 `validate_page_indices`；**残留**：Core API 仍接受重复/空页码触发越界 Abort（P0-4），`PageRange::parse` 存在重复段 CPU DoS（P2-6）。 |
| **2.12 [P2]** | 命令行密码泄露风险 | **部分修复** | 已新增 `--password-prompt`/`-file`/`-stdin`/`-env` 与部分 `Debug` 脱敏；**残留**：`--password-stdin` 与 `-` 输入冲突未检（P1-6 旁项 P1-7）、`PasswordOptions` 未脱敏、读取无上限、内存未零化（P2-7）。 |
| **3.1 [P2]** | 保留 DOCX 快速路径借用语义 | **部分修复** | `src/backend.rs` 已保留 `Cow`；**残留**：`src/docx_adapt/mod.rs:88-252` 仍先分配 `Vec::with_capacity` 并 `raw_copy_file` 全包后才丢弃（P2-1）。 |
| **3.2 [P2]** | 减少字体字节与配置克隆 | **部分修复** | 已加 `OnceLock`；**残留**：无条件调用 `embedded_cjk_font_bytes()` 击穿延迟解压，每次构造逐字节比对 13.9 MiB 并深拷贝 `FontCmap`（P2-1）。 |
| **3.3 [P2]** | 批量全局内存预算与超时 | **仍未解决** | 仅将上限从 64 降至 16，仍无 `--max-memory`、`--timeout` 或异常隔离（P2-5）。 |
| **3.4 [P2]** | 优化密码哈希循环分配 | **已修复** | `src/crypto/agile/kdf.rs:69-81` 已复用栈缓冲区实现 0 堆分配（注：非 volatile 零化见 P1-3）。 |
| **§6** | 跨平台 CI 与 Full/Lite 验证 | **部分修复** | 已建三平台 CI；**残留**：缺 `--locked`、`--no-default-features`、`--release`、`permissions` 与 Action SHA 锁定（P1-17）。 |

---

## 2. 第三轮审查发现的核心问题

### 2.1 P0 — 数据安全、进程 Abort 与资源炸弹绕过

#### P0-1. 无条件、非原子、跟随符号链接的 `.wordf-fingerprint` 旁车写入可覆盖任意文件与 JSON 报告
- **位置**：`src/cli/resume.rs:112-116, 187-190`、`src/cli/single/mod.rs:230`、`src/cli/batch/worker.rs:130`
- **核实事实**：每次转换成功后（**即使未传 `--resume` 且未传 `--overwrite`**），WorDF 都会直接调用 `fs::write(&sidecar, fingerprint.as_bytes())` 写入 `<output.pdf>.wordf-fingerprint`。该路径从未进入 `validate_and_isolate_targets`（`src/transaction/validate.rs:28-120`）或 `create_and_validate_batch_plan`（`src/cli/batch/paths.rs:94-189`）的实体隔离与符号链接校验。
- **危害场景**：
  1. 在共享输出目录中预先放置符号链接 `out.pdf.wordf-fingerprint -> /important/file`，WorDF 转换完成后会直接跟随符号链接并用 64 字节十六进制字符串覆盖目标文件；
  2. 执行 `wordf in.docx -o out.pdf --report-json out.pdf.wordf-fingerprint` 可通过全部前置校验，报告提交成功后再被 `write_resume_fingerprint` 静默覆盖销毁；
  3. 非原子截断写入在崩溃时会留下损坏旁车，默认 umask 下权限全局可读。
- **修复建议**：仅在启用 `--resume` 时写入旁车（或将所有旁车路径纳入前置隔离矩阵，拒绝与输入/PDF/报告冲突），通过 `validate_output_target` 拒绝符号链接，并使用 `create_exclusive_temp_file`（`0600`）+ `sync_all()` + `atomic_commit_rename` 原子落盘。

#### P0-2. DOCX 伪造 ZIP 头尺寸与非 `word/media/` 路径绕过 64 MiB 解压和图片像素预算
- **位置**：`src/format/docx.rs:73-179`、`src/docx_adapt/mod.rs:96-112, 166-190`、`src/analyze/mod.rs:131-143`、`patches/docxide-pdf/src/docx/mod.rs:868-909, 1037-1039`
- **核实事实**：
  1. `validate_docx_package` 对所有 XML/关系/图表/字体条目**仅信任 ZIP 中央目录头 `file.size()` / `file.compressed_size()`**，不校验真实解压流字节数；对 `word/media/*` 在读入前 64 KiB 解析出尺寸后即停止读取；
  2. `adapt_docx_with_resolver_and_metadata` 与 `analyze_docx_package` 仅按单个 `is_text_part` 上限（16 MiB）截断，**没有跨条目累计实际解压字节预算**；
  3. `patches/docxide-pdf` 内部 `read_zip_text` / `read_zip_bytes` / `parse_zip` 均调用无界 `read_to_string` / `read_to_end`；
  4. 图片尺寸/像素检查仅匹配精确小写前缀 `word/media/`，而 `docxide-pdf` 支持经由关系文件引用任意路径（如 `word/Media/bomb.png`、`/evil.png`），且 `word/styles.xml` > 8 MiB 在 `docx_adapt` 中被静默透传而非拒绝。
- **危害场景**：
  - 构造 900 个伪报 `file.size() = 100` 的 `word/header001.xml..900.xml`（每条 DEFLATE 解压至 16 MiB），轻松绕过 64 MiB 总预算与压缩比检查（压缩比仅在声明 > 1 MiB 且 `compressed_size > 0` 时触发），强制解压高达 **14.4 GiB**；
  - 将超大分辨率 PNG/GIF/TIFF 置于 `word/Media/` 或根目录，或伪造 PNG 头后接 500 MiB DEFLATE 流，直接绕过校验并在 `docxide-pdf` 中 OOM Abort。
- **修复建议**：在 `validate_docx_package` 中对所有条目流式统计真实解压字节（同时校验单条目上限、累计 64 MiB 上限、`actual_bytes == header_size` 与真实压缩比）；按路径规范化/文件魔数而非硬编码 `word/media/` 执行图片像素限制；同步在 `patches/docxide-pdf` 的 `read_zip_text`/`read_zip_bytes` 内叠加 `.take(limit + 1)` 与累计预算。

#### P0-3. `patches/docxide-pdf` 图表、`altChunk` 表格、阴影模糊与 WMF 光栅分配存在单元素多 GB OOM/Abort 向量
- **位置**：
  - `patches/docxide-pdf/src/docx/charts.rs:36-53`（`collect_indexed_pts`）
  - `patches/docxide-pdf/src/docx/alt_chunk.rs:614-684`（`cell_colspan`、`convert_table`）
  - `patches/docxide-pdf/src/docx/tables.rs:407-417`、`patches/docxide-pdf/src/pdf/table_layout.rs:1716-1735`
  - `patches/docxide-pdf/src/docx/wmf.rs:189-224`（`composite_blits`）
  - `patches/docxide-pdf/src/pdf/color.rs:58-70, 103, 213-221`（`generate_shadow_mask`、`generate_inner_shadow_mask`）
- **核实事实**：
  1. `charts.rs:50-51`：`let count = pts.last().map(|(idx, _)| idx + 1).unwrap_or(0); let mut values = vec![default; count];`，其中 `idx` 为 XML 属性直接解析出的无界 `usize`。单条 30 字节 `<c:pt idx="1000000000"><c:v>1</c:v></c:pt>` 即请求分配 4 GB～24 GB 内存，`idx = usize::MAX` 直接溢出 Panic；
  2. `alt_chunk.rs:614-684` 未限制 `colspan` 大小即执行 `vec![72.0; max_cols]` 且 `.sum()` 可溢出；`tables.rs` / `table_layout.rs` 对 `u16::MAX` 级 `gridSpan`/`gridBefore` 无上限防护；
  3. `wmf.rs:218-220` 虽将画布钳位至 5000px，但单次 blit 缩放目标 `dw`/`dh`（最高 `32767 * 4 = 131,068`）未钳位即传入 `image::imageops::resize`，可请求 ~68.7 GB 内存；
  4. `color.rs:62-65, 216-220` 按 XML `extent`/`blurRad` 直接计算 `vec![0u8; (px_w * px_h) as usize]`（含双缓冲模糊），无像素上限且未防乘法溢出。
- **危害场景**：小于 1 KiB 的合法 DOCX 即可绕过全部 WorDF 前置防护，在 `panic = "abort"` Release 构建中瞬间杀死整个 CLI 批量进程或宿主应用。
- **修复建议**：在 `patches/docxide-pdf` 中强制钳位图表索引（如 `<= 10_000`）、表格跨列（`<= 1_024`）、WMF blit 尺寸（`<= canvas_w/canvas_h`）与阴影掩码尺寸（如单边 `<= 2048px`），全面改用 `checked_add`/`checked_mul` 并在超限时返回 `Error::InvalidDocx`。

#### P0-4. Core API 传入重复 `ConversionOptions.pages` 触发 `docxide-pdf` 越界 Panic 导致进程 Abort
- **位置**：`src/pages.rs:117-139`、`src/lib.rs:238-240`、`patches/docxide-pdf/src/pdf/mod.rs:5550-5606`、`patches/docxide-pdf/src/pdf/assembly.rs:212, 514`、`Cargo.toml:41`
- **核实事实**：`validate_page_indices` 仅检查长度和单页号上限，**允许空切片 `Some(vec![])`、无序切片和重复页码 `Some(vec![0, 0])`**。在 WorDF 自研补丁 `render_with_page_filter` 中，`old_to_new` 将 `0 -> 1` 覆写 `0 -> 0`（把第 0 页标题重映射到 `page_idx = 1`），而 `contents_map.remove(&0)` 只成功一次，导致 `page_ids.len() == 1` 而平行数组 `v_valign`/`v_hf`/`v_links`/`v_sec` 长度为 2。
- **危害场景**：库调用方传入 `pages: Some(vec![0, 0])` 转换任一含标题文档时，`assembly.rs:514` 的 `page_ids[entry.page_idx]` 直接越界 Panic，在 `panic = "abort"` 下终止整个宿主进程；无标题文档也会产生链接/页眉错位 PDF；`Some(vec![])` 则被误归类为 `BackendFailure`（退出码 8）而非 `PageOutOfRange`（退出码 3）。
- **修复建议**：在 `validate_page_indices` 中拒绝 `indices.is_empty()` 与非严格递增切片（`indices.windows(2).any(|w| w[0] >= w[1])`）；同时在 `render_with_page_filter` 中防御性去重/拒绝重复索引。

#### P0-5. 解密前 CFB 缺少流数上限、吞掉 `read_to_end` 错误且未检查 `+1` 溢出哨兵
- **位置**：`src/crypto/mod.rs:38-47, 61-86`、`src/format/doc.rs:64-73`
- **核实事实**：
  1. `decrypt_office_document` 遍历 `comp.walk()` 时未检查 `MAX_DOC_STREAMS`（1,000）；
  2. 读取 `/EncryptionInfo`（行 63）和 `/EncryptedPackage`（行 77-79）使用 `let _ = s.take(LIMIT + 1).read_to_end(&mut buf);`，**既丢弃底层 I/O 错误，也从未检查 `buf.len() > LIMIT` 返回 `ResourceLimit`**；
  3. `validate_doc_package`（`src/format/doc.rs:64-73`）仅检查 `/WordDocument` 大小，忽略 `1Table`/`0Table`/`Data`/`ObjectPool/*` 等其他流及总累计字节上限。
- **危害场景**：畸形 CFB 目录项或别名 FAT 链可绕过流数与大小防护，超限/损坏加密流被静默截断并误报 `Encrypted`/`CorruptInput`，而非 `ResourceLimit`。
- **修复建议**：在 `decrypt_office_document` 中前置 `MAX_DOC_STREAMS` 校验、向上传播读取错误为 `CorruptInput`、检查 `len > LIMIT` 返回 `ResourceLimit`；在 `validate_doc_package` 中对所有 CFB 流施加单流与累计字节上限。

#### P0-6. `docx_adapt` 校验清单文件失败/超限时对已消费的 `ZipFile` 调用 `raw_copy_file`
- **位置**：`src/docx_adapt/mod.rs:211-229`
- **核实事实**：当注入元数据（`core_xml.is_some()`）且处理 `[Content_Types].xml` 或 `_rels/.rels` 时，代码从 `file` 读取最多 `max_aux + 1` 字节。若读取出错或超限（`> 8 MiB`），分支直接落空并执行第 227 行的 `writer.raw_copy_file(file)`，**既未返回 `ResourceLimit`/`CorruptInput`，也未像文本/样式分支那样 `drop(file)` 后重新 `archive.by_index(i)`**。
- **危害场景**：对带有超大或损坏清单的 DOCX 使用 `--title` 等元数据参数时，写入已被部分消费的 ZIP 流导致输出损坏或误报内部错误。
- **修复建议**：在 `read_to_end` 失败时返回 `CorruptInput`，在 `data.len() as u64 > max_aux` 时返回 `ResourceLimit`（与 `src/metadata/docx.rs:184-189` 对齐）。

#### P0-7. TrueType Format 12 CMap 未检查 `u32` 加法溢出及 32 位目标偏移溢出
- **位置**：`src/font/cmap.rs:233`（及 `37,44,61,70,87,113,116,125-130,169,176,187,259`）、`src/font/family.rs:33,40,59,66`、`src/metadata/doc.rs:17,25,38,94`
- **核实事实**：`cmap.rs:233` 执行 `let gid = g.start_glyph_id + (code - g.start_char_code);`，在 64 位平台上依然是未检查的 `u32` 加法；另有多处 `u32 as usize` 偏移/长度计算（如 `val_start + cch * 2`）在 32 位目标（`wasm32`/`i686`）会回绕绕过边界检查；`cmap.rs:259` 允许读取超出 `subtable_offset + subtable_len` 的字节。
- **危害场景**：畸形自定义 `--font-path` 字体（`start_glyph_id = 0xFFFF_FFFF`）在 Debug 下直接 Panic，在 Release 下静默回绕为 `0` 误判缺字；32 位目标下畸形字体或 `.doc` 属性流直接切片越界 Panic。
- **修复建议**：全量替换为 `checked_add`/`checked_mul`/`saturating_add`，并在 `Format4Subtable` 中保存 `subtable_len` 严格限制 `glyph_addr` 上界。

---

### 2.2 P1 — 密码学、事务安全、字体链路、许可证合规与工程正确性

#### 密码学与 Agile Encryption
1. **P1-1. `package_key` 错用 `password_encryptor.key_bytes` 而非 `key_data.key_bytes`（`src/crypto/agile/mod.rs:113-119`）**
   - 按 MS-OFFCRYPTO §2.3.4.10–15，包裹密钥长度由 `p:encryptedKey/@keyBits` 决定，解出的包密钥长度由 `keyData/@keyBits` 决定。当文档两者密钥位数不对称（如 256-bit 密码加密器包裹 128-bit `keyData`）时，会误报密钥长度不足或用错 AES 密钥长度导致解密失败。应改为 `info.key_data.key_bytes`。
2. **P1-2. Agile XML 解析器多项宽松默认与状态泄漏（`src/crypto/agile/parser.rs:62-231`、`src/crypto/cipher.rs:17-27`）**
   - `spinCount`/`keyBits`/`blockSize`/`hashAlgorithm` 解析失败或溢出时 `.unwrap_or(...)` 静默回退默认值；`block_size` 未校验 `== 16`；`bits / 8` 接受非 8 倍数；`HashAlgorithm::parse` 用 `.contains()` 会把 `"SHA128"` 误判为 `Sha1`；仅含一半属性的 `<dataIntegrity>` 返回 `Ok(None)` 静默关闭 HMAC；自闭合 `<keyEncryptor .../>`（`Event::Empty`）永久泄漏 `in_pwd_encryptor = true`；行 222 `if in_pwd_encryptor || password_enc.is_none()` 会误解析证书加密器；`.attributes().flatten()` 吞掉属性错误且未使用 `NsReader`。
   - **建议**：改用 `NsReader` 严格校验命名空间、强制必填字段无默认回退、精确匹配算法名、拒绝残缺 `<dataIntegrity>` 与重复关键元素、仅在 `Event::Start` 设置作用域且严禁无作用域解析 `<encryptedKey>`。
3. **P1-3. Agile 完整性/密文长度边界不严与非 volatile 内存零化（`src/crypto/agile/mod.rs:31-42,171-222`、`src/crypto/agile/kdf.rs:17-21,67-83`、`src/crypto/cipher.rs:72-95`）**
   - 行 172 `dig_len.min(hmac_key_buf.len())` 静默接受截断 HMAC 密钥；密文总长未前置校验 `== orig_size.div_ceil(16) * 16`（静默丢弃尾部垃圾，非 16 字节对齐时晚报 `Encrypted`）；未校验 `info_bytes[4..8]` flags（`0x40`）；`ZeroizeBuffer::drop` 与 `.fill(0)` 为普通写入，在 `opt-level = "z"` + `lto = true` 下可被 LLVM 死存储消除（DSE）；HMAC `i_key_pad`/`o_key_pad`/`inner_input`/`outer_input` 及 `derive_key::buf` 完全未清零。
   - **建议**：引入 `zeroize`（或 `write_volatile` + `compiler_fence(SeqCst)`）覆盖全部密钥/HMAC/密码缓冲区；前置校验 flags、HMAC 密钥长度与密文精确填充长度。

#### `--resume` 增量机制与密码安全
4. **P1-4. 全局可读旁车文件内的静态盐单轮 SHA-256 密码哈希构成离线破解预言机（`src/cli/resume.rs:70-78, 187-190`）**
   - `compute_conversion_fingerprint` 使用固定全局盐 `b"SALT_WORDF_PWD_V1:"` 做 1 轮快速 SHA-256 后混入公开旁车指纹。由于其余字段全部公开或可枚举，本地读取密文和旁车即可用 GPU 以每秒数十亿次的速度暴力破解文档密码，完全击穿 Office Agile 100,000 轮 SHA-512 KDF 的防线。
   - **建议**：不要在旁车中哈希明文密码——因解密已前置验证密码正确性，可改为仅哈希解密后明文或为加密输入禁用无盐旁车（或强制 `0600` 权限 + 每文件随机盐高成本 KDF/HMAC）。
5. **P1-5. `--resume` 静默强制 `overwrite = true` 覆盖未托管文件与报告（`src/main.rs:121`、`src/cli/batch/mod.rs:72`、`src/cli/batch/report.rs:69`、`src/cli/batch/worker.rs:120`）**
   - 未传 `--overwrite` 时只要加了 `--resume`，就会覆写无 WorDF 旁车的已有 PDF 和已有 `--report-json`。应保持 `--overwrite` 语义独立，至少不得在无 `--overwrite` 时覆盖无有效旁车的文件或 JSON 报告。
6. **P1-6. `--resume` 指纹存在规范化拼接碰撞、漏项且未校验输出 PDF 哈希（`src/cli/resume.rs:46-52, 81-98, 127-159`、`src/cli/discovery.rs:91-139`）**
   - 元数据与字体名无长度前缀/分隔符拼接（`--title "fooA:bar"` 与 `--title "foo" --author "bar"` 指纹完全相同）；遗漏输入文件扩展名（把 `.docx` 改名为 `.doc` 后在 `--strict --resume` 下误跳过）；未哈希 `DOCXIDE_FONTS` 中的非 CJK 字体且 `read_dir` 顺序非确定；`verify_output_pdf_integrity` 仅查头尾 `%PDF-`/`%%EOF`，未校验输出 PDF 的 SHA-256，中间字节损坏或被替换仍会错误跳过。
   - **建议**：所有字段改为长度前缀编码，纳入输入扩展名、排序后的完整字体清单与目标 PDF 的 SHA-256 校验值。
7. **P1-7. `--password-stdin` 与标准输入文档 `-` 冲突未拦截（`src/cli/args.rs:265`、`src/cli/password.rs:61-78`）**
   - `wordf - -o out.pdf --password-stdin` 会先用 `read_line()` 吞掉并破坏二进制文档流，而非按契约返回退出码 `2`。应在解析阶段立即拒绝该组合。

#### CLI 路由、文件系统事务与跨平台边界
8. **P1-8. 批量模式未拒绝 `--report-json -`；加密 `.docx` 在批量/`--analyze` 误报 `extension_mismatch` 且单文件报告格式错误**
   - `src/cli/batch/mod.rs:71-76` 未检查 `rep_path == "-"`，会直接在当前目录创建 `./-` 并退出 `0`（违反 README 契约）；
   - `src/transaction/executor.rs:125-137`（批量）、`src/cli/analyze_route.rs:103-116`（分析）与 `src/cli/single/report.rs:24-32`（单文件报告）均检查解密前原始字节（加密 `.docx` 的 CFB 头等于 `DOC_MAGIC`），导致所有合法加密 `.docx` 在批量 `--strict` / `--analyze --strict` 下误失败，单文件 JSON 报告误填 `"format": "doc"`。应统一从 `convert()`/`analyze_document()` 返回解密后的真实格式与后端信息。
9. **P1-9. 提交前缺 `sync_all()`、Windows `MoveFileExW`/清理前未关闭句柄、临时文件非独占权限（`src/transaction/temp_file.rs:102-112,171-189`、`atomic.rs:188-204`、`executor.rs:138-156`、`single/mod.rs:187-220`）**
   - 所有生产路径仅调用无实际刷盘效果的 `File::flush()`，从未调用 `sync_all()`；`TempFileGuard` 持有打开的 `fs::File` 直到重命名/删除之后，在 Windows 杀软过滤驱动/SMB/FAT32 上易触发 `ERROR_SHARING_VIOLATION` 遗留 `.wordf_tmp_*`；Windows 临时文件使用默认共享模式与继承 ACL，与 README 宣称的“Windows secure exclusive handles”不符。应改为 `Option<fs::File>`，`sync_all()` 后先 `take()` 显式关闭句柄再执行重命名/删除，并设置 `share_mode(0)`。
10. **P1-10. 非普通文件（FIFO/设备）未拦截导致挂起，以及大小写/Unicode/非 UTF-8 路径边界缺陷**
    - `src/cli/analyze_route.rs:20-26` 与 `src/cli/batch/paths.rs:55-64` 未要求 `is_file()`，遇到命名管道/设备文件会永久阻塞 `read_bounded_file`（死锁批量线程池）；
    - `validate.rs:237` 与 `batch/paths.rs:140,146` 仅做 ASCII 大小写折叠（漏掉 NTFS/APFS 上的 Unicode 大小写等价如 `Über`/`über` 及 macOS NFC/NFD），并用 `to_string_lossy()` 造成非 UTF-8 假碰撞；`is_dir_case_insensitive`（`atomic.rs:268-283`）使用仅含 PID 的可预测探针名 `.wordf_case_probe_{pid}_a`（并发竞争、无 `Drop` 清理、递归批量仅探测根目录）；`--password-file` 与 `--font-path` 经 `to_string_lossy()` 破坏非 UTF-8 路径且逗号拆分破坏含逗号的字体目录路径。

#### 字体回退、DOCX XML 适配与 `--analyze` 一致性
11. **P1-11. `find_missing_glyphs` 与 `resolve_font_for_run` 扫描原始 XML 而非文本节点（`src/docx_adapt/mod.rs:116`、`src/docx_adapt/xml.rs:173`）**
    - 属性值（如 `<w:rFonts w:eastAsia="맑은 고딕"/>`、`<w:pStyle w:val="제목1"/>`）与 XML 注释中的字符会被当成正文检查，导致合法英文/简中文档因属性里的韩文/繁中字名触发 `MissingFont`（而 `--analyze` 报 READY），或令 `resolve_font_for_run` 错按属性中的字选错回退字体。必须统一经 `for_each_xml_text_node`（并解码字符实体）提取文本后再校验/解析。
12. **P1-12. 多级字体回退全链路存在 5 处断点且预检忽略文档自身可用字体**
    - **混排 Run 未拆分**：`src/font/resolver.rs:106-115` 仅按 Run 内首个 CJK 字符选单一字体，`<w:t>中文と한국어</w:t>` 无法拆分到多字体；
    - **Core API 内存字体未注册到渲染器**：`src/backend.rs:53-65` 只注册编译期内置字体到 `docxide-pdf` 的单槽 `OnceLock`，调用方传入的 `fallback_font_bytes` / `fallback_chain` 字节从未进入 `docxide-pdf`；
    - **`w:eastAsiaTheme` 覆写注入字体**：`docx_adapt` 注入 `w:eastAsia` 时未移除 `w:eastAsiaTheme`，而 `patches/docxide-pdf/src/docx/styles.rs:694-700` 中主题属性优先级更高，导致回退失效；
    - **`DOCXIDE_FONTS` 指向单个字体文件时渲染静默失败**：`src/main.rs:31` 在未传 `--font-path` 时不规范化已设定的 `DOCXIDE_FONTS`，`patches/docxide-pdf/src/fonts/discovery.rs:193` 对文件调用 `fs::read_dir` 返回 `ENOTDIR` 静默丢弃（违背 `README.md:151` 文档承诺）；
    - **Ext-E..I 字符分流不一致与预检误杀**：`wordf::font::is_cjk_char` 覆盖至 Ext-I，而 `patches/docxide-pdf/src/docx/mod.rs:267-291` 止于 Ext-D；`resolver.find_missing_glyphs` 完全忽略 `available_fonts` 中文档声明的可用字体，且 Lite 构建在 `backend.rs:66` 一刀切拒绝含 CJK 的文档。
13. **P1-13. 手写 XML 改写破坏嵌套 `<w:r>`、自闭合标签、数值实体与元数据保真（`src/docx_adapt/xml.rs:117-194`、`styles.rs:23-120`、`xml_util.rs:68-100`、`src/metadata/docx.rs:11-124`、`src/metadata/doc.rs:21-48`）**
    - `xml.rs:166` 查找首个 `</w:r>` 会在文本框/VML/注音嵌套 `<w:r>` 中劈裂 XML；不跳过 `<![CDATA[...]]>`；`styles.rs` 在自闭合 `<w:styles/>` 后插入 `<w:docDefaults>` 生成非法 XML，且硬编码 `w:styleId="Normal"` 漏掉中文 Word 的 `w:default="1" w:styleId="a"`；`for_each_xml_text_node` 不解码 `&#x4E2D;` 等数值实体；`build_core_properties_xml` 重写 `docProps/core.xml` 时会丢弃 `created`/`modified`/`lastModifiedBy`/`description` 等既有字段，硬编码 `rIdCoreMeta` 且缺失 `_rels/.rels` 时不会创建；`metadata/doc.rs:30-31` 将 OLEPS `VT_LPSTR` 硬按 UTF-8 解码导致旧 `.doc` 非 ASCII 元数据变乱码。
    - **建议**：项目已直接依赖 `quick-xml`，应全面用命名空间感知的流式 XML 解析/改写替换手写字符串扫描。
14. **P1-14. `env::set_var("DOCXIDE_FONTS", ...)` 并发测试 UB 与路径分隔符解析错位（`src/main.rs:32-38`、`src/cli/discovery_tests.rs:162-183`、`patches/docxide-pdf/src/fonts/discovery.rs:125-138`）**
    - `discovery_tests.rs` 在并行 `cargo test` 线程中读写进程全局 `DOCXIDE_FONTS`（在 Unix/glibc 下为实际 UB，且会污染 `docxide-pdf` 的 `OnceLock<FontLookup>`）；`main.rs:35` 用 `env::join_paths` 对 Windows 含 `;` 路径加引号，而 `docxide-pdf` 仅做 `val.rsplit(';')` 导致路径被破坏。应在 `docxide-pdf` 中暴露显式字体配置 API 取代环境变量传参。
15. **P1-15. `--analyze` 与 `convert()` 存在 5 处诊断分歧与统计偏差（`src/analyze/mod.rs:34-63,111-171,226-243`）**
    - `count_xml_element_starts` 硬编码 `w:` 且计入注释/CDATA；`word/fontTable.xml` 要求字面量 `"<w:font "`；`analyze` 查文本节点而 `convert` 查原始 XML；Lite 构建无回退时 `resolver.is_char_covered` 返回 `true` 导致 `--analyze` 报 READY 而 `convert` 报 `MissingFont`；`analyze` 永不发 `font.fallback` 警告导致 `--analyze --strict` 与 `convert --strict` 结果相反；`analyze_document` 忽略 `options.format` 且静默吞掉损坏 XML 的 `read_to_string` 错误。

#### 公共 API、许可证合规、CI 与发布脚本
16. **P1-16. 根重导出的 `compat.rs` 公共函数绕过全部安全限制，且存在许可证分发合规缺失**
    - `src/lib.rs:21` 通过 `pub use compat::*;` 暴露的 `convert_route_*` 与 `adapt_docx_cjk_in_memory*` 完全跳过 `MAX_INPUT_BYTES`、容器校验与解密检查，应统一收口至安全入口或标记 `#[deprecated]`；
    - **Apache-2.0 §4(a)/(b) 与 SIL OFL-1.1 合规问题**：`patches/docxide-pdf/` 中被 WorDF 修改的 6 个文件均缺少显眼的变更声明（§4(b)）；`scripts/release.ps1` 与 `scripts/release.sh` 打出的发布包仅含根目录 GPL-3.0 `LICENSE` 与 `README.md`，遗漏了 `patches/docxide-pdf/LICENSE`（Apache-2.0 §4(a)）及内置字体必需的 `assets/fonts/OFL.txt` 与 `assets/fonts/NOTICE.txt`（OFL-1.1 条件 1）。
17. **P1-17. `scripts/release.sh` 在 macOS 必挂且可写入伪校验和；`.github/workflows/ci.yml` 存在多处覆盖盲区**
    - `scripts/release.sh:12` 使用 GNU 专属 `\s` 在 macOS BSD `grep`/`sed` 下直接失败退出，且未去 `\r`；缺少 `.gitattributes` 导致 Windows 检出为 CRLF；第 31 行未加 `--locked` 且未引用数组；第 63 行在缺少校验工具时写入字面量 `"checksum-tool-missing"` 并成功退出 `0`；无效 `$FLAVOR` 不报错；
    - `.github/workflows/ci.yml` 的 `clippy`/`build`/`test` 全部缺少 `--locked`；**从未运行 `--no-default-features`（Lite）测试与 `--release` 构建**；缺少 `permissions: contents: read` 最小权限限制；引用可变分支 `dtolnay/rust-toolchain@master` 且重复硬编码 `"1.100.1"`（与 `rust-toolchain.toml` 重复）；每次 CI 从源码重新编译 `cargo-audit` 无缓存。

---

### 2.3 P2 — 性能浪费、供应链臃肿、资源控制与文档漂移

1. **P2-1. 延迟解压被击穿、13.9 MiB 逐字节比对、DOCX 零拷贝快速路径失效与加密高内存峰值**
   - `embedded_cjk_font_bytes()` 在 `src/backend.rs:53`、`src/lib.rs:98`、`src/font/resolver.rs:42` 被无条件调用，纯英文文档也被迫解压 13.9 MiB 字体；`resolver.rs:43` 每次构造逐字节比对 13.9 MiB 切片并深拷贝 `FontCmap`；
   - `src/docx_adapt/mod.rs:88-252` 预先分配整包大小的 `out_buf` 并全量 `raw_copy_file`，最后若 `modified_entries == 0` 再丢弃返回 `Cow::Borrowed`；
   - `src/crypto/cipher.rs:89-92` 的 `HashAlgorithm::hmac` 整块拷贝高达 128 MiB 的 `pkg_bytes` 仅为了拼接 `i_key_pad`，将 Agile 解密峰值内存推高至 ~512 MiB；`decrypt_agile_package` 每 4 KiB 段做 3 次堆分配（128 MiB 约 9.8 万次分配）。
2. **P2-2. 依赖供应链显著臃肿且含重复构建与 Yanked 锁定版本（`Cargo.toml`、`Cargo.lock`、`build.rs`）**
   - `[build-dependencies] zstd = "0.13"` 无条件编译 C 库 `zstd-sys`（即使 `--no-default-features`），且在默认构建下因 `default-features` 差异被编译两次，每次全量构建还执行 level 22 压缩；
   - `Cargo.toml:9,11,24` 为遗留 `src/compat.rs` 启用 `rwml` 的 `"render"` 与直接依赖 `fontique`，共拖入 **72 / 198 个 crate（36%）**（含 `krilla`/`parley`/`harfrust`、已停维 `rustybuzz 0.20.1` 及 4 组重复字体/PDF 版本族）；
   - `rpassword = "7.3"` 仅 CLI 使用却置于库无条件依赖；`Cargo.lock` 含 4 个 yanked crate（`pin-project-lite 0.2.17`、`serde* 1.0.229`）。
3. **P2-3. `.cargo/audit.toml` 治理缺口与双版本 `zip` 解析差异风险（`.cargo/audit.toml:1-21`）**
   - 经静态核验，`src/`、`patches/docxide-pdf/src/`、`rwml-0.1.4/src/` 当前均未调用 `extract()`/`ZipStreamReader`/AES 解密且仅启用 `deflate`，因此 7 项提取/解密公告目前不可达；但 `RUSTSEC-2026-0548` 涉及本地头与中央目录解析差异，而 WorDF 对同一份 DOCX 先后用 `zip 2.6.1`（校验/适配）和 `zip 8.6.0`（渲染）两套大版本解析，且全局忽略缺少负责人、到期时间与版本范围。建议将 `patches/docxide-pdf` 与 `wordf` 升级至 `zip >= 9.0.5` 并补齐例外治理元数据。
4. **P2-4. `patches/docxide-pdf` 内的 `unsafe { Mmap::map }`、非原子磁盘字体缓存与全局 `OnceLock`（`patches/docxide-pdf/src/fonts/{discovery,cache}.rs`、`lib.rs:48-57`）**
   - 两处 `unsafe { Mmap::map(&file) }` 在字体文件并发截断时可触发 `SIGBUS`/UB；`cache.rs:105,131` 非原子覆写 `font-index.tsv` 且未转义 `\t`/`\n`，多进程并发调用存在竞态；`FONT_INDEX` 与 `DEFAULT_EMBEDDED_FONT` 为进程不可变 `OnceLock`，限制库调用方动态切换字体；存在任意无关 `DOCXSIDE_*` 环境变量时 `reject_old_env_vars()` 直接阻断全部转换。
5. **P2-5. 批量峰值内存失控、`panic = "abort"` 放大故障半径与缺少 Ctrl+C 清理（`Cargo.toml:41`、`src/cli/batch/mod.rs:90-94,145-199`）**
   - 最大文件优先排序令 16 并发线程同时持有 16 个最大文件（仅原始输入即达 2 GiB，工作集可达 6～10 GiB），仍无 `--max-memory` 信号量或 `--timeout`；Release `panic = "abort"` 下单个文件崩溃即杀死整批任务并跳过 `Drop` 遗留 `.wordf_tmp_*`；Ctrl+C 同样不清理临时文件。
6. **P2-6. `PageRange::parse` 重复段 CPU DoS 与脆弱的字符串错误分类（`src/pages.rs:26-84`、`src/backend.rs:81-95`、`src/crypto/agile/mod.rs`）**
   - 构造 `"1-10000,"` 重复 $N$ 次可在集合大小 `<= 10_000` 内触发 $O(N \times 10\,000)$ 次树插入；`backend.rs:83` 对 `Debug` 字符串做 `.contains("out of range")` 分类，导致 `InvalidDocx`/`Zip`/`Xml` 误归类为 `BackendFailure`（退出码 8）而非 `CorruptInput`（退出码 5），且 `aes_cbc_decrypt` 失败在不同分支混用 `Encrypted` 与 `CorruptInput`。
7. **P2-7. 密码处理卫生与无界读取、字体发现非确定性与内存泄漏（`src/cli/password.rs:9,47,65`、`src/cli/args.rs:144-162`、`src/cli/discovery.rs:71-153`、`src/font/{cmap,family}.rs`）**
   - `PasswordOptions` 派生未脱敏 `Debug`；`--password-file` 和 `--password-stdin` 无长度上限读取；重复传入同一密码参数静默覆盖；`src/crypto/mod.rs:53` 错误提示仍仅推荐不安全的 `--password`；
   - `inspect_font_chain` 无大小上限读入全部字体并长期驻留在 `main.rs:28` 未使用的 `df.font_bytes` 中，且 `fs::read_dir` 未排序导致回退链非确定；`has_basic_cjk` 强制要求简体 `'体'` 静默丢弃纯韩文/繁中/Ext-B 字体；`FontCmap` 仅读 `.ttc` 第 0 个字面；`family.rs:88` 忽略 `encoding_id` 全按 UTF-16BE 解码且漏 `nid == 16`。
8. **P2-8. `font.fallback` 误报破坏 `--strict` 与 `is_text_part`/`xml_util`/`OnceLock` 边界缺陷（`src/backend.rs:115-124`、`src/docx_adapt/xml_util.rs:8-15,116-264`、`src/font/mod.rs:133-139`）**
   - `backend.rs:115` 对总 CJK 字符数而非实际改写字符数告警，导致无需回退的文档在 `--strict` 下误失败；`is_text_part` 匹配 `word/header*` 未校验 `.ends_with(".xml")` 会误读 `word/header_bg.png`；`extract_attribute_value` 会误命中前一个属性值引号内的文本；`pub fn get_or_init_embedded_font_cmap(bytes)` 允许外部首调投毒全局缓存。
9. **P2-9. 退出码、JSON 报告字段与 `scripts/release.ps1` 实现不一致**
   - `src/report/analyze.rs:87` 硬编码 `"version": "1.0.0"`（应为 `env!("CARGO_PKG_VERSION")`）；`src/cli/batch/mod.rs:55-67` 创建输出目录失败返回退出码 `2` 而非 `4`；单文件与批量在跳过文件后报告提交失败的退出码不一致（4 vs 9）；单文件跳过报告硬编码 `page_count: 0`；`single/mod.rs:187-210` 写盘失败静默退出无 stderr 诊断；
   - `scripts/release.ps1` 使用 `Invoke-Expression` 且无 `--locked`，版本正则失败静默回退 `"0.1.0"`，硬编码 `windows-x86_64` 与 `target\release`，并以 CRLF 写出 `SHA256SUMS.txt` 破坏跨平台 `sha256sum -c`。
10. **P2-10. 文档与 CLI `--help` 明显漂移（`README.md`、`CHANGELOG.md`、`src/cli/help.rs`、`src/lib.rs`）**
    - `README.md:183` 仍称内置字体为 Deflate 压缩（实际为 Zstd level 22）且体积数据未更新；`src/cli/help.rs:38` 仍将 `--resume` 描述为旧版 mtime 比较；`README.md` 漏列 `UnsupportedCapability`/`PageOutOfRange`、stdin `-` 输入、`MAX_BATCH_WORKERS = 16`、多路径 `--font-path` 及 `DOCXIDE_*`/`DOCXSIDE_*` 环境变量行为；`src/lib.rs:212-215` 仍声称“零文件系统副作用”（与磁盘字体缓存矛盾）；`CHANGELOG.md` 未记录 Zstd 切换、Rust `1.100.1` 迁移及 8 项忽略公告。

---

### 2.4 P3 — 低风险与工程卫生

1. **P3-1. `patches/docxide-pdf/` 残留 crates.io 解包产物**：`.cargo-ok`、`.cargo_vcs_info.json`（含 `"dirty": true`）、旧 `Cargo.toml.orig`（仍声明 `zip = "8.1.0"` 默认特性）与 40 KB 冗余 `Cargo.lock`，建议清理。
2. **P3-2. `--pages` 清空 PDF/UA 标签且残留悬空 `/StructParent`**：`patches/docxide-pdf/src/pdf/mod.rs:5619` 在 `page_filter.is_some()` 时重置 `Tags::new()`，但链接注释仍保留 `link.node = Some(...)`（`assembly.rs:203-206`），输出无 `/StructTreeRoot` 的悬空 `/StructParent`。
3. **P3-3. 非 Linux/macOS Unix 无覆盖原子重命名回退 TOCTOU**：`src/transaction/atomic.rs:135-144` 使用非原子的 `exists() + rename()`，应改为 POSIX `link` + `unlink`；此外全平台仍存在父目录符号链接替换 TOCTOU（未基于 `openat`/`renameat` 固定目录 fd）。
4. **P3-4. CLI 解析与公共报告边界**：`src/cli/args.rs` 缺少 `--` 参数终结符，且行 67 会误将名为 `a`/`b`/`c` 的合法文件/目录当作已废弃 P0 路由拒绝，无参退出码 `2` 时将帮助打印到 `stdout`；`src/report/{mod,batch}.rs` 格式化 `f64` 未防 `NaN`/`Infinity` 生成非法 JSON；`src/cli/batch/worker.rs:94,123` 在 `--resume` 未命中时对加密文件解密两次。
5. **P3-5. 细节防御加固**：`src/format/docx.rs:46` `name.contains("..")` 会误拒 `word/media/fig..1.png`（应按路径段校验）；`src/crypto/mod.rs:38` 与 `src/format/doc.rs:34` 匹配 CFB 节点 `entry.name()` 而非完整路径 `"/..."`；`constant_time_compare` 建议引入 `black_box`/`subtle`；`src/metadata/doc.rs:27,46` 应使用 `trim_end_matches('\0')`；`src/backend.rs:55` 每次调用都重复构造 `Vec<String>` 字体名列表。
6. **P3-6. 未跟踪规划文档基线漂移**：工作区未跟踪文件 `docs/WORDF_TOSS_BRANCH.md` 基于 `fe2a82e`（落后 HEAD `7c7cede` 1 个提交），其声明的 Toss 目标 MSRV `Rust 1.92` 与当前 `rust-toolchain.toml`（`1.100.1`）及 `Cargo.lock` 依赖 MSRV 存在潜在偏差，需在分支整合时重新核验。

---

## 3. 测试体系审计与覆盖缺口

尽管当前 119 项默认测试与 113 项 Lite 测试全部通过，但对照第二轮 §6 测试验收矩阵，现有测试套件存在以下严重盲区：

### 3.1 P0 级测试盲区
1. **二进制 `.doc`（Route B）与真实文档语料在干净仓库中实测覆盖率为 0%**：`tests/public_api_test.rs:347-379` 与 `tests/defect_regression_tests.rs:48-84` 在 `.sandbox-test/` 不存在时静默 `return;` 通过，导致 `convert_doc_route_b`、`analyze_doc_package` 与 `extract_doc_metadata` 零实测覆盖。建议在仓库内纳入小型合法开源/自建最小 `.doc` 测试固件，且缺失样本时改为显式 `#[ignore]` 而非静默成功。
2. **多级字体回退端到端测试为空壳断言，掩盖了真实 Bug**：`tests/cli_transaction_tests.rs:2245-2282` 构造仅含 `cmap` 表的最小桩 TTF，且仅断言 `exit == 0` 与 `%PDF-`，未验证字形嵌入，完全漏掉了 P1-11（原始 XML 扫描）与 P1-12（混排 Run 未拆分、Core API 字体未注册）。
3. **加密测试全为自产自解且覆盖面极窄**：全部测试依赖 `src/crypto/agile/builder.rs` 生成的单一组合（SHA-512 + AES-256 + 相同盐 + 单段 `< 4096 B`），缺失真实 Word/WPS/LibreOffice 加密样本、AES-128/SHA-256/SHA-1、跨 4 KiB 多段、缺失/残缺 `dataIntegrity`、截断/超长密文、畸形 XML/非数字 `spinCount`、多加密器及旧版 `.doc` FIB 加密标志测试。

### 3.2 P1 / P2 级测试缺口与质量隐患
- **平台与事务盲区**：5 个符号链接/权限测试全为 `#[cfg(unix)]`，零硬链接别名测试，零递归批量未建父目录报告冲突测试，零 `--analyze` 超限/无覆盖/目录输入/stdin 测试；
- **资源炸弹防线几乎无测**：`src/format/{docx,doc}.rs` 中的条目数、总解压、单 XML/媒体上限、图像分辨率/像素、压缩比、路径穿越、非 Word CFB（XLS/PPT）均缺专项回归测试；
- **`--resume` 测试不足且依赖 `sleep`+mtime**：`test_case_45` 仅改 `--author` 未测字体/`--pages`/`--strict`/`--format` 变更；`test_case_27` 缺少修改后断言；多处测试使用 `thread::sleep(50..150ms)` 对比 mtime，在粗粒度文件系统/慢 CI 上有脆弱风险；
- **排版与 Fuzzing 空白**：测试样本全部为单行 `<w:p><w:r><w:t>`，缺合并单元格、浮动图、页眉页脚、脚注、分节符、非 `w:` 命名空间前缀及 `fuzz/` 模糊测试目标；
- **并发测试数据竞争与 ~86s 耗时瓶颈**：`src/cli/discovery_tests.rs:152-185` 在并行单测中修改全局 `DOCXIDE_FONTS`；`src/crypto/agile/tests.rs:48-68` 为测解析期上限而实跑 2,000,000 次 SHA-512，拖慢双特征 Debug 测试约 86 秒（改为直接构造 XML 属性即可毫秒完成）；
- **其他**：0 个 doctest、无 `benches/` 性能基线、`test_case_14` 喂纯 ASCII 文本导致断言无效、临时沙箱未用 `Drop` 守卫清理。

---

## 4. 下一步开发与整改任务清单

### 第一阶段：`v1.1.1` 安全止血与正确性修复（P0 + 高危 P1，本轮已全部落地）

- [x] **修复 `.wordf-fingerprint` 旁车文件安全漏洞（P0-1、P1-4、P1-5、P1-6）**：隔离校验、拒绝符号链接、`0600`/`share_mode(0)` 原子写入、移除静态盐密码哈希、解耦 `--resume` 与 `--overwrite`、补齐长度前缀编码与输出 PDF SHA-256 校验。
- [x] **彻底封堵 ZIP / CFB / `docxide-pdf` 资源炸弹与 OOM Abort（P0-2、P0-3、P0-5、P0-6、P0-7）**：流式校验真实解压累计字节与所有图片魔数；在 `patches/docxide-pdf` 中限制 `read_zip_*`、图表 `idx`、`altChunk`/表格跨列、WMF blit 与阴影掩码尺寸；补齐解密前 CFB 流上限与错误/哨兵检查；修复 `docx_adapt` 清单 `raw_copy_file` 与 CMap/DOC 元数据整数溢出。
- [x] **修复 Core API 重复/空页码越界 Abort（P0-4）**：严格校验 `validate_page_indices` 并加固 `render_with_page_filter`（同步清除过滤后悬空 `/StructParent`）。
- [x] **修复 Agile 加密解析、密钥长度与内存零化（P1-1、P1-2、P1-3）**：改用 `key_data.key_bytes`、`NsReader` 严格模式、完整校验密文/HMAC 长度，以 `write_volatile` + `SeqCst` 栅栏零化全部密钥/KDF/HMAC 缓冲区，并切换流式 HMAC。
- [x] **修复 CLI/事务高危边界（P1-7、P1-8、P1-9、P1-10）**：拦截 `--password-stdin` + `-` 与批量 `--report-json -`；统一解密后真实格式判断消除加密 `.docx` 误报；事务提交补 `sync_all()` + 先关闭句柄再 `MoveFileExW` + Windows `share_mode(0)` + POSIX `hard_link`；拦截 FIFO/设备输入并修复大小写探针与 Unicode/非 UTF-8 路径。
- [x] **贯通字体回退与 `--analyze` 一致性（P1-11、P1-12、P1-13、P1-14、P1-15）**：统一经 `quick-xml` 文本节点扫描与改写、拆分混排 Run、清除 `w:eastAsiaTheme`、打通 `docxide-pdf` 内存多字体注册（`register_fallback_font_bytes`）与单文件 `DOCXIDE_FONTS`、`env::split_paths`、消除单测环境变量并发竞争、对齐 `analyze` 与 `convert` 诊断。
- [x] **补齐合规、脚本与 CI 基线（P1-16、P1-17）**：`compat.rs` 补全安全校验；`patches/docxide-pdf` 全部修改文件补 Apache-2.0 §4(b) 变更声明，发布脚本打包第三方许可证（Apache-2.0 / OFL-1.1 / NOTICE.txt）；修复 `release.sh` macOS 兼容与 `release.ps1` 硬编码/CRLF 并加 `.gitattributes`；CI 补全 `--locked`、`--no-default-features`、`--release` 与 `permissions: contents: read`（Action SHA 锁定留待联网校验具体 commit SHA）。

### 第二阶段：`v1.2.0` 性能、供应链与测试体系升级（P2 + §3）

- [ ] **消除热路径性能与内存浪费（P2-1）**：真正延迟解压内置字体、`Arc<FontCmap>` + 指针/枚举身份判断、延迟初始化 `docx_adapt` `ZipWriter`、流式 HMAC 与原地分段 AES 解密。
- [ ] **供应链瘦身与依赖审计治理（P2-2、P2-3）**：条件化 `zstd` 构建依赖、将 `rwml[render]`+`fontique` 收入可选特性、`rpassword` 归入 `cli` 特性、升级 `zip >= 9.0.5` 与 yanked crate、完善 `.cargo/audit.toml` 治理元数据。
- [ ] **加固 `patches/docxide-pdf` 并发与批量稳定性（P2-4、P2-5、P2-6）**：原子化 `font-index.tsv` 写入并评估移除 `unsafe Mmap`；引入批量 `--max-memory`、Ctrl+C 清理与崩溃隔离策略；修复 `PageRange::parse` CPU DoS 与显式枚举错误映射。
- [ ] **补齐真实回归测试与文档同步（P2-7 ~ P2-10、§3）**：内置最小真实 `.doc` 与多算法加密样本、补全资源炸弹/硬链接/混排字形/多参数 `--resume` 回归测试、修复 `discovery_tests.rs` 并发竞争与 86s 单测瓶颈、同步更新 `README.md`/`CHANGELOG.md`/`help.rs`/`lib.rs` 注释，清理 P3 卫生项。

---

## 5. 总结

本轮 5 路并行审计与实机验证表明，WorDF `v1.1.0` 的核心功能版图已基本成型，但**防御边界的纵深一致性**（ZIP/CFB 真实流边界、`patches/docxide-pdf` 内部解析器边界、旁车文件事务边界、Core API 边界）与**新特性的端到端闭环**（多级字体回退、加密 `.docx` 路由、`--resume` 指纹安全性）仍存在若干可立即复现的高危缺口。建议严格按 §4 第一阶段清单逐项闭环并配齐对应回归测试后，再发布 `v1.1.1` 并推进后续架构演进。

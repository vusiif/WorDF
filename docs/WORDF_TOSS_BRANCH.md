# WorDF 面向 Toss 的分支任务书

## 目标与基线

WorDF 是一方项目。建议在 WorDF 仓库从 Toss 使用的 v1.1.0 提交 `fe2a82e40d657b48ce91bfd9a26173110d6a0e36` 建立 `toss-integration` 分支。若从更新的提交起步，在交付记录说明基线差异。首轮交付一个精简的内存转换库，围绕 Toss 实际需要的「未加密 DOC／DOCX → 完整 PDF」组织依赖。Windows 与 Linux 保持离线预览，并在转换失败后继续阅读正文。

当前已合并的 Toss 基线为 `2083869f`。Toss 使用 WorDF 库和该仓库里的 `docxide-pdf` 补丁，二者固定到同一提交。WorDF 默认的 `embedded-cjk-font` 在 Toss 构建中关闭。Toss 使用系统字体并把转换放在同一 EXE 的子进程内。 [Toss 调用](https://github.com/vusiif/Toss/blob/2083869f92d5b902f52798e1969f2de05e5ba27c/src/backend/word_pdf.rs) · [固定的 WorDF 源码](https://github.com/vusiif/WorDF/tree/fe2a82e40d657b48ce91bfd9a26173110d6a0e36)

## 当前调用接口

```rust
pub fn detect_format_magic(bytes: &[u8]) -> Option<InputFormat>;

pub fn convert(
    input: &[u8],
    options: &ConversionOptions,
) -> Result<ConversionOutput, ConversionError>;
```

| 接口或类型 | 当前 Toss 实际用法 | 分支约定 |
| --- | --- | --- |
| `wordf::format::detect_format_magic` | 返回 `Some(InputFormat::Docx)` 时进入 Toss 的 DOCX 包预检 | 维持轻量容器判断。ZIP／CFB 魔数只是预检线索，文档类型由后续结构验证确定。 |
| `ConversionOptions::default()` | 按内容自动识别 DOC／DOCX，转换整本文档。Toss 走系统字体路径 | 保留 `InputFormat::Auto` 和当前整本文档、原页序的默认行为。 |
| `ConversionOutput.pdf` | 唯一被 Toss 消费的字段。由子进程传回完整 PDF 字节 | 成功结果为可被 Toss 的 Hayro 打开并渲染的完整 PDF。库调用保持安静，子进程 stdout 由 Toss 写 PDF。 |
| `ConversionOutput.page_count`、`warnings` | 字段已存在，Toss 目前未消费 | 保留实际正页数与结构化告警，供后续可选诊断。 |
| `ConversionError.kind`、`message` | Toss 当前把错误格式化后放进预览失败信息 | 保留类型化分类和可读信息。WorDF 的 CLI 退出码和 Toss 的退出码由各自定义。 |
| `DOCXIDE_NO_FONT_CACHE` | Toss 子进程设置为 `1`，对应构建中的渲染器字体缓存开关 | 保持这一语义，或提供可测试的库级配置并与 Toss 同步切换。 |

显式密码、页范围、字体覆写及 PDF 元数据当前由 WorDF 提供，Toss 现有 F5 路径没有传递这些参数。Toss 的源文件变更检测、第二次 F5 缓存、终端正文及图片查看、PDF 显示由 Toss 管理。

## 精简构建的保留与裁减

建议新增 `toss-preview` feature，给出 `default-features = false, features = ["toss-preview"]` 的 Toss 依赖配方。通用构建继续提供现有 CLI 和转换选项。先用 Cargo feature 控制实际编译与链接的模块和依赖，并保留已使用的 `detect_format_magic`、`convert`、默认选项及结果接口，便于小步回接。

| 功能组 | Toss 专用构建的处理 |
| --- | --- |
| 单独的 CLI、目录批量转换、续跑、交互式密码、报告和文件输出事务 | 第一批剥离，明确哪些模块仍被库使用。独立 bin 用 `required-features` 门控，`rpassword` 等 CLI 依赖随实际调用方启用。Toss 已自行负责子进程和预览输出。 |
| 独立文档分析、页范围、用户指定 PDF 元数据 | 将分析输出、页范围语法解析和覆盖选项相关实现隔离。保留整本文档的原分页、正常文档元数据行为以及渲染器依赖的内部逻辑。若精简构建仍暴露某个选项，可按现有 `UnsupportedCapability` 语义显式拒绝。 |
| 受密码保护文件的解密 | Toss 不传密码，目标是从其构建里移出实际解密代码及仅由其使用的依赖。保留可靠的加密识别和 `Encrypted` 诊断，需要覆盖加密 DOC 和 OOXML。固定版本 `convert` 即使收到默认选项也调用 `decrypt_office_document`，应先拆出轻量判断，再验证普通文档仍进入正确转换路径。AES、SHA-1、SHA-2 和 Base64 逐项查引用，Toss 本身的 SHA-256 功能另有依赖。 |
| 内嵌 CJK 字体及构建时压缩 | Toss 已关闭默认内嵌字体，本次无须再从 EXE 里扣除它。现有构建脚本仍声明无条件的 `zstd` 构建依赖，可试随内嵌字体启用，验收重点是构建依赖与时间。专用配置保留系统字体发现、缺字诊断、CJK 回退和 Linux Fontconfig 加载。 |
| DOC／DOCX 解析、整本布局、PDF 渲染与文档安全约束 | 保留二进制 DOC 和 OOXML 两条路径、文档结构验证、资源预算、图片与字体基本支持和子进程契约。渲染器里的图像解码、字体与版面模块先按真实文档语料验证，再决定是否值得进一步门控。 |

第一批应尽量做到仅换 feature 就能回接。先对比独立库的依赖图和构建时间，再用同一配置量完整 Toss EXE 的体积及 F5 首屏。独立 bin、本来已关闭的字体和链接器已裁掉的代码，收益应按实际发生的位置记录。

## 资源边界和失败行为

### 当前 Toss 调用层约束

- 子进程读取普通文件的一份快照，输入和输出各限 128 MiB。父进程并发读取 stdout 和 stderr，转换超时为 60 秒，超时后结束并回收子进程。
- DOCX 快速判断后执行额外预检。Toss 实际读解压成员，检查路径和忽略 ASCII 大小写的重复名，要求存在 `word/document.xml`。条目上限 10,000，累计展开 64 MiB，主文档 XML 16 MiB，其他按当前代码归为 XML／关系的成员 2 MiB，其余成员 20 MiB。预算不是渲染进程 RSS 上限。
- 父进程要求转换成功且输出有 `%PDF-` 头，随后用现有 PDF 后端打开。失败反馈留在 Word 阅读会话，原文件与阅读位置应保持可用。

### WorDF 分支验收项

- 保持库转换的输入快照和内存输出。测试正常和失败时 stdout 不混入库日志，无待回收的后台任务，源文件哈希一致。Windows 和 Linux 系统字体缺失时给出稳定诊断。
- 测试加密文档、损坏 DOC／DOCX、超过预算的部件、大尺寸图片和字体缺失。检查现有 `Encrypted`、`CorruptInput`、`ResourceLimit`、`MissingFont`、`BackendFailure` 等错误类别。诊断不得泄露输入正文、密码或字体文件内容。
- 继续使用 Toss 子进程限制做端到端验收。即使 WorDF 侧补齐资源预算，也要单独核对超时、进程退出和父端输出接收。

## 任务顺序

### 1. 固化现有行为并先完成编译裁减

用下方验收矩阵记录基线。分三批对照，先隔离 CLI 和独立报告，再处理解密与可选转换能力，最后处理构建时字体压缩。每批至少验证同一套 DOC／DOCX 语料、加密拒绝、完整 PDF 输出和 Toss 全功能 EXE。通用 build 对应的公开选项另跑原有回归。

### 2. 量化首次 F5 的分段费用

分别记录子进程启动、输入读取、Toss 包预检、WorDF 的验证与转换、字体扫描、布局、PDF 写出和 PDF 打开到首屏。能够观测多少阶段就记录多少，并明确计时边界。小文档用于查固定开销，大 DOCX 和长 DOC 用来查内存或秒级等待。样本包含中文混排、表格、分页、多图、图表和系统字体不足环境。报告墙钟时间、峰值工作集、输出大小、页数和全功能 EXE 体积。

### 3. 评估合并重复的 DOCX 预检

Toss 的包预检与 WorDF 转换入口的包验证处理的是同一份输入快照，部分读取可能重复。先对比两套检查覆盖，包括真实展开量、CRC、路径、大小写重复项、关系和图表等辅助部件、图片维度及主文档要求。若成本足够，再考虑在 WorDF 提供完整的严格预览策略。

优先保留现有 `convert` 默认行为。若新 API 必须把验证与渲染分两步，可让验证结果与同一份不可变输入绑定，由库内部保证两步使用同一快照。Toss 侧只有通过等价性测试后才切换；即使切换，父进程超时与输出上限仍需保留。

### 4. 缩小预览链路的运行成本

- 对首次 F5 出现秒级等待的样本，按阶段数据优化。优先调查同一部件的重复读取、系统字体反复发现、复杂页布局与大图处理。保留 CJK 覆盖，缺字体时提供可诊断的行为。
- 对输出内存继续量化。只有确认生成端存在可移除的重复缓冲时，才考虑增加有输出预算的写入接口。当前 F5 仍需要可完整打开的 PDF，并保留失败时不向查看器交付残缺结果的行为。
- DOCX 渲染补丁继续有独立版本、Apache-2.0 归属和变更说明。若裁减渲染器 feature 或改变字体资源，要用完整 Toss Release 做体积对照，并测格式和版面覆盖。
- 第二次 F5 的整份 PDF 深拷贝在 Toss 的缓存调用处。该问题由 Toss 改用共享字节解决，对 WorDF 分支不构成新增接口需求。

## 验收与回接交付

| 范围 | 最低检查 |
| --- | --- |
| 库入口 | DOC／DOCX、改后缀、Unicode 路径对应的文件输入、大小限制、加密和损坏输入；转换成功文档页数大于零，能被 Hayro 解析并渲染。 |
| 版面 | 同一系统、同一字体集合对照页数、抽样文字和代表页栅格，包含中文、跨页表格和内嵌图。PDF 字节哈希只用于同环境的可重复性调查，版面判断用页面及语义证据。 |
| Toss 子进程与界面 | `--internal-docx-pdf` 成功、失败、超时和回收，源文件不变。终端 F5 打开、退出预览后返回原位、第二次 F5、修改源文件后的行为，分别用 DOC 与 DOCX 验证。 |
| 构建 | Windows MSVC x64 单 EXE、Linux x86_64 便携构建、Toss Rust 1.92 最低版本。Linux 便携发布需要复核 glibc 2.28。Toss 构建继续用 `default-features = false` 检查系统字体模式。 |
| 交付 | 分支基线与候选提交号、功能和依赖变化、两端构建及测试日志、分段 A/B 数据、版面差异和不支持项。 |

回接 Toss 时同步更新 `wordf` 依赖的精简 feature 和 Git revision，以及 `[patch.crates-io]` 的 `docxide-pdf` Git revision，再更新 `Cargo.lock`。先运行 `cargo test --locked --all-features --test word --test word_legacy --test pdf`，再执行完整测试与发布版冒烟。此前集成已在两平台验证转换并在 Linux Xvfb 验证 F5 往返，新的发布验收仍需要覆盖实际候选。

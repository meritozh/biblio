# 重建 Biblio 的原生交互

书库使用者可以在当前 NSH 窗口里配置资料库、导入一批资源、找到并打开文件，也能整理元数据、管理远端副本，并看清每次操作的结果。

Status: active

分类已经绑定资源 Schema，但使用者要在 **Advanced** 里填写 JSON 才能指定默认排序和筛选。导入页要手动启动分析，可以一次导入其余合格的非重复项，但一次只展示一项供复核。v0.10.0 可以用控件设置分类默认值，也可以分组查看整批文件。Review 和 Ready 的条目可勾选，Failed 只能查看。提交时只处理已勾选且分析就绪或部分就绪的条目。已勾选的重复项仍待决定时，整次提交等待。当前版本还支持单击 TXT 打开 Text Reader，再返回原书架。[当前分类表单](../../crates/biblio-ui/src/admin.rs#L288) · [当前导入操作](../../crates/biblio-ui/src/imports.rs#L115) · [复核入口](../../crates/biblio-ui/src/imports.rs#L173) · [批量导入](../../crates/biblio-ui/src/imports/review.rs#L265) · [Text Reader](../feature/text-reader.md#behavior)

## Signal

验收者在 macOS 14 及以上版本的 Biblio 原生窗口里完成以下六项操作。用已有资料库的数据库副本验证升级、重开以及原有记录。SQLite 备份仍可能引用原库的本地文件和网盘对象。[备份内容](../../crates/biblio-core/src/database/recovery.rs#L49)

从空库开始的验收使用独立的配置目录。移动、替换、丢弃来源、清缓存、补加密和删除均在独立样本库执行。该库的来源文件、受管文件、缓存和远端对象都为本次验收创建。对照操作前后的资料库记录、受影响的副本和应当保留的副本，分片远端文件逐片核对。保存的设置和记录还要在重开资料库后核对。

以 v0.10.0 标签 `ce18bd1` 上可触达的操作为依据。旧版单文件删除框承诺保留磁盘原件，确认后却会删除受管文件或远端对象。对有本地缓存的远端文件，单删和批删采用同一标准。取消后记录、受管缓存和全部远端对象都保留；成功后这三者都移除。部分失败要逐项说明已完成和待处理的部分，并让用户找到原任务重试。单独清缓存只移除受管缓存。旧版可查 `src/components/ConfirmDeleteDialog.tsx:48`、`src/hooks/useFileActions.ts:173` 和 `src-tauri/src/commands/file/delete_move.rs:30`。[当前单文件删除](../../crates/biblio-core/src/commands/file/delete_move.rs#L28) · [当前批量删除](../../crates/biblio-core/src/services/delete_worker.rs#L114)

视觉沿用现有 Porcelain、Graphite 和原生控件。验证时从窗口入口使用鼠标和键盘，观察焦点、选择、等待、取消、错误和返回后的状态。资料库升级保留已有记录；阅读器沿用已发布的打开方式和阅读位置。[设计规范](../../DESIGN.md) · [资料库升级检查](../../crates/biblio-core/src/database/mod.rs) · [Text Reader](../feature/text-reader.md)

## Route

先让新用户从空库走到能打开第一批文件的书架。此后的浏览、整理和传输都能使用同一批已知内容核对结果；已有资料库另用升级后的副本验收。另一条路线先恢复大书库的浏览，适合导入已经顺畅、用户主要卡在找书的情况。如果第一批改动只能让人选好目录和分类，却仍须逐项猜测导入是否成功，这条路线的第一项就没有交付。

## Parts

### 1. 把第一批资源放上书架

从空书库开始，用户需要知道缺的是存储目录还是分类。用内置资源 Schema 建立分类，就能验证选文件、拖放、复核和入库整条流程。

- After: none
- Builds on: [Text Reader](../feature/text-reader.md)
- Done when: 在空库选好存储和分类后，选取或拖入文件及文件夹立即开始分析。新选择可追加到本批，正式入库仍由用户提交，并遵从复制或移动设置。用户可勾选 Review、Ready 条目，在提交前改正元数据并处理重复项。把甲的书名改为「校订书名」后提交，目标书架与重开后的资料库都显示「校订书名」。Failed 条目可查看原因。提交条件与上文的 v0.10.0 基准相同。在同一次运行中离页再返回，用户仍能逐项核对每次提交的结果和待处理的选择。甲已就绪、乙仍在分析时可先提交甲，离页后回到原批次，待乙分析完再提交乙，无需重选来源。两本各入库一次，两次结果均可在原批次查到。对移入废纸篓的重复来源，能看到来源已丢弃、原书保留。从目标书架单击刚导入的 TXT，能在默认 Text Reader 读到样本正文；重开资料库后仍能打开同一文件。

### 2. 在已有书库找到并打开文件

导入之后，用户要能按认识的名字查找资源。目前在筛选编辑器里按作者或标签筛选，需要输入 ID。在合集内输入查询会转到分类的平铺结果。[筛选编辑器](../../crates/biblio-ui/src/filters.rs#L100) · [合集内的查询](../../crates/biblio-ui/src/catalog.rs#L142)

- After: 1
- Builds on: [Text Reader](../feature/text-reader.md)
- Done when: 用户用控件设置分类默认值，按名称选作者、标签或 Schema 字段筛选文件。合集列表中，查询命中合集标题或成员的显示名、存储路径、原路径时，结果仍为合集。进入合集后在成员中筛选；打开文件再逐级返回，各层保留原查询和位置。Lucky 始终从当前分类中符合搜索词与筛选条件的文件抽取最多三项；在 **All files** 中则从全库的匹配文件抽取。入口写明范围，进入合集不缩小抽样范围。选择模式下点按只改变勾选。TXT 遵从全局打开方式，其他文件可使用分类配置的打开应用。

### 3. 整理文件并核对影响范围

用户要能从书架整理单个文件，也能对选定的一批文件执行同一个动作。

- After: 2
- Builds on: none
- Done when: 用户能编辑元数据、封面及分类，看到更新后的书架。逐项勾选后加载下一页仍保留已有勾选。「前 10、25、50、100 项」和「全部合格项」均按当前顺序，从已加载且无任务进行中的文件取项，并替换整个选集。后来加载的文件不会自动加入。执行前按具体动作显示适用数量，确认后按当时的目标集执行。取消、成功和部分失败的后果按 Signal 核实。

### 4. 让资源 Schema 决定实际的使用方式

分类已能用内置 Schema 入库。自定义资源还需要表单字段、卡片、排序、筛选及导入步骤共同使用同一份定义。

- After: 1, 2, 3
- Builds on: none
- Done when: 用户创建或导入自定义资源 Schema，把分类绑定到它。保存前校验扩展名是否在模板可处理的格式内。例如小说模板接受 txt，声明 md 时会指出冲突；已有定义保留可修正，按冲突格式导入文件时也会说明原因。用新文件和已有文件验证字段的 Form、Card、Sort、Filter，隐藏再显示的字段能读回原值。实际导入跳过已禁用的可配置步骤，启用步骤按模板次序执行。用户排列的顺序用于 Schema 编辑器和提示词页，在导出并导入另一份库后保留。跨库交换也保留该定义允许的扩展名集合和字段定义。若漫画定义只允许 cbz，两份库用同一对 cbz、zip 样本验证时，都只接受 cbz。用样本核对步骤所用的提示词。[Schema 导出内容](../../crates/biblio-core/src/commands/schema_transfer.rs#L3)

### 5. 从词典与维护工具整理已有资料库

标签和作者是查找文件的线索，目前在词典里点名称没有进入关联文件的操作。维护操作还要回答哪些文件需要处理，以及哪些内容实际改动了。[词典行操作](../../crates/biblio-ui/src/admin/names.rs#L195) · [清理工具](../../crates/biblio-ui/src/admin.rs#L418)

- After: 2, 3
- Builds on: none
- Done when: 用户从一个作者、一个或多个标签查到跨分类的关联文件，编辑后能够返回。用户能清理未使用的词条，调整相似文件名的检查范围，保留整组或处理个别文件。批量补作者、标签或封面后能查看未处理的文件。

### 6. 管理传输、缓存与连接设置

上传、下载和删除可能在用户离开当前页面后结束。当前底栏每次只显示最近一条事件，后一条会覆盖前一条。用户需要知道同一批里哪些文件成功、哪些需要处理。[远端事件处理](../../crates/biblio-ui/src/app.rs#L234)

- After: 1, 3
- Builds on: [Text Reader](../feature/text-reader.md)
- Done when: 用户能验证模型与远端存储的连接。从任一设置分区关闭设置都会回到打开它的任务，包括原书的阅读位置、合集位置或待继续的导入。上传、下载、删除和旧对象补加密都能按批次回看每个文件的结果。加密副本可用、资料库已指向它且旧明文已确认移除时，补加密才显示成功。若已切换到可用的加密副本，但旧明文删除失败或结果未知，本批该文件显示「加密副本可用，旧明文待清理」及原因。离页返回仍可查到该结果，后一批的跳过记录不会覆盖它。旧对象连续排入两批，第一批已完成补加密时，第二批保留该项并标明「已跳过 · 已加密」。清除缓存后能重新下载并打开同一文件。对远端文件的删除按 Signal 核对。

## Features

每个 Iterate 标识对应 `docs/feature/<标识>.md`。行为定稿后，标识链接到功能文档。「实现依据」指向可供对照的现有代码。

1. Iterate [首批入库](../feature/first-library-import.md)。使用者从空库选目录、用内置资源 Schema 建分类，选取或拖入多个来源会立即分析并可继续追加，手动提交后能从目标书架打开刚导入的 TXT。[实现依据](../../crates/biblio-ui/src/imports.rs#L38)。Part: 1. After: none
2. 使用者能在提交前逐项编辑元数据、勾选可选项并决定重复来源的去留，将改后的值写入书架，同次运行离页返回原批次后可继续提交余项，并逐项区分未提交、成功入库、重复来源已丢弃且原书保留、分析失败与提交失败。Iterate `batch-import-review`。[实现依据](../../crates/biblio-ui/src/imports/review.rs#L265)。Part: 1. After: 1
3. 使用者按名称建改筛选条件，搜索、排序或只看收藏，也可按 Part 2 的分类或全库范围抽取 Lucky。Iterate `library-filters`。[实现依据](../../crates/biblio-ui/src/filters.rs#L100)。Part: 2. After: 2
4. 使用者在分类表单中选择默认排序、筛选、分组和适用的外部打开应用，重新打开资料库后仍使用这些设置。Iterate `category-view-defaults`。[实现依据](../../crates/biblio-ui/src/admin.rs#L223)。Part: 2. After: 3
5. 使用者在网格或列表中可按合集标题或成员名称、路径找到所属合集，进入后筛选其成员、打开文件，再逐级返回原查询和位置。Iterate `collection-browsing`。[实现依据](../../crates/biblio-ui/src/catalog.rs#L142)。Part: 2. After: 3
6. 使用者从网格或列表整理同一文件的元数据、封面及分类，也能确认或取消删除，核对全部受影响副本，部分失败时可定位重试。Iterate `file-actions`。[实现依据](../../crates/biblio-ui/src/detail.rs#L165)。Part: 3. After: 4, 5
7. 使用者跨页逐项勾选，或用已加载的前 N 项、全部合格项替换选集，按动作核对数量后执行批量整理、传输或删除，单删与批删采用同一副本处理标准。Iterate `bulk-file-actions`。[实现依据](../../crates/biblio-ui/src/selection.rs#L46)。Part: 3. After: 6
8. 使用者可纠正不符合模板的扩展名、配置并跨库交换此定义允许的扩展名集合、字段与步骤，核对删除字段所影响的文件数，在新旧文件的表单、卡片、排序和筛选处检验字段设置，并用样本验证步骤的启用状态及模板执行顺序。Iterate `resource-schema-editor`。[实现依据](../../crates/biblio-ui/src/admin/schemas.rs#L391)。Part: 4. After: 7
9. 使用者在提示词列表按配置的展示顺序查到步骤，确认并切换生效的提示词，实际导入使用所选内容。Iterate `pipeline-prompts`。[实现依据](../../crates/biblio-ui/src/admin/prompt_page.rs#L64)。Part: 4. After: 8
10. 使用者从一个作者、一个或多个标签进入跨分类的关联文件，处理后可返回原词典位置。Iterate `dictionary-files`。[实现依据](../../crates/biblio-ui/src/admin/names.rs#L195)。Part: 5. After: 7
11. 使用者按分类和阈值检查相似文件名，可以保留整组或处理个别文件。Iterate `similar-file-names`。[实现依据](../../crates/biblio-ui/src/admin.rs#L453)。Part: 5. After: 7
12. 使用者在设置中区分草稿和已生效的连接配置、验证模型和远端连接，从任一设置分区关闭设置都能回到原书、原合集或原导入任务。Iterate `workspace-settings`。[实现依据](../../crates/biblio-ui/src/settings.rs#L68)。Part: 6. After: 7
13. 使用者能离页再回看一批上传、下载、删除或旧对象补加密的逐文件结果，包括各批次的跳过原因和加密副本就绪而旧明文仍待清理的部分失败，清除缓存后可重新下载并打开文件。Iterate `transfer-results`。[实现依据](../../crates/biblio-ui/src/app.rs#L234)。Part: 6. After: 7, 12
14. 使用者能给缺作者的文件按名称选作者、给缺标签的小说补标签或为漫画补封面，并查到哪些文件已处理、哪些仍需处理。Iterate `metadata-repair`。[实现依据](../../crates/biblio-ui/src/admin.rs#L302)。Part: 5. After: 7
15. 使用者可以核对未使用的标签与作者、清理这些词条，并确认仍在使用的关联与文件都保留。Iterate `unused-dictionary-entries`。[实现依据](../../crates/biblio-ui/src/admin.rs#L367)。Part: 5. After: 7

## Not this

v0.10.0 的纸色主题、Web 窗口布局和未接入应用的组件不在重建范围内。主题、阅读器设置、资料库检查与备份沿用现有入口，由功能 12 验证关闭设置后的返回地点。[现有设计](../../DESIGN.md#character) · [Settings 分区](../../crates/biblio-ui/src/settings.rs#L39)

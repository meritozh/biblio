# 应用交互重建

原生 Biblio 的全部界面都按 v0.10.0 的交互形态重建，包括同样的对话框、标签页、浮动面板和操作路径，外观沿用今天的视觉风格。v0.10.0 能完成的每一项书库任务都能完整完成，今天新增的交互全部保留。任何移动或删除用户文件的操作都要先经用户确认。

Status: active

v0.10.0 之后，桌面端从 Tauri/React 迁到了 NSH 原生界面（`f04ef51`），v1.0.0 又重做了书库和管理页（`acf8968`）。外观写在 `docs/design/DESIGN.md`。交互方面，只有 Text Reader 有 feature doc（`docs/feature/text-reader.md`）。拿 v0.10.0 拆解报告逐项对照今天的源码，结果如下：约 640 个交互中，约 290 个可用，约 75 个有控件但坏了，约 145 个没有入口，约 130 个被 `DESIGN.md` 改成了别的形态。例如：

- 在 By author 或 By series 视图里提交搜索后，合集被整类平铺结果替换（`crates/biblio-ui/src/catalog.rs:162`）。
- 按作者或标签筛选时，要手填数字 ID（`crates/biblio-ui/src/filters.rs:116`）。
- 导入复核时，不能勾选任意一批文件一起导入（`crates/biblio-ui/src/imports/review.rs:348`）。
- 分类的默认视图只能写成 JSON（`crates/biblio-ui/src/admin.rs:288`）。
- 在 Tags、Authors 页点名称，不再筛出文件（`crates/biblio-ui/src/admin/names.rs:201`）。

另有 5 条路径会不经确认移走或删掉用户文件。最严重的一条在 Move 模式下：导入一个 Galgame 文件夹，复核时改成 Comic 分类再导入，Biblio 只打包其中的图片，然后删除整个源目录（`crates/biblio-core/src/commands/file/create_replace.rs:273`）。受影响的是每天用 Biblio 整理书库的人。找书、导入、改元数据、整理分类，每件主要的事都至少有一处走不通。

## Signal

v0.10.0 报告第 7 节列出 9 条关键流程：配置存储并开始使用、导入文件、搜索与筛选、浏览合集、编辑与从书库移除、收藏、云端上传下载与清缓存、创建并导出 Schema、从标签过滤书库。每条流程在 `crates/biblio-ui/tests/` 里各有一条 headless 走查测试，并且全部通过。交互清单取自 v0.10.0 标签下接入主路径的前端源码（`git show v0.10.0:src/routes`、`git show v0.10.0:src/components`）。按这份清单逐项对照今天的界面，坏掉、缺失和形态不同的交互数为 0。今天新增并保留的交互不计在内，`## Not this` 列出的 v0.10.0 缺陷也不计在内。

## Route

路线分三步。先修破坏性操作。再按今天的 token 重做 v0.10.0 反复使用的共享控件。最后逐块套用到界面上：书库、导入、文件编辑与云端传输、管理页与 Settings。

这条路线胜出，是因为本目标要求形态对齐，而 v0.10.0 的同一种控件横跨多个界面。分页选择器出现在筛选编辑器、元数据表单和 Cleanup 里。元数据表单出现在导入复核和 Edit File 对话框里。进度面板服务上传、下载、删除三种传输。确认框遍布各处。共享控件只做一次，后面每块界面的形态就一致。代价是 Part 2 结束时用户看不到变化，第一块可用的界面要到 Part 3 才出现。

被放下的最佳路线是按任务纵切：找书、导入、编辑、管理依次端到端交付，共享控件在第一个用到它的界面里做。有两种情况会让那条路线胜出：各界面的控件形态各不相同，或者用户需要在共享控件定型之前先用上界面。

如果这条路线选错了，最先出现的迹象是：Part 3 或 Part 4 必须改 Part 2 某个控件的接口，才能把它放进自己的界面。

## Parts

### 1. 破坏性操作安全

移动、替换或删除用户文件或远端副本之前，Biblio 先说明对象和后果，等用户确认后才执行，并且只执行确认框里写的操作。涉及的路径有：复核时改了分类的文件夹导入、Move 模式下清理源目录、改分类时搬移文件、重新下载覆盖缓存、重复文件的 Replace。这部分排在最前面，因为这些路径现在就可能删掉用户的文件，而且它们不依赖后面任何一部分。

- After: none
- Builds on: none
- Done when: 5 条数据风险路径各有一条测试，证明三件事：确认之前文件不动，取消后文件不动，确认后只发生确认框里写的事。

### 2. 共享控件

这部分把 v0.10.0 在多个界面重复使用的控件，按今天的 token 做成共享控件：

- 分页选择器：可以搜索、分页、单选或多选，也可以当场新建作者或标签。
- 筛选编辑器：每行一个条件，由字段、运算符、值组成。它有缓冲模式（点 Apply 后生效）和即时模式两种。字段列表包含当前 Schema 的可筛选字段。
- 元数据表单：按 Schema 的字段顺序渲染，每种字段类型用对应的输入控件。
- 可最小化的非模态对话框：最小化后在右下角留下一个胶囊。
- 右下角进度面板栈：可以最小化，完成后可以清除。
- 确认框：写明对象和后果，默认按钮是不改动任何东西的那个。
- 空态和加载态。

它排在所有界面之前，因为 Part 3 到 Part 6 的每块界面都由这些控件组成。单独交付时用户看不到变化，所以它不是 feature，而是一份 `Feature: none` 的技术变更 spec `docs/spec/shared-controls.md`，在 feature 2 到 15 的 spec 动工之前落地。

- After: none
- Builds on: none
- Done when: 每个共享控件都有一条 headless 测试，通过控件的接口覆盖 v0.10.0 对应组件（`git show v0.10.0:src/components`）的行为，并且全部通过。

### 3. 书库

这部分按 v0.10.0 的形态重建书库：

- 侧栏：分类和管理入口。
- 页头：搜索、Lucky、Add 菜单。
- 工具栏：View、Sort、收藏、Filter、Select。
- 合集：下钻和返回胶囊。
- 卡片：文件卡片和合集卡片，以及卡片上的星标和 ⋯ 菜单。
- Lucky 对话框、选择模式和拖放区。
- 提示条和空态：存储未就绪、还没有分类，以及各种空结果。

今天的 All files、搜索建议、筛选预设、列表视图、快捷键和菜单栏、窄窗口导航、批量设置标签和作者、书库单击开读，都放进这套形态。书库是第一块界面，因为找书和打开最频繁，导入、编辑和管理页也都从书库出发。

- After: 2
- Builds on: [Text Reader](../feature/text-reader.md)
- Done when: 「搜索与筛选」「浏览合集」「收藏」三条走查测试通过，书库部分的交互清单归零。

### 4. 导入

这部分按 v0.10.0 的形态重建导入：

- Import 对话框是非模态的，可以最小化，分析在后台继续。
- 对话框有 Review、Ready、Failed 三个标签页，每页都可以全选。
- 文件行可以展开，在里面编辑元数据。
- 建议的作者和标签可以逐条批准或忽略。
- 重复项显示对比面板，用户必须明确选择 Replace、Delete 或 Import anyway。
- Galgame 可以搜索 VNDB。
- 页脚按钮是 Import N 和 Delete M。

导入排在书库之后，因为 Add 菜单和拖放区都在书库里。

- After: 1, 2, 3
- Builds on: none
- Done when: 「导入文件」走查测试通过，导入部分的交互清单归零。

### 5. 文件编辑与云端传输

这部分按 v0.10.0 的形态重建单个文件的操作：

- 从卡片 ⋯ 菜单打开 Edit File 对话框，用元数据表单编辑。
- 改分类时，先确认是否搬移文件。从书库移除前，也先确认。
- Open、Show in Finder、Copy Path、Upload、Download、Clear cache 只在可用时出现。
- 选择栏的批量传输受同样的条件约束。
- 上传、下载、删除时，右下角进度面板显示每个文件的状态。

它排在书库之后，因为卡片 ⋯ 菜单和选择栏都在书库里。它不依赖导入，两者可以并行。

- After: 1, 2, 3
- Builds on: [Text Reader](../feature/text-reader.md)
- Done when: 「编辑与从书库移除」「云端上传下载与清缓存」两条走查测试通过，文件和传输部分的交互清单归零。

### 6. 管理页与 Settings

这部分按 v0.10.0 的形态重建管理页和设置：

- Categories：用表单逐项编辑默认视图、排序和筛选，不再手写 JSON。
- Schemas：新建时按流水线模板播种字段和步骤。可筛选字段进入筛选编辑器。删除字段前，先统计有值的文件数。
- Tags、Authors：点名称或多选后点 Filter Library，在本页列出筛选出的文件。
- Cleanup：未使用元数据、维护动作、相似文件名组（Similar names）。组内文件可以打开或删除，整组可以 Keep all。
- Prompts：可以把一条提示词设为当前生效。
- Settings 对话框：左侧导航，分 General、Storage、AI、Debug 四个分区。今天的 Reader 和 Database 分区也放进这个对话框。

管理页排在最后，因为它们复用书库的文件网格和前面的全部共享控件。

- After: 2, 3
- Builds on: [Text Reader](../feature/text-reader.md)
- Done when: 「创建并导出 Schema」「从标签过滤书库」「配置存储并开始使用」三条走查测试通过，管理页和 Settings 部分的交互清单归零。

## Features

1. [破坏性操作](../feature/destructive-actions.md)：用户在任何移动、替换或删除其文件或远端副本的操作执行之前，都能看到对象和后果并确认，确认后 Biblio 只做确认框里写的事。Part: 1. After: none
2. 用户在 v0.10.0 形态的侧栏里进入分类和管理页，在书库页头搜索、开 Lucky、用 Add 菜单选文件或文件夹；存储未就绪或还没有分类时看到提示条并一键去配置，拖文件进窗口时看到拖放区。Iterate `crates/biblio-ui/src/app.rs`、`crates/biblio-ui/src/catalog.rs`（无 feature doc）。Part: 3. After: none
3. 用户在书库工具栏用 View、Sort、升降序、收藏开关和 Filter 编辑器收窄文件，按名称挑选作者和标签，筛选 Schema 的可筛选字段，点芯片重新编辑，搜索建议和筛选预设照常可用。Iterate `crates/biblio-ui/src/filters.rs`、`crates/biblio-ui/src/search.rs`（无 feature doc）。Part: 3. After: 2
4. 用户在 By author 或 By series 视图里下钻合集，在合集内搜索、筛选和排序，经返回胶囊回到原来的滚动位置。Iterate `crates/biblio-ui/src/catalog.rs`（无 feature doc）。Part: 3. After: 3
5. 用户悬停卡片就看到星标和 ⋯ 菜单，从菜单直接 Open、Edit、收藏、Delete、Show in Finder、Copy Path，单击 TXT 照常开读，Lucky 对话框用同样的卡片。Iterate `crates/biblio-ui/src/catalog/shelf.rs`（无 feature doc）。Part: 3. After: 2
6. 用户在选择模式里按 First N 或 All eligible 选文件，在选择栏批量设置标签和作者、传输或删除，没有文件时 Select 不可用。Iterate `crates/biblio-ui/src/selection.rs`（无 feature doc）。Part: 3. After: 5
7. 用户在非模态、可最小化的 Import 对话框里按 Review、Ready、Failed 做导入复核，勾选任意一批文件导入或删除，逐条批准或忽略建议，对每个重复项明确选择处理方式。Iterate `crates/biblio-ui/src/imports.rs`、`crates/biblio-ui/src/imports/review.rs`（无 feature doc）。Part: 4. After: 1, 2
8. 用户从卡片 ⋯ 菜单打开 Edit File 对话框，用按字段类型给出的控件编辑，在选择器里当场新建作者或标签，改分类和从书库移除之前先确认。Iterate `crates/biblio-ui/src/detail.rs`（无 feature doc），并改动 [Text Reader](../feature/text-reader.md) 的入口。Part: 5. After: 1, 5
9. 用户只在操作可用时看到 Upload、Download、Clear cache，卡片徽章区分远端文件是否有本地缓存，上传、下载、删除时右下角进度面板逐个文件显示状态。Iterate `crates/biblio-ui/src/selection.rs`、`crates/biblio-ui/src/detail.rs`（无 feature doc）。Part: 5. After: 1, 5, 6
10. 用户在 Categories 对话框里逐项设置分类的默认视图、排序和筛选，不再写 JSON。Iterate `crates/biblio-ui/src/admin.rs`（无 feature doc）。Part: 6. After: 3
11. 用户新建 Schema 时按流水线模板得到字段和步骤，标为 Filter 的字段出现在筛选编辑器里，删除字段或 Schema 之前看到受影响的数量。Iterate `crates/biblio-ui/src/admin/schemas.rs`（无 feature doc）。Part: 6. After: 3
12. 用户在 Tags 或 Authors 页点名称，或多选后点 Filter Library，在本页看到筛选出的文件。Iterate `crates/biblio-ui/src/admin/names.rs`（无 feature doc）。Part: 6. After: 3, 5
13. 用户在 Cleanup 页对相似文件名组做打开、删除或 Keep all，用作者选择器给无作者文件指定作者，并在卡片内看到维护结果。Iterate `crates/biblio-ui/src/admin.rs`（无 feature doc）。Part: 6. After: 5
14. 用户在 Prompts 页把一条提示词设为当前生效，删除之前看到准确的后果。Iterate `crates/biblio-ui/src/admin/prompt_page.rs`（无 feature doc）。Part: 6. After: none
15. 用户在 Settings 对话框的左侧导航里切换 General、Storage、AI、Debug、Reader、Database 分区。Iterate `crates/biblio-ui/src/settings.rs`（无 feature doc），并改动 [Text Reader](../feature/text-reader.md) 的 Settings 入口。Part: 6. After: none

## Not this

- Text Reader 的阅读体验。它已按 `docs/feature/text-reader.md` 交付。本目标只保证从书库能打开它，从它也能回到书库。它在 Settings 里的分区搬进 Settings 对话框。
- 视觉 token、配色和字体。它们按 `docs/design/DESIGN.md` 的 Tokens 一节保持不变。
- v0.10.0 自身的缺陷：卡片单击只打日志、两种「删除」含义不一致、用 `alert()` 和 `window.confirm` 报错、导入跳过提示里写死的扩展名列表。重建时不照搬这些缺陷。
- 界面多语言。

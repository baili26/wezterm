<!-- 本文件只存在于 personal fork 的 local 分支，不属于上游 wezterm -->

# 片段面板（snippet palette）

`local` 分支的 Rust 功能：一个自绘 modal，左边列表、右边预览，把
`~/.config/wezterm/snippets/` 下的文本片段插进当前 pane。

外观目标是"像 fzf 一样干净"，但**不是透明浮层**：面板默认是**不透明黑底 + 细圆角边框**，
输入行下和 footer 上各一条分隔线。这样后面有终端内容时也不会看不清。
层次还靠对齐、缩进、暗色次要文字、选中色条和命中高亮来做。面板内所有界面文字是英文。
**多行片段的标题用另一种颜色**（`multiline_fg`，默认浅蓝），这样一眼能从一堆单行命令里
挑出 yaml/sql 那种多行片段；其中被搜索命中的字符仍然是黄色的 `match_fg`，选中时也不变。

设计期讨论记录在 `docs-internal/snippets.md`；**日常使用/配置速查见
[`snippets-panel-usage.md`](snippets-panel-usage.md)**（本文件偏实现细节）。
早期那套纯 Lua 的试用版（`snippets-kit/`）已经删除，Rust 面板是唯一实现。

---

## 1. 怎么用

默认键 **`Ctrl+Alt+O`**（`Ctrl+Alt+P` 被 fcitx5 的 `[Hotkey/TogglePreedit]`
在 X11 层抓走了，用不了）。想换键就在配置里重绑：

```lua
config.keys = {
  { key = 'o', mods = 'CTRL|ALT', action = wezterm.action.ShowSnippetPalette },
}
```

也可以在命令面板里搜 "Snippet"。

### 面板内按键

| 键 | 作用 |
|---|---|
| `↑` `↓` | 选择 |
| `PgUp` `PgDn` | 翻页 |
| `Enter` | 插入（不执行），关闭面板；文件夹视图里是移动、回收站视图里是恢复（都不关面板） |
| `Alt+1` … `Alt+9` | 直接插入**命中列表**第 1…9 条（滚动了也按命中序号，不是屏幕行），等同对该条按 `Enter` |
| `Ctrl+Enter` | 插入并回车执行（`danger` 片段 / 含填充位片段会降级为只插入） |
| `Ctrl+N` | 新建片段：先取选区当正文，再在面板里输入标题；文件名由标题生成 |
| `Ctrl+E` | 右侧 split 用 `$EDITOR` 打开该片段文件，**并关闭面板**；编辑器退出后该 pane 自动关闭（`edit_exit_behavior` 可改） |
| `Ctrl+Alt+O` | 再按一次关闭面板（toggle） |
| `Alt+M` | 打开/关闭**文件夹选取器**：把当前片段移到 k8s/、ceph/ 等目录 |
| `Alt+D` | 打开/关闭 **`.trash` 视图** |
| `Alt+E` | 清空 `.trash`（仅回收站视图，需按 `y` 确认） |
| `Ctrl+D` | 片段视图：移到 `.trash/`；回收站视图：永久删除（都需按 `y` 确认） |
| `Ctrl+T` | 逐项编辑元数据（title → tags → desc → pin → danger） |
| `Ctrl+R` | 重新扫描目录 |
| `Ctrl+H` | 底部按键提示：隐藏 → 单行 → 全部，循环 |
| `Ctrl+I` | 开关预览区的元数据块 |
| `Ctrl+W` | 删除搜索框里最后一个词（和 shell 一样） |
| `Ctrl+U` | 清空搜索词 |
| `Alt+W` | 预览软折行开关 |
| `Ctrl+J` / `Ctrl+K` | 预览上下滚动 |
| `Ctrl+C` | 复制预览区里已拖选的内容 |
| `Esc` | 先清预览选区，再按一次关闭；在文件夹/回收站视图里直接关闭面板（返回列表用 `Alt+M`/`Alt+D`） |

搜索框/提示框共用同一套单行编辑键：`←` `→` `Home` `End` `Ctrl+A`
`Backspace` `Delete` `Ctrl+W` `Ctrl+U`，并支持输入法词组直接输入。
唯一的例外是搜索框里的 `Ctrl+E`：它被"用编辑器打开片段"占用了，
要把光标移到行尾用 `End`（`Ctrl+T` 的提示框里 `Ctrl+E` 仍然是行尾）。

不使用功能键：`F1`/`F3`/`F4` 常被桌面环境或其它程序截走。

### 鼠标

面板打开时**独占鼠标**（之前点击会穿透到下面的 pane，选中看不见的终端文本）：

| 操作 | 效果 |
|---|---|
| 左键点列表行 | 选中该行 |
| 左键拖过预览区 | 选中预览文本（松手后保持高亮，**不会**自动复制） |
| 右键 | 复制当前预览选区到 clipboard，并清除高亮 |
| 左键双击列表行 | 插入（同 `Enter`） |
| 滚轮在列表区 | 上/下移动选中行 |
| 滚轮在预览区 | 滚动预览 |

空白处（空行或行尾空白列）不能起选，避免选中一堆看不见的空格。

因为模态独占鼠标，面板开着时**无法拖选终端文本**。要复制内容用 `Ctrl+E`
进编辑器，或先关掉面板。

### 新建片段

`Ctrl+N` 用**当前选区**当正文：

- 没选中任何东西时不会新建空文件，footer 会提示"先选文本"；
- 输入标题时，右侧预览直接显示**即将创建的片段**（标题 + 正文），确认后落盘到 `inbox/`；
- 文件名由标题自动清洗成可读 slug：空格、`-`、`|`、引号、斜杠等折叠成单个 `-`，
  中文/字母/数字保留，超长截断；重名自动加 `-2`、`-3`。标题框直接回车就用正文首行。
  例：`查看 pod | 详情` → `inbox/查看-pod-详情.snip`。

### 文件夹归类（Alt+M）

`Alt+M` 把当前片段移到某个文件夹，不需要每次手打目录名：

- 列表列出 `config.snippet_panel.dir` 下的真实目录（`(root)` 是根目录），
  搜索框对目录路径做模糊过滤；当前片段所在目录标 `current`；
- `Enter` 移动后回到片段列表，面板保持打开并选中移动后的条目，footer 显示新路径；
- 末尾的 `+ new folder…`：搜索框里已输入名字时直接建目录并移动（一次回车）；
  搜索框为空时打开单行提示输入名字。`ceph/rbd` 这类嵌套目录会自动创建；
- 数字时间戳文件名（老版本 `Ctrl+N` 生成的）在移动时会自动改成标题 slug；
  移动预览会显示最终路径和冲突后的 `-2` 后缀；
- 目标已存在时绝不覆盖；
- 再按 `Alt+M` / `Alt+D` 返回片段列表（搜索词清空）。

### 回收站视图（Alt+D）

`Ctrl+D` 移入的 `.trash/` 默认不参与扫描；`Alt+D` 打开回收站视图：

- `Enter` 恢复到原相对路径（原位置已有同名文件时加 `-2`），面板保持打开；
- `Ctrl+D` 永久删除当前条目（需 `y` 确认）；
- `Alt+E` 清空整个 `.trash/`（需 `y` 确认）；
- 再按 `Alt+D` 返回片段列表；`Esc` 直接关闭面板；
- `enable_trash = false` 时这些键只提示"已禁用"。

### 搜索语法

空格分隔多个词，全部满足才命中（AND）：

| 输入 | 含义 |
|---|---|
| `kubectl` | 在 title / desc / tags / 目录名上模糊匹配，**命中的字符会加粗高亮**（badge 里的目录/标签命中也会亮） |
| `#k8s` | tags 或所在目录包含 `k8s` |
| `@net/` | 相对路径以 `net/` 开头 |
| `kind:config` | 类型过滤（`command` / `config`） |
| `!` | 只看 `danger: true` |
| `/nodePort` | 在正文里做子串匹配（默认不搜正文） |

只有自由文本词参与高亮；`#tag` / `@dir` / `!` 这类过滤词不标字。

模糊匹配是**逐字段**做的（title / desc / tags / 目录名各自算分取最高），不是把四个字段
拼成一个字符串再匹配。早先拼字符串时会出现"命中了但一个字符都不亮"：`tmux` 靠
"systemctl …" 里的 `t m u` 加上文件名里的 `x` 凑满，`k8s` 靠文件名
`inbox/1794896149.snip` 里的 `8` 和 `s`。现在文件名完全不参与匹配（无 `title` 的
片段例外，那时标题就是文件名）。

排序：空的查询下 `pin: true` 的排最前，其余按使用频率；有查询时按匹配得分，
同分看使用频率。使用记录存在 `$XDG_DATA_HOME/wezterm/snippet-frecency.json`。

---

## 2. 片段文件

```
~/.config/wezterm/snippets/
├── k8s/
│   ├── pod-detail.snip
│   └── deploy.yaml
├── net/iptables.snip
├── inbox/            # Ctrl+N 生成，文件名是标题 slug（如 查看-pod.snip）
└── .trash/           # Ctrl+D 移入（隐藏目录，普通扫描看不到；Alt+D 查看）
```

```markdown
---
title: 查看某命名空间的 pod
desc: 插入后光标停在命名空间处，直接 Tab 补全
tags: [k8s, pod, debug]
kind: command
danger: true       # 可选
pin: true          # 可选
---
kubectl -n $|$ get pod -o wide
```

front matter 是可选的。判定规则：**只有文件第一行是 `---`，且闭合块里至少有一个
认识的键**（`title`/`desc`/`tags`/`kind`/`danger`/`pin`）才算 front matter，
所以以 `---` 开头的 k8s yaml 不会被误判。

支持的语法只有这几种，不是完整 YAML：`key: value`、`key: [a, b]`、
`true`/`false`/`yes`/`no`、双引号或单引号字符串。不认识的键会被忽略（`Ctrl+T`
改写时**原样保留**，注释也保留）。`desc:` **只支持一行**：缩进的续行不会被解析；
需要多行说明就写进正文的 `#|` 注释。

### 正文注释：`#|`

只给读者看、不会被插进终端的行，以 `#|` 开头（前面可以有缩进）：

```markdown
---
title: 查看 pod
---
kubectl -n $|$ get pod -o wide
#| 宽格式；namespace 用 Tab 补全
#| 第二个参数是 pod 名
```

- 预览里整行显示为暗色；插入时整行丢弃，前后放几行都行；
- 只有 `#|` 是标记：单独的 `#`、SQL 的 `--`、`//` 都按正文原样发送；
- 注释不参与 `/正文` 搜索，`Ctrl+E` 仍可编辑；
- 这是纯文本规则：heredoc/缩进块里以 `#|` 开头的行也会被当成注释；
- 一段只有注释、没有可插入正文的文件会被跳过。

### 光标填充位：`$|$`

**单行**片段里的 `$|$` 是填充位：预览里显示出来（高亮），插入时被删掉，光标停在那里。

```
kubectl -n $|$ get pod -o wide   →   kubectl -n | get pod -o wide
```

- 这是三个字符的标记，不是正则，也不是 shell 变量；`$?`、`file?.txt`、URL query
  都不会误触发；
- **多行片段不生效**：yaml/sql 模板里的 `$|$` 原样保留，光标留在末尾。
  多行要回跳到中间某行得发上箭头，在软折行、编辑器自动换行、双宽字符下都不准，
  恢复代价还比单行高。插进 vim 之后用 `/name` 搜索更快；
- 正文里本来就需要的字面量 `$|$`（极少见），关掉这个功能即可：
  `config.snippet_panel.placeholder = false`；
- 实现是"粘贴完成后单独写一轮左箭头 `\x1b[D`"。方向键在 bash/zsh/fish/vim
  插入模式/psql/python REPL 里都表示左移一格；在不解析控制序列的程序里
  （`cat > file` 读 stdin）会多出 `^[[D` —— 这是唯一会污染文本的情形。

---

## 3. 配置

```lua
config.snippet_panel = {
  dir = '/home/baili/.config/wezterm/snippets',  -- 默认 $XDG_CONFIG_HOME/wezterm/snippets
  width = 0.80,          -- 面板占终端列数比例（最小 40 列，四周留白）
  height = 0.62,         -- 占行数比例（最小 10 行）
  list_ratio = 0.40,     -- 列表列占比，其余 60% 给预览

  bg = '#000000',            -- 面板底色（默认不透明黑）
  fg = nil,                  -- 前景；nil = 用终端前景色（对比度不够时自动反色）
  selection_bg = '#3a3a4d',  -- 选中条底色
  selection_fg = '#f0f0f0',  -- 选中条文字色（选中行整体反色）
  match_fg = '#ffd75f',      -- 命中高亮色
  multiline_fg = '#7fd0ff',  -- 多行片段标题的颜色（命中字符仍用 match_fg）

  notify_timeout_ms = 10000, -- 新建/删除的桌面通知停留时长

  preview_meta = true,   -- 预览区是否显示完整元数据块（Ctrl+I 切换）
  footer = 'Short',     -- 底部按键提示初始状态：'Hidden' / 'Short' / 'Full'（Ctrl+H 循环）
  preview_wrap = false,  -- 预览是否软折行（Alt+W 临时切换）
  enable_trash = true,   -- Ctrl+D 是否可用
  placeholder = true,    -- 是否启用单行 `$|$` 填充位
  edit_exit_behavior = 'Close', -- Ctrl+E 的编辑器 pane 退出后：'Close' / 'Global' / 'Hold' / 'CloseOnCleanExit'
}
```

想还原成"透明浮层"，把底色设成全透明并调暗边框即可：

```lua
config.snippet_panel.bg = '#33000000'   -- 半透明黑（ARGB）
```

字体用终端自己的字体与字号（不再借用命令面板的更大字号），所以面板里的列宽
和终端文本对得上。尺寸按**窗口像素尺寸 ÷ 单元格尺寸**算出来，再以字符为单位居中，
不会出现右侧顶到窗口边缘。

### 编辑 pane 的退出行为

`Ctrl+E` 的 pane 默认在编辑器退出后**直接关闭**，即使全局设了
`exit_behavior = 'Hold'`。取值：

| `edit_exit_behavior` | 效果 |
|---|---|
| `'Close'`（默认） | 编辑器退出即关，不看全局设置 |
| `'Global'` | 交回全局 `exit_behavior`；`Hold` 下会停住并显示 `This message is shown because exit_behavior="Hold"` |
| `'Hold'` | 无论如何都停住（全局是 `Close` 时也一样） |
| `'CloseOnCleanExit'` | 干净退出才关，非 0 退出停住 |

实现是 `LocalDomain::spawn_pane`（`mux/src/domain.rs`）读取命令环境里的内部变量
`WEZTERM_EXIT_BEHAVIOR`，把它转成 `LocalPane` 的 per-pane 覆盖
（`mux/src/localpane.rs` 的 `set_exit_behavior_override`），随后**从子进程环境里
删掉**这个变量，所以编辑器（以及它里面再启动的 wezterm）看不到它。
pty 读线程启动时会快照该值，因此覆盖必须在 `Mux::add_pane` 之前设置。

`Alt+Shift+K` 那类 pane 之所以能干净退出，不是绕过了 Hold，而是命令自己执行了
`wezterm cli kill-pane --pane-id $WEZTERM_PANE`。新的约定让同一件事不必依赖
`wezterm cli`，Lua 里也能用：

```lua
wezterm.action.SplitPane {
  direction = 'Right',
  command = {
    args = { 'bash', '-c', cmd },
    set_environment_variables = { WEZTERM_EXIT_BEHAVIOR = 'Close' },
  },
}
```

限制：只对本地域生效（`RemoteSshDomain` 的 `LocalPane` 包装的是本地 ssh 会话，
提示会被原样放进远端环境但没有消费者，行为和以前一样）；并且全局
`config.set_environment_variables` 在 `apply_cmd_defaults` 里更晚应用，
同名变量会覆盖掉这个提示。

---

## 4. 实现位置

| 文件 | 内容 |
|---|---|
| `config/src/snippet.rs` | `SnippetPanelConfig`（新增） |
| `config/src/keyassignment.rs` | `ShowSnippetPalette` 变体 |
| `config/src/config.rs` | `snippet_panel` 字段 |
| `wezterm-gui/src/termwindow/list_preview.rs` | 通用"列表 + 预览"modal + 导航/高亮单测（新增） |
| `wezterm-gui/src/termwindow/snippet_palette.rs` | 扫描 / 解析 / 筛选 / 写文件 + 单元测试（新增） |
| `wezterm-gui/src/termwindow/mouseevent.rs` | 模态独占鼠标的拦截 + 坐标换算复用 |
| `wezterm-gui/src/termwindow/modal.rs` | `Modal::composed_text()`，把输入法上屏的文字交给模态 |
| `wezterm-gui/src/termwindow/keyevent.rs` | 模态期间吞掉所有按键（含 IME 上屏），不再漏给下面的 pane |
| `wezterm-gui/src/termwindow/mod.rs` | `ShowSnippetPalette` 分支挂 modal |
| `wezterm-gui/src/commands.rs` | `CommandDef` + 默认键 |
| `wezterm-gui/src/overlay/selector.rs` | `matcher_indices()`，给命中高亮用 |
| `mux/src/domain.rs` | `EXIT_BEHAVIOR_ENV` 提示的解析与消费（`LocalDomain::spawn_pane`） |
| `mux/src/localpane.rs` | `LocalPane::set_exit_behavior_override`，per-pane 退出行为 |

`ListPreviewModal<S: ListPreviewSource>` 是通用的，片段只是第一个实现；以后做
告警列表或 AI 上下文选择器可以直接复用（实现 `source_name` / `generation` /
`filter` / `row` / `preview_lines` / `accept` / `footer` 即可）。

扫描发生在**打开面板时**（几百个小文件，毫秒级），不注册配置重载监视；
外部改完文件按 `Ctrl+R`。

`generation()` 是刷新机制：任何让底层数据改变的操作（rescan / 新建 / 删除 /
改元数据 / 移动 / 恢复 / 永久删除）都会 +1，modal 看到它变了就重跑 `filter`，
所以列表和选中项总是新的。

`SnippetSource` 用 `View { Snippets, Trash, Folders { from_rel } }` 复用同一个
list+preview：文件夹选取器只列到 depth 3（文件扫描是 depth 4，再深就会移进去后
看不见）；回收站用 `scan_depth(.trash, 5)` 抵消 `.trash` 多出的一层。
`AcceptCtx` 的 `stay_open` / `clear_query` / `query` 让移动、恢复、清空后面板留在
原处；`apply_ctx_effects()` 统一处理 Enter / Alt+数字 / 双击 / custom key 的收尾。

`#|` 注释在 `parse_file` 里分流成三个字段：`text`（实际插入，无注释无 `$|$`）、
`insert_display_text`（无注释、保留 `$|$`，给 `placeholder = false` 用）、
`display_text`（预览用，保留注释）。

注意：文字绘制**不做 alpha 混合**，`fg.mul_alpha()` 出来的 `Span::dim` 在屏幕上
不会变暗。`dim_fg` / `border` / `sep_fg` 都是把前景色按比例向 `snippet_panel.bg`
混合出的不透明颜色；改这几个颜色时不要退回 `mul_alpha`。

---

## 5. 测试

```sh
. scripts/dev-env.sh
cargo test -p wezterm-gui              # 67 个，含 list_preview 与 snippet_palette
cargo +nightly fmt --all -- --check
```

覆盖：

- front matter 解析/改写、`---` 开头的 yaml 不被误判、`$|$` 与填充位位置、
  多行不触发填充位；
- `#tag` / `@dir` / `kind:` / `!` / `/body` 筛选、pin 与频率排序、trash 后从列表消失；
- 标题 slug（中文、特殊字符折叠、截断、空结果回退时间戳）、新建重名 `-2`；
- 时间戳文件移动时按 title/正文首行改名、普通文件名保持、冲突 `-2`、
  移到当前目录是 no-op；文件夹名校验拒绝 `..`/绝对路径/隐藏分量；
- 文件夹列表排除 `.trash`/隐藏目录且止于 depth 3；回收站 depth 5 能看到
  depth-4 的片段；恢复/永久删除/清空；
- `#|` 注释只从插入文本里去掉，预览保留；单独 `#` 不误伤；纯注释文件被跳过；
- **导航不崩**：`move_down` / `move_up` / `page` 各 100 次，空列表、单条、
  40 条都跑一遍（这条挡住过一个 `BorrowMutError` panic：`select()` 在同一语句里
  二次借用 `selected_row`）；
- 宽度工具在 CJK 下按显示宽度补齐；命中高亮只标自由文本词；
- 列表滚动不会越过最后一条（`clamp_top`）：否则底部会露出一片空白行，
  看起来像"新建了一条空片段"；
- `edit_line` 不得吞掉命令键（`Enter` / `Ctrl+H` / `Ctrl+I` / `Ctrl+J` /
  `Alt+M` / `Alt+D` / `Alt+E` 等）——这条挡住过一个真实回归：搜索框的兜底分支
  排在前面，把后面所有按键都吃掉了。

端到端验证（Xvfb + xdotool，2026-11-14 / 11-16 / 12-02 实测通过）。
跑 GUI 时用临时 `XDG_CONFIG_HOME` / `XDG_DATA_HOME` 和独立 snippet 目录，
**不要 kill 正在使用的 wezterm，也不要改 `~/.config/wezterm`**；只结束自己启动的测试进程。

1. `Ctrl+Alt+O` → 打 `pod` → `Enter`，读回命令行是
   `kubectl -n  get pod -o wide`，再打 `XX` 落在 `-n ` 之后 → 光标停在填充位；
2. 多行 yaml 片段插入后光标在末尾；
3. `Ctrl+Enter` 对普通片段会执行；对 `danger: true` 只插入；
4. `Ctrl+N` → 输入标题 → 文件出现在 `inbox/`，列表立刻多一条并选中它；
5. `Ctrl+D` → `y` → 文件移到 `.trash/<相对路径>`，列表立刻少一条；
6. `Ctrl+E` → 面板消失，右侧出现 `vim <片段路径>`；`:q` 后 split 自动消失，
   **不出现** `This message is shown because exit_behavior="Hold"`；
7. `Ctrl+T` 依次改 title/tags/desc/pin/danger 时，未知字段与注释保留；
8. 方向键 ×20、PgUp/PgDn ×5、Home/End、空结果下按键：日志无 `panicked`；
9. 鼠标点列表行 → 选中条移动；拖过预览区 → 高亮保持；右键 → 写入 clipboard 并清除高亮；
   点面板外**不**关闭面板（只清除预览选区），点击不穿透到 pane。
   行内任意位置都算（上/下半格都一样），不必贴着行顶边点；拖选预览时落点也是精确到列。
10. `Ctrl+Alt+O` 再按一次 → 面板关闭（toggle）。
11. 无选区按 `Ctrl+N` → 不建文件，footer 出现提示；有选区时预览区显示草稿。
12. `Ctrl+W` 删除搜索框最后一个词（`deploy` → 空），列表随之恢复。
13. `Ctrl+H` 循环：单行 → 全部 → 隐藏（隐藏时面板少一行的分隔线和提示行，列表因此多两行）；
    有提示消息（如新建成功、复制成功）时即使处于隐藏状态也会临时显示，6 秒后自动收起。
14. `Ctrl+I` → 预览区元数据块（title/path/tags/desc/kind/cursor）整体隐藏，再按一次恢复；
    元数据是完整版，不是压缩成一行。
15. `Ctrl+J`/`Ctrl+K` 只在预览内容超过可视高度时移动；`Alt+W` 让长行折行。
16. 搜索框里 `Home`/`Ctrl+A` 把光标移到行首（`Xkubectl` 验证插入位置正确），
    `Ctrl+T` 的提示框同样支持左右移动光标后插入。
17. 打 `pod` 后 `Alt+2` → 插入命中第 2 条，光标位置与对该条按 `Enter` 一致；
    列表左侧 1…9 号与命中序号一致；`↑↓` 滚过第 9 行后再按 `Alt+1`，插入的仍是第 1 条。
18. 多行片段的标题显示为浅蓝（`multiline_fg`），单行片段是普通前景色；搜 `pod` 时
    被命中的字符在两种行上都是黄色。
19. `Ctrl+N` → 回车 → 文件名是正文首行的 slug（不是时间戳）；同标题再建一次得到 `-2`。
20. `Alt+M` → 输入 `k8s` → `+ new folder…` 回车 → 文件进入 `k8s/<slug>.snip`，
    面板不关且选中该条；已有文件夹时方向键选中回车即可，不用打字。
21. 旧 `inbox/1794896149.snip` 移到 `k8s/` → 预览先显示新 slug 路径，回车后文件名改变。
22. `Alt+D` → `Enter` 恢复、`Ctrl+D`+`y` 永久删除、`Alt+E`+`y` 清空；每步面板不关，
    `Alt+D` 返回列表时搜索词已清空。
23. 行首 `#|` 注释在预览里是暗色，插入后终端里没有该行；单独 `#` 行仍然插入；
    `placeholder = false` 时同样不插入注释。
24. 普通 `Enter` 插入后仍关闭面板；`Ctrl+D` 从片段视图仍执行移入 `.trash/`。

---

## 6. 已知限制

| 限制 | 说明 |
|---|---|
| 多行片段没有光标定位 | 要精确填空得做"面板内填空"，暂未实现 |
| 填充位之后若含双宽字符 | 一次左箭头只移一列，落点会偏右；文本本身完整 |
| 面板开着时不能拖选终端文本 | 模态独占鼠标是刻意的；面板里可以直接拖选预览区，或先关面板 |
| 命中高亮作用在标题和正文 | 元数据块保持原色 |
| front matter 只是 YAML 子集 | 见上；`desc:` 只支持一行，复杂说明写正文 `#|` |
| 面板不会自动刷新 | 外部改文件后 `Ctrl+R`（面板内新建/删除/移动/恢复是自动的） |
| 文件夹选取器只到 depth 3 | 文件扫描是 depth 4；再深的文件夹移进去会看不见 |
| 子视图里 `Esc` 直接关面板 | 返回片段列表用 `Alt+M` / `Alt+D` |
| 移动/恢复会重写 frecency 的 rel | 目标路径已存在、被迫加 `-2` 时也按新路径记录 |
| 永久删除不清理 frecency | 旧的 rel 记录留在 `snippet-frecency.json` 里，不影响功能 |
| 回收站看不到空正文文件 | `parse_file` 会跳过它们，但 `Alt+E` 清空时会一并删掉 |
| 同一 rel 第二次进回收站会带 `.时间戳` 后缀 | 恢复时回到的是这个带后缀的名字（现有 `trash()` 行为） |

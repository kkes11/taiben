# 台本（taiben）

> 写一份台本，让 Windows 照着演；**演完自己检查**。

## 一、定位

**它是什么**：一个声明式的 Windows 动作编排引擎。流程写在 JSON 里，每一步由三部分组成——
**前置条件**（等什么）、**动作**（做什么）、**期望**（做完该是什么样）。

**它的判据**：成功不靠"看起来对了"，而是**程序按字节比对**。少一个空格、多一个换行，都算失败，
并且会指出第几个字节不对。

**它不是什么**：
- 不是 UI Automation —— 不点按钮、不读控件树（留了接口位，未实现）
- 不做录制回放 —— 流程是手写的，不是录出来的
- 没有 GUI —— 单文件命令行工具

**适合**：重复的、**有客观判据**的桌面操作。装软件、跑命令、填表、等文件、截图取证、
无人值守的冒烟测试。

**不适合**：需要人判断的操作。"界面上显示保存成功"没有客观判据，写不进期望——
这种情况只能截图留证，让人看。

## 二、能做什么

### 五个命令

| 命令 | 做什么 |
|---|---|
| `taiben probe` | 看清引擎眼里的世界：当前前台、匹配到的窗口、输入环境（输入法状态、是否控制台） |
| `taiben shot` | 截图。全屏，或**只截匹配到的那个窗口**（被遮挡也能截） |
| `taiben explain <文件>` | 把展开后的真实动作逐条摆出来（**不执行**）。回答"这份流程到底会做什么" |
| `taiben validate <文件>` | 只解析与校验（含 `use` 引用的子流程），回答"文件写错了没有" |
| `taiben run <文件>` | 执行，并逐条验证期望 |

`run` 的三个开关：

- `--dry-run`：走到"探测完环境"为止，**不注入按键、也不判期望**（结果标「未验证」）
- `--from <步号>`：从第 N 步接着跑，前面的步骤标「跳过」。调试长流程时改第 8 步不必重跑前 7 步
- `--json`：以 JSON 输出结果，便于脚本处理

### 一步由什么组成

```
{ "note": "这一步在干嘛", "pre": {...}, "action": {...}, "expect": {...} }
```

| 字段 | 可选值 | 说明 |
|---|---|---|
| `pre` | `none` / `sleep` / `foreground` / `until` | 等什么。`until` 是通用等待：反复检查一个期望直到成立 |
| `action` | `text` / `keys` / `sleep` / `focus` / `shell` / `clipboard` / `move` / `click` / `scroll` / `use` | 做什么。**必填**（纯验证的步骤也配一个 `sleep`） |
| `expect` | `none` / `file` / `window` / `foreground` / `shell` / `clipboard` / `process` | 做完该是什么样 |

`action.use` 用来**组合**：就地插入另一份流程的全部步骤（加载期展开，所以 `validate` 就能查完整棵树）。

### 三个关键性质

1. **按字节验证**：`expect.file` 和 `expect.clipboard` 默认精确比较，**不做 trim**。
   重点防止"看起来一样"。
2. **交付方式由环境决定**：同样的 `text`，在普通窗口走按键，在中文输入法下走 Unicode 直注，
   在控制台走剪贴板粘贴——**探测后自动选**。
3. **独立性**：`expect.shell` 让你用另一个程序当证据（例如"用 shell 查这个端口在不在监听"），
   比自己读自己的日志可信。

### 独立工具：`see`（截一张能看的图）

除了上面的五个命令，这个仓库还编译出一个小程序 `see`，只做一件事：**把某个窗口截成 PNG**。

```bash
see                                              # 全屏
see --window "记事本|Notepad"                     # 只截匹配到的窗口（被遮挡也能截）
see --window "cmd" --scale 0.5 --out shot.png    # 缩小一半
```

输出三行：PNG 路径 / 截的是什么 / 尺寸与体积；没有匹配的窗口就退出码 1。
它被单独拆出来，是因为"看一眼屏幕"和"编排一串动作"是两件不同的事。

### 独立工具：`check`（断言一件事是否成立）

把 `expect` 拆成独立命令，**任何脚本都能调用**——这是它存在的理由：

```bash
check file out.txt --equals "Hello World"
check file out.txt --contains Hello
check clipboard --equals "abc"
check process notepad.exe --running false
check window "记事本|Notepad"
check shell cmd.exe /c exit 3 --exit-code 1
```

- 成立 → 退出码 **0**；不成立 → **1**；用法错 → **2**
- 输出一行 `✅`/`❌`，失败时带具体差异（"第一个差异在第 12 个字节"）
- 长内容会**截断**（避免一次断言失败把整份文件倒进终端）
- 文件/剪贴板为空用 `--empty`——PowerShell 传不了空字符串参数，`--equals ""` 会被吞掉

脚本里要判**退出码**，不是输出：

```powershell
check file x --equals y
if ($LASTEXITCODE -eq 0) { ... }     # 不要写 if (check ...)：那判的是输出
```

```bash
if check file x --equals y; then ...; fi
```

`check shell` 会**直接执行**你给的命令（和你自己在终端敲一样），没有二次确认。
### 安全：跑之前先看风险

`shell` 会真的执行程序，`click` 会真的点下去——**这两件事都没有撤销**。所以：

- `validate` / `explain` 会把**危险**和**注意**标出来（`explain` 逐条显示）
- `run` 先打印一份风险清单；只要有「危险」步骤，**不给 `--yes` 就不执行**（退出码 1）

判据故意保守（宁多报）：

| 级别 | 什么算 | 例子 |
|---|---|---|
| **危险** | 不可逆 | `del` / `rmdir` / `format` / `taskkill` / `shutdown` / `reg delete` / `Remove-Item`；`click` 不给坐标（点在光标当前位置） |
| **注意** | 会改外部状态，通常可恢复 | 其它 `shell`、写文件重定向、覆盖剪贴板、`Alt+F4` / `Ctrl+W` 这类会关窗的组合键 |

**这不是权限隔离。** 它只负责让你在按下回车前看见风险；真要限制能力，应该靠系统权限（比如用低权限账号跑）。

### 鼠标（`move` / `click` / `scroll`）

```json
{ "action": { "kind": "move",   "x": 400, "y": 300 } }
{ "action": { "kind": "click",  "x": 400, "y": 300, "button": "left", "count": 2 } }
{ "action": { "kind": "scroll", "notches": -3 } }
```

三个约定，都是踩过坑定下的：

- **坐标是屏幕物理像素，并且按整个虚拟桌面算**：副屏在主屏左边时 x 是负数。
  程序会先把自己设成 DPI-aware，否则 125%/150% 缩放下坐标会偏。
- **移动会自证**：`move` 之后回读光标位置，对不上就报错。因为 Windows 会**静默丢弃**
  从普通权限进程发给管理员窗口的鼠标事件（UIPI）——`SendInput` 照样返回成功，
  不自己验一下就会"看起来点了、其实没点"。
- **`click` 给了 `x`/`y` 就先移动再点**：移动不成功就不点，避免点错地方。不给坐标就点当前位置。

## 三、给使用者的建议

> **先看再跑。** 台本里的 `shell` 动作会**真的执行程序**——别人给你的 `.taiben.json`
> 直接 `run`，等于执行别人的代码。来源不明时先 `explain` 看它要做什么，
> 拿不准就 `--dry-run`；这一步不花时间，省的是不可逆的麻烦。
>
> 同样地：`text` / `keys` 会打进**当前焦点窗口**，所以跑之前先确认焦点在你以为的地方。

1. **能不用键盘就别用。** `shell` 直接跑程序，`text` 才是往界面里打字。打字依赖焦点、输入法、
   大小写——能用 `shell` 的场合用 `shell`，稳定性差一个量级。
2. **每一步都写 `expect`。** 没有期望的步骤只能靠人看，`validate` 会把数量点出来
   （"⚠ 有 N 步没有期望"）。这些就是流程里最不可信的部分。
3. **跑之前先 `validate`，再 `explain`。** `explain` 逐条列出每一步会做什么、由哪个子流程提供，
   跑之前看一眼就知道它安不安全。
4. **`--dry-run` 只回答"它打算做什么"**，不判期望。别把它当成"跑通了"。
5. **用 `until` 代替 `sleep`。** `until` 等到某个客观条件成立（文件出现、进程出现、命令返回 0），
   `sleep` 只是赌时间够。赌输的表现是"时好时坏的流程"。
6. **剪贴板会被改写。** 用了 `action.clipboard` 或控制台粘贴，跑之前别在剪贴板放重要内容。
7. **窗口匹配要写准。** 支持 `A|B` 多候选；同一个程序开多个窗口时，写宽了会匹配到错的那个。
   先 `probe --match "关键词"` 看看实际匹配到什么。
8. **别在不可逆操作上直接 `run`。** 删东西、改系统设置的流程，先 `--dry-run` + `explain` 看一遍，
   再决定。
9. **只在 x64 上验证过。** 32 位构建没有验证过（`proc.rs` 里的结构体对齐按 x64 写的）。
11. **点之前先 `move`，别直接 `click` 一个猜的坐标。** `move` 会回读光标自证；移动失败就不点，
    能避免"点在别处"这种不可挽回的错。
12. **管理员窗口点不动是系统行为，不是 bug。** UIPI 会丢弃低权限进程的鼠标事件；
    要操作管理员窗口，台本自己也得提权运行（会弹 UAC）。
10. **无人值守时注意锁屏和服务会话。** 不送键的步骤不需要前台窗口，所以 `shell`+`expect` 类流程
    在锁屏下也能跑；但只要涉及 `text` / `keys`，就必须有前台窗口。

## 四、五分钟上手

最小的一份能跑的流程（**全程不碰键盘**，锁屏也能跑）：

```json
{
  "kind": "taiben/flow",
  "version": 1,
  "name": "最小例子：不碰键盘，写文件并验证字节",
  "steps": [
    {
      "note": "让系统自己写文件（不经过键盘）",
      "action": {
        "kind": "shell",
        "program": "cmd",
        "args": ["/c", "echo Hello World>%TEMP%\\taiben-min.txt"]
      }
    },
    {
      "note": "按字节验证文件内容（多一个空格就会失败）",
      "action": { "kind": "sleep", "ms": 200 },
      "expect": {
        "kind": "file",
        "path": "%TEMP%\\taiben-min.txt",
        "equals": "Hello World\r\n"
      }
    }
  ]
}
```

```bash
taiben validate min.json    # ✅ 校验通过：2 步（会提醒：有 1 步没有期望）
taiben explain  min.json    # 逐条列出它要做什么，不执行
taiben run      min.json    # ▶ 通过 共 2 步，243 ms；第 2 步：内容精确匹配 13 字节
```

把 `echo Hello World>` 改成 `echo Hello World >`（多一个空格），再跑一次：

```
❌ 期望不成立：内容不匹配：
   期望 13 字节："Hello␠World␍␊"
   实际 14 字节："Hello␠World␠␍␊"
   第一个差异在第 12 个字节（1 起算）
退出码 1
```

重点不在"以为对了"——而在"14 字节 ≠ 13 字节，第 12 个字节不对"。

`examples/` 里还有几个现成的：`hello`（真实按键走一遍运行框 + 控制台）、`headless`（不碰键盘）、
`expects`（剪贴板与进程断言）、`composed`（流程组合）。先用 `explain` 看它们会做什么；`headless` / `composed` 里有 `del`，跑的时候要加 `--yes`。

## 五、上手要点

### 写流程之前先 `probe`

| 看到 | 含义 |
|---|---|
| `控制台=是` | 往这里打字会走**剪贴板粘贴**（控制台不吃 Unicode 直注） |
| `IME=… 中文` | 按键会被输入法改写 → 引擎自动改走 Unicode 直注 |
| `CapsLock=开` | 按键大小写会反转 → 同样自动改走 Unicode |

按模式找窗口：`taiben probe --match "cmd|控制台"`

### 五个现成配方（完整文件都在 `examples/`）

| 想做的事 | 关键写法 |
|---|---|
| 启动程序并确认它在 | `action.shell` + `wait: false`，`expect.window` |
| 等文件出现再做下一步 | `pre.until`（内嵌 `expect.file`）+ 同一条 `expect.file` |
| 往控制台敲命令并验证 | `pre.foreground` + `action.text`（带 `submit`）+ `expect.shell` |
| 等程序真的起来 / 退出 | `pre.until` + `expect.process`（只认 exe 名，不做模糊匹配；要"没在跑"写 `running: false`） |
| 剪贴板写完自证 | `action.clipboard` + `expect.clipboard`（按字节比较，不 trim） |

### 出错按这个顺序查，别跳

```
1. explain        这份流程到底会做什么（展开子流程，逐条列出）
2. validate       文件写错了吗（会指出第几步、哪个字段）
3. probe          现在环境对不对（要等的窗口 / IME / 控制台）
4. run --dry-run  会往哪送？（不注入、不判期望）
5. run            真跑
```

### 五个必须知道的坑

1. **`echo X>f` 和 `echo X >f` 不一样**：`>` 前面的空格会被 echo 输出（13 字节 vs 14 字节）。
   记事本里看不出区别，`expect.file` 会抓出来。
2. **路径别写死**：用 `%USERPROFILE%\\Desktop\\a.txt`。支持 `%任意环境变量%` 和开头的 `~/`。
3. **`pre.foreground` 等的是"前台"，不是"存在"**：窗口开着但被盖住 → 不算，会等到超时。
   这是故意的——键只送给前台，窗口存在不代表能收到键。
4. **JSON 要严格**：字段名大小写敏感（`timeoutMs` 不是 `timeoutms`）；多余字段**被拒绝**而不是忽略；
   不能写注释（要说明用 `"note"`）；文件带 BOM 也能读。
5. **用了新词汇就要写对 `version`**：基础词汇 `1`；`action.use` 要 `2`；`expect.clipboard` / `expect.process` 要 `3`。

### 什么时候不该用它

只需要跑一条命令、要读控件树点按钮、要录制回放、逻辑复杂到需要条件和循环——
这些直接用终端或写脚本。**taiben的定位是「短流程 + 强验证」，不是通用编程语言。**

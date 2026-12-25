# mcsrust

用 Rust 从零实现的 **Minecraft Java Edition 26.1.2（协议 775）** 服务端。

当前版本：`0.1.0`，工作区 Rust Edition 2024，最低 Rust 版本 `1.89`，许可证 `MIT OR Apache-2.0`。

- 服务端二进制：`mcsrust`
- 独立协议校验客户端：`mcs-probe`（基于另一套独立的 `ghast-protocol` 实现，用于端到端验证）

## 文档索引

| 文档 | 内容 |
| --- | --- |
| [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) | 整体架构、crate 与模块职责、tick 流水线、存储格式、测试策略、扩展指南 |
| [docs/CONFIGURATION.md](docs/CONFIGURATION.md) | `server.toml` 全部配置项、默认值、校验规则与覆盖方式 |
| [docs/COMMANDS.md](docs/COMMANDS.md) | 控制台与游戏内命令完整参考、权限说明 |
| [server.toml.example](server.toml.example) | 带注释的完整配置模板 |

## 快速开始

### 环境要求

- Rust 1.89+（`rustup` 安装的 stable 工具链即可）
- Windows（已验证）或 Linux/macOS（`online_mode = true` 时需要系统 TLS，Windows 使用 schannel）
- 客户端：Minecraft Java Edition **26.1.2**（协议 775）

### 构建

```powershell
# 调试构建
cargo build

# 正式版（thin LTO + 单 codegen unit + strip）
cargo build --release --workspace
```

产物位于 `target/release/`：

| 文件 | 说明 |
| --- | --- |
| `mcsrust.exe` | 服务端主程序 |
| `mcs-probe.exe` | 独立协议校验客户端 |

Windows 正式版可按需打包到本地 `dist/mcsrust-0.1.0-windows-x86_64/`（含二进制、文档、压缩包与 `SHA256SUMS.txt`；`dist/` 不纳入版本库）。

### 运行

```powershell
# 直接运行（默认读取当前目录 server.toml，不存在则使用内置默认值）
.\target\release\mcsrust.exe

# 指定配置、监听地址与世界目录
.\target\release\mcsrust.exe --config server.toml --bind 0.0.0.0:25565 --world world

# 强制离线/正版验证
.\target\release\mcsrust.exe --offline-mode
.\target\release\mcsrust.exe --online-mode
```

| 参数 | 说明 |
| --- | --- |
| `--config <PATH>` | 指定配置文件；省略时若当前目录存在 `server.toml` 则加载，否则使用默认配置 |
| `--bind <ADDR>` | 覆盖监听地址，例如 `0.0.0.0:25565` |
| `--world <DIR>` | 覆盖世界目录 |
| `--online-mode` | 开启 Mojang 会话验证（覆盖配置文件） |
| `--offline-mode` | 关闭会话验证（覆盖配置文件，默认即为离线） |
| `-h`, `--help` | 打印帮助 |
| `-V`, `--version` | 打印版本（`mcsrust 0.1.0 (Minecraft 26.1.2, protocol 775)`） |

日志通过 `RUST_LOG` 控制（默认 `info`，例如 `RUST_LOG=debug`）。服务端启动后会在 stdin 接受控制台命令（如 `list`、`say hello`、`stop`），Ctrl+C 或 `stop` 都会触发优雅关闭与存档。

最小配置示例：

```toml
bind = "0.0.0.0:25565"
motd = "My mcsrust server"
max_players = 20
online_mode = false
world = "world"
level_type = "noise"   # 或 "flat"
difficulty = 2
```

完整字段见 [docs/CONFIGURATION.md](docs/CONFIGURATION.md)。

### 用 mcs-probe 自检

`mcs-probe` 是完全独立的 26.1.2 客户端实现，会严格解码服务端发出的每个数据包：

```powershell
# 连接 127.0.0.1:25565，登录名 probe，运行 3 秒；全部通过时退出码为 0
.\target\release\mcs-probe.exe 127.0.0.1:25565 probe 3

# 聊天/命令/移动/方块交互测试，并断言收到指定回显
.\target\release\mcs-probe.exe 127.0.0.1:25565 probe 3 --command "list" --move --block-test --expect "players online"
```

参数：`mcs-probe <addr> [name] [seconds] [--chat TEXT] [--command CMD] [--move] [--block-test] [--expect TEXT]...`

退出码 0 表示：状态 ping 正常、离线登录与配置阶段成功、至少解码一个区块、所有收到的数据包均严格通过解码、且每条 `--expect` 文本都出现在聊天消息中。

## 已实现功能

### 协议与网络（26.1.2 / 775）

- 完整握手、状态查询（MOTD、服务器图标、在线人数）、登录（离线 UUID / 正版 Mojang `hasJoined` 校验）、AES-128-CFB8 加密、zlib 压缩。
- 配置阶段：28 个同步注册表、原版标签与配方负载、已知数据包、品牌、特性开关；Play 阶段登录包序列。
- 区块批量流送（chunk batch）、区块加载/卸载、光照包、实体追踪与移动同步、keep-alive/超时、Ping、聊天与 Brigadier 命令树。
- 物品堆叠数据组件建模：`damage`（耐久）、`custom_name`、`enchantments`、`repair_cost`、`potion_contents`；服务端拒绝客户端上传携带任意组件的物品（防作弊）。
- 自定义/扩展数据包：`EnchantItem`、`NameItem`、`CollectItem`、物品与箭矢实体元数据、容器进度、状态效果增删、`ContainerSetData` 等。

### 世界生成与存储

- 种子化噪声地形：生物群系、海洋/沙滩/河流、洞穴、深板岩、矿脉（8 类主世界矿石）、植被与树种、雪层与气候；另有超平坦生成器。
- 维度：下界（基岩顶底、下界岩、灵魂沙与下界疣、岩浆海）与末地（末地石主岛、黑曜石柱、返回传送门）。
- 18 种结构（程序化近似生成，按区域网格可跨区块拼接）：村庄、废弃传送门、沙漠神殿、要塞、废弃矿井、丛林神庙、女巫小屋、雪屋、沉船、海底废墟、海底神殿、林地府邸、试炼密室、紫晶洞、化石、下界要塞、堡垒遗迹、末地城。
- 光照：柱状天空光近似 + 方块光传播与增量光照更新。
- 流体与方块更新：水/岩浆流动与水位、无限水源逻辑、含水方块与气泡柱、游泳浮力、下界水蒸发、重力方块、沙子/砾石下落、方块更新队列。
- 动态随机刻：作物生长、骨粉、树苗、雪积/融、草蔓延、树叶枯萎级联、火焰蔓延与熄灭、天气周期与局部雷暴锋面、闪电点燃/伤害。
- 存储：26.1 世界布局 `dimensions/minecraft/<dim>/region/*.mca`；Anvil 区域读写，读取自动识别 gzip/zlib/未压缩/LZ4，写入支持 `zlib`/`lz4`/`none`；`mcsrust.meta` 持久化种子、生成器、时间、天气与出生点；区块编码缓存与自动保存。
- 方块实体 NBT 持久化：箱子/陷阱箱/木桶、熔炉/高炉/烟熏炉、酿造台、漏斗，跨存档重载。

### 方块交互与容器

- 挖掘：方块硬度、工具与采集等级、挖掘时间、工具耐久、掉落物实体、矿石经验。
- 容器窗口协议：箱子/木桶（27 格）、工作台（3×3）、熔炉（3 格）、铁砧（3 格）、酿造台（5 格）、附魔台（2 格）、漏斗（5 格）；支持槽位点击模式 0/1/2/4（左/右键取放与分堆、Shift 快速移动、数字键交换、丢弃）、光标物品同步与关闭结算。
- 合成：1684 条原版 crafting 配方（2×2 / 3×3、有序/无序、标签材料），工作台与玩家 2×2 网格。
- 熔炼：熔炉/高炉/烟熏炉配方、燃料与燃烧时间、烹饪进度、产物经验、进度条同步、破坏掉落。
- 铁砧：修理/合并同类工具、合并附魔（冲突过滤与等级提升）、重命名、成本计算与等级扣除。
- 酿造台：45 种药水、烈焰粉燃料、酿造进度、药水物品与效果。
- 附魔台：3 档确定性报价、15 书架扫描、等级与青金石消耗、附魔池与冲突过滤、窗口同步。
- 漏斗：5 格物流，每 8 tick 推/拉，支持箱子/木桶/漏斗/熔炉/酿造台互操作，红石充能禁用（`enabled` 属性），比较器读取满载度，窗口与持久化。

### 生存与玩家

- 饥饿/饱和度/耗竭/自然回血/饥饿伤害；44 种食物、特殊食物（金苹果、牛奶、蜂蜜、蜘蛛眼、河豚、紫颂果等）与药水饮用。
- 护甲点/韧性/附魔保护减伤与耐久消耗；挖掘速度附魔与效率；攻击冷却、暴击、力量/虚弱、工具耐久与采集等级。
- 经验与等级、40 种状态效果（含即时效果、中毒/凋零/生命恢复/抗性/抗火等）、45 种药水与喷溅/滞留形态。
- 环境伤害：溺水、岩浆、火焰、燃烧 tick、抗火免疫、入水熄灭、摔落伤害；下界/末地传送门与床/重生锚爆炸与重生点。
- 物品栏与装备：装备栏校验、副手交换（F 键）、丢弃物品（Q 键）、死亡掉落与重生。

### 红石

- 红石块、拉杆、红石火把、红石线（强度衰减与重新求解）、红石灯、中继器（1–4 档延迟与锁定）、比较器（比较/减法/容器信号读取）、活塞与粘性活塞（12 格推拉上限、不可推动方块、可移动方块处理）、按钮、压力板（玩家与生物）、侦测器脉冲、TNT（点燃、引信、爆炸破坏与连锁）、门与活板门（含铁门）、漏斗使能、比较器读取漏斗。

### 生物、物品实体与弹射物

- 9 种生物：僵尸、骷髅（远程射箭）、苦力怕（近身引爆、充能加倍）、女巫（远程施法）、牛、猪、羊、鸡、村民；AI 追击/游荡/爆炸、流体浮力、生成上限与远离消失；生物死亡掉落物与经验。
- 掉落物实体：重力/阻力/碰撞/水面漂浮/岩浆销毁/5 分钟消失、同类型堆叠合并、玩家自动拾取、实体追踪与堆叠元数据、方块破坏/生物掉落/玩家死亡/Q 键丢弃。
- 弹射物：弓（蓄力/暴击/无限/力量附魔/耐久/箭矢回收）、弩（25 tick 装填）、雪球、鸡蛋（生成鸡）、末影珍珠（传送+摔落伤害）、喷溅/滞留药水；箭矢插方块；骷髅箭矢带弹道重力补偿。

### 管理与命令

- 30+ 命令（见 [docs/COMMANDS.md](docs/COMMANDS.md)）：传送、游戏模式、时间/天气/难度、物品/经验/效果/附魔、setblock/fill/summon、白名单/封禁/OP、kick、save-all、stop 等。
- 控制台（stdin）、OP 权限（等级 2，控制台 4）、白名单与封禁列表持久化（`whitelist.txt` / `banned.txt` / `ops.txt`）。
- 在线模式会话验证、服务器图标、Tab 页眉/页脚、品牌串、可调 tick rate、自动保存间隔。

## 目录结构

```text
mcsrust/
├── Cargo.toml                  # workspace 定义与共享依赖
├── server.toml.example         # 配置模板
├── README.md
├── docs/                       # 架构/配置/命令文档
├── dist/                       # 正式版打包产物（二进制 + 文档 + 校验和）
└── crates/
    ├── mcs-nbt/                # NBT 命名/匿名二进制编解码与 modified UTF-8
    ├── mcs-protocol/           # 协议 775 编解码、分帧、压缩、加解密、数据包定义
    ├── mcs-data/               # 内嵌原版注册表/方块状态/物品/配方/标签/食物/工具属性
    ├── mcs-world/              # 区块、光照、Anvil 存储、噪声地形、结构生成
    ├── mcs-server/             # 服务端游戏逻辑（入口二进制 mcsrust）
    └── mcs-probe/              # 独立协议探测/校验客户端（mcs-probe）
```

## 测试与验证

```powershell
cargo test --workspace
cargo build --release --workspace
```

当前基线（本次正式版）：

- `cargo test --workspace`：**136 passed，0 failed，1 ignored**
  - mcs-data 7、mcs-nbt 7、mcs-protocol 19、mcs-server 单元测试 61、集成测试 14、mcs-world 28（1 ignored）
- 集成测试会启动真实 TCP 服务端，完整走通 握手 → 登录 → 配置 → Play，包括区块流送、聊天、命令、容器点击、采矿与掉落物拾取、红石、附魔、漏斗等端到端流程。
- 另可使用 `mcs-probe` 作为独立第三方协议实现进行在线校验。

## 已知限制与路线图

以下功能尚未实现，属于后续迭代方向：

1. **红石与物流**：发射器/投掷器；漏斗吸取上方掉落物实体与漏斗矿车。
2. **生物**：更多生物类型（蜘蛛、末影人、史莱姆、铁傀儡、猪灵等）、村民交易、击退与实体速度同步。
3. **展示类方块实体**：告示牌文本（`update_sign`）、物品展示框、画、床模型等。
4. **工作站完善**：高炉/烟熏炉独立界面与配方加速、切石机/锻造台/制图台等。
5. **服务端运维**：RCON、查询协议、权限分级细化、区域/多线程并行 tick、代理协议（BungeeCord/Velocity 转发）。
6. **世界生成**：结构目前为程序化近似而非完整原版模板/战利品表；下界/末地细节（下界石英矿、末地折跃门等）仍可继续补齐。
7. **协议边界**：物品数据组件仅建模 5 类；结构方块/命令方块等管理类方块不执行。

## 许可证

`MIT OR Apache-2.0`

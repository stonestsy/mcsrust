# mcsrust 架构文档

本文档描述 `mcsrust 0.1.0` 的整体架构、crate/模块职责、运行时数据流、存储格式与扩展方式。面向需要维护或扩展本项目源码的开发者。

## 1. 总览

```text
┌────────────────────────────── Minecraft Java 26.1.2 客户端 ──────────────────────────────┐
│  原生客户端 / mcs-probe（独立 ghast-protocol 实现）                                        │
└───────────────────────────────────────────┬──────────────────────────────────────────────┘
                                            │ TCP（握手 / 状态 / 登录 / 配置 / Play）
                                            ▼
┌──────────────────────────────────────────────────────────────────────────────────────────┐
│ mcs-server（tokio 多线程运行时）                                                          │
│                                                                                          │
│  main.rs / lib.rs   CLI、日志、stdin 控制台线程、Server::run 监听与接受连接                │
│      │                                                                                   │
│      ├─▶ connection.rs（每连接一个异步任务）                                              │
│      │      ├─ mcs-protocol::frame  分帧、压缩、AES-128-CFB8 解密                          │
│      │      ├─ mcs-protocol::packet 各状态数据包编解码                                    │
│      │      ├─ auth.rs              离线 UUID / Mojang 会话验证 / RSA 密钥交换            │
│      │      └─ 将 Play 数据包解码后调用 Game::handle_*                                    │
│      │                                                                                   │
│      └─▶ Server::tick（每 tick 一次，全局互斥锁 `Mutex<Game>`）                           │
│             天气/随机刻/流体/传送门/效果/生存/红石/方块实体/生物/掉落物/弹射物             │
│             实体追踪、区块流送、自动保存                                                  │
└──────────────┬───────────────────────────┬──────────────────────────┬────────────────────┘
               │                           │                          │
               ▼                           ▼                          ▼
        mcs-world                    mcs-data                   mcs-nbt
   区块/光照/Anvil/噪声/结构     内嵌原版注册表与规则表        NBT 命名/匿名编解码
```

设计要点：

- **单全局游戏状态**：`Server.game: Mutex<Game>`。连接任务与 tick 任务都通过锁访问；网络 I/O 不持锁，只有短暂的状态修改持锁。实现简单、行为确定性高，但也是最主要的扩展瓶颈（见 §10）。
- **协议与游戏逻辑解耦**：`mcs-protocol` 只负责字节与数据包结构，不依赖 `mcs-data` / `mcs-world`；`mcs-world` 不依赖 `mcs-server`；`mcs-probe` 甚至完全不共享协议代码（使用 `ghast-protocol`），用于独立验证。
- **数据内嵌**：原版注册表、方块状态、物品、配方、标签全部通过 `include_str!` / `include_bytes!` 编译进二进制，运行期无需外部资源文件。
- **缓存分层**：世界层有区块编码缓存与区块 LRU 裁剪；服务端层有容器/熔炉/酿造台/漏斗的运行态缓存（写穿到方块实体 NBT）。

## 2. Crate 职责

| Crate | 二进制/库 | 职责 |
| --- | --- | --- |
| `mcs-nbt` | 库 | NBT 标签模型（Compound/List/数值/字符串等）、命名形式（Anvil/`level.dat`）与匿名形式（网络文本组件/方块实体）、modified UTF-8、安全限制（深度/长度） |
| `mcs-protocol` | 库 | 协议 775 基础类型（VarInt、位置、UUID、Slot/ItemStack）、分帧（长度前缀、zlib、AES-128-CFB8）、RSA 密钥交换、握手/状态/登录/配置/Play 数据包定义与编解码 |
| `mcs-data` | 库 | 原版 26.1.2 静态数据：方块状态表、物品表、实体类型、声音、属性、方块实体类型、28 个同步注册表、标签与配方负载；`gameplay.rs` 提供硬度、掉落、采集规则、食物、护甲、耐久、附魔保护、配方匹配等规则表 |
| `mcs-world` | 库 | 区块/剖面/biome 存储、光照、Anvil 区域读写、World 状态机、超平坦与噪声生成器、结构生成 |
| `mcs-server` | 库 + `mcsrust` 二进制 | 游戏逻辑与服务端实现（详见 §3） |
| `mcs-probe` | `mcs-probe` 二进制 | 基于 `ghast-protocol` 的独立 26.1.2 客户端：状态 ping、离线登录、配置校验、区块/数据包严格解码、聊天/命令/移动/方块交互测试与断言 |

## 3. mcs-server 模块地图

| 模块 | 职责 |
| --- | --- |
| `main.rs` | 解析 CLI、加载配置、初始化 `tracing`、构建 tokio 运行时、启动控制台线程并运行 `run(server)` |
| `lib.rs` | 模块注册、`spawn_console`（stdin 命令循环）、`run`（TCP 监听、tick 定时器、Ctrl+C 优雅关闭） |
| `config.rs` | `Config` 结构、TOML 加载（`deny_unknown_fields`）、默认值、范围校验 |
| `auth.rs` | 离线 UUID 计算、RSA 密钥、Mojang 会话 `hasJoined` 验证、加密握手辅助 |
| `connection.rs` | 每连接异步任务与协议状态机：握手/状态/登录/配置/Play，包分发到 `Game::handle_*`，断线保存 |
| `game.rs` | `Game`/`Player`/`DamageKind`/`GameMode` 核心结构，`Server::tick` 主循环，移动/挖掘/攻击/使用物品/动作/命令入口，死亡/重生/维度切换，玩家数据与方块实体 flush、世界保存 |
| `commands.rs` | 聊天 `/` 命令分发、控制台命令、权限检查、Brigadier 命令树构建 |
| `text.rs` | 旧版 `§` 格式与 JSON/匿名 NBT 文本组件互转 |
| `recipes.rs` | crafting 配方加载与网格匹配（有序/无序、标签材料） |
| `containers.rs` | 窗口类型与点击状态机、合成网格重算、物品栏移动、箱子/木桶/附魔台/漏斗窗口、关闭结算、背包插入 |
| `block_entities.rs` | 物品栈 ↔ NBT、`Items` 列表编解码、箱子/木桶读写缓存与启动加载、自动持久化辅助 |
| `furnace.rs` | 熔炉状态与熔炼逻辑、燃料、产物 XP、进度同步、`tick_furnaces`、窗口点击与内容掉落 |
| `brewing.rs` | 酿造台状态与酿造逻辑、药水配方推进、`tick_brewing`、窗口点击与内容掉落 |
| `enchanting.rs` | 附魔报价生成（确定性、附魔池、冲突过滤、成本公式、15 书架上限）、书架统计、报价同步、附魔应用 |
| `anvil.rs` | 铁砧：修理/合并/附魔合并与冲突、重命名、成本与 40 级上限 |
| `hopper.rs` | 漏斗运行态、8 tick 传输、向目标容器推出/从上方容器或掉落物实体拉取、容器类型路由、红石禁用、窗口、持久化 |
| `dispenser.rs` | 发射器/投掷器：9 格状态与窗口、红石触发、发射箭矢/投射物/药水/水桶/岩浆/TNT、投掷器推入容器或弹出、NBT 持久化 |
| `signs.rs` | 告示牌正反面文本（JSON 文本组件编码进方块实体 NBT）、`update_sign` 处理、`block_entity_data` 广播、打开编辑器；蜜脾涂蜡（`is_waxed`，涂蜡后拒绝编辑）、染料改色、荧光墨囊发光 |
| `item_frames.rs` | 物品展示框/发光展示框实体：放置、右键放入/旋转、破坏/支撑方块破坏掉落、实体追踪快照 |
| `paintings.rs` | 画实体：贴墙放置（`AddEntity.data` 为朝向、元数据 index 8 为 `painting_variant` 注册表 id）、破坏/支撑方块破坏掉落、追踪快照 |
| `vehicles.rs` | 矿车/箱子矿车/漏斗矿车/船/运输船实体：物品放置、骑乘与潜行下车、`vehicle_move`/`steer_boat` 处理、`set_passengers` 同步、动力铁轨加速、水面浮力、储物窗口、漏斗矿车吸取与下推、破坏掉落 |
| `merchant.rs` | 村民交易：默认报价表、`merchant` 窗口与 `trade_list`、`select_trade` 报价切换、结果槽校验/消耗/经验奖励、交易会话 |
| `workstations.rs` | 切石机/锻造台/砂轮功能配方与点击处理，制图台/织布机/讲台/信标窗口，信标 `set_beacon_effect` 效果施加与付款消耗 |
| `query.rs` | GameSpy4 UDP 查询：握手、挑战令牌（按对端地址派生）、完整状态与玩家列表 |
| `velocity.rs` | Velocity 现代转发：HMAC-SHA256 签名校验、转发负载解析（兼容 VarInt/int 属性计数） |
| `rcon.rs` | Source RCON TCP 服务：密码认证、命令以控制台权限执行、优雅关闭 |
| `item_entities.rs` | 掉落物实体：物理、水面漂浮/岩浆销毁、合并、拾取、死亡/丢弃生成、实体追踪快照 |
| `projectiles.rs` | 弹射物实体与远程物品使用：弓/弩/雪球/鸡蛋/末影珍珠/喷溅与滞留药水、箭矢插地与回收、骷髅箭矢、命中结算 |
| `mobs.rs` | 13 种生物定义、AI（追击/近战/骷髅射箭/苦力怕引爆/女巫施法/史莱姆跳跃/末影人瞬移/游荡）、击退与速度衰减、物理与流体、生成与消失、受伤/死亡/掉落/XP |
| `furnace.rs`（补充） | `SmeltKind` 区分熔炉/高炉/烟熏炉：配方过滤（高炉仅矿石金属、烟熏炉仅食物）、高炉/烟熏炉 100 tick 烹饪速度与独立窗口标题/菜单 |
| `effects.rs` | 40 种状态效果、效果应用/移除/tick、经验等级换算与同步、瞬时效果（治疗/伤害/吸收等） |
| `potions.rs` | 45 种药水定义、药水物品构造、饮用与投掷效果应用、饮后容器替换 |
| `survival.rs` | 食物与饥饿/饱和度/耗竭、自然回血、饥饿伤害、护甲减伤/耐久、挖掘速度、工具采集、消耗品与装备 |
| `fluids.rs` | 水/岩浆流动、无限水、水岩反应、含水方块、气泡柱、流体更新队列、实体水中/岩浆/火焰伤害与燃烧 tick |
| `beds.rs` | 床与重生锚交互、爆炸 `explode_at`（TNT/床/重生锚共用）、重生点消耗与爆炸 |
| `portals.rs` | 下界传送门点亮/破坏/传送与冷却、末地传送门与末地出口平台 |
| `redstone.rs` | 红石网络求解：电源强度、线缆衰减、中继器延迟/锁定、比较器比较/减法/容器读取、活塞推拉、按钮/压力板/侦测器/TNT 实体、门与活板门、调度队列、漏斗使能 |
| `ticking.rs` | 随机方块刻（作物、树苗、草蔓延、耕地湿润、仙人掌/甘蔗/竹子/海带生长）、骨粉、树叶枯萎、雪积/融、天气扫掠、火 tick、方块更新辅助、闪电 |
| `main.rs` / `lib.rs` | 入口与运行循环 |

## 4. 连接与登录流程（connection.rs）

1. **Handshake**：读取协议号（775）、服务器地址、端口、下一状态（Status / Login）。
2. **Status**：响应 `status_request`（MOTD、版本、在线人数、图标、样例玩家），处理 `ping`。
3. **Login**：
   - 白名单/封禁检查（按小写名）；
   - `velocity_enabled = true` 时发送 `velocity:player_info` 登录插件请求（版本 1），校验响应中的 HMAC-SHA256 签名并解析转发玩家信息；
   - `bungeecord = true` 时从握手 host 解析 `host\0ip\0uuid\0properties` 旧版转发数据；
   - `online_mode = true` 时执行 Mojang 会话验证与加密流程（RSA 公钥交换、AES-128-CFB8 加密、压缩阈值协商）；离线模式直接计算离线 UUID；
   - 发送 `LoginSuccess` / 压缩包，进入 Configuration。
4. **Configuration**：发送品牌、特性开关、标签、已知数据包、28 个同步注册表、自定义负载等；客户端 `finish_configuration` 后进入 Play 并触发 `Game::add_player` 与登录包序列（`play_login`、属性、能力、位置、时间、世界事件、背包、命令树、配方等）。
5. **Play**：`connection.rs` 的循环读取数据包并分发给 `Game`。网络发送通过玩家通道 `mpsc::Sender<RawPacket>` 异步排空，队列满时按策略处理；keep-alive 超时由 tick 线程断开。

## 5. 游戏 Tick 流水线（`Server::tick`）

每 tick 在 `Mutex<Game>` 下按顺序执行：

1. `tick += 1`，世界 `game_time` / `day_time` 递增。
2. **天气与环境**：天气计时切换、周期性天气扫掠（雪层、群系气候）、随机方块刻、树叶检查队列、闪电、火焰 tick。
3. **流体**：处理方块更新队列（流动、重力方块、支撑）、实体水中/岩浆/火焰/气泡柱处理。
4. **传送门**：门内停留计时、维度传送、冷却。
5. **状态效果**：到期/周期效果（中毒、凋零、恢复、饥饿等）。
6. **生存**：饥饿/饱和度/耗竭、回血与饥饿伤害、燃烧伤害。
7. **红石**：调度队列（中继器翻转、按钮释放、侦测器结束）、压力板、TNT 引信与爆炸。
8. **方块实体**：`tick_furnaces`、`tick_brewing`、`tick_hoppers`。
9. **时间与雷暴**：每 5 tick 发送局部雷暴等级；每 20 tick 广播时间包。
10. **生物与实体**：`tick_mobs`（AI/移动/攻击/生成箭矢请求）、`tick_vehicles`（乘客校验、漏斗矿车吸取/下推、动力铁轨加速、船浮力、移动广播）、`tick_item_entities`（掉落物物理/合并/拾取）、`tick_projectiles`（弩装填、弹射物物理与命中）、每 20 tick `try_spawn_mobs`。
11. **实体追踪**：为每个玩家计算玩家/生物/掉落物/弹射物/物品展示框/画/载具快照的可见性，发送 `AddEntity`（含元数据、`set_passengers`）与 `RemoveEntities`；同时处理区块流送（`stream_chunks`）与 keep-alive。
12. **缓存裁剪**：`world.trim_chunks` 释放非玩家视距内区块。
13. **自动保存**：按 `save_interval` 刷新方块实体缓存并保存脏区块与元数据。

## 6. 世界模型与存储

### 6.1 内存结构

- `Chunk`：`pos`、`sections`（16×16×16 区块段，空段不分配方块数组）、`block_entities: Vec<BlockEntity>`、`dirty`。
- `Section`：方块状态 id（`u16`）、4×4×4 生物群系 id、可选的方块数组与统计信息。
- `World`：三个维度（Overworld / Nether / End），每维度一个 `RegionStorage`、`chunks` 缓存、编码缓存、`is_flat` 标记；全局 `world_seed`、`generator`、`game_time`、`day_time`、天气、出生点、待处理火焰集合。

### 6.2 磁盘布局

```text
<world>/
├── mcsrust.meta                 # 纯文本键值：seed/generator/spawn/time/weather
├── ops.txt                      # 管理员名单（每行一个名字）
├── whitelist.txt                # 首行 # enabled=true/false，其后为名单
├── banned.txt                   # 每行 name|reason
├── players/
│   └── <uuid>.json              # 玩家位置/模式/血量/饥饿/背包/经验/效果/重生点等
└── dimensions/
    └── minecraft/
        ├── overworld/region/*.mca
        ├── the_nether/region/*.mca
        └── the_end/region/*.mca
```

- **区块格式**：Anvil `.mca`，区块 NBT 包含方块状态调色板与位压缩数据、生物群系、高度图、方块实体列表（匿名嵌入 `block_entities`）。
- **压缩**：读取自动识别 gzip / zlib / 未压缩 / LZ4（`RegionCompression`）；写入由 `region_compression` 配置决定。
- **方块实体持久化**：箱子/木桶/熔炉/酿造台/漏斗在修改时写穿到区块内 `BlockEntity`，`save_world` 与自动保存前统一 `flush_block_entities()`；重开世界后首次交互或 tick 发现方块实体时自动加载。

### 6.3 地形生成

- `NoiseTerrain`：基于 `world_seed` 的 Perlin 噪声，输出高度、生物群系与气候参数；`chunk` 生成时填充地形、洞穴、矿脉（8 类主世界矿石含深板岩变体）、植被、树木与雪层。
- `structures.rs`：按区域网格哈希放置结构，只写入当前区块范围内的方块，因此可跨区块无缝拼接。支持村庄、废弃传送门、沙漠神殿、要塞、废弃矿井、丛林神庙、女巫小屋、雪屋、沉船、海底废墟、海底神殿、林地府邸、试炼密室、紫晶洞、化石、下界要塞、堡垒遗迹、末地城。
- `GeneratorKind::Flat`：超平坦（基岩 + 泥土 + 草方块），用于测试与轻量场景。
- `nether.rs`（`NetherGenerator`）：类原版下界生成——y≤31 岩浆海、y=0..4 基岩底与 y=123..127 基岩顶（y≥128 为空）、3D 噪声塑造的底部陆块/悬垂洞顶/浮岛与隧道、5 种下界群系（下界荒地、灵魂沙峡谷、绯红森林、诡异森林、玄武岩三角洲）写入区块群系调色板，并生成群系地表方块、根/菌/火焰/灵魂火、巨型菌类（疣块树冠、菌光体、垂泪藤/缠怨藤）、玄武岩柱、萤石簇、下界石英/金矿、远古残骸、砂砾与岩浆块；跨区块锚点装饰只写当前区块。下界要塞与堡垒遗迹在其上叠加。末地使用专用生成器（末地石岛、黑曜石柱、返回传送门与末地城）。

## 7. 实体系统

- **统一实体 id 分配**：`alloc_entity_id()`（全局原子/递增，玩家、生物、掉落物、弹射物共享 id 空间）。
- **追踪**：`Player.known_entities: HashSet<i32>`。tick 末对四类快照做距离与维度判断，进入视野发送 `AddEntity` + 元数据，离开发送 `RemoveEntities`；维度切换时清空并通知客户端。生物/物品/弹射物的移动包只发给 `known_entities` 包含该 id 的玩家。
- **生物（`mobs.rs`）**：`MobKind` 枚举包含 Zombie、Skeleton、Creeper、Spider、Enderman、Slime、IronGolem、Cow、Pig、Sheep、Chicken、Villager、Witch。含重力、流体浮力、地面碰撞与水平击退速度衰减；敌对生物 16 格内索敌，骷髅 3–16 格远程射箭（带弹道重力补偿）并近战后撤，苦力怕近身引信引爆（充能双倍），女巫 10 格施法，史莱姆周期跳跃，末影人随机瞬移，铁傀儡为中立高血量生物；死亡播放音效、掉落表、给予附近玩家经验。玩家击退通过 `EntityVelocity`（LpVec3 量化）同步。
- **掉落物（`item_entities.rs`）**：独立的 `DroppedItem` 表；tick 内做物理、合并、拾取与消失；拾取通过 `containers::insert_item_into_inventory` 并同步槽位/窗口；`CollectItem` 通知客户端移除。
- **弹射物（`projectiles.rs`）**：`Projectile` 表；子步进防穿透移动、方块与实体命中、水域减速、箭矢插地方块并可回收；命中分别结算伤害（`DamageKind::Projectile`）、药水范围效果、末影珍珠传送、鸡蛋生成鸡等。
- **物品展示框（`item_frames.rs`）**：独立实体表，占用所依附方块相邻的空气方块；右键放入一个手持物品（消耗）或旋转已有物品（0–7 档），`AddEntity.data` 携带朝向，实体元数据 index 8 为物品堆叠、index 9 为旋转；破坏或支撑方块被破坏时掉出展示框与内部物品。
- **画（`paintings.rs`）**：独立实体表，贴在水平墙面的相邻空气方块；放置使用手持画物品并消耗，`AddEntity` 的 `objectData` 携带朝向，元数据 index 8 为 `painting_variant` 注册表 id；破坏或支撑方块被破坏时掉出画物品。
- **载具（`vehicles.rs`）**：`Game.vehicles` 表；物品放置生成（矿车/箱子矿车/漏斗矿车与各类木船/运输船），骑乘/潜行（`player_command` action 0）下车，`vehicle_move` 更新位置并广播 `EntityTeleport`，`set_passengers` 同步乘客；动力铁轨沿轴向推动被骑乘的矿车并向骑手发送 `VehicleMove` 校正；箱子矿车/运输船复用 27 格箱子窗口、漏斗矿车复用 5 格漏斗窗口（`OpenWindow.vehicle` 标记归属并在点击时写回载具），漏斗矿车每 8 tick 吸取上方掉落物并尝试推入下方容器；破坏时下车、关闭窗口并掉落载具与内容物。
- **村民交易（`merchant.rs`）**：右键村民打开 `merchant` 窗口（3 格：材料 1、材料 2、结果），同时发送 `trade_list`（仅包含当前等级已解锁的报价）；报价按 `min_level` 1–5 分档，`MerchantSession::visible()` 维护"可见索引 → 全局报价"映射；`select_trade` 切换报价并刷新预览槽位；结果槽点击校验所需材料、扣除材料（单次取走或 Shift 批量）、增加使用次数并经 `add_player_experience` 奖励经验；`restock_if_due` 在每个半日周期（`day_time / 12000`）重置使用次数；交易会话保存在 `Game.merchant_sessions`，玩家离线时清理。
- **工作站（`workstations.rs`）**：`WindowKind` 新增 Merchant/Stonecutter/Smithing/Grindstone/Cartography/Loom/Lectern/Beacon；切石机按输入物品匹配配方表，锻造台实现模板 + 钻石装备 + 下界合金锭升级（模板不消耗），砂轮去除附魔/自定义名/修理惩罚并合并耐久；信标通过 `beacon_level` 扫描 3×3/5×5/7×7/9×9 基座层（铁/金/钻石/绿宝石/下界合金块）得到 1–4 级，`handle_set_beacon_effect` 校验等级（4 级才允许副效果且主效果 II 级）并消耗付款物品，`tick_beacons` 每秒为半径 20–50 格内的玩家刷新效果；讲台在 `Game.lecterns` 中保存书籍，`use_lectern` 处理放置/打开，点击窗口时同步 `has_book` 方块状态，破坏时掉落书本。
- **告示牌（`signs.rs`）**：文本直接存放在方块实体 NBT（`front_text`/`back_text.messages`，JSON 文本组件；另含 `is_waxed`、`color`、`has_glowing_text`），`update_sign` 校验距离与方块类型后写回并广播 `block_entity_data`；右键已放置告示牌发送 `open_sign_entity`（涂蜡后不再打开编辑器）；蜜脾涂蜡、染料改色、荧光墨囊发光均在 `interact_sign` 中处理并消耗物品。
- **实体元数据**：生命值（index 9 float）、皮肤部件（index 16 byte）、物品堆叠（item entity index 8 type 7）、箭矢标志（index 8 byte）、物品展示框（index 8 物品堆叠 + index 9 旋转）、画（index 8 painting_variant type 34）。

## 8. 红石与调度

- `redstone.rs` 采用「中心点半径重算 + 定点迭代」模型：任一相关事件触发 `on_block_changed(dim, center)`，反复调用 `update_wires` 与 `update_targets` 直至稳定（最多 8 轮），再广播光照更新。
- 网络信号通过 `emitted_strength_to` / `signal_from_neighbor` 计算，红石线用 BFS/距离场式衰减（半径常量 `RADIUS`）。
- 延迟元件（中继器、按钮释放、观察者脉冲、TNT 引信、压力板释放）进入 `redstone_schedule`（`VecDeque<ScheduledRedstone>`）或服务端 tick 处理；TNT 是独立实体列表 `primed_tnt`。
- 比较器可读取容器（箱子/木桶/熔炉/酿造台/漏斗）满载度信号。
- 爆炸逻辑集中在 `beds::explode_at`，供床、重生锚、TNT、苦力怕共用（威力/火焰参数化，并连锁引燃附近 TNT）。

## 9. 数据驱动资产（mcs-data）

| 资产文件 | 内容 | 生成来源 |
| --- | --- | --- |
| `block_states_775.txt` | 方块状态 id → 名称、属性、是否默认 | 原版 `blocks.json` |
| `items_775.txt` | 物品 id ↔ 名称 | 原版 `registries.json` |
| `entity_types_775.txt` / `sounds_775.txt` / `attributes_775.txt` / `block_entity_types_775.txt` | 注册表 id 映射 | 原版注册表报告 |
| `registries_775.txt` | 28 个同步注册表键顺序 | 原版配置阶段抓包 |
| `tags_775.bin` / `recipes_775.bin` | 原版 tags 包与 declare_recipes 包负载 | 原版抓包 |
| `recipes_crafting_775.txt` | 1684 条 crafting 配方定义 | minecraft-data 26.1 提取 |
| `foods_775.txt` | 44 种食物饥饿值/饱和度 | minecraft-data 26.1 提取 |
| `item_props_775.txt` | 工具/护甲耐久与修复材料 | minecraft-data 26.1 提取 |

`gameplay.rs` 在这些表之上提供：方块硬度/掉落/采集规则、攻击伤害、食物、护甲点/韧性/附魔保护、最大堆叠、耐久、菜单 id、配方匹配等查询接口。查找表通过 `OnceLock` 惰性构建。

## 10. 并发、性能与边界

- **运行时**：`tokio` 多线程运行时；每个连接一个异步任务；tick 循环由独立任务按 `tick_rate`（默认 20 TPS）驱动。
- **锁**：`Mutex<Game>` 粗粒度锁。网络 I/O、帧解析在锁外完成；每次 tick 持有锁完成全部模拟与快照，然后逐玩家发送（期间会短暂移除玩家以规避借用冲突）。
- **缓存**：`Chunk` 空段不分配；`encoded_cache` 缓存区块编码；`trim_chunks` 在每 tick 末清理非视距区块；区块实体数据写穿到区块 NBT 并按间隔刷盘。
- **安全校验**：物品栏点击校验窗口 id/state id/槽位范围/槽位类型（附魔台青金石、护甲槽、输出槽）；拒绝客户端携带数据组件的物品；坐标与背包操作做距离/范围/容量限制；NBT 解码限制深度与长度；登录阶段校验用户名/白名单/封禁。
- **扩展点**：
  - 新方块机制：在 `game.rs::handle_use_item_on` 增加交互分支，必要时新增独立模块并在 `lib.rs` 注册；方块实体持久化参考 `hopper.rs` / `furnace.rs` 的 `ensure_*` / `store_*` / `flush_block_entities` 模式。
  - 新物品行为：在 `handle_use_item`（或 `handle_ranged_item_use`）中分派。
  - 新命令：在 `commands.rs::execute` 增加分支，并在 `build_command_tree` 中声明节点（客户端补全）。
  - 新生物：`mobs.rs` 的 `MobKind` + `spawn_mob`/`tick_mobs`/掉落表；实体类型 id 来自 `data::entity_type_id`。
  - 新协议包：在 `mcs-protocol/src/packet/play_s2c.rs` / `play_c2s.rs` 定义结构并实现 `Clientbound` / `Serverbound`，再在 `connection.rs` 分发（如 `UpdateSign`、`EnchantItem`、`CollectItem`、`EntityVelocity`、`OpenSignEditor`）。
  - 运维接入：RCON 在 `rcon.rs` 实现、Query 在 `query.rs` 实现，`lib.rs::run` 分别在 `rcon_enabled` / `query_enabled` 时启动监听；BungeeCord 旧版转发在 `connection.rs::login_flow` 中由 `parse_bungee_forwarding` 解析握手 host；Velocity 现代转发由 `velocity_login` 发起登录插件请求并交由 `velocity::verify_forwarding` 校验。
  - 新数据表：向 `mcs-data/assets/` 添加文件并用 `include_str!`/`include_bytes!` 引入。

## 11. 测试策略

| 层级 | 位置 | 说明 |
| --- | --- | --- |
| 单元测试 | `crates/*/src/**`（`#[cfg(test)]`） | 协议编解码、NBT、数据表、世界与结构、容器/方块实体/红石/生物/弹射物/物品实体/命令树等 |
| 集成测试 | `crates/mcs-server/tests/integration.rs` | 真实启动 TCP 服务端与协议客户端，覆盖登录/配置/Play 全流程、聊天与命令、容器点击、采矿与掉落物拾取、白名单/封禁、世界保存等 |
| 独立探针 | `mcs-probe` | 使用另一套协议实现严格解码所有服务端数据包，可脚本化聊天/命令/移动/方块交互校验 |

常用命令：

```powershell
cargo test --workspace          # 全部测试（当前 176 passed / 0 failed / 1 ignored）
cargo test -p mcs-server --lib  # 仅服务端单元测试
cargo test -p mcs-server --test integration
cargo build --release --workspace
```

测试中需要真实区块的场景需显式 `world.ensure_chunk(...)`（集成测试由真实 tick 驱动，不受影响）。

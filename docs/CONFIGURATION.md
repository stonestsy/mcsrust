# 配置参考

`mcsrust` 使用 TOML 配置文件（默认在当前目录寻找 `server.toml`，不存在时使用内置默认值）。配置结构启用了 `deny_unknown_fields`：**未知字段会导致启动失败**，便于及时发现拼写错误。

- 指定配置文件：`mcsrust --config path/to/server.toml`
- 命令行覆盖：`--bind`、`--world`、`--online-mode` / `--offline-mode`
- 日志：环境变量 `RUST_LOG`（默认 `info`，例如 `RUST_LOG=debug` 或 `RUST_LOG=mcs_server=debug,warn`）

完整模板见仓库根目录的 [server.toml.example](../server.toml.example)。

## 配置项

### 网络与服务器信息

| 字段 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `bind` | 字符串 | `"0.0.0.0:25565"` | 监听地址（`IP:端口`），启动时校验为合法 `SocketAddr` |
| `motd` | 字符串 | `"A mcsrust server running Minecraft 26.1.2"` | 服务器列表 MOTD，同时用于游戏内服务器信息 |
| `max_players` | 整数 | `20` | 最大在线人数（≥ 1） |
| `online_mode` | 布尔 | `false` | `true` 时启用 Mojang 会话验证（正版登录）；`false` 为离线模式 |
| `session_server` | 字符串 | `"https://sessionserver.mojang.com"` | 在线模式 `hasJoined` 校验使用的会话服务器基地址 |
| `compression_threshold` | 整数 | `256` | 压缩阈值（字节）；`-1` 关闭压缩；范围 `-1..=2097152` |
| `view_distance` | 整数 | `8` | 发送给客户端的视距（区块半径），范围 `1..=32` |
| `simulation_distance` | 整数 | `8` | 发送给客户端的模拟距离，并作为服务端随机刻/天气模拟半径（内部限制 `2..=12`），范围 `1..=32` |
| `entity_view_distance` | 浮点数 | `64.0` | 实体追踪可见距离（方块），玩家/生物/掉落物/弹射物按此距离发送生成与移除 |
| `brand` | 字符串 | `"mcsrust"` | F3 调试界面显示的服务端品牌串 |
| `tab_header` | 字符串 | `""` | Tab 列表页眉（支持 `§` 旧版颜色格式，空则不修改） |
| `tab_footer` | 字符串 | `""` | Tab 列表页脚（同上） |
| `server_icon` | 字符串 | `""` | 64×64 PNG 服务器图标路径（空则无图标；读取失败会记录警告并忽略） |

### 世界与存档

| 字段 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `world` | 字符串 | `"world"` | 世界目录（不能为空）；存放 `mcsrust.meta`、维度区域文件、玩家数据等 |
| `level_type` | 字符串 | `"noise"` | 新世界主世界生成器：`"noise"`（种子化噪声地形）或 `"flat"`（超平坦）。首次打开世界后写入 `mcsrust.meta`，之后以持久化值为准 |
| `seed` | 整数（可省略） | 未设置 | 固定世界种子；未设置时首次创建世界随机生成并持久化，已有世界始终使用持久化种子 |
| `region_compression` | 字符串 | `"zlib"` | 写入新区块的压缩格式：`"zlib"`、`"lz4"` 或 `"none"`；读取时自动识别 gzip/zlib/未压缩/LZ4 |
| `difficulty` | 整数 | `2` | 难度：`0` 和平、`1` 简单、`2` 普通、`3` 困难，范围 `0..=3` |
| `game_mode` | 整数 | `0` | 新玩家默认游戏模式：`0` 生存、`1` 创造、`2` 冒险、`3` 旁观，范围 `0..=3` |
| `save_interval` | 整数 | `300` | 自动保存间隔（秒）；`0` 关闭自动保存（仍可通过 `/save-all` 与关闭时保存） |
| `tick_rate` | 整数 | `20` | 服务端 tick 速率（TPS），范围 `1..=100` |

### 权限与访问控制

| 字段 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `ops` | 字符串数组 | `[]` | 初始管理员名单；世界目录存在 `ops.txt` 时以文件为准 |
| `white_list` | 布尔 | `false` | 是否启用白名单（注意字段名带下划线） |
| `whitelist` | 字符串数组 | `[]` | 初始白名单条目；世界目录存在 `whitelist.txt` 时以文件为准 |
| `bans` | 字符串数组 | `[]` | 初始封禁名单（默认原因 `"Banned by an operator"`）；世界目录存在 `banned.txt` 时以文件为准 |
| `spawn_protection` | 整数 | `0` | 出生点保护半径（当前仅保留配置项，尚未在执行层强制生效） |
| `bungeecord` | 布尔 | `false` | 接受 BungeeCord 旧版 IP 转发（握手 host 携带 `uuid` 与皮肤属性）；开启后跳过在线验证并使用转发 UUID，仅应在可信代理后方开启 |
| `velocity_enabled` | 布尔 | `false` | 启用 Velocity 现代转发：登录阶段发送 `velocity:player_info` 登录插件请求并校验代理返回的 HMAC-SHA256 签名与玩家信息；要求 `online_mode = false` 且与 `bungeecord` 互斥 |
| `velocity_secret` | 字符串 | `""` | Velocity 转发密钥（与代理 `velocity.toml` 的 `forwarding.secret` 一致）；启用时不能为空 |

### 远程控制（RCON）与查询

| 字段 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `rcon_enabled` | 布尔 | `false` | 是否启用 Source RCON 远程控制台（监听 `0.0.0.0:<rcon_port>`） |
| `rcon_port` | 整数 | `25575` | RCON 监听端口（启用时不能为 0） |
| `rcon_password` | 字符串 | `""` | RCON 密码；`rcon_enabled = true` 时不能为空 |
| `query_enabled` | 布尔 | `false` | 是否启用 GameSpy4 UDP 查询监听（`0.0.0.0:<query_port>`），响应握手、挑战令牌、完整状态与玩家列表 |
| `query_port` | 整数 | `25565` | Query 监听 UDP 端口（启用时不能为 0） |

### 访问控制文件

运行时的权限/访问变更会写回世界目录，重启后优先于配置文件：

| 文件 | 格式 |
| --- | --- |
| `<world>/ops.txt` | 每行一个管理员名字（忽略空行与 `#` 注释），登录时授予权限等级 2 |
| `<world>/whitelist.txt` | 首行 `# enabled=true` 或 `# enabled=false`，其后每行一个名字 |
| `<world>/banned.txt` | 每行 `玩家名|原因`；无 `|` 时使用默认原因 |

玩家名匹配不区分大小写（内部统一转小写存储）。

## 配置文件示例

```toml
bind = "0.0.0.0:25565"
motd = "A mcsrust server running Minecraft 26.1.2"
max_players = 20
online_mode = false
compression_threshold = 256
view_distance = 8
simulation_distance = 8
entity_view_distance = 64.0

world = "world"
level_type = "noise"
# seed = 424242
region_compression = "zlib"
difficulty = 2
game_mode = 0
save_interval = 300
tick_rate = 20

brand = "mcsrust"
tab_header = ""
tab_footer = ""
server_icon = ""

white_list = false
whitelist = []
ops = []
bans = []
spawn_protection = 0

session_server = "https://sessionserver.mojang.com"

rcon_enabled = false
rcon_port = 25575
rcon_password = ""
bungeecord = false
velocity_enabled = false
velocity_secret = ""
query_enabled = false
query_port = 25565
```

## 命令行覆盖优先级

1. `--online-mode` / `--offline-mode` 覆盖 `online_mode`。
2. `--bind` 覆盖 `bind`。
3. `--world` 覆盖 `world`。
4. 通过 `--config` 显式指定的文件不存在时会直接报错；未指定 `--config` 且当前目录没有 `server.toml` 时使用默认配置。

启动时会校验配置并在日志中输出关键项：

```text
INFO mcsrust: starting mcsrust version="0.1.0" minecraft="26.1.2" protocol=775
INFO mcsrust: configuration loaded bind=0.0.0.0:25565 world=world online_mode=false max_players=20 view_distance=8
```

## 运行时生成的文件

| 路径 | 说明 |
| --- | --- |
| `<world>/mcsrust.meta` | 种子、生成器、出生点、游戏/昼夜时间、天气与天气计时 |
| `<world>/players/<uuid>.json` | 玩家存档：位置、朝向、模式、血量、饥饿/饱和度/耗竭、背包、经验、效果、重生点、手持槽位等 |
| `<world>/dimensions/minecraft/<overworld\|the_nether\|the_end>/region/*.mca` | Anvil 区域文件（26.1 布局） |
| `<world>/ops.txt`、`whitelist.txt`、`banned.txt` | 访问控制列表 |

## 修改配置的注意事项

- `level_type` 与 `seed` 在首次创建世界时写入 `mcsrust.meta`，之后修改配置不会改变已有世界的生成器与种子；如需重新生成请使用新的世界目录或删除 `mcsrust.meta` 及区域文件。
- `region_compression` 只影响之后写入的区块；旧区块仍可被自动识别读取。
- `view_distance` / `simulation_distance` 改动后，玩家会在下次登录或重连时收到新的视距设置。
- 服务器运行期间可用游戏内或控制台命令动态修改的项（如难度、天气、时间、白名单、封禁、OP）不会回写到 `server.toml`，而是保存在上述访问控制/世界状态文件中。

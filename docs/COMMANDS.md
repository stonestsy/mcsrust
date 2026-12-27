# 命令参考

`mcsrust` 支持游戏内聊天框 `/` 命令与控制台（stdin）命令。控制台命令不需要前导 `/`，游戏内必须带 `/`。

## 权限等级

| 来源 | 权限等级 | 说明 |
| --- | --- | --- |
| 控制台（stdin） | 4 | 始终拥有全部权限 |
| 管理员（OP） | 2 | `ops.txt`、`server.toml` 的 `ops`、或游戏内 `/op` 设置后生效 |
| 普通玩家 | 0 | 仅可使用公开命令 |

标有 **OP** 的命令需要权限等级 ≥ 2。

## 通用规则

- **玩家名**：在线玩家名（不区分大小写）或玩家 UUID 字符串。
- **坐标**：整数或小数；支持相对坐标 `~`（当前坐标）与 `~N`（相对偏移）。控制台没有实体位置时以世界出生点为基准。
- **方块参数**：方块名（可带 `minecraft:` 前缀），支持状态属性语法，例如 `oak_log[axis=x]`、`oak_stairs[facing=east,half=bottom]`。
- **物品参数**：物品名（如 `diamond_sword`）或数字物品 id；`/give` 额外支持药水语法（见下）。
- **反馈**：命令结果会以系统消息返回执行者；控制台输出写入日志（`target: "console"`）。

## 信息与聊天

| 命令 | 权限 | 说明 |
| --- | --- | --- |
| `/help` | 全部 | 显示命令摘要 |
| `/list` | 全部 | 列出在线玩家与上限 |
| `/seed` | 全部 | 显示世界种子（以 `[seed]` 显示，避免聊天被识别为种子泄露） |
| `/spawn` | 玩家 | 传送自己到世界出生点 |
| `/say <message>` | 全部 | 以 `[Server]` 身份广播消息（支持 `§` 颜色） |
| `/me <action>` | 玩家 | 以表情动作形式广播（`* 玩家名 action`） |
| `/msg <player> <message>` | 全部 | 私聊，别名 `/tell`、`/w` |
| `/banlist` | 全部 | 列出被封禁的玩家，别名 `/bans` |
| `/time query [gametime]` | 全部 | 查询当前昼夜时间或游戏总时间 |

## 传送与维度

| 命令 | 权限 | 说明 |
| --- | --- | --- |
| `/tp [player] <x> <y> <z>` | OP | 传送玩家到坐标（省略 `player` 时为执行者自己）；支持 `~` 相对坐标 |
| `/tp <player> <target>` | OP | 将玩家传送到另一名玩家位置，别名 `/teleport` |
| `/dimension [overworld\|the_nether\|the_end] [player]` | OP | 切换维度；不带参数时显示当前维度（仅玩家），别名 `/dim` |
| `/spawn` | 玩家 | 传送自己到出生点 |

> 传送与维度切换会自动关闭打开的容器窗口、重置区块流送与实体可见性，并同步位置/时间/背包/经验。

## 世界与时间

| 命令 | 权限 | 说明 |
| --- | --- | --- |
| `/time set <value>` | OP | 设置昼夜时间；`value` 可为整数或 `day`(1000)、`noon`(6000)、`night`(13000)、`midnight`(18000) |
| `/time add <value>` | OP | 增加时间（同上取值） |
| `/time query [gametime]` | 全部 | 查询时间 |
| `/weather <clear\|rain\|thunder> [duration]` | OP | 设置天气与持续秒数（默认 600 秒）；别名 `sun`（clear）、`storm`（thunder） |
| `/difficulty <peaceful\|easy\|normal\|hard>` | OP | 修改并广播世界难度（也接受 `0`–`3` 或首字母） |
| `/gamemode <survival\|creative\|adventure\|spectator> [player]` | OP | 修改玩家游戏模式（也接受数字/别名），别名 `/gm` |
| `/setblock <x> <y> <z> <block> [replace\|keep\|destroy]` | OP | 设置单个方块；`keep` 仅当目标为空气时放置 |
| `/fill <x1> <y1> <z1> <x2> <y2> <z2> <block> [replace\|keep\|hollow\|outline]` | OP | 填充区域（最大 32768 格）；`hollow` / `outline` 仅填充外壳 |
| `/save-all` | OP | 立即刷新方块实体、保存脏区块与世界元数据 |

`/setblock` 与 `/fill` 会触发完整的客户端方块更新、红石重算与光照更新；`/fill` 不会为每个方块触发邻居连锁更新。

## 物品与玩家能力

| 命令 | 权限 | 说明 |
| --- | --- | --- |
| `/give <player> <item> [count]` | OP | 给予物品；`count` 默认 1，上限 `2304`（36 组） |
| `/give <player> potion:<kind>` | OP | 给予药水物品；前缀也可为 `splash_potion:` 或 `lingering_potion:` |
| `/clear [player] [item]` | OP（指定他人时） | 清空玩家背包（可只清除某物品）与光标物品 |
| `/kill [player]` | OP（指定他人时） | 立即杀死目标（生存/冒险模式会掉落背包物品） |
| `/xp add\|set\|query <player> <amount> [points\|levels]` | OP | 经验管理，别名 `/experience`；`query` 时玩家可省略，单位默认 `points` |
| `/effect give <player> <effect> [seconds] [amplifier]` | OP | 施加状态效果，默认 30 秒、等级 0；执行者为玩家时可省略 `player` |
| `/effect clear <player> [effect]` | OP | 清除全部或指定状态效果 |
| `/enchant <player> <enchantment> [level]` | OP | 为玩家**当前手持物品**添加附魔，等级默认 1 且不超过上限 |
| `/summon <entity> [x y z]` | OP | 在坐标或执行者位置生成生物 |
| `/op <player>` / `/deop <player>` | OP | 授予/撤销管理员并写入 `ops.txt` |

### 药水名称（`<kind>`）

`water`、`mundane`、`thick`、`awkward`、`night_vision`、`long_night_vision`、`invisibility`、`long_invisibility`、`leaping`、`long_leaping`、`strong_leaping`、`fire_resistance`、`long_fire_resistance`、`swiftness`、`long_swiftness`、`strong_swiftness`、`slowness`、`long_slowness`、`strong_slowness`、`turtle_master`、`long_turtle_master`、`strong_turtle_master`、`water_breathing`、`long_water_breathing`、`healing`、`strong_healing`、`harming`、`strong_harming`、`poison`、`long_poison`、`strong_poison`、`regeneration`、`long_regeneration`、`strong_regeneration`、`strength`、`long_strength`、`strong_strength`、`weakness`、`long_weakness`、`luck`、`slow_falling`、`long_slow_falling`、`wind_charged`、`weaving`、`oozing`、`infested`

示例：

```text
/give Steve potion:healing
/give Steve splash_potion:strong_swiftness
/give Steve lingering_potion:poison
```

### 状态效果名称（`<effect>`）

`speed`、`slowness`、`haste`（别名 `faster_mining`）、`mining_fatigue`（`slower_mining`）、`strength`（`increase_damage`）、`instant_health`（`heal`）、`instant_damage`（`harm`）、`jump_boost`（`jump`）、`nausea`（`confusion`）、`regeneration`、`resistance`（`damage_resistance`）、`fire_resistance`、`water_breathing`、`invisibility`、`blindness`、`night_vision`、`hunger`、`weakness`、`poison`、`wither`、`health_boost`、`absorption`、`saturation`、`glowing`、`levitation`、`luck`、`unluck`（`bad_luck`）、`slow_falling`、`conduit_power`、`dolphins_grace`、`bad_omen`、`hero_of_the_village`（`village_hero`）、`darkness`、`trial_omen`、`raid_omen`、`wind_charged`、`weaving`、`oozing`、`infested`；也可直接填效果 id（`0`–`39`）。

### 附魔名称（`<enchantment>`）

`aqua_affinity`、`bane_of_arthropods`、`binding_curse`、`blast_protection`、`breach`、`channeling`、`density`、`depth_strider`、`efficiency`、`feather_falling`、`fire_aspect`、`fire_protection`、`flame`、`fortune`、`frost_walker`、`impaling`、`infinity`、`knockback`、`looting`、`loyalty`、`luck_of_the_sea`、`lunge`、`lure`、`mending`、`multishot`、`piercing`、`power`、`projectile_protection`、`protection`、`punch`、`quick_charge`、`respiration`、`riptide`、`sharpness`、`silk_touch`、`smite`、`soul_speed`、`sweeping_edge`、`swift_sneak`、`thorns`、`unbreaking`、`vanishing_curse`、`wind_burst`

### 可召唤生物（`<entity>`）

`zombie`、`skeleton`、`creeper`、`spider`、`enderman`、`slime`、`iron_golem`、`cow`、`pig`、`sheep`、`chicken`、`villager`、`witch`（可带 `minecraft:` 前缀）

## 访问控制与管理

| 命令 | 权限 | 说明 |
| --- | --- | --- |
| `/whitelist <add\|remove\|list\|on\|off> [name]` | OP | 管理白名单并写入 `whitelist.txt` |
| `/ban <player> [reason]` | OP | 封禁玩家（在线则立即踢出）并写入 `banned.txt` |
| `/pardon <player>` | OP | 解除封禁，别名 `/unban` |
| `/banlist` | 全部 | 列出封禁名单，别名 `/bans` |
| `/kick <player> [reason]` | OP | 踢出在线玩家，默认原因 `Kicked by an operator` |
| `/stop` | OP | 保存并停止服务器（控制台也可执行） |

## 控制台示例

```text
list
say Server restarting in 5 minutes
op Steve
whitelist add Alex
weather thunder 120
save-all
stop
```

## RCON 远程控制台

启用 `rcon_enabled = true` 并设置 `rcon_password` 后，可使用任意支持 Source RCON 的工具（如 mcrcon）连接 `<主机>:<rcon_port>`。认证成功后发送的命令等价于控制台输入（权限等级 4），例如 `list`、`say hello`、`save-all`、`stop`。认证失败会立即断开连接。

## 相关玩家操作（非命令）

| 操作 | 协议/按键 | 行为 |
| --- | --- | --- |
| 丢弃物品 | Q（`player_action` 状态 4 / 3） | 丢弃手持 1 个 / 整组，生成掉落物实体（40 tick 拾取延迟） |
| 释放使用中的物品 | 松开右键（`player_action` 状态 5） | 弓蓄力发射；取消未完成的弩装填 |
| 副手交换 | F（`player_action` 状态 6） | 主手与副手槽（索引 45）交换 |
| 右键交互 | `use_item_on` / `use_item` | 打开容器/工作站（含发射器、投掷器、高炉、烟熏炉）、放置方块与告示牌、放置/编辑物品展示框、使用食物/药水/防具、拉弓/装填弩、投掷雪球/鸡蛋/末影珍珠/喷溅药水 |
| 右键实体 | `use_entity` | 右键物品展示框：放入手持物品；已有物品时旋转展示角度 |
| 编辑告示牌 | `update_sign` | 保存告示牌正反面各 4 行文本并同步给附近玩家 |
| 左键攻击 | `attack` | 近战攻击生物/玩家，带攻击冷却与暴击判定 |
| 挖掘 | `player_action` 状态 0/1/2 | 按硬度与工具计算挖掘时间，产出掉落物实体 |

## Brigadier 命令树

服务端会在登录时发送 `declare_commands`（命令树），客户端可据此显示补全列表。命令树覆盖上述全部命令及其别名；聊天框输入 `/` 时客户端可直接补全命令名。

## 补充说明

- 白名单开启时，未在白名单中的玩家登录会被拒绝（提示不在白名单）。
- 封禁优先于白名单；被封禁玩家登录会收到封禁原因。
- `/op`、`/deop` 对在线玩家即时调整权限等级；`ops.txt` 在下次登录时生效。
- 命令执行错误会以红色系统消息返回（控制台记录为 warning 日志）。

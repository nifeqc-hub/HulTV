# 跨平台共享规则（v3 标准）

tvOS 与 Android TV 共用同一套 Rust 匹配引擎与 **v3 实体化 JSON 规则规范**。设计目标：**简单规则 4 行即可生效，复杂规则（多语言、分组归类、频道限定、负向排除、排序权重、赛事识别）同样表达清晰，人类与 AI 都一目了然。**

- 正式订阅导出命令：`python3 Rules/tools/export_subscriptions.py 输出目录`
- 机器可读 JSON Schema（支持 IDE 自动补全与 AI 校验）：
  - 频道规则 Schema：[schemas/channels.schema.json](schemas/channels.schema.json)
  - 节目规则 Schema：[schemas/programmes.schema.json](schemas/programmes.schema.json)
- 样例文件：[channels.json](channels.json)、[programmes.json](programmes.json)
- 规则文件禁止包含播放地址、账号、密码或订阅凭据。

---

## 一、频道规则（`version: 3`, `kind: "channel"`）

**1 个频道 = 1 个对象**，所有匹配到的名称或 `tvg-id` 自动合并为同一频道的多条线路。

### 最简示例（4 行）
```json
{
  "$schema": "./schemas/channels.schema.json",
  "version": 3,
  "kind": "channel",
  "id": "my.channels",
  "name": "我的频道规则",
  "channels": [
    { "id": "cctv.1", "name": "CCTV-1 综合", "group": "综合", "match": { "names": ["CCTV-1", "CCTV1"] } }
  ]
}
```

### 完整能力示例（多语言、排序、分类归类）
```json
{
  "$schema": "./schemas/channels.schema.json",
  "version": 3,
  "kind": "channel",
  "id": "sample.channels",
  "name": "Sample Channels",
  "contentVersion": "2026-12-26.1",
  "channels": [
    {
      "id": "cctv.1",
      "name": "CCTV-1 综合",
      "localizedNames": { "en": "CCTV-1 General" },
      "region": "中国大陆",
      "provider": "央视",
      "group": "综合",
      "position": 10,
      "match": {
        "names": ["CCTV-1", "CCTV1", "央视一套"],
        "channelIds": ["CCTV1.cn"]
      }
    }
  ],
  "groups": [
    {
      "match": ["UK News", "英国新闻"],
      "region": "英国",
      "provider": "新闻",
      "group": "新闻"
    }
  ]
}
```

### 频道匹配规则说明
- **自动包含主名**：`name` 本身自动参与匹配，无需在 `match.names` 中重复填写。
- **自动剥离传输标签**：引擎自动剥离 `HD`/`FHD`/`1080p`/`50fps`/`高清`/`标清`/`MCP`/`AV3A`/`Relay`/`· 线路 N`/`[...节点]` 等传输后缀（如 `CCTV-1 · 线路 2` 自动并入 `CCTV-1`），同时**严格保留** `4K`/`8K`/`+`（如 `CCTV-5+`）、地区/语言版（如 `CCTV1港澳版`、`CCTV4欧洲`）的独立身份。
- **匹配优先级**：来源限定精确 `channelId` > 来源限定精确 `name` > 全局精确 `channelId` > 全局精确 `name` > 规范台标匹配（`channel_label`）> 宽松去标点匹配（`channel_key`）。
- **分组归类（`groups`）**：仅对未命中频道规则的条目补充 `region`/`provider`/`group`，不合并频道身份。
- **上限**：单包 ≤ 1 MiB，最多 4096 个频道与 1024 条分组规则；`id` 不得以 `builtin.` 开头。

---

## 二、节目规则（`version: 3`, `kind: "programme"`）

统一使用 `match` 表达全局匹配、频道限定匹配、前缀/包含匹配和负向排除，无任何占位字段。

### 最简示例
```json
{
  "$schema": "./schemas/programmes.schema.json",
  "version": 3,
  "kind": "programme",
  "id": "my.programmes",
  "name": "我的节目规则",
  "categories": [
    { "id": "news", "path": ["新闻"] }
  ],
  "programmes": [
    { "id": "xinwen-lianbo", "name": "新闻联播", "category": "news" }
  ]
}
```

### 完整能力示例（频道限定、赛事、排除词、多语介绍）
```json
{
  "$schema": "./schemas/programmes.schema.json",
  "version": 3,
  "kind": "programme",
  "id": "hultv.programmes",
  "name": "HulTV 精选节目",
  "contentVersion": "2026-12-26.1",
  "categories": [
    { "id": "news", "path": ["新闻"] },
    { "id": "sports", "path": ["体育"], "sports": true }
  ],
  "programmes": [
    {
      "id": "xinwen-lianbo",
      "name": "新闻联播",
      "category": "news",
      "match": {
        "exact": ["新闻联播", "CCTV新闻联播"],
        "exclude": ["地方新闻联播"]
      },
      "descriptions": {
        "zh-Hans": "每日播出的综合新闻节目，报道国内外重要新闻。",
        "en": "A daily news programme covering domestic and international events."
      }
    },
    {
      "id": "sport.global.premierleague",
      "name": "英超联赛",
      "category": "sports",
      "kind": "event",
      "match": {
        "channels": ["CCTV-5 体育", "Sky Sports Premier League"],
        "prefix": ["英超", "Premier League"],
        "contains": ["英格兰足球超级联赛"]
      }
    }
  ]
}
```

### 节目匹配规则说明
- **默认值**：省略 `kind` 默认为 `"programme"`；省略 `match` 默认按 `name` 对 `title` 做精确匹配；省略 `contentVersion` 自动按内容 SHA-256 生成。
- **作用域**：填写 `match.channels` 即仅在指定频道生效（频道名走同一台标归一化，写 `"CCTV-5 体育"` 与 `"CCTV5"` 等价）；不填 `channels` 则全频道生效。
- **强度排序**：精确（`exact`） > 前缀（`prefix`，拉丁词检查词边界） > 包含（`contains`，拉丁词检查词边界）；同强度优先更长词条；命中 `exclude`（以及赛事默认的集锦/前瞻/周刊过滤）则不匹配。
- **上限**：单包 ≤ 2 MiB，最多 256 个分类、4096 条节目、每条最多 32 个限定频道 / 96 个匹配词 / 32 个排除词；最多安装 32 个节目包。

---

## 三、多包优先级与内置规则

- 多个规则包按列表顺序生效，停用的包不参与匹配。用户规则包未命中时回退内置规则。
- 内置源表（`Builtin/channels.json`、`Builtin/channel-aliases.json`、`Builtin/channels-2.json`、`Builtin/curated.json`、`Builtin/curated-metadata.json`）在构建期通过 `Core/build.rs` 编译为哈希索引与压缩元数据，不随包泄漏原文。
- 社区 YAML 编写与预览流程见 [Community/README.md](Community/README.md)，支持 `templates/channel.yaml` 与 `templates/programme.yaml`。
- 验收命令：
  - `cargo test --locked --manifest-path Core/Cargo.toml`
  - `python3 Rules/tools/export_subscriptions.py /tmp/hultv-rules-check`

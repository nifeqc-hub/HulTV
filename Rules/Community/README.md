# 一起维护节目资料

只补一句介绍、一种语言、一张图或一条匹配样例都可以。贡献者只需要修改这个目录中的源文件。电视端和构建工具共用 Rust 匹配器。

## 我想补一段介绍

打开[新闻联播示例](programmes/news/xinwen-lianbo/programme.yaml)，找到 `descriptions`，按语言增加或更正一行。每种语言最多 4096 个 UTF-8 字节。长段落可以用 YAML 的 `>-` 折成一行。介绍请自己撰写，保留节目表原文。

```yaml
descriptions:
  zh-Hans: 每日播出的综合新闻节目，报道国内外重要新闻。
  en: A daily news programme covering domestic and international events.
```

支持 `zh-Hans`、`zh-Hant`、`en`、`de`、`fr`、`es`、`it`、`ja`、`ko`。简繁中文缺少对应介绍时先尝试另一种中文，其余回退到英文。没有适用介绍时保留原有内容。体育赛事沿用隐藏介绍的规则。

## 我想增加一个节目

1. 先按名称和别名搜索现有节目。如果已有该节目，在原文件补充即可。
2. 在 `programmes` 下选择合适的分组，新建一个以永久 ID 命名的文件夹，复制[节目模板](templates/programme.yaml)为 `programme.yaml`。ID 与目录名相同，建议用小写英文字母、数字和短横线。
3. 修改 `id`、`name` 和 `category`。分类 ID 取自 [categories](categories) 的目录名。无需翻译所有语言，可以删除用不到的可选字段。不要改已有节目的 ID 或包 ID，调整分类只改 `category` 即可。
4. 写几条能匹配和容易误匹配的真实标题样例。提交 Pull Request，说明修改依据。无需上传生成的 JSON。

默认完整匹配标题。按需设置 `match.mode` 为 `exact`、`prefix` 或 `contains`。可用字段为 `title`、`subtitle`、`description`、`channelOriginalName`。默认 `presentation` 为 `programme`，赛事可设为 `event`。遇到数字、日期、冒号或布尔值形式的标题请加引号。

```yaml
tests:
  match:
    - 新闻联播
    - {title: CCTV新闻联播, channel: CCTV-1}
  reject:
    - 地方新闻联播
```

样例也可以带 `subtitle` 和 `description`。反例表示当前这条规则不应胜出，允许其他节目匹配。

## 我想提供图片

把横版 JPEG 放到对应文件夹，节目使用 `cover.jpg` 或 `background.jpg`，分类使用 `background.jpg`。不需要自己压缩、生成缩略图或维护网址。建议无字、1920×1080，最低宽度 640，比例 16∶9，最多 1600 万像素和 12 MiB。

复制[图片署名模板](templates/artwork.yaml)为同目录的 `artwork.yaml`，每张图片各填一段。封面用 `cover`，背景用 `background`。填写作者、来源、许可和是否由 AI 生成。仅提交有权公开分发的素材。维护者审核许可，自动检查只能验证字段和文件。

## 如何检查

提交后查看 Programme resources 工作流。成功后可下载 `programme-preview`，解压后打开 `index.html`。这是资源预览，电视端布局另行验证。

本地检查在工程根目录执行，需要 Python 3.14、Rust 和 SQLite 开发库。

```sh
python3 -m venv .build/programme-env
.build/programme-env/bin/python -m pip install -r Rules/tools/requirements.txt
.build/programme-env/bin/python Rules/tools/build.py --out ".build/preview-$(date +%s)"
.build/programme-env/bin/python Rules/tools/test_build.py
```

输出使用新目录，失败不会覆盖上次成功的包。遇到同名 ID、错误分类、重复键或测试不符时，按错误信息修改相应文件。

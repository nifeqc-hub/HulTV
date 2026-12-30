# Android TV 流式识别对照探针

仅限 ARM64 隔离实机和自制短片。诊断包会记录合成语音的识别原文和字幕，只使用回环地址。不要放入直播链接、账号或私人音频。测试入口是 `local.beck.iptv.a8/local.beck.iptv.Probe`，每次只跑一个后端。两个流式运行库的同名 ONNX Runtime 文件不同，禁止把它们叠进同一个 APK。

## A10 仅构建 Whisper

Zipformer 和 Moonshine 已暂停接入。保持普通按需加载，用新的独立目录构建。只运行下方 Whisper 命令即可，无需下载候选引擎。Android 工具链要求同下。

```sh
bash Android/build.sh --probe
export M="$(mktemp -d "$PWD/.build/a10.XXXXXX")"
A8_WARM=0 bash Tests/Android/asr/build.sh --whisper-only
python3 Tests/Android/asr/fixtures.py "$M" --render --music --mandarin --fast
python3 Tests/Android/asr/sustained.py "$M" --mandarin
```

按下文逐项运行，把 HTTP 目录、日志名和识别语言一起切换。zh-Hans 和 zh-Hant 使用 zh 目录。zhfast、zhrepeat、zhweather、zhmusic、mixed 和 continuous 用 zh-Hans。enfast、jafast、esfast 分别用 en、ja、es。fast 系列以 1.35 倍速播放原语音，未加速视频或媒体时钟。continuous 使用下文 60 秒入口。

zhmusic 只有伴奏，需单独检查音频持续交付、识别已启动、原始输出和上屏均为零。旧探针的 probe 字段要求出现文字，这一个负例预期为 false。结果表 errors 为终稿编辑距离。仅有终稿时，screenErrors 对全部非空上屏事件逐次计分，保留多次播出的相同内容。含初稿时该列留空。lastScreenFromEnd 只记录最后一次非空上屏与参考音频结尾之差，漏句时也可能为负，须同时核对原文和显示文本。

## A8 历史三引擎对照

在仓库根目录准备与 Android 工程一致的 JDK、Kotlin、SDK 35、Build Tools 35.0.0、NDK 和 Rust。设置 `JAVA_HOME`、`KOTLIN_HOME`、`ANDROID_HOME`、`ANDROID_NDK_HOME`。需要 Python 3.9+、curl、zip、unzip、patch、ffmpeg。生成语音需要 macOS 的 say 或预先提供同名 AIFF。

```sh
bash Android/build.sh --probe
export M="$(mktemp -d "$PWD/.build/a8.XXXXXX")"
bash Tests/Android/asr/build.sh --fetch
python3 Tests/Android/asr/fixtures.py "$M" --render --music
```

已有 [清单](inputs.tsv) 中的文件时可省略 `--fetch`。核对全部 SHA-256 后才提取。现有 Whisper 权重由仓库语音构建脚本管理。新建另一空目录作为 M 并用 `A8_WARM=1 bash Tests/Android/asr/build.sh --fetch` 生成预加载对照。两组共用同一份短片并复制 references.json。语音合成引擎和 AAC 编码版本可能改变音频，比较前核对哈希。音乐样本保留干净人声的时间边界。

预加载仅用于分离初始化成本。在播放计时前通过同一串行执行器加载一次模型，后续交给原有会话关闭。没有额外推理预热。冷加载组沿用 Whisper 的语音触发策略，流式组收到 PCM 后即加载。首次安装后的资源落盘在两组计时之外。切换模型版本前卸载旧探针，避免重用旧文件。

## 单例运行

先确定 Android TV 序列号、测试前台可用、没有其他平台实验、测试包和反向端口均未被占用。用 `ANDROID_SERIAL` 指定唯一设备。下例以英文为例。HTTP 服务只绑定本机，在测试期间单独运行。

```sh
ln -sfn en "$M/http/current"
python3 -m http.server 18769 --bind 127.0.0.1 --directory "$M/http/current"
```

另一终端导出同样的 M 和设备序列号。仅在自己的隔离包之间使用 `-r`，首次安装省略该开关。日志以设备时间为起点，确保不混入上次进程的输出。

```sh
adb reverse tcp:18769 tcp:18769
adb install --no-incremental "$M/whisper.apk"
stamp=$(adb shell 'date "+%m-%d %H:%M:%S.%3N"' | tr -d '\r')
adb logcat -v threadtime -T "$stamp" -s AudioPath:I IPTVAudioProbe:I TVEngine:I IPTVCaptionProbe:I AndroidRuntime:E >"$M/whisper-en-asr.log" &
reader=$!
adb shell am start -W -n local.beck.iptv.a8/local.beck.iptv.Probe --ez speechFixture true --es speechLanguage en --es audioTrial asr
```

- 文件命名为 `引擎-片段-模式.log`。引擎为 whisper、zip、moon。en、zh-Hans、zh-Hant、ja、es 与同名语言对应，简繁两组都指向 zh。sport 和 music 选 en，mixed 选 zh-Hans。切换短片前停止上一个进程，再更新 current 软链接。
- 模式为 off、asr、load_off 或 load_asr。施压时删掉传给 audioTrial 的 load_ 前缀，看到 `begin mode=` 再单独执行 `adb shell 'timeout 7 yes >/dev/null & timeout 7 yes >/dev/null & wait'`。始终保留原始失败记录。没有结束事件的样本单列，超时后停止。
- 等待 `finish clock=`、探针结论、播放器释放和识别关闭记录。记录未在观察期内出现的关闭信号。预加载耗时见 primeMs。视图呈现一次合法文本即可通过内置探针，仍需逐句核对屏幕和终稿。

```sh
kill "$reader"
adb shell am force-stop local.beck.iptv.a8
python3 Tests/Android/asr/results.py "$M"
adb uninstall local.beck.iptv.a8
adb reverse --remove tcp:18769
```

结束后停掉自己的 HTTP 服务，检查测试包已消失、前台已返回。多组时每次强停，最后统一卸载和撤销转发。不要卸载正式应用。只保留结果、样本清单与必要日志。诊断 APK 和第三方权重不进入仓库。

## 合并两个目录的测量结果

先各自保存原始日志，再运行 `python3 Tests/Android/asr/results.py "$COLD" "$WARM"`。合并结果写到首个目录的 results.json 和 results.csv，若两个目录中的同名参考语音或边界不同，将拒绝合并。按 case 与 preload 联合区分记录。未开启识别的控制组没有预加载。错误率由终稿和参考文本计算，未产出终稿按全句缺失计，是否完整上屏另行对照 screen 列。

探针只用于单一语句或相邻的少量短句。Moonshine 的多条未提交行合并为一个候选，直到这些行全部结束才标为终稿。输入跳变会重新建流。此处不实现长播多句排队、切台复用或动态选择引擎。

## A9 预加载与持续推理

只测 Zipformer 时，在新的 M 目录内执行以下命令。环境和设备隔离要求与上文一致。指定 `--zip-only` 只下载和校验 Zipformer 需要的模型、C API 头文件和 Android 运行库。

```sh
A8_WARM=1 A9_VARIANT=base bash Tests/Android/asr/build.sh --zip-only --fetch
python3 Tests/Android/asr/fixtures.py "$M" --render --music
python3 Tests/Android/asr/sustained.py "$M"
```

默认取当前 Android 构建的共享核心。跨版本复测如有已保留的探针，可在构建前设置 `ASR_CORE_APK` 和 `ASR_CORE_SHA256`，只提取其中经指定哈希核对的 ARM64 libiptv.so 到测试目录。核对实测 APK 中播放器、桥接库、DEX 和模型的身份。测试包名沿用 a8，旧测试必须先完全退出。

| A9_VARIANT | 推理线程配置 | 第二条规则的尾静音阈值 |
| --- | ---: | ---: |
| base | 2 | 0.5 s |
| single | 1 | 0.5 s |
| tail | 2 | 1.2 s |

每种配置用独立的 M 构建，使用相同音轨。每次只替换自己的诊断 APK。短片继续用上文的 10 秒命令。预加载组在播放开始之前打开模型，负载任务仍须等到 begin mode 才启动。关闭识别的 off 组不预加载。

一分钟测试将 HTTP 服务的 current 软链接指向 continuous，语言选 zh-Hans，启动参数添加 `--ez sustained true`。分别使用 off 和 asr，记录为 zip-continuous-off.log 和 zip-continuous-asr.log。每 20 秒按固定间隔播放普通话新闻、英文比分、含 NBA 的普通话和英文新闻，共三组。使用同一条播放时轴，允许识别器正常断句。持续测试的时间边界会在生成后对 AAC 重新解码校验，片段不一致时停止。未满 60 秒的样本不能记为完成。

用 `python3 Tests/Android/asr/results.py "$BASE" "$SINGLE" "$TAIL"` 汇总三组结果。variant 和 case 共同标识一次实验。连续样本中英文统一按字母和汉字计编辑距离，参考与终稿忽略大小写、空白及标点。最后一句距采样结束不足一秒，须另外检查在截止前已结束的语句。results.json 中 checkpoints 是累计采样，计算区间值需作差。pts、busyUs、peakUs 的单位为微秒，frames 为识别调用处理过的 48 kHz PCM 帧数。视图文本、原始终稿和播放表现分别验收。

持续样本默认让前 60 秒完全位于第一个 64 秒分片里。诊断分片交界时，可在另一份新生成的短片目录中执行 `python3 Tests/Android/asr/sustained.py "$M" --segmented`。该组按 8 秒目标时长重新分片，实际视频长度跟随关键帧，应先使用 off 单独复现播放行为。分片故障与连续识别指标分开报告。

离线检查运行 `python3 -B Tests/Android/asr/test_results.py`，覆盖中间稿、缺失终稿、不同输入拒绝合并及连续采样。

## A10 可变窗口回归

[window_reset.cpp](window_reset.cpp) 依次识别普通混播、较长的快速混播、同一普通混播。普通混播的两次终稿列表必须完全相同。测试调用 reset，但复用同一模型、禁用初稿，避免新建模型掩盖缓存影响。复用上文生成的同批合成片段。用 Android NDK 对应的 clang++ 与测试包内的 libspeech.so 链接，按 PCM 探针方式在隔离目录运行，完成后删除该目录。

```sh
for key in mixed zhfast; do
    cat "$M/http/$key/audio/init.mp4" "$M/http/$key/audio/segment-000.m4s" |
        ffmpeg -loglevel error -i pipe:0 -ar 48000 -ac 1 -f s16le "$M/$key.raw"
done
"$bin/aarch64-linux-android26-clang++" -std=c++17 -O2 -fPIE -pie -static-libstdc++ \
    -Wl,-z,max-page-size=16384 Tests/Android/asr/window_reset.cpp \
    -L"$M/whisper/lib/arm64-v8a" -lspeech -o "$M/window-reset"
# 在隔离目录内运行
LD_LIBRARY_PATH=. ./window-reset tiny.bin mixed.raw zhfast.raw
```

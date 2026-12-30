// Externalized multilingual connector, ending, punctuation, and hallucination tables for Recognizer.cpp.
namespace speech_vocab {
inline constexpr std::string_view kZhTrailingConnectors[] = {
    "的", "和", "与", "或", "但", "而", "并", "把", "被", "给", "让",
    "在", "从", "向", "对", "不", "没", "别", "很", "太", "最", "是"
};
inline constexpr std::string_view kJaTrailingConnectors[] = {
    "は", "が", "を", "に", "で", "と", "の", "へ", "も", "や"
};
inline constexpr std::string_view kKoTrailingConnectors[] = {
    "그리고", "하지만", "그러나", "또는", "및", "그래서", "그런데"
};
inline constexpr std::string_view kZhEndings[] = {
    "了", "吗", "呢", "吧", "啊", "呀", "哦", "嘛", "过", "好", "对", "行"
};
inline constexpr std::string_view kJaEndings[] = {
    "ます", "です", "した", "ました", "でした", "ください", "いる", "ある",
    "ない", "だった", "ません", "ですか", "ますか", "ですね", "ですよ",
    "よね", "けど", "から", "ので"
};
inline constexpr std::string_view kKoEndings[] = {
    "요", "다", "니다", "습니다", "까", "니까", "세요", "어요", "아요", "죠", "네", "거든"
};
inline constexpr std::string_view kTerminalMarks[] = {
    ".", "?", "!", "。", "？", "！"
};
inline constexpr std::string_view kCjkPunctMarks[] = {
    "。", "、", "，", "！", "？", "；", "："
};
inline constexpr std::string_view kCjkCommaMarks[] = {
    "、", "，"
};
inline constexpr const char *kStripSymbols[] = {
    "。", "、", "，", "！", "？", "…", "「", "」", "『", "』", "（", "）", "【", "】", "♪", "♫", "・"
};
inline constexpr std::string_view kNonDialogueMarkers[] = {
    "http://", "https://", "www.", "amara.org", "<|", "|>", "♪", "♫", "♬", "�"
};
inline constexpr std::string_view kCreditPrefixes[] = {
    "subtitles by ", "captions by ", "subtitled by ", "closed captioning by ",
    "字幕提供", "字幕制作", "字幕製作", "字幕作成", "字幕由", "자막제작", "자막 제공",
    "subtítulos por ", "subtítulos de ", "sous-titres par ", "untertitel von ", "sottotitoli di "
};
inline constexpr std::string_view kStageBrackets[][2] = {
    {"[", "]"}, {"【", "】"}, {"［", "］"}, {"（", "）"}, {"(", ")"}
};
inline constexpr const char *kHallucinations[] = {
    "thankyouforwatching", "thanksforwatching", "subscribetomychannel",
    "music", "applause", "laughter", "silence", "音楽", "拍手", "笑い", "bgm",
    "谢谢观看", "感谢观看", "感谢收看", "谢谢收看", "請訂閱", "请订阅",
    "謝謝觀看", "感謝觀看", "感謝收看", "謝謝收看",
    "字幕由", "字幕提供", "中文字幕", "字幕制作",
    "ご視聴ありがとうございました", "ご覧いただきありがとうございました",
    "チャンネル登録よろしくお願いします", "チャンネル登録お願いします",
    "高評価よろしくお願いします", "字幕作成", "시청해주셔서감사합니다", "구독과좋아요",
    "음악", "박수", "웃음", "音乐", "音樂", "掌声", "掌聲", "笑声", "笑聲",
    "graciasporver", "graciasporverelvideo", "graciasporverelvídeo", "suscríbeteamicanal", "suscríbetealcanal",
    "música", "aplausos", "risas", "mercid'avoirregardé",
    "mercid’avoirregardé", "musique", "applaudissements", "rires", "dankefürszuschauen",
    "vielendankfürszuschauen", "musik", "applaus",
    "grazieperlavisione", "grazieperaverguardato", "musica", "applausi", "risate"
};
} // namespace speech_vocab

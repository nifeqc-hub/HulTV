// Externalized Japanese news vocabulary table for NewsVocabulary.hpp.
inline constexpr const char* kNewsPrompt =
    "国会、衆議院、参議院、問責決議案、不信任決議案、予算案、法案、可決、否決。";
inline constexpr std::initializer_list<std::string_view> kJaFunctionWords = {
    "は", "が", "で", "に", "の", "と", "を", "も", "し", "た", "す"
};
inline constexpr std::initializer_list<std::string_view> kTopicResetTerms = {
    "次のニュース", "次は", "続いては", "話題を", "天気", "スポーツ",
    "事故", "地震", "国会図書館", "国会議事堂"
};
inline constexpr std::initializer_list<std::string_view> kLowerHouseTerms = {
    "衆議院", "衆院"
};
inline constexpr std::initializer_list<std::string_view> kUpperHouseTerms = {
    "参議院", "参院"
};
inline constexpr std::initializer_list<std::string_view> kDietTerms = {
    "通常国会", "臨時国会", "特別国会", "国会で", "国会は", "国会に",
    "国会の", "国会が", "国会を", "国会審議", "国会議員"
};
inline constexpr std::initializer_list<std::string_view> kPartiesTerms = {
    "与党", "野党", "議席", "総理大臣"
};
inline constexpr std::initializer_list<std::string_view> kMotionTerms = {
    "決議案", "法案", "予算案", "本会議", "審議", "採決"
};
inline constexpr std::initializer_list<std::string_view> kVoteTerms = {
    "可決", "否決"
};
inline constexpr std::initializer_list<std::string_view> kQuotedVoteTerms = {
    "賛成", "反対"
};

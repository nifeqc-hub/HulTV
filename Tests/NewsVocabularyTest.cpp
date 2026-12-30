#include "../Speech/NewsVocabulary.hpp"
#include <cassert>
#include <cstdio>
#include <limits>

using tvspeech::NewsVocabulary;
static constexpr int64_t second = 1'000'000;
static constexpr std::string_view expected =
    "国会、衆議院、参議院、問責決議案、不信任決議案、予算案、法案、可決、否決。";

static NewsVocabulary report() {
    NewsVocabulary topic;
    assert(!topic.prompt(0));
    topic.observe("衆議院で新たな法案を審議します。", 2 * second);
    assert(!topic.prompt(3 * second));
    topic.observe("与党は週内の採決を目指します。", 6 * second);
    const char* prompt = topic.prompt(14 * second);
    assert(prompt && expected == prompt);
    return topic;
}

static void testEvidence() {
    NewsVocabulary topic;
    topic.observe("予算案が市議会で可決されました。", second);
    topic.observe("野党は反対しました。", 2 * second);
    topic.observe("議案は否決されました。", 3 * second);
    assert(!topic.prompt(4 * second));
    topic.observe("国会図書館では企画展が開かれます。", 4 * second);
    topic.observe("国会議事堂前に到着しました。", 5 * second);
    assert(!topic.prompt(6 * second));
    topic.observe(expected, 6 * second);
    topic.observe("衆議院で法案を可決しました。", 7 * second);
    topic.observe("衆議院で法案を可決しました。", 8 * second);
    topic.observe("野党は反対しました。", 8 * second);
    assert(!topic.prompt(9 * second));
    topic.observe("参議院で法案を可決しました。", 9 * second);
    assert(topic.prompt(10 * second));
}

static void testSwitch() {
    for (auto text : {"次のニュースです。", "国会の前から続いては天気です。",
                      "バスが遅れています。", "地震の影響で国会は休会です。",
                      "チームは決勝進出です。", "国会、衆議院、予算案、否決。", ""}) {
        auto topic = report();
        topic.observe(text, 15 * second);
        assert(!topic.prompt(16 * second));
        topic.observe("法案は可決されました。", 17 * second);
        assert(!topic.prompt(18 * second));
    }
    auto topic = report();
    topic.reset();
    assert(!topic.prompt(15 * second));
    topic.observe("野党は反対しました。", 16 * second);
    assert(!topic.prompt(17 * second));
}

static void testTime() {
    auto topic = report();
    assert(!topic.prompt(5 * second));
    assert(topic.prompt(16 * second));
    assert(!topic.prompt(16 * second + 1));
    assert(!topic.prompt(std::numeric_limits<int64_t>::max()));
    topic.observe("参議院での審議に移りました。", 20 * second);
    assert(!topic.prompt(21 * second));
    topic.observe("予算案の採決が始まりました。", 24 * second);
    assert(topic.prompt(25 * second));
    topic.observe("衆議院では審議が続いています。", second);
    assert(!topic.prompt(2 * second));
    topic = report();
    for (int i = 10; i <= 34; i += 4)
        topic.observe("与党が法案を提出しました。", i * second);
    assert(!topic.prompt(35 * second));
}

static void testQuotedVote() {
    auto topic = report();
    topic.observe("決議案は否決されました。", 12 * second);
    topic.observe("与党の代表が答えました。", 20 * second);
    topic.observe("私も賛成です。", 25 * second);
    assert(topic.prompt(31 * second));
    topic.observe("私は反対です。", 31 * second);
    assert(!topic.prompt(32 * second));
}

int main() {
    testEvidence();
    testSwitch();
    testTime();
    testQuotedVote();
    std::puts("PASS NewsVocabulary");
}

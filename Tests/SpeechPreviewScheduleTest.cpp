#include "../Speech/RecognitionPolicy.hpp"
#include <cassert>

int main() {
    using Plan = tvspeech::RecognitionPlan;
    using Recovery = tvspeech::PreviewRecovery;
    using Action = Recovery::Action;
    assert(Recovery::eligible("variant_repetition") && Recovery::eligible("low_confidence"));
    assert(Recovery::eligible("hallucination") && !Recovery::eligible("no_speech"));
    assert(!Recovery::eligible("no_new_content") && !Recovery::eligible("not_run"));
    // Clear speech rejected while decoding future packets. A fresh clock,
    // not the age or size of the decoder queue, determines the available slack.
    const auto pending = Recovery::plan(35200, 35200, 21'481'000, 22'436'000, 1500, false, 5280);
    assert(pending.decide(20'056'000, 35200, false, true) == Action::Wait);
    assert(pending.decide(20'056'000, 35200, true, false) == Action::Wait);
    assert(pending.decide(20'056'000, 50560, true, false) == Action::Decode);
    assert(pending.decide(20'056'000, 40000, true, true) == Action::Decode);
    assert(pending.decide(21'280'000, 40000, true, false) == Action::Decode);
    assert(pending.decide(21'300'000, 50560, true, true) == Action::Release);
    assert(pending.decide(-1, 50560, true, true) == Action::Release);
    const auto lateTail = Recovery::plan(35200, 35200, 6'300'000, 7'736'000, 1990, true, 0);
    assert(lateTail.decide(7'724'000, 35200, true, true) == Action::Release);
    assert(lateTail.decide(5'237'000, 35200, true, true) == Action::Decode);
    const auto longWindow = Recovery::plan(100000, 60800, 20'234'000, 23'994'000, 1700, false, 0);
    assert(longWindow.target == 103200 && longWindow.deadlineUs == 22'734'000);
    assert(longWindow.decide(24'259'000, 103200, true, false) == Action::Release);
    assert(!Recovery::canProbePrefix(13'200'000, 14'240'000, 15'476'000, 16'416'000, 1750));
    assert(Recovery::canProbePrefix(12'000'000, 14'240'000, 15'476'000, 16'416'000, 1750));
    const auto full = Recovery::plan(35200, 35200, 14'240'000, 16'416'000, 1750, false, 3200, 0, 15040);
    assert(full.end == 20160 && full.target == 35200);
    assert(full.decide(14'400'000, 35200, true, false) == Action::Decode);
    const auto reframed = Recovery::plan(35200, 18560, 21'276'000, 22'436'000, 1550, false, 4800, 16640);
    assert(reframed.target - reframed.end + 18560 == 35200 + 15360);
    const auto clear = Plan::make(0, 0, 0, 0, 2, false);
    const auto busy = Plan::make(1'500'000, 0, 0, 0, 2, false);
    const auto late = clear.previewSchedule(-300'000, 0, true, 0, 35200);
    assert(late.windowSamples == 35200 && !late.allowDraft);
    const auto cold = clear.previewSchedule(2'400'000, 0, true, 0, 35200);
    assert(cold.windowSamples == 64000 && !cold.allowDraft);
    const auto breath = clear.previewSchedule(2'400'000, 0, true, 50000, 50640);
    assert(breath.releaseAtPause && !breath.allowDraft);
    assert(!clear.previewSchedule(2'400'000, 0, true, 50000, 50320).releaseAtPause);
    assert(!busy.previewSchedule(4'000'000, 500, true, 0, 32000).allowDraft);
    assert(!clear.previewSchedule(4'000'000, 500, false, 0, 32000).allowDraft);
    assert(clear.previewSchedule(4'000'000, 500, true, 0, 32000).allowDraft);
    assert(clear.previewSchedule(4'000'000, 2000, false, 0, 0).windowSamples == 35200);
    assert(clear.previewSchedule(6'000'000, 2000, false, 0, 0).windowSamples == 60000);
    assert(clear.previewSchedule(8'000'000, 3000, false, 0, 0).windowSamples == 64000);
    for (int cost : {0, 500, 2000, 3500, 10000}) {
        size_t last = 0;
        for (int lead = -1000; lead <= 11000; lead += 10) {
            auto s = clear.previewSchedule(lead * 1000LL, cost, true, 0, 32000);
            assert(s.windowSamples >= last && s.windowSamples >= 35200 && s.windowSamples <= 64000);
            if (s.allowDraft) assert(cost && lead >= 2 * cost + 250);
            last = s.windowSamples;
        }
    }
}

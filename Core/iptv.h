#include <stdbool.h>
#include <stdint.h>

bool iptv_can_refresh(bool active, bool busy, bool browsing);
// Deadline in Unix milliseconds. 0 initial, 1 resume, 2 inputs changed, 3 next hour.
int64_t iptv_guide_deadline(uint32_t trigger, int64_t now_ms);
typedef struct IPTVCore IPTVCore;
IPTVCore *iptv_open(const char *path);
IPTVCore *iptv_open_display(const char *path, const char *language, bool show_adult, bool allow_resume);
char *iptv_import_guide(const char *path, const char *request, void *context, bool (*cancelled)(void *));
// Requests can overlap. Close only after all callers have returned.
char *iptv_request(IPTVCore *core, const char *request);
// NULL means no playback command or other reply is due for this tick.
char *iptv_media_tick(IPTVCore *core, uint64_t attempt, uint64_t now);
void iptv_free_reply(char *reply);
void iptv_close(IPTVCore *core);
// tvOS only. Private recovery documents must never enter the import/export protocol.
#ifdef __APPLE__
char *iptv_device_config(const char *path, bool guide);
bool iptv_device_restore(const char *path, bool guide, const char *document, bool legacy, int32_t (*check)(const char *));
#endif

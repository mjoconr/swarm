// Shared layout for iPhone screen sharing.
//
// The Broadcast Upload Extension writes the newest picture into a file
// in the App Group container. The Swarm app reads it. Names are derived
// from the app's bundle id: group.<bundle-id>, <bundle-id>.Broadcast.
// Keep this header free of UIKit so the extension can include it.

#pragma once

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define SWARM_SCREEN_MAGIC 0x53574D53u
#define SWARM_SCREEN_VERSION 1u
#define SWARM_SCREEN_MAX_SIDE 1280u
#define SWARM_SCREEN_MAX_PIXELS (SWARM_SCREEN_MAX_SIDE * SWARM_SCREEN_MAX_SIDE * 3u)
#define SWARM_SCREEN_ERROR_MAX 256u

enum {
    SWARM_SCREEN_IDLE = 0,
    SWARM_SCREEN_LIVE = 1,
    SWARM_SCREEN_STOPPED = 2,
    SWARM_SCREEN_FAILED = 3,
};

typedef struct {
    uint32_t magic;
    uint32_t version;
    uint32_t state;
    uint32_t stop;
    uint32_t width;
    uint32_t height;
    uint32_t seq;
    uint32_t error_len;
    char error[SWARM_SCREEN_ERROR_MAX];
} SwarmScreenHeader;

static inline size_t swarm_screen_map_size(void) {
    return sizeof(SwarmScreenHeader) + SWARM_SCREEN_MAX_PIXELS;
}

// App Group id for this Swarm bundle, e.g. group.net.pineview.swarm.
// Writes a NUL-terminated string. Returns 0 on success.
int swarm_screen_group_id(const char *bundle_id, char *out, size_t out_size);

// Broadcast extension bundle id, e.g. net.pineview.swarm.Broadcast.
int swarm_screen_extension_id(const char *bundle_id, char *out, size_t out_size);

#ifdef __cplusplus
}
#endif

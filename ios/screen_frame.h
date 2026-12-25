// Turn a ReplayKit sample into an upright RGB picture small enough for
// a call. Used by the Swarm app (in-app capture) and by the Broadcast
// Upload Extension, which has a tight memory limit.

#pragma once

#import <CoreMedia/CoreMedia.h>
#import <CoreVideo/CoreVideo.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

// Converts `sample` to RGB, rotated upright, longest side at most
// SWARM_SCREEN_MAX_SIDE. On success returns a malloc'd buffer the caller
// must free, and writes width and height. On failure returns NULL.
uint8_t *swarm_screen_rgb_from_sample(CMSampleBufferRef sample, size_t *width, size_t *height);

#ifdef __cplusplus
}
#endif

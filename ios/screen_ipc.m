#import "screen_ipc.h"
#import <Foundation/Foundation.h>
#include <stdio.h>
#include <string.h>

int swarm_screen_group_id(const char *bundle_id, char *out, size_t out_size) {
    if (!bundle_id || !bundle_id[0] || !out || out_size < 8) {
        return -1;
    }
    int n = snprintf(out, out_size, "group.%s", bundle_id);
    return (n > 0 && (size_t)n < out_size) ? 0 : -1;
}

int swarm_screen_extension_id(const char *bundle_id, char *out, size_t out_size) {
    if (!bundle_id || !bundle_id[0] || !out || out_size < 12) {
        return -1;
    }
    int n = snprintf(out, out_size, "%s.Broadcast", bundle_id);
    return (n > 0 && (size_t)n < out_size) ? 0 : -1;
}

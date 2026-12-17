#import <UIKit/UIKit.h>
#include <string.h>

// The general pasteboard: what Copy in another app puts there, and what
// Swarm's Paste buttons read. The same one Slint's iOS backend uses.

char *swarm_pasteboard_get(void) {
    @autoreleasepool {
        NSString *text = UIPasteboard.generalPasteboard.string;
        const char *utf8 = text.UTF8String;
        if (text.length == 0 || !utf8) {
            return NULL;
        }
        return strdup(utf8);
    }
}

void swarm_pasteboard_set(const char *text) {
    @autoreleasepool {
        if (!text) {
            return;
        }
        NSString *string = [NSString stringWithUTF8String:text];
        UIPasteboard.generalPasteboard.string = string ?: @"";
    }
}

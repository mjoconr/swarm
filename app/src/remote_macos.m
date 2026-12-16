// Does what a remote control asks, on the main display, with CGEvent.
// Needs Accessibility (see privacy_macos.m). Without it, posting is
// dropped by macOS and the Rust side refuses to start.

#import <CoreGraphics/CoreGraphics.h>
#import <Foundation/Foundation.h>

static CGPoint point_on_main(double x, double y) {
    CGRect bounds = CGDisplayBounds(CGMainDisplayID());
    if (x < 0) x = 0;
    if (y < 0) y = 0;
    if (x > 1) x = 1;
    if (y > 1) y = 1;
    return CGPointMake(bounds.origin.x + x * bounds.size.width, bounds.origin.y + y * bounds.size.height);
}

static int post_at(CGPoint point, int button, int down, int dragging) {
    CGEventType type = kCGEventMouseMoved;
    CGMouseButton which = kCGMouseButtonLeft;
    if (dragging && button < 0) {
        type = kCGEventLeftMouseDragged;
    } else if (button == 2) {
        which = kCGMouseButtonRight;
        type = down ? kCGEventRightMouseDown : kCGEventRightMouseUp;
    } else if (button == 1) {
        which = kCGMouseButtonCenter;
        type = down ? kCGEventOtherMouseDown : kCGEventOtherMouseUp;
    } else if (button == 0) {
        type = down ? kCGEventLeftMouseDown : kCGEventLeftMouseUp;
    } else if (dragging) {
        type = button == 2 ? kCGEventRightMouseDragged : kCGEventLeftMouseDragged;
    }
    CGEventRef event = CGEventCreateMouseEvent(NULL, type, point, which);
    if (!event) {
        return -1;
    }
    CGEventPost(kCGHIDEventTap, event);
    CFRelease(event);
    return 0;
}

int swarm_macos_post_mouse_at(double x, double y, int button, int down, int dragging) {
    return post_at(CGPointMake(x, y), button, down, dragging);
}

int swarm_macos_post_mouse(double x, double y, int button, int down, int dragging) {
    return post_at(point_on_main(x, y), button, down, dragging);
}

int swarm_macos_post_wheel(int dx, int dy) {
    // The wire carries 120ths of a notch. One line is one notch.
    int32_t lines_y = dy / 120;
    int32_t lines_x = dx / 120;
    if (lines_y == 0 && lines_x == 0) {
        return 0;
    }
    CGEventRef event = CGEventCreateScrollWheelEvent(NULL, kCGScrollEventUnitLine, 2, lines_y, lines_x);
    if (!event) {
        return -1;
    }
    CGEventPost(kCGHIDEventTap, event);
    CFRelease(event);
    return 0;
}

int swarm_macos_post_key(uint16_t keycode, int down) {
    CGEventRef event = CGEventCreateKeyboardEvent(NULL, (CGKeyCode)keycode, down ? true : false);
    if (!event) {
        return -1;
    }
    CGEventPost(kCGHIDEventTap, event);
    CFRelease(event);
    return 0;
}

int swarm_macos_post_text(const char *utf8) {
    if (!utf8) {
        return -1;
    }
    NSString *text = [NSString stringWithUTF8String:utf8];
    if (!text || text.length == 0 || text.length > 16) {
        return -1;
    }
    UniChar chars[16];
    [text getCharacters:chars range:NSMakeRange(0, text.length)];
    CGEventRef down = CGEventCreateKeyboardEvent(NULL, 0, true);
    CGEventRef up = CGEventCreateKeyboardEvent(NULL, 0, false);
    if (!down || !up) {
        if (down) CFRelease(down);
        if (up) CFRelease(up);
        return -1;
    }
    CGEventKeyboardSetUnicodeString(down, text.length, chars);
    CGEventKeyboardSetUnicodeString(up, text.length, chars);
    CGEventPost(kCGHIDEventTap, down);
    CGEventPost(kCGHIDEventTap, up);
    CFRelease(down);
    CFRelease(up);
    return 0;
}

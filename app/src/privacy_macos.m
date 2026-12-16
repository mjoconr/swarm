// Screen Recording and Accessibility, and the System Settings panes for
// them. The window asks once, during setup, and then only checks.

#import <AppKit/AppKit.h>
#import <ApplicationServices/ApplicationServices.h>
#import <CoreGraphics/CoreGraphics.h>

int swarm_macos_screen_recording_allowed(void) {
    return CGPreflightScreenCaptureAccess() ? 1 : 0;
}

int swarm_macos_request_screen_recording(void) {
    if (CGPreflightScreenCaptureAccess()) {
        return 1;
    }
    // Puts Swarm in Privacy & Security > Screen Recording and asks.
    return CGRequestScreenCaptureAccess() ? 1 : 0;
}

int swarm_macos_accessibility_trusted(void) {
    return AXIsProcessTrusted() ? 1 : 0;
}

int swarm_macos_request_accessibility(void) {
    // The prompt option is what adds Swarm to the Accessibility list.
    // Without it, the app never appears and has to be added by hand.
    NSDictionary *options = @{(__bridge id)kAXTrustedCheckOptionPrompt: @YES};
    return AXIsProcessTrustedWithOptions((__bridge CFDictionaryRef)options) ? 1 : 0;
}

void swarm_macos_open_privacy(const char *pane) {
    if (!pane) {
        return;
    }
    NSString *name = [NSString stringWithUTF8String:pane];
    if (!name) {
        return;
    }
    NSString *url = [NSString stringWithFormat:@"x-apple.systempreferences:com.apple.preference.security?%@", name];
    [[NSWorkspace sharedWorkspace] openURL:[NSURL URLWithString:url]];
}

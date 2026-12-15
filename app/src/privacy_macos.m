// Screen Recording and Accessibility, and the System Settings panes for
// them. The window asks once, during setup, and then only checks.

#import <AppKit/AppKit.h>
#import <ApplicationServices/ApplicationServices.h>
#import <CoreGraphics/CoreGraphics.h>

int swarm_macos_screen_recording_allowed(void) {
    return CGPreflightScreenCaptureAccess() ? 1 : 0;
}

int swarm_macos_accessibility_trusted(void) {
    return AXIsProcessTrusted() ? 1 : 0;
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

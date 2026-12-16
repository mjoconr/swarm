//! A screen shared with a contact and no phone call: who shows their
//! screen, and whether the one watching may use the mouse and keyboard.
//!
//! It goes as a request (`protocol::Request::ScreenSession`), not a call
//! signal. A build that doesn't know the request answers `Unsupported`
//! at once, so neither side waits on a ring that will never be answered.

use std::fmt;

/// Which way a screen session goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenKind {
    /// This side shows its screen. The other side watches.
    Share,
    /// The other side shows their screen. This side watches.
    View,
    /// The other side shows their screen, and this side may use it.
    Help,
}

impl ScreenKind {
    pub fn as_u8(self) -> u8 {
        match self {
            ScreenKind::Share => 1,
            ScreenKind::View => 2,
            ScreenKind::Help => 3,
        }
    }

    /// `None`: a kind this build doesn't know.
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(ScreenKind::Share),
            2 => Some(ScreenKind::View),
            3 => Some(ScreenKind::Help),
            _ => None,
        }
    }

    /// `share`, `view` or `help`, as the command line says them.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "share" => Some(ScreenKind::Share),
            "view" => Some(ScreenKind::View),
            "help" => Some(ScreenKind::Help),
            _ => None,
        }
    }

    /// What `name` is asked, in plain words. `name` is who asked.
    pub fn prompt(self, name: &str) -> String {
        match self {
            ScreenKind::Share => format!("{name} wants to show you their screen"),
            ScreenKind::View => format!("{name} wants to see your whole screen"),
            ScreenKind::Help => format!("{name} wants to see your whole screen and use your mouse and keyboard to help you"),
        }
    }

    /// The line under the question.
    pub fn detail(self) -> &'static str {
        match self {
            ScreenKind::Share => "Allow, and you see their screen. Nobody's microphone is on, and the phone doesn't ring.",
            ScreenKind::View => "Allow, and they see your whole screen. They cannot use your mouse or keyboard. Nobody's microphone is on, and the phone doesn't ring.",
            ScreenKind::Help => "Allow, and they see your whole screen and can use your mouse and keyboard. There isn't a second question, and you aren't asked which screen. Nobody's microphone is on, and the phone doesn't ring.",
        }
    }

    /// What this side is doing once it's going, for the line at the top.
    /// `showing`: this side's screen is the one shared.
    pub fn live_line(self, name: &str, showing: bool) -> String {
        let _ = self;
        if showing {
            format!("showing your screen to {name}")
        } else {
            format!("viewing {name}'s screen")
        }
    }
}

impl fmt::Display for ScreenKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ScreenKind::Share => "share",
            ScreenKind::View => "view",
            ScreenKind::Help => "help",
        })
    }
}

/// How an ask to share a screen came back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScreenAnswer {
    /// They allowed it. The screen can start.
    Allowed,
    /// They said no, or it can't be done, and why (plain words).
    Refused(String),
    /// Their Swarm doesn't know a screen share without a call.
    Unsupported,
}

/// What to say when their Swarm answered `Unsupported`.
pub fn older_peer(name: &str) -> String {
    format!(
        "{name}'s Swarm needs an update before a screen can be shared without a call. You can still call them, then press Share screen."
    )
}

/// What this side says while it waits for them to press Allow.
pub fn asking_line(kind: ScreenKind, name: &str) -> String {
    match kind {
        ScreenKind::Share => format!("asking {name} to look at your screen..."),
        ScreenKind::View => format!("asking {name} to share their screen..."),
        ScreenKind::Help => format!("asking {name} to let you see and use their screen..."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_round_trip_and_unknown_is_refused() {
        for kind in [ScreenKind::Share, ScreenKind::View, ScreenKind::Help] {
            assert_eq!(ScreenKind::from_u8(kind.as_u8()), Some(kind));
            assert_eq!(ScreenKind::parse(&kind.to_string()), Some(kind));
        }
        assert_eq!(ScreenKind::from_u8(0), None);
        assert_eq!(ScreenKind::from_u8(9), None);
        assert_eq!(ScreenKind::parse("call"), None);
    }

    #[test]
    fn the_question_names_them_and_says_what_allow_does() {
        assert_eq!(
            ScreenKind::View.prompt("Mum"),
            "Mum wants to see your whole screen"
        );
        assert_eq!(
            ScreenKind::Help.prompt("Owen"),
            "Owen wants to see your whole screen and use your mouse and keyboard to help you"
        );
        assert!(ScreenKind::Share.detail().contains("microphone"));
        assert!(ScreenKind::Help.detail().contains("mouse and keyboard"));
        assert!(older_peer("Mum").contains("needs an update"));
        assert!(older_peer("Mum").contains("Share screen"));
    }
}
